//! Cover art loader, square cropper, and disk/RAM cache (`~/.cache/musicah/covers/`).
//!
//! Fetches online thumbnails over HTTPS (capped at 5 MiB) or extracts embedded
//! album art from local audio files via `lofty`, strips YouTube 4:3 black
//! letterbox bars when present, center-crops every image to an exact 1:1
//! square, and builds a resizable [`StatefulProtocol`] so artwork scales
//! cleanly whenever the terminal window is resized.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView};
use lofty::file::TaggedFileExt;
use ratatui::layout::Rect;
use ratatui_image::picker::Picker;
use ratatui_image::protocol::StatefulProtocol;

use crate::config::default_cache_dir;
use crate::logging;
use crate::types::{TrackInfo, TrackRef};

/// Maximum cover image download size (5 MiB).
pub const MAX_COVER_BYTES: usize = 5 * 1024 * 1024;
/// Maximum width/height after square cropping and scaling.
const MAX_COVER_DIM: u32 = 512;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const RAM_CACHE_MAX: usize = 64;
/// Covers loaded between two checks of their size on disk.
const PRUNE_EVERY: u32 = 200;
/// Size of the covers kept on disk.
const DISK_CACHE_MAX: u64 = 200 * 1024 * 1024;

/// Which UI region requested a cover image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoverSlot {
    /// Small square cover in the Now Playing panel.
    NowPlaying,
    /// Resizable square preview cover under the Queue when scrolling tracks.
    Preview,
    /// Large square cover inside the Track Info modal.
    Detail,
}

/// Identifies a cover source (either a track or a standalone URL, e.g. album).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CoverKey {
    Track(TrackRef),
    Url(String),
}

enum CoverJob {
    Track {
        slot: CoverSlot,
        track: Box<TrackInfo>,
    },
    Url {
        slot: CoverSlot,
        url: String,
    },
    Shutdown,
}

/// Decoded cover ready to render in a specific [`CoverSlot`].
pub struct CoverLoaded {
    pub slot: CoverSlot,
    pub key: CoverKey,
    pub protocol: Option<StatefulProtocol>,
}

/// Disk-backed cover art cache.
#[derive(Clone, Debug)]
pub struct CoverCache {
    dir: PathBuf,
}

impl Default for CoverCache {
    fn default() -> Self {
        Self::new(default_cache_dir().join("covers"))
    }
}

