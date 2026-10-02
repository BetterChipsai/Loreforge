//! Map images (SPEC §8, ADR-111): checks, tiling, storage, and the background job that processes
//! uploads.
//!
//! An upload is checked like an asset (sniffed by its bytes, its size read from the header) but
//! with the larger map limits, then spooled and processed in the background, one at a time under
//! the shared image semaphore. Processing decodes the image once, writes a thumbnail, and either
//! the whole image (up to 4096 px) or a pyramid of 256 px tiles, built level by level from the one
//! decode; only these re-encoded files are kept. Once done, the image replaces its owner's previous
//! one in a single transaction, so viewers never see half a pyramid.
//!
//! Files live under `DATA_DIR/maps/<image id>/`, named by generated ids and coordinates only.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use image::{DynamicImage, RgbaImage};
use loreforge_domain::assets::{AccessGrant, GrantedFile, ImageFormat};
use loreforge_domain::maps::{MapFile, TILE_SIZE, TileLayout};
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

use crate::app::AppState;
use crate::assets::{self, ImageLimits, UploadError};
use crate::repo::maps as repo;

/// The longest side a map image may have, in pixels.
pub const MAX_SIDE: u32 = 32_768;
/// The most pixels a map image may have: a 10000 × 10000 map fits (SPEC §8).
pub const MAX_PIXELS: u64 = 110_000_000;
/// The most memory one map decode may allocate: 110 MP of 8-bit RGBA, or about 89 MP of 16-bit
/// RGB (ADR-037).
const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;

pub(crate) const MAP_LIMITS: ImageLimits = ImageLimits {
    max_side: MAX_SIDE,
    max_pixels: MAX_PIXELS,
    max_decode_bytes: MAX_DECODE_BYTES,
    too_large: || UploadError::MapTooLarge,
};

/// Why processing stopped.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error(transparent)]
    Upload(#[from] UploadError),
    #[error("the server is shutting down")]
    Cancelled,
}

impl From<std::io::Error> for BuildError {
    fn from(err: std::io::Error) -> Self {
        Self::Upload(UploadError::Io(err))
    }
}

impl BuildError {
    /// The error code a DM sees on a failed upload.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Upload(UploadError::Unsupported) => "unsupported_image",
            Self::Upload(UploadError::TooLarge) => "image_too_large",
            Self::Upload(UploadError::MapTooLarge) => "map_image_too_large",
            Self::Upload(UploadError::Io(_)) | Self::Cancelled => "internal",
        }
    }
}

fn file_name(name: &str, format: ImageFormat) -> String {
    format!("{name}.{}", format.extension())
}

fn tile_path(dir: &Path, zoom: u8, x: u32, y: u32, format: ImageFormat) -> PathBuf {
    dir.join("tiles")
        .join(zoom.to_string())
        .join(x.to_string())
        .join(file_name(&y.to_string(), format))
}

fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}

/// The 8-bit channels of an RGB or RGBA image.
fn samples(image: &DynamicImage) -> (&[u8], usize) {
    match image {
        DynamicImage::ImageRgba8(pixels) => (pixels.as_raw(), 4),
        DynamicImage::ImageRgb8(pixels) => (pixels.as_raw(), 3),
        other => (other.as_bytes(), usize::from(other.color().bytes_per_pixel())),
    }
}

/// Multiplies each pixel's colour by its alpha, in place (no second copy of a large image), so
/// averaging never bleeds the colour of transparent pixels into visible ones.
fn premultiply(image: &mut RgbaImage) {
    for pixel in image.pixels_mut() {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel.0[..3] {
            // At most 255 · 255 / 255: within u8.
            #[allow(clippy::cast_possible_truncation)]
            let value = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            *channel = value;
        }
    }
}

/// Undoes [`premultiply`] (on a tile or thumbnail-sized copy).
fn unpremultiply(image: &mut RgbaImage) {
    for pixel in image.pixels_mut() {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 {
            pixel.0 = [0, 0, 0, 0];
            continue;
        }
        for channel in &mut pixel.0[..3] {
            let value = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255);
            *channel = u8::try_from(value).unwrap_or(u8::MAX);
        }
    }
}

