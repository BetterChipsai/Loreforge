//! Image uploads (SPEC §9): checks, re-encoding and storage.
//!
//! An upload is sniffed by its bytes (PNG, JPEG, WebP or GIF; never by name or declared type), its
//! size is read from the header before anything is decoded, and the decode itself runs under
//! memory limits and one shared semaphore. The image is turned upright (EXIF orientation), reduced
//! to two sizes and re-encoded, which drops every bit of metadata (EXIF, GPS, text chunks). Only
//! those re-encoded files are kept and served; the original is discarded (ADR-106). Animated GIF
//! and WebP keep their first frame (ADR-036).
//!
//! Files live under `DATA_DIR/assets/<id>/`, named by the asset's generated id and the size, never
//! by anything the uploader chose.

use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use fast_image_resize::images::Image as ResizeImage;
use fast_image_resize::{PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::metadata::Orientation;
use image::{
    ColorType, DynamicImage, ImageDecoder, ImageEncoder, ImageError, ImageFormat as Codec, ImageReader,
    Limits,
};
use loreforge_domain::assets::{AccessGrant, ImageFormat};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::http::ApiError;

/// The longest side an upload may have, in pixels.
pub const MAX_SIDE: u32 = 16_384;
/// The most pixels an upload may have (about a 48-megapixel phone photo fits).
pub const MAX_PIXELS: u64 = 50_000_000;
/// The most memory one decode may allocate (a 16-bit RGBA image at the pixel limit).
const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;
/// The display file's longest side.
const DISPLAY_SIDE: u32 = 2048;
/// The thumbnail's longest side.
pub(crate) const THUMB_SIDE: u32 = 320;
const JPEG_QUALITY: u8 = 82;

/// The two files kept for every asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[schema(as = AssetVariant)]
#[serde(rename_all = "camelCase")]
pub enum Variant {
    /// At most 320 px on its longest side, for lists and pickers.
    Thumb,
    /// At most 2048 px on its longest side, for pages.
    Display,
}

impl Variant {
    const fn name(self) -> &'static str {
        match self {
            Self::Thumb => "thumb",
            Self::Display => "display",
        }
    }
}

/// Why an upload was refused.
#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("not a PNG, JPEG, WebP or GIF image, or a damaged one")]
    Unsupported,
    #[error("the image is larger than the server accepts")]
    TooLarge,
    #[error("the map image is larger than the server accepts")]
    MapTooLarge,
    /// Within the size limits, but decoding it would take more memory than the decode budget: a
    /// progressive JPEG, a turned photo or a 16-bit image near the limits (ADR-037).
    #[error("decoding the image would take more memory than the server allows")]
    NeedsTooMuchMemory,
    #[error("could not read the upload: {0}")]
    Io(#[from] std::io::Error),
}

/// How large an image one kind of upload may be.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ImageLimits {
    pub max_side: u32,
    pub max_pixels: u64,
    /// The most memory the decode may allocate.
    pub max_decode_bytes: u64,
    /// The error for an image beyond these limits.
    pub too_large: fn() -> UploadError,
}

/// Limits for uploaded assets (ADR-106).
pub(crate) const ASSET_LIMITS: ImageLimits = ImageLimits {
    max_side: MAX_SIDE,
    max_pixels: MAX_PIXELS,
    max_decode_bytes: MAX_DECODE_BYTES,
    too_large: || UploadError::TooLarge,
};

impl From<UploadError> for ApiError {
    fn from(err: UploadError) -> Self {
        match err {
            UploadError::Unsupported => Self::invalid_field(
                "unsupported_image",
                "Upload a PNG, JPEG, WebP or GIF image that isn't damaged.",
                "file",
            ),
            UploadError::TooLarge => Self::invalid_field(
                "image_too_large",
                "Images may be at most 16384 pixels on a side and 50 megapixels in all.",
                "file",
            ),
            UploadError::MapTooLarge => Self::invalid_field(
                "map_image_too_large",
                "Map images may be at most 32768 pixels on a side and 110 megapixels in all.",
                "file",
            ),
            UploadError::NeedsTooMuchMemory => Self::invalid_field(
                "image_needs_too_much_memory",
                "Processing this image would take more memory than the server allows. Save it as a PNG or a baseline JPEG, turned upright, or make it smaller.",
                "file",
            ),
            UploadError::Io(err) => Self::internal(err),
        }
    }
}

/// One re-encoded file.
#[derive(Debug)]
pub(crate) struct Encoded {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Both files of an upload, in one format.
#[derive(Debug)]
pub struct Derived {
    pub format: ImageFormat,
    pub(crate) display: Encoded,
    pub(crate) thumb: Encoded,
}

fn codec_of(path: &Path) -> Result<Codec, UploadError> {
    let reader = ImageReader::new(BufReader::new(std::fs::File::open(path)?)).with_guessed_format()?;
    match reader.format() {
        Some(codec @ (Codec::Png | Codec::Jpeg | Codec::WebP | Codec::Gif)) => Ok(codec),
        _ => Err(UploadError::Unsupported),
    }
}

/// A RIFF chunk header at `offset`: its four-character code and the size of its data.
fn chunk_header(file: &mut (impl Read + Seek), offset: u64) -> std::io::Result<([u8; 4], u64)> {
    let mut header = [0; 8];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut header)?;
    let [a, b, c, d, size @ ..] = header;
    Ok(([a, b, c, d], u64::from(u32::from_le_bytes(size))))
}