impl CoverCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Deletes the oldest covers beyond `max_bytes`.
    fn prune(&self, max_bytes: u64) {
        let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let metadata = entry.metadata().ok().filter(fs::Metadata::is_file)?;
                Some((metadata.modified().ok()?, metadata.len(), entry.path()))
            })
            .collect();
        files.sort_by(|a, b| b.cmp(a));
        let mut total = 0;
        for (_, size, path) in files {
            total += size;
            if total > max_bytes {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Deterministic cache file path for an arbitrary cover key (URL or path).
    pub fn cache_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{:016x}.img", fnv1a_64(key.as_bytes())))
    }

    /// Loads, square-crops, and decodes cover art for `track`, using the disk cache first.
    ///
    /// Returns `Ok(None)` when the track has no cover available.
    pub fn load_for_track(&self, track: &TrackInfo) -> crate::Result<Option<DynamicImage>> {
        if let Some(cover) = &track.cover {
            if cover.starts_with("http://") || cover.starts_with("https://") {
                return self.load_url(cover).map(Some);
            }
            let local_img = Path::new(cover);
            if local_img.is_file() {
                let bytes = fs::read(local_img)?;
                return decode_square(&bytes).map(Some);
            }
        }

        if let TrackRef::Local(audio_path) = &track.track_ref {
            return self.load_embedded_local(audio_path);
        }

        Ok(None)
    }

    /// Fetches or reads from disk cache a cover image URL, upgrading tiny
    /// `lh3.googleusercontent.com` thumbnails to 544×544 when possible.
    pub fn load_url(&self, url: &str) -> crate::Result<DynamicImage> {
        let upgraded = upgrade_ytm_thumbnail_url(url);
        let primary = upgraded.as_deref().unwrap_or(url);
        match self.load_exact_url(primary) {
            Ok(img) => Ok(img),
            Err(_) if upgraded.is_some() => self.load_exact_url(url),
            Err(err) => Err(err),
        }
    }

    fn load_exact_url(&self, url: &str) -> crate::Result<DynamicImage> {
        let path = self.cache_path(url);
        if let Ok(bytes) = fs::read(&path)
            && let Ok(img) = decode_square(&bytes)
        {
            return Ok(img);
        }

        let bytes = fetch_image_bytes(url)?;
        let img = decode_square(&bytes)?;

        if fs::create_dir_all(&self.dir).is_ok() {
            let tmp = path.with_extension("tmp");
            if fs::write(&tmp, &bytes).is_ok() {
                let _ = fs::rename(&tmp, &path);
            }
        }
        Ok(img)
    }

    /// Extracts embedded picture art from a local audio file via `lofty`.
    fn load_embedded_local(&self, audio_path: &Path) -> crate::Result<Option<DynamicImage>> {
        // A changed file may have another cover.
        let modified = modified_at(audio_path).as_nanos();
        let key = format!("embedded:{modified}:{}", audio_path.to_string_lossy());
        let cache = self.cache_path(&key);
        if let Ok(bytes) = fs::read(&cache)
            && let Ok(img) = decode_square(&bytes)
        {
            return Ok(Some(img));
        }

        let tagged = match lofty::read_from_path(audio_path) {
            Ok(t) => t,
            Err(_) => return Ok(None),
        };
        let picture = tagged
            .tags()
            .iter()
            .flat_map(|tag| tag.pictures().iter())
            .next();
        let Some(pic) = picture else {
            return Ok(None);
        };

        let bytes = pic.data();
        if bytes.len() > MAX_COVER_BYTES {
            return Ok(None);
        }
        let img = decode_square(bytes)?;
        if fs::create_dir_all(&self.dir).is_ok() {
            let tmp = cache.with_extension("tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(&tmp, &cache);
            }
        }
        Ok(Some(img))
    }
}

/// Background thread that fetches, square-crops, caches, and turns cover art
/// into resizable [`StatefulProtocol`] instances without blocking the TUI.
pub struct CoverLoader {
    tx: Sender<CoverJob>,
    rx: Receiver<CoverLoaded>,
    font_size: (u16, u16),
}

impl CoverLoader {
    pub fn spawn(picker: Picker) -> Self {
        let fs = picker.font_size();
        let font_size = (fs.width, fs.height);
        let (tx, job_rx) = mpsc::channel::<CoverJob>();
        let (res_tx, rx) = mpsc::channel::<CoverLoaded>();
        let cache = CoverCache::default();

        let _ = thread::Builder::new()
            .name("musicah-covers".into())
            .spawn(move || {
                cache.prune(DISK_CACHE_MAX);
                let mut ram_cache: HashMap<CoverKey, DynamicImage> = HashMap::new();
                // Local files, with their time when the cover was read.
                let mut read_at: HashMap<CoverKey, Duration> = HashMap::new();
                let mut loads = 0u32;

                while let Ok(first) = job_rx.recv() {
                    if matches!(first, CoverJob::Shutdown) {
                        return;
                    }
                    // Coalesce queued jobs per slot so rapid scrolling never
                    // triggers stale downloads, while preserving independent slots.
                    let mut latest: HashMap<CoverSlot, CoverJob> = HashMap::new();
                    insert_job(&mut latest, first);
                    while let Ok(next) = job_rx.try_recv() {
                        if matches!(next, CoverJob::Shutdown) {
                            return;
                        }
                        insert_job(&mut latest, next);
                    }

                    // Process NowPlaying & Detail before Preview so playback
                    // and open modals stay crisp first.
                    for slot in [CoverSlot::NowPlaying, CoverSlot::Detail, CoverSlot::Preview] {
                        let Some(job) = latest.remove(&slot) else {
                            continue;
                        };
                        let (key, img_res) = match job {
                            CoverJob::Track { track, .. } => {
                                let key = CoverKey::Track(track.track_ref.clone());
                                if let TrackRef::Local(path) = &track.track_ref {
                                    let modified = modified_at(path);
                                    if read_at.insert(key.clone(), modified) != Some(modified) {
                                        ram_cache.remove(&key);
                                    }
                                }
                                if let Some(img) = ram_cache.get(&key) {
                                    (key, Ok(Some(img.clone())))
                                } else {
                                    let res = cache.load_for_track(&track);
                                    (key, res)
                                }
                            }
                            CoverJob::Url { url, .. } => {
                                let key = CoverKey::Url(url.clone());
                                if let Some(img) = ram_cache.get(&key) {
                                    (key, Ok(Some(img.clone())))
                                } else {
                                    let res = cache.load_url(&url).map(Some);
                                    (key, res)
                                }
                            }
                            CoverJob::Shutdown => return,
                        };

                        loads += 1;
                        if loads.is_multiple_of(PRUNE_EVERY) {
                            cache.prune(DISK_CACHE_MAX);
                        }
                        let protocol = match img_res {
                            Ok(Some(img)) => {
                                if ram_cache.len() >= RAM_CACHE_MAX && !ram_cache.contains_key(&key)
                                {
                                    ram_cache.clear();
                                    read_at.clear();
                                }
                                ram_cache.entry(key.clone()).or_insert_with(|| img.clone());
                                Some(picker.new_resize_protocol(img))
                            }
                            Ok(None) => None,
                            Err(err) => {
                                logging::warn("covers", &format!("cover load failed: {err}"));
                                None
                            }
                        };

                        let _ = res_tx.send(CoverLoaded {
                            slot,
                            key,
                            protocol,
                        });
                    }
                }
            });

        Self { tx, rx, font_size }
    }