/// The next pyramid level: each pixel the average of the (up to) four it covers, at
/// `width` × `height` (the source halved, rounding up). Needs no buffer besides the result, so a
/// level never costs more than a quarter of the one above it.
fn half(image: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    let (source, channels) = samples(image);
    let (source_width, source_height) = (image.width() as usize, image.height() as usize);
    let mut target = vec![0u8; width as usize * height as usize * channels];
    for y in 0..height as usize {
        let rows = [2 * y, (2 * y + 1).min(source_height - 1)];
        for x in 0..width as usize {
            let columns = [2 * x, (2 * x + 1).min(source_width - 1)];
            for channel in 0..channels {
                let mut sum = 0u32;
                for row in rows {
                    for column in columns {
                        sum += u32::from(source[(row * source_width + column) * channels + channel]);
                    }
                }
                // The average of four bytes is a byte.
                #[allow(clippy::cast_possible_truncation)]
                let average = ((sum + 2) / 4) as u8;
                target[(y * width as usize + x) * channels + channel] = average;
            }
        }
    }
    let image = if channels == 4 {
        RgbaImage::from_raw(width, height, target).map(DynamicImage::ImageRgba8)
    } else {
        image::RgbImage::from_raw(width, height, target).map(DynamicImage::ImageRgb8)
    };
    image.expect("the buffer has exactly width × height pixels")
}

/// A level's pixels as they look: premultiplied levels of transparent images are undone.
fn visible(piece: DynamicImage, premultiplied: bool) -> DynamicImage {
    match piece {
        DynamicImage::ImageRgba8(mut pixels) if premultiplied => {
            unpremultiply(&mut pixels);
            DynamicImage::ImageRgba8(pixels)
        }
        other => other,
    }
}

/// What processing made of an upload: the files' format and the image's size as they show it,
/// upright (EXIF orientation applied). The image row takes this size, since tiles, pins and views
/// are all laid out in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Built {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
}

/// Decodes `source` once and writes every file of the image into `out`: `thumb`, and `image` or
/// `tiles/<z>/<x>/<y>`. Reports progress in percent and stops early when `cancelled` says so.
/// Blocking and memory-heavy: run it on a blocking thread while holding the image semaphore.
///
/// Memory (ADR-037): the decoded image, then each level halved from the one above it with a
/// plain 2 × 2 average and no other buffer, so at most 1.25 × the decoded image is held at once.
pub fn build(
    source: &Path,
    out: &Path,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(u8),
) -> Result<Built, BuildError> {
    let image = assets::decode(source, &MAP_LIMITS)?;
    let format = assets::format_for(&image);
    let built = Built {
        format,
        width: image.width(),
        height: image.height(),
    };
    std::fs::create_dir_all(out)?;
    let write_thumb = |image: &DynamicImage| -> Result<(), BuildError> {
        let thumb = assets::fit(image, assets::THUMB_SIDE)?;
        write_file(
            &out.join(file_name("thumb", format)),
            &assets::encode(&thumb, format)?.bytes,
        )?;
        Ok(())
    };

    let Some(layout) = TileLayout::for_image(image.width(), image.height()) else {
        write_thumb(&image)?;
        write_file(
            &out.join(file_name("image", format)),
            &assets::encode(&image, format)?.bytes,
        )?;
        progress(100);
        return Ok(built);
    };

    let total = layout.tiles().count().max(1);
    let mut done = 0usize;
    let mut level = image;
    let premultiplied = if let DynamicImage::ImageRgba8(pixels) = &mut level {
        premultiply(pixels);
        true
    } else {
        false
    };
    let mut thumbnailed = false;
    for zoom in (0..=layout.max_zoom).rev() {
        let (width, height) = layout.level_size(zoom);
        if (level.width(), level.height()) != (width, height) {
            // Each level is the one above it halved, so only two levels are ever in memory.
            level = half(&level, width, height);
        }
        // The thumbnail comes from the first level that is small enough to copy cheaply.
        if !thumbnailed && width.max(height) <= 4 * assets::THUMB_SIDE {
            write_thumb(&visible(level.clone(), premultiplied))?;
            thumbnailed = true;
        }
        let (columns, rows) = layout.grid(zoom);
        for y in 0..rows {
            for x in 0..columns {
                if cancelled() {
                    return Err(BuildError::Cancelled);
                }
                let tile_format = layout.tile_format(format, zoom, x, y);
                let (left, top) = (x * TILE_SIZE, y * TILE_SIZE);
                let tile_width = TILE_SIZE.min(width - left);
                let tile_height = TILE_SIZE.min(height - top);
                let piece = visible(level.crop_imm(left, top, tile_width, tile_height), premultiplied);
                let tile = if layout.is_partial(zoom, x, y) {
                    // Padded with transparency to a full tile, so the browser never stretches it.
                    let mut canvas = RgbaImage::new(TILE_SIZE, TILE_SIZE);
                    image::imageops::replace(&mut canvas, &piece.to_rgba8(), 0, 0);
                    DynamicImage::ImageRgba8(canvas)
                } else {
                    piece
                };
                write_file(
                    &tile_path(out, zoom, x, y, tile_format),
                    &assets::encode(&tile, tile_format)?.bytes,
                )?;
                done += 1;
                // At most 99 until the image is swapped in.
                progress(u8::try_from((done * 99) / total).unwrap_or(99));
            }
        }
    }
    Ok(built)
}