/// Refuses a WebP whose RIFF size or any chunk (top-level, or inside an animation frame) reaches
/// past the end of the file. The WebP decoder trusts chunk sizes and allocates a whole metadata
/// chunk before reading it, so a 60-byte file claiming a 4 GiB EXIF chunk would otherwise take
/// down the server when its orientation is read.
fn check_webp_chunks(path: &Path) -> Result<(), UploadError> {
    let mut file = BufReader::new(std::fs::File::open(path)?);
    let len = file.get_ref().metadata()?.len();
    let (_, riff_size) = chunk_header(&mut file, 0)?;
    if 8 + riff_size > len {
        return Err(UploadError::Unsupported);
    }
    // Past "RIFF", its size and "WEBP", to the end of the file: the decoder may read a little
    // beyond the RIFF size.
    let mut offset = 12;
    while offset + 8 <= len {
        let (kind, size) = chunk_header(&mut file, offset)?;
        let end = offset + 8 + size;
        if end > len {
            return Err(UploadError::Unsupported);
        }
        if &kind == b"ANMF" {
            // A frame's own chunks follow its 16-byte header.
            let mut inner = offset + 8 + 16;
            while inner + 8 <= end {
                let (_, inner_size) = chunk_header(&mut file, inner)?;
                if inner + 8 + inner_size > len {
                    return Err(UploadError::Unsupported);
                }
                inner += 8 + inner_size + (inner_size & 1);
            }
        }
        offset = end + (size & 1);
    }
    Ok(())
}

/// The most a header may make the decoder allocate (metadata such as a compressed colour
/// profile), so a small file can't take much memory before anything is decoded.
const HEADER_ALLOC: u64 = 64 * 1024 * 1024;

/// What an upload's header says, read before any pixel is decoded.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    pub codec: Codec,
    /// As stored: turned upright (`orientation`), the sides may swap.
    pub width: u32,
    pub height: u32,
    pub orientation: Orientation,
    pub cost: DecodeCost,
}

/// The memory [`decode`] holds besides what the decoder allocates on its own, charged against the
/// decode budget before anything is decoded (ADR-037).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DecodeCost {
    /// While decoding: the decoded image, the whole file for JPEG and WebP (their decoders read it
    /// first), and a progressive JPEG's coefficients.
    pub decoding: u64,
    /// The most held at once: while decoding; while converting to 8 bits (the decoded image and
    /// its 8-bit copy); or while turning by 90° (the image and its turned copy).
    pub held: u64,
}

