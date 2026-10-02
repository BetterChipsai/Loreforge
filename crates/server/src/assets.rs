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

use std::io::{BufReader, Cursor};
use std::path::{Path, PathBuf};

use fast_image_resize::images::Image as ResizeImage;
use fast_image_resize::{PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageFormat as Codec, ImageReader, Limits};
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
const THUMB_SIDE: u32 = 320;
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
    #[error("could not read the upload: {0}")]
    Io(#[from] std::io::Error),
}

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
            UploadError::Io(err) => Self::internal(err),
        }
    }
}

/// One re-encoded file.
#[derive(Debug)]
pub struct Encoded {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Both files of an upload, in one format.
#[derive(Debug)]
pub struct Derived {
    pub format: ImageFormat,
    pub display: Encoded,
    pub thumb: Encoded,
}

fn codec_of(path: &Path) -> Result<Codec, UploadError> {
    let reader = ImageReader::new(BufReader::new(std::fs::File::open(path)?)).with_guessed_format()?;
    match reader.format() {
        Some(codec @ (Codec::Png | Codec::Jpeg | Codec::WebP | Codec::Gif)) => Ok(codec),
        _ => Err(UploadError::Unsupported),
    }
}

/// Reads, checks and re-encodes an uploaded file. Blocking and memory-heavy: run it on a blocking
/// thread while holding the image semaphore.
pub fn derive(path: &Path) -> Result<Derived, UploadError> {
    let codec = codec_of(path)?;
    // The header alone says how large the image is, before any pixel is decoded.
    let (width, height) = ImageReader::with_format(BufReader::new(std::fs::File::open(path)?), codec)
        .into_dimensions()
        .map_err(|_| UploadError::Unsupported)?;
    if width == 0 || height == 0 {
        return Err(UploadError::Unsupported);
    }
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(UploadError::TooLarge);
    }
    let mut reader = ImageReader::with_format(BufReader::new(std::fs::File::open(path)?), codec);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| UploadError::Unsupported)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    // The first frame of an animation; every other format has just one.
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| UploadError::Unsupported)?;
    image.apply_orientation(orientation);

    // 8 bits per channel from here on; RGBA only if the image has an alpha channel.
    let has_alpha = image.color().has_alpha();
    let image = if has_alpha {
        DynamicImage::ImageRgba8(image.into_rgba8())
    } else {
        DynamicImage::ImageRgb8(image.into_rgb8())
    };
    let display = fit(&image, DISPLAY_SIDE)?;
    let thumb = fit(&display, THUMB_SIDE)?;
    // PNG keeps real transparency; anything opaque becomes a (much smaller) JPEG.
    let transparent =
        matches!(&display, DynamicImage::ImageRgba8(pixels) if pixels.pixels().any(|pixel| pixel[3] < 255));
    let format = if transparent {
        ImageFormat::Png
    } else {
        ImageFormat::Jpeg
    };
    Ok(Derived {
        format,
        display: encode(&display, format)?,
        thumb: encode(&thumb, format)?,
    })
}

/// The image scaled down to fit `side` × `side` (never up).
fn fit(image: &DynamicImage, side: u32) -> Result<DynamicImage, UploadError> {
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
    let (new_width, new_height) = (scaled(width), scaled(height));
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

fn encode(image: &DynamicImage, format: ImageFormat) -> Result<Encoded, UploadError> {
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
    /// place, so a crash never leaves half a file under its real name.
    pub async fn write(&self, id: Uuid, derived: &Derived) -> std::io::Result<()> {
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

    /// Removes an asset's files (when the upload's database write failed).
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
}