/// Where map image files live: `<data dir>/maps/<image id>/`.
#[derive(Debug, Clone)]
pub struct MapStore {
    root: PathBuf,
}

impl MapStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("maps"),
        }
    }

    /// Where uploads arrive and wait to be processed.
    pub fn spool_dir(&self) -> PathBuf {
        self.root.join("incoming")
    }

    /// An accepted upload, kept until it is processed (so processing resumes after a restart).
    pub fn source(&self, id: Uuid) -> PathBuf {
        self.spool_dir().join(format!("{}.upload", id.as_hyphenated()))
    }

    fn dir(&self, id: Uuid) -> PathBuf {
        self.root.join(id.as_hyphenated().to_string())
    }

    fn partial(&self, id: Uuid) -> PathBuf {
        self.root.join(format!("{}.partial", id.as_hyphenated()))
    }

    /// The file a grant covers (only after the access check: INV-4).
    pub async fn read(&self, grant: &AccessGrant) -> std::io::Result<Vec<u8>> {
        let dir = self.dir(grant.asset());
        let format = grant.format();
        let path = match grant.file() {
            GrantedFile::Map(MapFile::Thumb) => dir.join(file_name("thumb", format)),
            GrantedFile::Map(MapFile::Image) => dir.join(file_name("image", format)),
            GrantedFile::Map(MapFile::Tile { zoom, x, y }) => tile_path(&dir, zoom, x, y, format),
            GrantedFile::Asset => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "an asset grant names no map file",
                ));
            }
        };
        tokio::fs::read(path).await
    }

    async fn remove_path(path: &Path) {
        let result = if path.is_dir() {
            tokio::fs::remove_dir_all(path).await
        } else {
            tokio::fs::remove_file(path).await
        };
        if let Err(err) = result
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), error = %err, "could not remove map files");
        }
    }

    /// Removes everything an image left on disk: its files, a half-built pyramid and its upload.
    pub async fn remove(&self, id: Uuid) {
        Self::remove_path(&self.dir(id)).await;
        Self::remove_path(&self.partial(id)).await;
        Self::remove_path(&self.source(id)).await;
    }

    /// Removes whatever no image row needs: files of deleted images, half-built pyramids and
    /// uploads nothing will process. Only safe while no upload is arriving or processing (startup).
    pub async fn tidy(&self, live: &HashSet<Uuid>, processing: &HashSet<Uuid>) {
        let Ok(mut entries) = tokio::fs::read_dir(&self.root).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            let keep = Uuid::parse_str(&name).is_ok_and(|id| live.contains(&id)) || name == "incoming";
            if !keep {
                Self::remove_path(&entry.path()).await;
            }
        }
        let Ok(mut uploads) = tokio::fs::read_dir(self.spool_dir()).await else {
            return;
        };
        while let Ok(Some(entry)) = uploads.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            let waiting = name
                .strip_suffix(".upload")
                .and_then(|id| Uuid::parse_str(id).ok())
                .is_some_and(|id| processing.contains(&id));
            if !waiting {
                Self::remove_path(&entry.path()).await;
            }
        }
    }
}

/// The queue of uploads to process, with their progress.
#[derive(Debug, Clone)]
pub struct MapJobs {
    inner: Arc<JobsInner>,
}

