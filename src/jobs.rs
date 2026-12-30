use anyhow::{Context as _, Result};
use frame::{
    catalog::{Catalog, Video, timestamp},
    media::Runtime,
    ocr::Reader,
};
use pulse_ui::{Latest, egui::Context};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use walkdir::WalkDir;

pub const EXTENSIONS: &[&str] = &[
    "mp4", "mov", "m4v", "avi", "wmv", "mkv", "webm", "mpg", "mpeg", "m2ts",
];

pub struct Task<T> {
    flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<T>>>,
}

impl<T: Send + 'static> Task<T> {
    pub fn start(
        ctx: &Context,
        name: &str,
        run: impl FnOnce(&AtomicBool) -> Result<T> + Send + 'static,
    ) -> Result<Self> {
        let flag = Arc::new(AtomicBool::new(false));
        let stop = flag.clone();
        let ctx = ctx.clone();
        let thread = thread::Builder::new().name(name.into()).spawn(move || {
            let result = run(&stop);
            ctx.request_repaint();
            result
        })?;
        Ok(Self {
            flag,
            thread: Some(thread),
        })
    }

    pub fn poll(task: &mut Option<Self>, ctx: &Context) -> Option<Result<T>> {
        if !task.as_ref()?.thread.as_ref()?.is_finished() {
            ctx.request_repaint_after(Duration::from_millis(150));
            return None;
        }
        let thread = task.take()?.thread.take()?;
        Some(
            thread
                .join()
                .ok()
                .context("Background task stopped unexpectedly")
                .and_then(|r| r),
        )
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    pub fn join_on_exit(mut self) {
        self.cancel();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Release);
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }
}

#[derive(Clone)]
pub struct ScanOptions {
    pub language: String,
    pub step_ms: u32,
    pub recursive: bool,
    pub force: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            language: String::new(),
            step_ms: 1000,
            recursive: true,
            force: false,
        }
    }
}

pub struct Status {
    pub label: String,
    pub detail: String,
    pub fraction: f32,
}

#[derive(Default)]
pub struct Report {
    pub summary: String,
    pub issues: Vec<String>,
    pub videos: Option<Vec<Video>>,
    pub subtitles: Option<crate::app::SubtitleUpdate>,
}

fn supported(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| EXTENSIONS.iter().any(|ext| s.eq_ignore_ascii_case(ext)))
}

fn discover(
    roots: Vec<PathBuf>,
    recursive: bool,
    flag: &AtomicBool,
    issues: &mut Vec<String>,
) -> Vec<PathBuf> {
    let mut paths = HashSet::new();
    for root in roots {
        let depth = if recursive { usize::MAX } else { 1 };
        for entry in WalkDir::new(&root)
            .follow_links(false)
            .follow_root_links(false)
            .max_depth(depth)
        {
            if flag.load(Ordering::Acquire) {
                return Vec::new();
            }
            match entry {
                Ok(file) if file.file_type().is_file() && supported(file.path()) => {
                    paths.insert(file.into_path());
                }
                Ok(file) if file.depth() == 0 && !file.file_type().is_dir() => {
                    issues.push(format!("Not a supported video: {}", file.path().display()));
                }
                Ok(_) => {}
                Err(e) => issues.push(e.to_string()),
            }
        }
    }
    let mut paths = paths.into_iter().collect::<Vec<_>>();
    paths.sort();
    paths
}

pub fn scan(
    db: &Catalog,
    roots: Vec<PathBuf>,
    options: ScanOptions,
    status: &Latest<Status>,
    flag: &AtomicBool,
) -> Result<Report> {
    let runtime = Runtime::start()?;
    let reader = Reader::new(&options.language)?;
    let language = reader.tag()?;
    let mut issues = Vec::new();
    let files = discover(roots, options.recursive, flag, &mut issues);
    let cancelled = || flag.load(Ordering::Acquire);
    if files.is_empty() && !cancelled() {
        issues.push(
            "No supported video files found. Choose an offline video such as an H.264 MP4.".into(),
        );
    }
    let existing = db
        .videos()?
        .into_iter()
        .map(|v| (v.path.clone(), v))
        .collect::<HashMap<_, _>>();
    let (mut indexed, mut unchanged) = (0, 0);
    for (i, path) in files.iter().enumerate() {
        if cancelled() {
            break;
        }
        if !options.force
            && let Some(video) = existing.get(path)
            && video.step_ms == options.step_ms
            && video.language == language
            && video.check_source().is_ok()
        {
            unchanged += 1;
            continue;
        }
        let label = format!(
            "{} of {}   •   {}",
            i + 1,
            files.len(),
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        status.post(Status {
            label: label.clone(),
            detail: "Opening video…".into(),
            fraction: i as f32 / files.len() as f32,
        });
        let mut last = Instant::now();
        let result = db.index(path, &runtime, &reader, options.step_ms, |progress| {
            if last.elapsed() >= Duration::from_millis(180) {
                last = Instant::now();
                status.post(Status {
                    label: label.clone(),
                    detail: format!(
                        "{} / {}   •   {} samples   •   {} with text   •   {} chapters",
                        timestamp(progress.pts),
                        timestamp(progress.duration),
                        progress.samples,
                        progress.readable,
                        progress.chapters
                    ),
                    fraction: (i as f32 + progress.pts as f32 / progress.duration as f32)
                        / files.len() as f32,
                });
            }
            !cancelled()
        });
        match result {
            Ok(Some(v)) => {
                indexed += 1;
                if v.readable == 0 {
                    issues.push(format!("{}: no readable text. Try a different OCR language or shorter interval. Visual chapters are available.", path.display()));
                }
            }
            Ok(None) => break,
            Err(e) => issues.push(format!("{}: {e:#}", path.display())),
        }
    }
    let state = if cancelled() { "Cancelled" } else { "Finished" };
    Ok(Report {
        summary: format!(
            "{state}   •   {indexed} indexed   •   {unchanged} unchanged   •   {} issues",
            issues.len()
        ),
        issues,
        videos: Some(db.videos()?),
        subtitles: None,
    })
}