    pub fn font_size(&self) -> (u16, u16) {
        self.font_size
    }

    pub fn request_track(&self, slot: CoverSlot, track: TrackInfo) {
        let _ = self.tx.send(CoverJob::Track {
            slot,
            track: Box::new(track),
        });
    }

    pub fn request_url(&self, slot: CoverSlot, url: String) {
        let _ = self.tx.send(CoverJob::Url { slot, url });
    }

    pub fn try_recv(&self) -> Option<CoverLoaded> {
        self.rx.try_recv().ok()
    }
}

impl Drop for CoverLoader {
    fn drop(&mut self) {
        let _ = self.tx.send(CoverJob::Shutdown);
    }
}

/// Last change of a file, since the Unix epoch.
fn modified_at(path: &Path) -> Duration {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default()
}

fn insert_job(map: &mut HashMap<CoverSlot, CoverJob>, job: CoverJob) {
    let slot = match &job {
        CoverJob::Track { slot, .. } | CoverJob::Url { slot, .. } => *slot,
        CoverJob::Shutdown => return,
    };
    map.insert(slot, job);
}

/// Computes the largest **visually square** cell rectangle centered inside
/// `area`, taking the terminal's `(cell_width_px, cell_height_px)` aspect
/// ratio into account.
pub fn square_area_in(area: Rect, font_size: (u16, u16)) -> Rect {
    if area.width == 0 || area.height == 0 {
        return Rect::new(area.x, area.y, 0, 0);
    }
    let cell_w = u32::from(font_size.0.max(1));
    let cell_h = u32::from(font_size.1.max(1));
    let avail_px_w = u32::from(area.width) * cell_w;
    let avail_px_h = u32::from(area.height) * cell_h;
    let side_px = avail_px_w.min(avail_px_h);
    let cols = (side_px / cell_w).max(1).min(u32::from(area.width)) as u16;
    let rows = (side_px / cell_h).max(1).min(u32::from(area.height)) as u16;
    let x = area.x + area.width.saturating_sub(cols) / 2;
    let y = area.y + area.height.saturating_sub(rows) / 2;
    Rect::new(x, y, cols, rows)
}