#[derive(Debug)]
struct JobsInner {
    queue: mpsc::UnboundedSender<Uuid>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Uuid>>>,
    progress: Mutex<HashMap<Uuid, u8>>,
    pending: AtomicUsize,
    idle: Notify,
}

impl Default for MapJobs {
    fn default() -> Self {
        Self::new()
    }
}

impl MapJobs {
    pub fn new() -> Self {
        let (queue, receiver) = mpsc::unbounded_channel();
        Self {
            inner: Arc::new(JobsInner {
                queue,
                receiver: Mutex::new(Some(receiver)),
                progress: Mutex::new(HashMap::new()),
                pending: AtomicUsize::new(0),
                idle: Notify::new(),
            }),
        }
    }

    /// Queues an upload for processing.
    pub fn enqueue(&self, id: Uuid) {
        self.inner.pending.fetch_add(1, Ordering::SeqCst);
        self.set_progress(id, 0);
        if self.inner.queue.send(id).is_err() {
            self.finish(id);
        }
    }

    /// Percent done of every upload being processed.
    pub fn progress(&self) -> HashMap<Uuid, u8> {
        self.inner
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_progress(&self, id: Uuid, percent: u8) {
        self.inner
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, percent);
    }

    fn finish(&self, id: Uuid) {
        self.inner
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        if self.inner.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.inner.idle.notify_waiters();
        }
    }

    /// Waits until every queued upload is processed (tests and the demo seed).
    pub async fn wait_idle(&self) {
        loop {
            let notified = self.inner.idle.notified();
            if self.inner.pending.load(Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }

    /// Starts the worker that processes the queue, once per state.
    pub fn start(state: &AppState) {
        let receiver = state
            .map_jobs
            .inner
            .receiver
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(mut receiver) = receiver else { return };
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                let id = tokio::select! {
                    () = state.shutdown.cancelled() => break,
                    id = receiver.recv() => match id {
                        Some(id) => id,
                        None => break,
                    },
                };
                if let Err(err) = process(&state, id).await {
                    tracing::error!(image = %id, code = err.code(), "could not process a map image");
                }
                state.map_jobs.finish(id);
            }
        });
    }
}