/// Whether turning the image upright swaps its sides, which copies it.
fn turns_sideways(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// What decoding an image of this header takes: `read_first` is what the decoder reads into memory
/// before decoding (the file, for JPEG and WebP) and `coefficients` what a progressive JPEG keeps
/// until its last scan.
fn decode_cost(
    (width, height): (u32, u32),
    color: ColorType,
    orientation: Orientation,
    read_first: u64,
    coefficients: u64,
) -> DecodeCost {
    let pixels = u64::from(width) * u64::from(height);
    let decoded = pixels.saturating_mul(u64::from(color.bytes_per_pixel()));
    let output = pixels * if color.has_alpha() { 4 } else { 3 };
    let decoding = decoded.saturating_add(read_first).saturating_add(coefficients);
    let converting = if matches!(color, ColorType::Rgb8 | ColorType::Rgba8) {
        0
    } else {
        decoded.saturating_add(output)
    };
    let turning = if turns_sideways(orientation) {
        2 * output
    } else {
        0
    };
    DecodeCost {
        decoding,
        held: decoding.max(converting).max(turning),
    }
}

/// The memory a progressive JPEG's coefficients take while it decodes: a 16-bit value for every
/// sample of every component, padded to whole MCUs, kept until the last scan. Baseline JPEGs decode
/// a row of MCUs at a time: 0. Reads the markers up to the frame header only.
fn jpeg_coefficients(path: &Path) -> Result<u64, UploadError> {
    let broken = |_| UploadError::Unsupported;
    let mut file = BufReader::new(std::fs::File::open(path)?);
    let mut byte = [0u8; 1];
    let mut start = [0u8; 2];
    file.read_exact(&mut start).map_err(broken)?;
    if start != [0xFF, 0xD8] {
        return Err(UploadError::Unsupported);
    }
    loop {
        // The next marker: anything up to an 0xFF (decoders skip stray bytes), fill bytes, a code.
        file.read_exact(&mut byte).map_err(broken)?;
        if byte[0] != 0xFF {
            continue;
        }
        let mut code = 0xFF;
        while code == 0xFF {
            file.read_exact(&mut byte).map_err(broken)?;
            code = byte[0];
        }
        match code {
            // Stuffed zero, restart markers and TEM stand alone.
            0x00 | 0x01 | 0xD0..=0xD7 => continue,
            // The end, or a scan, before any frame header: nothing to charge.
            0xD9 | 0xDA => return Ok(0),
            _ => {}
        }
        let mut length = [0u8; 2];
        file.read_exact(&mut length).map_err(broken)?;
        let length = u16::from_be_bytes(length);
        if length < 2 {
            return Err(UploadError::Unsupported);
        }
        // Frame headers (SOF0–SOF15 but DHT, JPG and DAC); progressive ones are SOF2, 6, 10, 14.
        let frame = matches!(code, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if !frame {
            file.seek_relative(i64::from(length) - 2).map_err(broken)?;
            continue;
        }
        if !matches!(code, 0xC2 | 0xC6 | 0xCA | 0xCE) {
            return Ok(0);
        }
        let mut frame = vec![0u8; usize::from(length) - 2];
        file.read_exact(&mut frame).map_err(broken)?;
        return progressive_coefficients(&frame).ok_or(UploadError::Unsupported);
    }
}

/// [`jpeg_coefficients`] from a progressive frame header: precision, height, width, then each
/// component's id, sampling factors and table.
fn progressive_coefficients(frame: &[u8]) -> Option<u64> {
    let [
        _,
        height_high,
        height_low,
        width_high,
        width_low,
        count,
        components @ ..,
    ] = frame
    else {
        return None;
    };
    let height = u64::from(u16::from_be_bytes([*height_high, *height_low]));
    let width = u64::from(u16::from_be_bytes([*width_high, *width_low]));
    let sampling: Vec<(u64, u64)> = components
        .as_chunks::<3>()
        .0
        .iter()
        .take(usize::from(*count))
        .map(|[_, factors, _]| (u64::from(factors >> 4), u64::from(factors & 0x0F)))
        .collect();
    if sampling.is_empty() || sampling.len() != usize::from(*count) {
        return None;
    }
    let horizontal = sampling.iter().map(|(h, _)| *h).max()?.max(1);
    let vertical = sampling.iter().map(|(_, v)| *v).max()?.max(1);
    let mcus = width.div_ceil(8 * horizontal) * height.div_ceil(8 * vertical);
    let samples: u64 = sampling.iter().map(|(h, v)| mcus * 64 * h * v).sum();
    Some(samples * 2)
}

/// Sniffs an upload and reads its header, before any pixel is decoded. Refuses anything but the
/// four formats, images beyond `limits`, and those whose decode would take more than its budget.
pub(crate) fn header(path: &Path, limits: &ImageLimits) -> Result<Header, UploadError> {
    let codec = codec_of(path)?;
    if codec == Codec::WebP {
        check_webp_chunks(path)?;
    }
    let mut reader = ImageReader::with_format(BufReader::new(std::fs::File::open(path)?), codec);
    let mut header_limits = Limits::default();
    header_limits.max_alloc = Some(HEADER_ALLOC);
    reader.limits(header_limits);
    let mut decoder = reader.into_decoder().map_err(|err| match err {
        ImageError::Limits(_) => UploadError::NeedsTooMuchMemory,
        _ => UploadError::Unsupported,
    })?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(UploadError::Unsupported);
    }
    if width > limits.max_side
        || height > limits.max_side
        || u64::from(width) * u64::from(height) > limits.max_pixels
    {
        return Err((limits.too_large)());
    }
    let color = decoder.color_type();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    drop(decoder);
    let read_first = match codec {
        Codec::Jpeg | Codec::WebP => std::fs::metadata(path)?.len(),
        _ => 0,
    };
    let coefficients = if codec == Codec::Jpeg {
        jpeg_coefficients(path)?
    } else {
        0
    };
    let cost = decode_cost((width, height), color, orientation, read_first, coefficients);
    if cost.held > limits.max_decode_bytes {
        return Err(UploadError::NeedsTooMuchMemory);
    }
    Ok(Header {
        codec,
        width,
        height,
        orientation,
        cost,
    })
}

/// Decodes a checked upload under `limits`: the first frame of an animation, 8 bits per channel
/// (RGBA only if it has an alpha channel), turned upright. Blocking and memory-heavy: run it on a
/// blocking thread while holding the image semaphore.
pub(crate) fn decode(path: &Path, limits: &ImageLimits) -> Result<DynamicImage, UploadError> {
    let header = header(path, limits)?;
    let mut reader = ImageReader::with_format(BufReader::new(std::fs::File::open(path)?), header.codec);
    let mut decode_limits = Limits::default();
    decode_limits.max_image_width = Some(limits.max_side);
    decode_limits.max_image_height = Some(limits.max_side);
    // `from_decoder` allocates the decoded image without charging the limits (unlike
    // `ImageReader::decode`), and the file and coefficients aren't charged either: the decoder
    // gets the rest of the budget, so what it allocates besides (a colour profile, a GIF frame
    // larger than its screen) must fit in that. Set before the decoder is made, since the PNG
    // decoder keeps the limits it starts with.
    decode_limits.max_alloc = Some(limits.max_decode_bytes.saturating_sub(header.cost.decoding));
    reader.limits(decode_limits);
    let too_much = |err: ImageError| match err {
        ImageError::Limits(_) => UploadError::NeedsTooMuchMemory,
        _ => UploadError::Unsupported,
    };
    let decoder = reader.into_decoder().map_err(too_much)?;
    // The first frame of an animation; every other format has just one.
    let image = DynamicImage::from_decoder(decoder).map_err(too_much)?;

    // 8 bits per channel from here on (before turning, which copies the image); RGBA only if the
    // image has an alpha channel.
    let has_alpha = image.color().has_alpha();
    let mut image = if has_alpha {
        DynamicImage::ImageRgba8(image.into_rgba8())
    } else {
        DynamicImage::ImageRgb8(image.into_rgb8())
    };
    image.apply_orientation(header.orientation);
    Ok(image)
}

/// JPEG, or PNG when a pixel is actually transparent: PNG keeps real transparency, and anything
/// opaque becomes a (much smaller) JPEG.
pub(crate) fn format_for(image: &DynamicImage) -> ImageFormat {
    let transparent =
        matches!(image, DynamicImage::ImageRgba8(pixels) if pixels.pixels().any(|pixel| pixel[3] < 255));
    if transparent {
        ImageFormat::Png
    } else {
        ImageFormat::Jpeg
    }
}

/// Reads, checks and re-encodes an uploaded file. Blocking and memory-heavy: run it on a blocking
/// thread while holding the image semaphore.
pub fn derive(path: &Path) -> Result<Derived, UploadError> {
    let image = decode(path, &ASSET_LIMITS)?;
    let display = fit(&image, DISPLAY_SIDE)?;
    let thumb = fit(&display, THUMB_SIDE)?;
    let format = format_for(&display);
    Ok(Derived {
        format,
        display: encode(&display, format)?,
        thumb: encode(&thumb, format)?,
    })
}

/// The image scaled down to fit `side` × `side` (never up).
pub(crate) fn fit(image: &DynamicImage, side: u32) -> Result<DynamicImage, UploadError> {
    let (width, height) = (image.width(), image.height());
    if width <= side && height <= side {
        return Ok(image.clone());
    }
    let scale = f64::from(side) / f64::from(width.max(height));
    let scaled = |value: u32| -> u32 {
        // Within u32 by construction: value × scale ≤ side.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let result = (f64::from(value) * scale).round() as u32;
        result.clamp(1, side)
    };
    resize(image, scaled(width), scaled(height))
}

/// The image scaled to exactly `new_width` × `new_height` (Lanczos3).
pub(crate) fn resize(
    image: &DynamicImage,
    new_width: u32,
    new_height: u32,
) -> Result<DynamicImage, UploadError> {
    let pixel_type = match image {
        DynamicImage::ImageRgba8(_) => PixelType::U8x4,
        _ => PixelType::U8x3,
    };
    let mut target = ResizeImage::new(new_width, new_height, pixel_type);
    Resizer::new()
        .resize(
            image,
            &mut target,
            &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(fast_image_resize::FilterType::Lanczos3)),
        )
        .map_err(|_| UploadError::Unsupported)?;
    let buffer = target.into_vec();
    let resized = match pixel_type {
        PixelType::U8x4 => {
            image::RgbaImage::from_raw(new_width, new_height, buffer).map(DynamicImage::ImageRgba8)
        }
        _ => image::RgbImage::from_raw(new_width, new_height, buffer).map(DynamicImage::ImageRgb8),
    };
    resized.ok_or(UploadError::Unsupported)
}

