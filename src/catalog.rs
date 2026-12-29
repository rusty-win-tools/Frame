use crate::{
    media::{Runtime, SECOND},
    ocr::Reader,
};
use anyhow::{Context, Result, ensure};
use image::{ImageFormat, RgbImage, codecs::jpeg::JpegEncoder, imageops};
use redb::{Database, ReadableTable, TableDefinition, WriteTransaction};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

const VIDEOS: TableDefinition<u64, &[u8]> = TableDefinition::new("videos");
const PATHS: TableDefinition<&str, u64> = TableDefinition::new("paths");
const TEXT: TableDefinition<(u64, i64), &str> = TableDefinition::new("text");
const CHAPTERS: TableDefinition<(u64, i64), &[u8]> = TableDefinition::new("chapters");
pub const PAGE_SIZE: usize = 36;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Video {
    pub id: u64,
    pub path: PathBuf,
    pub size: u64,
    modified: u64,
    pub language: String,
    pub step_ms: u32,
    pub duration: i64,
    pub samples: u64,
    pub readable: u64,
    pub chapters: u64,
}

fn stamp(path: &Path) -> Result<(u64, u64)> {
    let meta = fs::metadata(path).with_context(|| format!("Cannot access {}", path.display()))?;
    ensure!(meta.is_file(), "Not a video file");
    // Do not hydrate cloud-only placeholders while walking a library.
    const OFFLINE_OR_RECALL: u32 = 0x1000 | 0x40000 | 0x400000;
    ensure!(
        meta.file_attributes() & OFFLINE_OR_RECALL == 0,
        "Make this file available offline before indexing"
    );
    Ok((meta.file_size(), meta.last_write_time()))
}

impl Video {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    pub fn check_source(&self) -> Result<()> {
        ensure!(
            stamp(&self.path)? == (self.size, self.modified),
            "This video changed. Reindex it before seeking or exporting."
        );
        Ok(())
    }
}

pub struct Catalog(Database);

#[derive(Clone)]
pub struct Hit {
    pub id: u64,
    pub pts: i64,
    pub text: String,
}

pub struct Chapter {
    pub hit: Hit,
    pub thumbnail: RgbImage,
}

pub struct Page<T> {
    pub items: Vec<T>,
    pub total: usize,
}

impl<T> Page<T> {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            total: 0,
        }
    }

    fn in_page(&mut self, offset: usize) -> bool {
        let take = self.total >= offset && self.items.len() < PAGE_SIZE;
        self.total += 1;
        take
    }
}

#[derive(Default, Clone, Copy)]
pub struct Progress {
    pub pts: i64,
    pub duration: i64,
    pub samples: u64,
    pub readable: u64,
    pub chapters: u64,
}