/// Processes one upload: builds its files and swaps it in, or records why it failed.
async fn process(state: &AppState, id: Uuid) -> Result<(), crate::http::ApiError> {
    let Some(row) = repo::find_image(&state.db.reader, id).await? else {
        // Superseded by a newer upload, or its map or layer was deleted.
        state.map_store.remove(id).await;
        return Ok(());
    };
    if row.status != "processing" {
        return Ok(());
    }
    let source = state.map_store.source(id);
    if !tokio::fs::try_exists(&source).await.unwrap_or(false) {
        let mut tx = state.db.write().await?;
        repo::mark_failed(&mut tx, id, "internal").await?;
        tx.commit().await?;
        return Ok(());
    }
    let partial = state.map_store.partial(id);
    MapStore::remove_path(&partial).await;
    let permit = state
        .images
        .clone()
        .acquire_owned()
        .await
        .map_err(crate::http::ApiError::internal)?;
    let jobs = state.map_jobs.clone();
    let cancel = state.shutdown.clone();
    let out = partial.clone();
    let built = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        build(&source, &out, &|| cancel.is_cancelled(), &|percent| {
            jobs.set_progress(id, percent);
        })
    })
    .await
    .map_err(crate::http::ApiError::internal)?;

    let built = match built {
        Ok(built) => built,
        Err(BuildError::Cancelled) => {
            // Resumed at the next start: the upload stays.
            MapStore::remove_path(&partial).await;
            return Ok(());
        }
        Err(err) => {
            tracing::warn!(image = %id, error = %err, "a map image could not be processed");
            MapStore::remove_path(&partial).await;
            MapStore::remove_path(&state.map_store.source(id)).await;
            let mut tx = state.db.write().await?;
            repo::mark_failed(&mut tx, id, err.code()).await?;
            tx.commit().await?;
            return Ok(());
        }
    };
    tokio::fs::rename(&partial, state.map_store.dir(id))
        .await
        .map_err(crate::http::ApiError::internal)?;

    let mut tx = state.db.write().await?;
    let swapped = repo::mark_ready(&mut tx, id, &built).await?;
    let (width, height) = (i64::from(built.width), i64::from(built.height));
    if let Some(Some(previous)) = &swapped
        && previous.layer_id.is_none()
        && (previous.width, previous.height) != (width, height)
    {
        // A base image of another size: pins keep their relative positions, and the default view
        // (in the old image's pixels) is dropped.
        #[allow(clippy::cast_precision_loss)]
        let factor = |new: i64, old: i64| new as f64 / old as f64;
        repo::scale_pins(
            &mut tx,
            row.map_id,
            factor(width, previous.width),
            factor(height, previous.height),
        )
        .await?;
        sqlx::query!(
            "UPDATE maps SET view_x = NULL, view_y = NULL, view_zoom = NULL WHERE id = ?",
            row.map_id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    match swapped {
        // Superseded or deleted while processing: its files go.
        None => state.map_store.remove(id).await,
        Some(previous) => {
            MapStore::remove_path(&state.map_store.source(id)).await;
            if let Some(previous) = previous {
                state.map_store.remove(previous.id).await;
            }
        }
    }
    Ok(())
}

/// At startup: queues uploads whose processing was cut off, and removes files no image needs.
pub async fn resume(state: &AppState) -> Result<(), crate::http::ApiError> {
    let processing = repo::processing(&state.db.reader).await?;
    let live: HashSet<Uuid> = repo::live_images(&state.db.reader).await?.into_iter().collect();
    state
        .map_store
        .tidy(&live, &processing.iter().copied().collect())
        .await;
    for id in processing {
        state.map_jobs.enqueue(id);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Cursor;

    use image::{ImageFormat as Codec, Rgb, RgbImage, Rgba};

    use super::*;

    fn source(image: &DynamicImage) -> tempfile::NamedTempFile {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, Codec::Png).unwrap();
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes.into_inner()).unwrap();
        file
    }

    #[test]
    fn small_maps_are_kept_whole() {
        let map = DynamicImage::ImageRgb8(RgbImage::from_pixel(1200, 800, Rgb([20, 90, 40])));
        let out = tempfile::tempdir().unwrap();
        let built = build(source(&map).path(), out.path(), &|| false, &|_| {}).unwrap();
        assert_eq!(
            built,
            Built {
                format: ImageFormat::Jpeg,
                width: 1200,
                height: 800
            }
        );
        let whole = image::open(out.path().join("image.jpg")).unwrap();
        assert_eq!((whole.width(), whole.height()), (1200, 800));
        let thumb = image::open(out.path().join("thumb.jpg")).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (320, 213));
        assert!(!out.path().join("tiles").exists());
    }

    #[test]
    fn large_maps_become_a_padded_tile_pyramid() {
        let mut map = RgbImage::from_pixel(5000, 300, Rgb([200, 180, 120]));
        map.put_pixel(4999, 299, Rgb([255, 0, 0]));
        let out = tempfile::tempdir().unwrap();
        let seen = Mutex::new(Vec::new());
        let built = build(
            source(&DynamicImage::ImageRgb8(map)).path(),
            out.path(),
            &|| false,
            &|percent| seen.lock().unwrap().push(percent),
        )
        .unwrap();
        assert_eq!((built.width, built.height), (5000, 300));
        let format = built.format;
        assert_eq!(format, ImageFormat::Jpeg);
        let layout = TileLayout::for_image(5000, 300).unwrap();
        for (zoom, x, y) in layout.tiles() {
            let path = tile_path(out.path(), zoom, x, y, layout.tile_format(format, zoom, x, y));
            let tile = image::open(&path).unwrap_or_else(|_| panic!("{} is missing", path.display()));
            assert_eq!((tile.width(), tile.height()), (TILE_SIZE, TILE_SIZE));
        }
        // The last tile holds the image's last pixel at its edge, and transparency beyond it.
        let corner = image::open(tile_path(out.path(), 5, 19, 1, ImageFormat::Png))
            .unwrap()
            .to_rgba8();
        assert_eq!(corner.get_pixel(135, 43), &Rgba([255, 0, 0, 255]));
        assert_eq!(corner.get_pixel(136, 43)[3], 0);
        assert_eq!(corner.get_pixel(0, 44)[3], 0);
        assert!(out.path().join("thumb.jpg").exists());
        assert!(!out.path().join("image.jpg").exists());
        let seen = seen.into_inner().unwrap();
        assert!(seen.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(seen.last(), Some(&99));
    }

    #[test]
    fn transparent_maps_keep_png_everywhere() {
        let map = DynamicImage::ImageRgba8(RgbaImage::from_pixel(4100, 10, Rgba([0, 0, 0, 10])));
        let out = tempfile::tempdir().unwrap();
        assert_eq!(
            build(source(&map).path(), out.path(), &|| false, &|_| {})
                .unwrap()
                .format,
            ImageFormat::Png
        );
        assert!(tile_path(out.path(), 5, 0, 0, ImageFormat::Png).exists());
    }

    #[test]
    fn halving_a_transparent_map_keeps_its_colours() {
        // Opaque red columns between transparent ones: one level down, each pixel is half
        // covered, so it must be red at half alpha, not a darker red (colour bleeding from the
        // transparent pixels).
        let map = RgbaImage::from_fn(4200, 4, |x, _| {
            if x % 2 == 0 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 0, 0])
            }
        });
        let out = tempfile::tempdir().unwrap();
        build(
            source(&DynamicImage::ImageRgba8(map)).path(),
            out.path(),
            &|| false,
            &|_| {},
        )
        .unwrap();
        let tile = image::open(tile_path(out.path(), 4, 0, 0, ImageFormat::Png))
            .unwrap()
            .to_rgba8();
        let pixel = tile.get_pixel(10, 1);
        assert_eq!(pixel[0], 255, "{pixel:?}");
        assert!((126..=129).contains(&pixel[3]), "{pixel:?}");
        let thumb = image::open(out.path().join("thumb.png")).unwrap().to_rgba8();
        assert!(
            thumb.pixels().all(|pixel| pixel[3] == 0 || pixel[0] > 200),
            "thumbnail colours bled"
        );
    }

    #[test]
    fn processing_stops_when_cancelled() {
        let map = DynamicImage::ImageRgb8(RgbImage::new(5000, 300));
        let out = tempfile::tempdir().unwrap();
        assert!(matches!(
            build(source(&map).path(), out.path(), &|| true, &|_| {}),
            Err(BuildError::Cancelled)
        ));
    }

    #[test]
    fn anything_but_an_image_fails_with_a_code() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"<svg/>").unwrap();
        let out = tempfile::tempdir().unwrap();
        let err = build(file.path(), out.path(), &|| false, &|_| {}).unwrap_err();
        assert_eq!(err.code(), "unsupported_image");
    }
}