/// Upgrades small Google / YouTube Music square thumbnails (`=w120-h120-...`)
/// to `=w544-h544-...` so enlarged covers stay crisp.
pub fn upgrade_ytm_thumbnail_url(url: &str) -> Option<String> {
    if !url.contains("googleusercontent.com/") {
        return None;
    }
    let eq = url.rfind('=')?;
    let params = &url[eq + 1..];
    if !params.starts_with('w') {
        return None;
    }
    let after_w = &params[1..];
    let dash = after_w.find("-h")?;
    let width: u32 = after_w[..dash].parse().ok()?;
    let after_h = &after_w[dash + 2..];
    let h_end = after_h
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after_h.len());
    let height: u32 = after_h[..h_end].parse().ok()?;
    if width >= 400 && height >= 400 {
        return None;
    }
    let rest = &after_h[h_end..];
    Some(format!("{}=w544-h544{rest}", &url[..eq]))
}

fn cover_agent_config() -> ureq::config::Config {
    ureq::Agent::config_builder()
        .tls_config(crate::source::http::tls_config())
        .timeout_global(Some(FETCH_TIMEOUT))
        .build()
}

fn fetch_image_bytes(url: &str) -> crate::Result<Vec<u8>> {
    let agent = cover_agent_config().new_agent();

    let response = agent
        .get(url)
        .call()
        .map_err(|err| crate::Error::Io(std::io::Error::other(format!("cover fetch: {err}"))))?;

    let mut limited = response
        .into_body()
        .into_reader()
        .take((MAX_COVER_BYTES + 1) as u64);
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes)?;
    if bytes.len() > MAX_COVER_BYTES {
        return Err(crate::Error::Media("cover image exceeds 5 MiB limit".into()));
    }
    Ok(bytes)
}

/// Decodes image bytes, strips symmetric black letterbox bars (common on
/// YouTube 4:3 thumbnails), center-crops to an exact 1:1 square, and bounds
/// the final dimension to `MAX_COVER_DIM`.
pub fn decode_square(bytes: &[u8]) -> crate::Result<DynamicImage> {
    let img = image::load_from_memory(bytes)
        .map_err(|err| crate::Error::Media(format!("invalid cover image: {err}")))?;
    Ok(square_crop_cover(img))
}