pub fn timestamp(pts: i64) -> String {
    let ms = pts.max(0) / (SECOND / 1000);
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn clear_rows(tx: &WriteTransaction, id: u64) -> Result<()> {
    let rows = (id, i64::MIN)..=(id, i64::MAX);
    tx.open_table(TEXT)?.retain_in(rows.clone(), |_, _| false)?;
    tx.open_table(CHAPTERS)?.retain_in(rows, |_, _| false)?;
    Ok(())
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::builder()
            .set_cache_size(32 * 1024 * 1024)
            .create(path)
            .with_context(|| format!("Cannot open the local index at {}", path.display()))?;
        Self::initialize(db)
    }

    fn initialize(db: Database) -> Result<Self> {
        let tx = db.begin_write()?;
        tx.open_table(VIDEOS)?;
        tx.open_table(PATHS)?;
        tx.open_table(TEXT)?;
        tx.open_table(CHAPTERS)?;
        tx.commit()?;
        Ok(Self(db))
    }

    pub fn videos(&self) -> Result<Vec<Video>> {
        let tx = self.0.begin_read()?;
        let mut videos = Vec::new();
        for row in tx.open_table(VIDEOS)?.iter()? {
            let (_, json) = row?;
            videos.push(
                serde_json::from_slice::<Video>(json.value())
                    .context("Cannot read video metadata in index")?,
            );
        }
        Ok(videos)
    }

    pub fn remove(&self, id: u64) -> Result<()> {
        let tx = self.0.begin_write()?;
        clear_rows(&tx, id)?;
        if let Some(json) = tx.open_table(VIDEOS)?.remove(id)? {
            let video: Video = serde_json::from_slice(json.value())?;
            tx.open_table(PATHS)?
                .remove(video.path.to_string_lossy().as_ref())?;
        }
        tx.commit()?;
        Ok(())
    }

    /// One transaction per video. A cancelled or failed rescan never replaces a good index.
    pub fn index(
        &self,
        path: &Path,
        runtime: &Runtime,
        reader: &Reader,
        step_ms: u32,
        mut keep_going: impl FnMut(Progress) -> bool,
    ) -> Result<Option<Video>> {
        ensure!(
            (100..=60_000).contains(&step_ms),
            "Choose a sample interval between 0.1 and 60 seconds"
        );
        let path = std::path::absolute(path)?;
        let (size, modified) = stamp(&path)?;
        let mut decoder = runtime.open(&path)?;
        let tx = self.0.begin_write()?;
        let key = path
            .to_str()
            .context("The video path is not valid Unicode. Try renaming it.")?;
        let existing = tx.open_table(PATHS)?.get(key)?.map(|v| v.value());
        let id = if let Some(id) = existing {
            clear_rows(&tx, id)?;
            id
        } else {
            let id = tx
                .open_table(VIDEOS)?
                .last()?
                .map_or(1, |(k, _)| k.value() + 1);
            tx.open_table(PATHS)?.insert(key, id)?;
            id
        };
        let mut progress = Progress {
            duration: decoder.duration,
            ..Default::default()
        };
        let mut chapter = None;
        let step = i64::from(step_ms) * (SECOND / 1000);
        let mut next = 0;
        {
            let mut samples = tx.open_table(TEXT)?;
            let mut chapters = tx.open_table(CHAPTERS)?;
            while let Some(pts) = decoder.advance()? {
                progress.pts = pts;
                if !keep_going(progress) {
                    return Ok(None);
                }
                if pts < next {
                    continue;
                }
                // Anchor sampling to the presentation timeline without accumulating VFR drift.
                next = pts.saturating_add(step - pts % step);
                let image = decoder.image()?;
                let text = reader
                    .read(&image)
                    .with_context(|| format!("OCR failed at {}", timestamp(pts)))?;
                samples.insert((id, pts), text.as_str())?;
                progress.samples += 1;
                progress.readable += u64::from(!text.trim().is_empty());
                let signature = Signature::new(&image, &text, pts);
                if chapter.as_ref().is_none_or(|prev| signature.is_cut(prev)) {
                    let thumbnail = thumbnail(&image)?;
                    chapters.insert((id, pts), thumbnail.as_slice())?;
                    chapter = Some(signature);
                    progress.chapters += 1;
                }
            }
        }
        ensure!(progress.samples > 0, "No decodable video frames");
        if !keep_going(progress) {
            return Ok(None);
        }
        let video = Video {
            id,
            path,
            size,
            modified,
            language: reader.tag()?,
            step_ms,
            duration: decoder.duration,
            samples: progress.samples,
            readable: progress.readable,
            chapters: progress.chapters,
        };
        video.check_source()?;
        let json = serde_json::to_vec(&video)?;
        tx.open_table(VIDEOS)?.insert(id, json.as_slice())?;
        tx.commit()?;
        Ok(Some(video))
    }

    /// Only recognized text is searched. Adjacent equal readings yield a single first-frame hit.
    pub fn search(
        &self,
        query: &str,
        scope: Option<u64>,
        offset: usize,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Page<Hit>> {
        let tx = self.0.begin_read()?;
        let query = normalize(query);
        let mut page = Page::new();
        let mut previous: Option<(u64, String)> = None;
        let first = (scope.unwrap_or(0), i64::MIN);
        let last = (scope.unwrap_or(u64::MAX), i64::MAX);
        for row in tx.open_table(TEXT)?.range(first..=last)? {
            if cancelled() {
                break;
            }
            let (key, raw) = row?;
            let (id, pts) = key.value();
            let text = normalize(raw.value());
            if text.is_empty() || !text.contains(&query) {
                previous = None;
                continue;
            }
            if previous
                .as_ref()
                .is_some_and(|(video, words)| id == *video && words == &text)
            {
                continue;
            }
            previous = Some((id, text));
            if page.in_page(offset) {
                page.items.push(Hit {
                    id,
                    pts,
                    text: raw.value().to_owned(),
                });
            }
        }
        Ok(page)
    }

    pub fn chapters(&self, id: u64, offset: usize) -> Result<Page<Chapter>> {
        let tx = self.0.begin_read()?;
        let samples = tx.open_table(TEXT)?;
        let mut page = Page::new();
        for row in tx
            .open_table(CHAPTERS)?
            .range((id, i64::MIN)..=(id, i64::MAX))?
        {
            let (key, data) = row?;
            if page.in_page(offset) {
                let (_, pts) = key.value();
                let text = samples
                    .get((id, pts))?
                    .context("Chapter has no matching sample")?
                    .value()
                    .to_owned();
                let thumbnail =
                    image::load_from_memory_with_format(data.value(), ImageFormat::Jpeg)?
                        .into_rgb8();
                page.items.push(Chapter {
                    hit: Hit { id, pts, text },
                    thumbnail,
                });
            }
        }
        Ok(page)
    }

    pub fn chapter_times(&self, id: u64) -> Result<Vec<i64>> {
        let tx = self.0.begin_read()?;
        let mut times = Vec::new();
        for row in tx
            .open_table(CHAPTERS)?
            .range((id, i64::MIN)..=(id, i64::MAX))?
        {
            times.push(row?.0.value().1);
        }
        Ok(times)
    }
}

pub fn fit(image: &RgbImage, max_w: u32, max_h: u32) -> (u32, u32) {
    let (w, h) = image.dimensions();
    let ratio = (max_w as f64 / f64::from(w))
        .min(max_h as f64 / f64::from(h))
        .min(1.);
    (
        ((w as f64 * ratio).round() as u32).max(1),
        ((h as f64 * ratio).round() as u32).max(1),
    )
}

fn thumbnail(image: &RgbImage) -> Result<Vec<u8>> {
    let (w, h) = fit(image, 240, 144);
    let small = imageops::thumbnail(image, w, h);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 82).encode_image(&small)?;
    Ok(jpeg)
}