/// Peak memory of tiling a large map (ADR-037), measured from outside the process: run
/// `writes_a_large_map_source` once with `LOREFORGE_MAP_SOURCE` and `LOREFORGE_MAP_FORMAT` (jpeg,
/// png or png-alpha), then time and watch `builds_a_large_map` on that file.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod measure {
    use std::path::PathBuf;

    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    fn source() -> Option<PathBuf> {
        std::env::var_os("LOREFORGE_MAP_SOURCE").map(PathBuf::from)
    }

    #[test]
    #[ignore = "writes a 10000 × 10000 image; run by hand"]
    fn writes_a_large_map_source() {
        let Some(path) = source() else { return };
        let side = 10_000;
        let pixel = |x: u32, y: u32| [(x % 251) as u8, (y % 241) as u8, ((x ^ y) % 239) as u8];
        match std::env::var("LOREFORGE_MAP_FORMAT").as_deref() {
            Ok("png-alpha") => RgbaImage::from_fn(side, side, |x, y| {
                let [r, g, b] = pixel(x, y);
                Rgba([r, g, b, if x < 10 { 0 } else { 255 }])
            })
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap(),
            Ok("png") => RgbImage::from_fn(side, side, |x, y| Rgb(pixel(x, y)))
                .save_with_format(&path, image::ImageFormat::Png)
                .unwrap(),
            _ => RgbImage::from_fn(side, side, |x, y| Rgb(pixel(x, y)))
                .save_with_format(&path, image::ImageFormat::Jpeg)
                .unwrap(),
        }
    }

    #[test]
    #[ignore = "tiles a 10000 × 10000 image; run by hand"]
    fn builds_a_large_map() {
        let Some(path) = source() else { return };
        let out = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let built = super::build(&path, out.path(), &|| false, &|_| {}).unwrap();
        eprintln!("built {built:?} in {:?}", started.elapsed());
    }
}