pub(crate) fn encode(image: &DynamicImage, format: ImageFormat) -> Result<Encoded, UploadError> {
    let mut bytes = Cursor::new(Vec::new());
    let (width, height) = (image.width(), image.height());
    let result = match format {
        ImageFormat::Png => {
            let pixels = image.to_rgba8();
            PngEncoder::new_with_quality(&mut bytes, CompressionType::Default, FilterType::Adaptive)
                .write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)
        }
        ImageFormat::Jpeg => {
            let pixels = image.to_rgb8();
            JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY).write_image(
                &pixels,
                width,
                height,
                image::ExtendedColorType::Rgb8,
            )
        }
    };
    result.map_err(|err| UploadError::Io(std::io::Error::other(err)))?;
    Ok(Encoded {
        bytes: bytes.into_inner(),
        width,
        height,
    })
}

/// Where asset files live: `<data dir>/assets/<id>/<variant>.<ext>`.
#[derive(Debug, Clone)]
pub struct AssetStore {
    root: PathBuf,
}

impl AssetStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("assets"),
        }
    }

    /// Where uploads are spooled while they arrive (same disk as the files, so a rename is cheap).
    pub fn spool_dir(&self) -> PathBuf {
        self.root.join("incoming")
    }

    fn dir(&self, id: Uuid) -> PathBuf {
        self.root.join(id.as_hyphenated().to_string())
    }

    fn file(&self, id: Uuid, variant: Variant, format: ImageFormat) -> PathBuf {
        self.dir(id)
            .join(format!("{}.{}", variant.name(), format.extension()))
    }

    /// Writes both files of a new asset. Each is written to a temporary file and renamed into
    /// place, so a crash never leaves half a file under its real name; a failed write removes
    /// whatever it wrote, so no directory is left behind without a row.
    pub async fn write(&self, id: Uuid, derived: &Derived) -> std::io::Result<()> {
        let written = self.write_files(id, derived).await;
        if written.is_err() {
            self.remove(id).await;
        }
        written
    }

    async fn write_files(&self, id: Uuid, derived: &Derived) -> std::io::Result<()> {
        let dir = self.dir(id);
        tokio::fs::create_dir_all(&dir).await?;
        for (variant, encoded) in [
            (Variant::Display, &derived.display),
            (Variant::Thumb, &derived.thumb),
        ] {
            let target = self.file(id, variant, derived.format);
            let partial = target.with_extension("partial");
            tokio::fs::write(&partial, &encoded.bytes).await?;
            tokio::fs::rename(&partial, &target).await?;
        }
        Ok(())
    }

    /// Deletes every spooled upload. Only safe while no upload is running (at startup).
    pub async fn clear_spool(&self) {
        if let Err(err) = tokio::fs::remove_dir_all(self.spool_dir()).await
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %err, "could not clear unfinished uploads");
        }
    }

    /// Removes an asset's files (when its upload failed after they were written).
    pub async fn remove(&self, id: Uuid) {
        if let Err(err) = tokio::fs::remove_dir_all(self.dir(id)).await
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(asset = %id, error = %err, "could not remove an unused asset's files");
        }
    }

    /// One file of an asset the viewer was granted (only after the access check: INV-4).
    pub async fn read(&self, grant: &AccessGrant, variant: Variant) -> std::io::Result<Vec<u8>> {
        tokio::fs::read(self.file(grant.asset(), variant, grant.format())).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Write;

    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    use super::*;

    fn spooled(bytes: &[u8]) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(bytes).unwrap();
        file
    }

    fn png(image: &DynamicImage) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, Codec::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn opaque_images_become_jpegs_in_two_sizes() {
        let photo = DynamicImage::ImageRgb8(RgbImage::from_pixel(3000, 1500, Rgb([200, 40, 40])));
        let derived = derive(spooled(&png(&photo)).path()).unwrap();
        assert_eq!(derived.format, ImageFormat::Jpeg);
        assert_eq!((derived.display.width, derived.display.height), (2048, 1024));
        assert_eq!((derived.thumb.width, derived.thumb.height), (320, 160));
        assert_eq!(&derived.display.bytes[..3], &[0xFF, 0xD8, 0xFF]);
    }

    #[test]
    fn transparency_keeps_png_and_small_images_keep_their_size() {
        let mut icon = RgbaImage::from_pixel(64, 48, Rgba([0, 0, 0, 255]));
        icon.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
        let derived = derive(spooled(&png(&DynamicImage::ImageRgba8(icon))).path()).unwrap();
        assert_eq!(derived.format, ImageFormat::Png);
        assert_eq!((derived.display.width, derived.display.height), (64, 48));
        assert_eq!(&derived.thumb.bytes[..4], b"\x89PNG");
        // An alpha channel that is opaque everywhere is no reason for PNG.
        let opaque = DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, Rgba([9, 9, 9, 255])));
        assert_eq!(
            derive(spooled(&png(&opaque)).path()).unwrap().format,
            ImageFormat::Jpeg
        );
    }

    #[test]
    fn anything_but_the_four_formats_is_refused() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
        assert!(matches!(
            derive(spooled(svg).path()),
            Err(UploadError::Unsupported)
        ));
        assert!(matches!(
            derive(spooled(b"GIF89a").path()),
            Err(UploadError::Unsupported)
        ));
        // A PNG signature over garbage: sniffed as PNG, refused as damaged.
        let mut broken = b"\x89PNG\r\n\x1a\n".to_vec();
        broken.extend_from_slice(&[0; 64]);
        assert!(matches!(
            derive(spooled(&broken).path()),
            Err(UploadError::Unsupported)
        ));
    }

    #[test]
    fn oversized_images_are_refused_before_decoding() {
        // A valid header claiming 20000 × 20000 pixels, with no pixel data behind it.
        let mut header = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend_from_slice(&20_000u32.to_be_bytes());
        ihdr.extend_from_slice(&20_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        header.extend_from_slice(&13u32.to_be_bytes());
        header.extend_from_slice(&ihdr);
        header.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        // The decoder reads up to the first image data chunk before it reports a size.
        for (kind, data) in [(&b"IDAT"[..], &[0x78u8, 0x9c][..]), (b"IEND", &[])] {
            let mut chunk = kind.to_vec();
            chunk.extend_from_slice(data);
            header.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
            header.extend_from_slice(&chunk);
            header.extend_from_slice(&crc32(&chunk).to_be_bytes());
        }
        assert!(matches!(
            derive(spooled(&header).path()),
            Err(UploadError::TooLarge)
        ));
    }

    /// The PNG chunk checksum (CRC-32, ISO-HDLC).
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn text_chunks_never_survive_re_encoding() {
        // A PNG with a tEXt chunk inserted after IHDR.
        let plain = png(&DynamicImage::ImageRgb8(RgbImage::from_pixel(
            4,
            4,
            Rgb([1, 2, 3]),
        )));
        let mut chunk = b"tEXt".to_vec();
        chunk.extend_from_slice(b"Comment\0zqsecretcomment");
        let mut tagged = plain[..33].to_vec();
        tagged.extend_from_slice(&u32::try_from(chunk.len() - 4).unwrap().to_be_bytes());
        tagged.extend_from_slice(&chunk);
        tagged.extend_from_slice(&crc32(&chunk).to_be_bytes());
        tagged.extend_from_slice(&plain[33..]);
        let derived = derive(spooled(&tagged).path()).unwrap();
        assert!(String::from_utf8_lossy(&tagged).contains("zqsecretcomment"));
        for file in [&derived.display.bytes, &derived.thumb.bytes] {
            assert!(!String::from_utf8_lossy(file).contains("zqsecretcomment"));
        }
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|window| window == needle)
    }

    /// Where the GPS latitude sits in [`exif_with_gps`].
    const LATITUDE: std::ops::Range<usize> = 80..104;
    const GPS_DATUM: &[u8] = b"zqgpsdatumzq";

    /// An EXIF payload (a little-endian TIFF block): orientation 6, "turn 90° clockwise", and a GPS
    /// directory with a latitude and a map datum.
    fn exif_with_gps() -> Vec<u8> {
        fn entry(out: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: u32) {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        let mut tiff = b"II*\0".to_vec();
        tiff.extend_from_slice(&8u32.to_le_bytes());
        // The main directory, at 8: the orientation, and where the GPS directory is.
        tiff.extend_from_slice(&2u16.to_le_bytes());
        entry(&mut tiff, 0x0112, 3, 1, 6);
        entry(&mut tiff, 0x8825, 4, 1, 38);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        // The GPS directory, at 38: latitude reference, latitude (at 80) and datum (at 104).
        tiff.extend_from_slice(&3u16.to_le_bytes());
        entry(&mut tiff, 0x0001, 2, 2, u32::from_le_bytes(*b"N\0\0\0"));
        entry(&mut tiff, 0x0002, 5, 3, 80);
        entry(&mut tiff, 0x0012, 2, 13, 104);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        for (numerator, denominator) in [(47u32, 1u32), (36, 1), (2_917_331, 100_000)] {
            tiff.extend_from_slice(&numerator.to_le_bytes());
            tiff.extend_from_slice(&denominator.to_le_bytes());
        }
        tiff.extend_from_slice(GPS_DATUM);
        tiff.push(0);
        tiff
    }

    /// Asserts that neither file carries EXIF or any of the GPS data in `exif_with_gps`.
    fn assert_no_exif(derived: &Derived) {
        let gps = exif_with_gps();
        for file in [&derived.display.bytes, &derived.thumb.bytes] {
            assert!(!contains(file, b"Exif\0\0"));
            assert!(!contains(file, &gps[LATITUDE]));
            assert!(!contains(file, GPS_DATUM));
        }
    }

    #[test]
    fn photos_are_turned_upright_and_lose_their_exif_and_gps() {
        // 40 × 20, red on the left and blue on the right, tagged "turn 90° clockwise".
        let photo = RgbImage::from_fn(40, 20, |x, _| {
            if x < 20 {
                Rgb([220, 20, 20])
            } else {
                Rgb([20, 20, 220])
            }
        });
        let mut plain = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(photo)
            .write_to(&mut plain, Codec::Jpeg)
            .unwrap();
        let plain = plain.into_inner();
        // An APP1 segment right after the start-of-image marker, as cameras write it.
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&exif_with_gps());
        let mut tagged = plain[..2].to_vec();
        tagged.extend_from_slice(&[0xFF, 0xE1]);
        tagged.extend_from_slice(&u16::try_from(app1.len() + 2).unwrap().to_be_bytes());
        tagged.extend_from_slice(&app1);
        tagged.extend_from_slice(&plain[2..]);

        let derived = derive(spooled(&tagged).path()).unwrap();
        assert_eq!(derived.format, ImageFormat::Jpeg);
        assert_eq!((derived.display.width, derived.display.height), (20, 40));
        // Turned clockwise, the left half is on top.
        let upright = image::load_from_memory(&derived.display.bytes).unwrap().to_rgb8();
        assert!(
            upright.get_pixel(10, 5)[0] > 150,
            "{:?}",
            upright.get_pixel(10, 5)
        );
        assert!(
            upright.get_pixel(10, 35)[2] > 150,
            "{:?}",
            upright.get_pixel(10, 35)
        );
        assert!(contains(&tagged, GPS_DATUM));
        assert_no_exif(&derived);
    }

    #[test]
    fn sixteen_bit_images_become_eight_bit() {
        // A 16-bit PNG with transparency, tagged "turn 90° clockwise" in an eXIf chunk.
        let mut deep = image::ImageBuffer::from_pixel(30, 20, Rgba([65_535u16, 0, 0, 65_535]));
        deep.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
        let plain = png(&DynamicImage::ImageRgba16(deep));
        let mut chunk = b"eXIf".to_vec();
        chunk.extend_from_slice(&exif_with_gps());
        let mut tagged = plain[..33].to_vec();
        tagged.extend_from_slice(&u32::try_from(chunk.len() - 4).unwrap().to_be_bytes());
        tagged.extend_from_slice(&chunk);
        tagged.extend_from_slice(&crc32(&chunk).to_be_bytes());
        tagged.extend_from_slice(&plain[33..]);

        let derived = derive(spooled(&tagged).path()).unwrap();
        assert_eq!(derived.format, ImageFormat::Png);
        assert_eq!((derived.display.width, derived.display.height), (20, 30));
        let decoded = image::load_from_memory(&derived.display.bytes).unwrap();
        assert_eq!(decoded.color(), image::ColorType::Rgba8);
        assert_no_exif(&derived);
    }

    #[test]
    fn animations_keep_their_first_frame() {
        let frame = |color: [u8; 4]| image::Frame::new(RgbaImage::from_pixel(16, 8, Rgba(color)));
        let mut gif = Vec::new();
        image::codecs::gif::GifEncoder::new(&mut gif)
            .encode_frames([frame([210, 30, 30, 255]), frame([30, 30, 210, 255])])
            .unwrap();
        let derived = derive(spooled(&gif).path()).unwrap();
        assert_eq!((derived.display.width, derived.display.height), (16, 8));
        let first = image::load_from_memory(&derived.display.bytes).unwrap().to_rgb8();
        let pixel = first.get_pixel(8, 4);
        assert!(pixel[0] > 150 && pixel[2] < 100, "{pixel:?}");
    }

    /// A lossless WebP, as the `image` crate writes it: `RIFF`, its size, `WEBP`, one `VP8L` chunk.
    fn webp(image: &DynamicImage) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, Codec::WebP).unwrap();
        bytes.into_inner()
    }

    /// An extended WebP (`VP8X`) of `width` × `height` with `chunks` after its header, and a RIFF
    /// size that matches.
    fn extended_webp(flags: u8, width: u32, height: u32, chunks: &[u8]) -> Vec<u8> {
        let mut body = b"WEBPVP8X".to_vec();
        body.extend_from_slice(&10u32.to_le_bytes());
        body.extend_from_slice(&[flags, 0, 0, 0]);
        body.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
        body.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
        body.extend_from_slice(chunks);
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
        file.extend_from_slice(&body);
        file
    }

    const WEBP_EXIF: u8 = 0x08;
    const WEBP_ANIMATION: u8 = 0x02;

    #[test]
    fn webp_images_are_turned_upright_and_lose_their_exif() {
        let picture = DynamicImage::ImageRgb8(RgbImage::from_pixel(30, 10, Rgb([10, 120, 60])));
        let simple = webp(&picture);
        let derived = derive(spooled(&simple).path()).unwrap();
        assert_eq!((derived.display.width, derived.display.height), (30, 10));

        // The same pixels with an EXIF chunk: orientation applied, metadata gone.
        let mut chunks = simple[12..].to_vec();
        let exif = exif_with_gps();
        chunks.extend_from_slice(b"EXIF");
        chunks.extend_from_slice(&u32::try_from(exif.len()).unwrap().to_le_bytes());
        chunks.extend_from_slice(&exif);
        let tagged = extended_webp(WEBP_EXIF, 30, 10, &chunks);
        let derived = derive(spooled(&tagged).path()).unwrap();
        assert_eq!((derived.display.width, derived.display.height), (10, 30));
        assert_no_exif(&derived);
    }

    #[test]
    fn webp_chunks_reaching_past_the_file_are_refused() {
        let simple = webp(&DynamicImage::ImageRgb8(RgbImage::from_pixel(
            1,
            1,
            Rgb([1, 2, 3]),
        )));
        // An EXIF chunk claiming 4 GiB: reading the orientation would allocate all of it.
        let mut chunks = simple[12..].to_vec();
        chunks.extend_from_slice(b"EXIF");
        chunks.extend_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        let huge_exif = extended_webp(WEBP_EXIF, 1, 1, &chunks);
        assert!(matches!(
            derive(spooled(&huge_exif).path()),
            Err(UploadError::Unsupported)
        ));
        // The same inside an animation frame, whose chunks the decoder looks up the same way.
        let mut chunks = b"ANIM".to_vec();
        chunks.extend_from_slice(&6u32.to_le_bytes());
        chunks.extend_from_slice(&[0; 6]);
        chunks.extend_from_slice(b"ANMF");
        chunks.extend_from_slice(&24u32.to_le_bytes());
        chunks.extend_from_slice(&[0; 16]);
        chunks.extend_from_slice(b"EXIF");
        chunks.extend_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        let in_frame = extended_webp(WEBP_ANIMATION, 1, 1, &chunks);
        assert!(matches!(
            check_webp_chunks(spooled(&in_frame).path()),
            Err(UploadError::Unsupported)
        ));
        // A RIFF size past the end of the file.
        let mut long_riff = simple.clone();
        long_riff[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            derive(spooled(&long_riff).path()),
            Err(UploadError::Unsupported)
        ));
    }

    #[test]
    fn a_gif_frame_must_fit_the_decode_budget_beside_its_screen() {
        // A 5000 × 5000 screen (100 MB decoded) whose first frame is 65535 × 1700 (446 MB): each
        // fits in the 512 MiB budget, both together don't.
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&5000u16.to_le_bytes());
        gif.extend_from_slice(&5000u16.to_le_bytes());
        // A global palette of two colours.
        gif.extend_from_slice(&[0x80, 0, 0]);
        gif.extend_from_slice(&[0; 6]);
        gif.push(0x2C);
        gif.extend_from_slice(&[0, 0, 0, 0]);
        gif.extend_from_slice(&65_535u16.to_le_bytes());
        gif.extend_from_slice(&1700u16.to_le_bytes());
        gif.push(0);
        // Image data (code size 2: a clear code and an end code), then the trailer.
        gif.extend_from_slice(&[2, 1, 0x2C, 0, 0x3B]);
        assert!(matches!(
            derive(spooled(&gif).path()),
            Err(UploadError::NeedsTooMuchMemory)
        ));
    }

    #[test]
    fn decodes_are_charged_for_every_copy() {
        const MB: u64 = 1_000_000;
        let cost = |size, color, orientation, read_first, coefficients| {
            decode_cost(size, color, orientation, read_first, coefficients)
        };
        let upright = Orientation::NoTransforms;
        // 8-bit RGB(A): the decoded image is the output, nothing is copied.
        assert_eq!(
            cost((10_000, 10_000), ColorType::Rgba8, upright, 0, 0),
            DecodeCost {
                decoding: 400 * MB,
                held: 400 * MB
            }
        );
        // Turning by 90° copies the image; turning by 180° doesn't.
        let turned = cost((10_000, 10_000), ColorType::Rgba8, Orientation::Rotate90, 0, 0);
        assert_eq!(turned.held, 800 * MB);
        assert_eq!(
            cost((10_000, 10_000), ColorType::Rgba8, Orientation::Rotate180, 0, 0).held,
            400 * MB
        );
        // 16 bits are converted to 8 while the 16-bit image is held; grey becomes RGB.
        assert_eq!(
            cost((10_000, 10_000), ColorType::Rgb16, upright, 0, 0).held,
            900 * MB
        );
        assert_eq!(
            cost((10_000, 10_000), ColorType::L8, upright, 0, 0).held,
            400 * MB
        );
        // A JPEG is read whole first, and a progressive one keeps its coefficients.
        let progressive = cost((10_000, 10_000), ColorType::Rgb8, upright, 50 * MB, 300 * MB);
        assert_eq!(progressive.decoding, 650 * MB);
        assert_eq!(progressive.held, 650 * MB);
    }

    /// SOI, an APP0 segment to skip, a frame header (`code`) of 1000 × 800 with three components,
    /// then EOI.
    fn jpeg_frame(code: u8, sampling: [u8; 3]) -> Vec<u8> {
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0];
        jpeg.extend_from_slice(&[0xFF, code, 0, 17, 8]);
        jpeg.extend_from_slice(&800u16.to_be_bytes());
        jpeg.extend_from_slice(&1000u16.to_be_bytes());
        jpeg.push(3);
        for (id, factors) in (1u8..).zip(sampling) {
            jpeg.extend_from_slice(&[id, factors, 0]);
        }
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn progressive_jpegs_are_charged_for_their_coefficients() {
        // 4:2:0: luma in 2 × 2 blocks per MCU of 16 × 16 pixels, 63 × 50 MCUs.
        let subsampled = jpeg_frame(0xC2, [0x22, 0x11, 0x11]);
        assert_eq!(
            jpeg_coefficients(spooled(&subsampled).path()).unwrap(),
            63 * 50 * 64 * (4 + 1 + 1) * 2
        );
        // 4:4:4: every component at full resolution, 125 × 100 MCUs of 8 × 8.
        let full = jpeg_frame(0xC2, [0x11, 0x11, 0x11]);
        assert_eq!(
            jpeg_coefficients(spooled(&full).path()).unwrap(),
            125 * 100 * 64 * 3 * 2
        );
        // Baseline JPEGs decode a row at a time, the encoder's included.
        assert_eq!(
            jpeg_coefficients(spooled(&jpeg_frame(0xC0, [0x22, 0x11, 0x11])).path()).unwrap(),
            0
        );
        let mut baseline = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::new(32, 16))
            .write_to(&mut baseline, Codec::Jpeg)
            .unwrap();
        assert_eq!(jpeg_coefficients(spooled(baseline.get_ref()).path()).unwrap(), 0);
    }

    /// A PNG header (RGBA, 8 bits) of `width` × `height` with an eXIf chunk saying "turn 90°
    /// clockwise", and no pixel data.
    fn turned_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = width.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        for (kind, data) in [
            (&b"IHDR"[..], ihdr),
            (b"eXIf", exif_with_gps()),
            (b"IDAT", vec![0x78, 0x9c]),
            (b"IEND", vec![]),
        ] {
            let mut chunk = kind.to_vec();
            chunk.extend_from_slice(&data);
            png.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
            png.extend_from_slice(&chunk);
            png.extend_from_slice(&crc32(&chunk).to_be_bytes());
        }
        png
    }

    #[test]
    fn images_beyond_the_decode_budget_are_refused_before_decoding() {
        // About 110 MP of RGBA fits the map limits and, upright, the budget (439 MB). Turned
        // upright, it needs a second copy: 878 MB.
        let limits = &crate::maps::MAP_LIMITS;
        let header = header(spooled(&turned_png_header(10_500, 10_450)).path(), limits);
        assert!(
            matches!(header, Err(UploadError::NeedsTooMuchMemory)),
            "{header:?}"
        );
        let turned_small = header_of(&turned_png_header(5_000, 5_000), limits);
        assert_eq!(turned_small.orientation, Orientation::Rotate90);
        assert_eq!((turned_small.width, turned_small.height), (5_000, 5_000));
    }

    fn header_of(bytes: &[u8], limits: &ImageLimits) -> Header {
        header(spooled(bytes).path(), limits).unwrap()
    }

    #[tokio::test]
    async fn a_failed_write_leaves_no_directory_behind() {
        let data = tempfile::tempdir().unwrap();
        let store = AssetStore::new(data.path());
        let small = DynamicImage::ImageRgb8(RgbImage::from_pixel(4, 4, Rgb([1, 2, 3])));
        let derived = derive(spooled(&png(&small)).path()).unwrap();
        let id = Uuid::now_v7();
        // The thumbnail can't be written: a directory stands where its temporary file goes.
        std::fs::create_dir_all(store.dir(id).join("thumb.partial")).unwrap();
        assert!(store.write(id, &derived).await.is_err());
        assert!(!store.dir(id).exists());
    }
}