struct Signature {
    pixels: RgbImage,
    words: String,
    pts: i64,
}

impl Signature {
    fn new(image: &RgbImage, text: &str, pts: i64) -> Self {
        Self {
            pixels: imageops::thumbnail(image, 96, 54),
            words: normalize(text),
            pts,
        }
    }

    fn is_cut(&self, previous: &Self) -> bool {
        if self.pts - previous.pts < SECOND {
            return false;
        }
        let changes = self
            .pixels
            .pixels()
            .zip(previous.pixels.pixels())
            .filter(|(a, b)| (0..3).any(|i| a[i].abs_diff(b[i]) >= 30))
            .count();
        let fraction = changes as f32 / (self.pixels.width() * self.pixels.height()) as f32;
        // A slide with a new title can be mostly unchanged white space. Ignore pointer-sized motion.
        fraction >= 0.18
            || (fraction >= 0.015 && !self.words.is_empty() && self.words != previous.words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;
    use redb::backends::InMemoryBackend;

    #[test]
    fn simultaneous_hits_keep_source_and_pts_but_identical_neighbors_coalesce() -> Result<()> {
        let index =
            Catalog::initialize(Database::builder().create_with_backend(InMemoryBackend::new())?)?;
        let tx = index.0.begin_write()?;
        {
            let mut table = tx.open_table(TEXT)?;
            for (id, pts, text) in [
                (1, 5, "Tidal\nPower"),
                (1, 13, "tidal power"),
                (1, 24, ""),
                (1, 58, "Tidal Power"),
                (2, 58, "Tidal Power"),
            ] {
                table.insert((id, pts), text)?;
            }
        }
        tx.commit()?;
        let found = index.search("TIDAL  power", None, 0, || false)?;
        assert_eq!(
            found
                .items
                .iter()
                .map(|h| (h.id, h.pts))
                .collect::<Vec<_>>(),
            [(1, 5), (1, 58), (2, 58)]
        );
        assert_eq!(index.search("Tidal", Some(2), 0, || false)?.total, 1);
        index.remove(1)?;
        assert_eq!(index.search("tidal", None, 0, || false)?.total, 1);
        Ok(())
    }

    #[test]
    fn pointer_motion_is_not_a_chapter_but_visual_cuts_are() {
        let mut image = RgbImage::from_pixel(192, 108, Rgb([240; 3]));
        let start = Signature::new(&image, "Opening", 0);
        image[(60, 30)] = Rgb([0; 3]);
        assert!(!Signature::new(&image, "Opening", 2 * SECOND).is_cut(&start));
        image.as_mut().fill(0);
        assert!(Signature::new(&image, "Opening", 2 * SECOND).is_cut(&start));
    }
}