/// Strips symmetric top/bottom black letterbox bars when present, then
/// center-crops to an exact 1:1 square and bounds to [`MAX_COVER_DIM`].
pub fn square_crop_cover(img: DynamicImage) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return img;
    }

    // Detect symmetric top/bottom black letterbox bars on non-square images
    // (e.g. YouTube 480x360 hqdefault.jpg with 45px black bars top & bottom).
    let trimmed = if w != h && h >= 40 {
        let rgb = img.to_rgb8();
        let max_bar = h / 4;
        let is_dark_row = |y: u32| -> bool {
            let step = (w / 24).max(1);
            let mut sum: u64 = 0;
            let mut count: u64 = 0;
            let mut x = 0;
            while x < w {
                let p = rgb.get_pixel(x, y);
                let luma = u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2]);
                sum += luma;
                count += 1;
                x += step;
            }
            count > 0 && (sum / count) <= 36 // average channel <= 12
        };

        let mut top = 0u32;
        while top < max_bar && is_dark_row(top) {
            top += 1;
        }
        let mut bottom = 0u32;
        while bottom < max_bar && is_dark_row(h - 1 - bottom) {
            bottom += 1;
        }
        let bar = top.min(bottom);
        if bar >= 4 && h > bar * 2 + 16 {
            img.crop_imm(0, bar, w, h - bar * 2)
        } else {
            img
        }
    } else {
        img
    };

    let (tw, th) = trimmed.dimensions();
    let square = if tw != th {
        let side = tw.min(th);
        let x = (tw - side) / 2;
        let y = (th - side) / 2;
        trimmed.crop_imm(x, y, side, side)
    } else {
        trimmed
    };

    if square.width() > MAX_COVER_DIM {
        square.resize_exact(MAX_COVER_DIM, MAX_COVER_DIM, FilterType::Triangle)
    } else {
        square
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use image::{ImageFormat, Rgba, RgbaImage};

    use super::*;

    fn temp_cache() -> CoverCache {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        CoverCache::new(std::env::temp_dir().join(format!(
            "musicah-covers-{}-{nanos}-{id}",
            std::process::id()
        )))
    }

    fn sample_png(w: u32, h: u32) -> Vec<u8> {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba([120, 180, 220, 255])));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    #[test]
    fn decodes_center_crops_to_exact_square_and_bounds() {
        let bytes = sample_png(800, 600);
        let img = decode_square(&bytes).unwrap();
        assert_eq!(img.width(), img.height());
        assert!(img.width() <= MAX_COVER_DIM);
    }

    #[test]
    fn strips_youtube_black_letterbox_bars_before_square_crop() {
        // 160x120 with 20px black bars top & bottom, bright red center (160x80).
        let mut raw = RgbaImage::from_pixel(160, 120, Rgba([0, 0, 0, 255]));
        for y in 20..100 {
            for x in 0..160 {
                raw.put_pixel(x, y, Rgba([220, 40, 40, 255]));
            }
        }
        let sq = square_crop_cover(DynamicImage::ImageRgba8(raw));
        assert_eq!(sq.dimensions(), (80, 80));
        assert_eq!(sq.get_pixel(0, 0), Rgba([220, 40, 40, 255]));
    }

    #[test]
    fn upgrades_small_ytm_thumbnail_urls() {
        let small = "https://lh3.googleusercontent.com/abc=w120-h120-l90-rj";
        assert_eq!(
            upgrade_ytm_thumbnail_url(small).as_deref(),
            Some("https://lh3.googleusercontent.com/abc=w544-h544-l90-rj")
        );
        let already_big = "https://lh3.googleusercontent.com/abc=w544-h544-l90-rj";
        assert_eq!(upgrade_ytm_thumbnail_url(already_big), None);
        assert_eq!(
            upgrade_ytm_thumbnail_url("https://i.ytimg.com/vi/abc/hqdefault.jpg"),
            None
        );
    }

    #[test]
    fn square_area_accounts_for_terminal_cell_aspect_ratio() {
        // Typical 8x16 cell font: 24 cols x 14 rows => 192x224 px => 192x192 px => 24x12 cells.
        let sq = square_area_in(Rect::new(10, 5, 24, 14), (8, 16));
        assert_eq!(sq.width, 24);
        assert_eq!(sq.height, 12);
        assert_eq!(sq.x, 10);
        assert_eq!(sq.y, 6); // centered vertically
    }

    #[test]
    fn rejects_invalid_image_bytes() {
        assert!(matches!(
            decode_square(b"not an image"),
            Err(crate::Error::Media(_))
        ));
    }

    #[test]
    fn loads_cover_from_disk_cache_without_network() {
        let cache = temp_cache();
        fs::create_dir_all(&cache.dir).unwrap();
        let url = "https://example.invalid/cover.png";
        let path = cache.cache_path(url);
        fs::write(&path, sample_png(64, 64)).unwrap();

        let img = cache.load_url(url).unwrap();
        assert_eq!(img.width(), 64);
        assert_eq!(img.height(), 64);

        let _ = fs::remove_dir_all(&cache.dir);
    }

    #[test]
    fn cover_agent_uses_the_shared_tls_settings() {
        let cfg = cover_agent_config();
        assert_eq!(cfg.tls_config().provider(), crate::source::http::tls_config().provider());
    }

    #[test]
    fn loads_local_cover_file_from_track_info() {
        let cache = temp_cache();
        fs::create_dir_all(&cache.dir).unwrap();
        let cover_file = cache.dir.join("folder.png");
        fs::write(&cover_file, sample_png(40, 32)).unwrap();

        let mut track = TrackInfo::new(TrackRef::YouTube("hzRltUL5M3k".into()), "Change");
        track.cover = Some(cover_file.to_string_lossy().into_owned());

        let img = cache.load_for_track(&track).unwrap().unwrap();
        assert_eq!(img.width(), 32);
        assert_eq!(img.height(), 32);

        let _ = fs::remove_dir_all(&cache.dir);
    }

    #[test]
    fn old_covers_are_deleted_beyond_the_limit() {
        let dir = std::env::temp_dir().join(format!("musicah-covers-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (age, name) in ["new", "middle", "old"].iter().enumerate() {
            let file = fs::File::create(dir.join(name)).unwrap();
            file.set_len(100).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age as u64 * 60)).unwrap();
        }
        CoverCache::new(dir.clone()).prune(250);
        assert!(dir.join("new").exists() && dir.join("middle").exists());
        assert!(!dir.join("old").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
