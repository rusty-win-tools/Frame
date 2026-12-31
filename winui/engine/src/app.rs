#[path = "intake.rs"]
mod intake;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::codecs::jpeg::JpegEncoder;
use rusty_frame_engine::{
    catalog::{Catalog, Hit, PAGE_SIZE, Video, fit, timestamp},
    media::{Decoder, Runtime, SECOND},
    ocr, slides, speech,
    subtitles::{Format, Source, Track},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
};
use windows::{Win32::Storage::FileSystem::GetDriveTypeW, core::HSTRING};

#[derive(Default)]
pub struct Engine {
    db: Option<Arc<Catalog>>,
    job: Option<Job>,
}

#[derive(Default)]
struct Progress {
    stop: AtomicBool,
    message: Mutex<(String, f32)>,
}

impl Progress {
    fn report(&self, label: String, percent: f32) -> bool {
        *self.message.lock().unwrap() = (label, percent.clamp(0., 100.));
        !self.stop.load(Relaxed)
    }
}

struct Job {
    progress: Arc<Progress>,
    thread: JoinHandle<Result<Value>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.progress.stop.store(true, Relaxed);
            let _ = job.thread.join();
        }
    }
}

fn local(path: &Path) -> Result<()> {
    ensure!(
        crate::store::local(path) && path.to_string_lossy().as_bytes().get(2) == Some(&b'\\'),
        "Choose an absolute local path"
    );
    let root = HSTRING::from(&path.to_string_lossy()[..3]);
    ensure!(
        matches!(unsafe { GetDriveTypeW(&root) }, 2 | 3 | 5 | 6),
        "Network drives are not supported"
    );
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part);
        match part {
            Component::Prefix(_) | Component::RootDir => {}
            Component::Normal(_) => ensure!(
                fs::symlink_metadata(&current)?.file_attributes() & intake::PLACEHOLDER_OR_LINK
                    == 0,
                "Choose offline files and folders without links or placeholders"
            ),
            _ => bail!("Use a full local path without parent components"),
        }
    }
    let real = fs::canonicalize(path).context("The file or folder is not available on this PC")?;
    ensure!(
        matches!(real.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_))),
        "Network and device paths are not supported"
    );
    Ok(())
}

fn path_from(request: &Value) -> Result<PathBuf> {
    let path = PathBuf::from(request["path"].as_str().context("Choose a local file")?);
    local(&path)?;
    ensure!(path.is_file(), "Choose a regular file");
    Ok(path)
}

fn video_path(request: &Value) -> Result<PathBuf> {
    let path = path_from(request)?;
    intake::videos(std::slice::from_ref(&path))?;
    Ok(path)
}

fn output_folder(request: &Value) -> Result<PathBuf> {
    let folder = PathBuf::from(
        request["folder"]
            .as_str()
            .context("Choose a destination folder")?,
    );
    local(&folder)?;
    ensure!(folder.is_dir(), "Choose a writable local folder");
    Ok(folder)
}

fn describe(video: &Video) -> Value {
    let mut data = json!(video);
    data["name"] = json!(video.name());
    data["duration"] = json!(video.duration_ms());
    data["time"] = json!(timestamp(video.duration));
    data["interval"] = json!(video.step_ms);
    data
}

fn caption_data(track: Track, changed: bool) -> Value {
    json!({"label":track.source.label(),"track":track,"changed":changed})
}

fn hit_data(hit: Hit) -> Value {
    json!({"id":hit.id,"pts":hit.pts,"time":timestamp(hit.pts),"text":hit.text})
}

fn step(decoder: &mut Decoder<'_>, pts: i64, direction: i64) -> Result<i64> {
    let at = decoder.seek(pts, || false)?;
    match direction {
        0 => Ok(at),
        1 => {
            while let Some(next) = decoder.advance()? {
                if next > at {
                    return Ok(next);
                }
            }
            Ok(at)
        }
        -1 if at == 0 => Ok(at),
        -1 => {
            let previous = decoder.seek(at - 1, || false)?;
            if previous < at {
                return Ok(previous);
            }
            // Some codecs omit sample durations, so seeking between frames rounds up.
            let mut back = SECOND;
            let mut before = loop {
                let from = (at - back).max(0);
                let found = decoder.seek(from, || false)?;
                if found < at || from == 0 {
                    break found;
                }
                back = back.saturating_mul(2);
            };
            while let Some(next) = decoder.advance()? {
                if next >= at {
                    break;
                }
                before = next;
            }
            decoder.seek(before, || false)
        }
        _ => bail!("Choose the current, previous or next frame"),
    }
}

fn new_output(request: &Value, default: &str, extension: &str) -> Result<PathBuf> {
    let folder = output_folder(request)?;
    let stem = request["name"].as_str().unwrap_or(default).trim();
    let base = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    ensure!(
        !stem.is_empty()
            && stem.encode_utf16().count() <= 240
            && !stem.ends_with('.')
            && !stem.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            && !stem.chars().any(char::is_control)
            && !matches!(
                base.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            && !["COM", "LPT"].iter().any(|prefix| {
                base.strip_prefix(prefix).is_some_and(|number| {
                    matches!(
                        number,
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            }),
        "Choose a new file name without a folder or extension"
    );
    Ok(folder.join(format!("{stem}.{extension}")))
}

fn publish_captions(request: &Value, video: &Video, track: &Track) -> Result<Value> {
    let format = match request["format"].as_str() {
        Some("srt") => Format::Srt,
        Some("vtt") => Format::Vtt,
        _ => bail!("Select SRT or WebVTT"),
    };
    let default = format!(
        "{} - captions",
        video
            .path
            .file_stem()
            .context("Missing video name")?
            .to_string_lossy()
    );
    let output = new_output(request, &default, format.extension())?;
    track.export(&output, format, video.duration_ms())?;
    Ok(json!({"path":output}))
}

impl Engine {
    fn catalog(&mut self) -> Result<Arc<Catalog>> {
        if self.db.is_none() {
            self.db = Some(Arc::new(Catalog::open(
                &crate::data_dir()?.join("library.redb"),
            )?));
        }
        Ok(Arc::clone(self.db.as_ref().unwrap()))
    }

    fn start(
        &mut self,
        task: impl FnOnce(&Progress) -> Result<Value> + Send + 'static,
    ) -> Result<Value> {
        let progress = Arc::new(Progress::default());
        let worker = Arc::clone(&progress);
        let thread = thread::Builder::new()
            .name("Frame media".into())
            .spawn(move || task(&worker))?;
        self.job = Some(Job { progress, thread });
        Ok(json!({"done":false}))
    }

    fn progress(&mut self) -> Result<Value> {
        let job = self.job.as_ref().context("No job in progress")?;
        if !job.thread.is_finished() {
            let status = job.progress.message.lock().unwrap();
            return Ok(json!({"done":false,"label":status.0,"percent":status.1}));
        }
        let job = self.job.take().unwrap();
        let result = job
            .thread
            .join()
            .map_err(|_| anyhow::anyhow!("The media worker stopped unexpectedly"))?;
        if job.progress.stop.load(Relaxed)
            && !result
                .as_ref()
                .is_ok_and(|data| data.get("entries").is_some() || data.get("count").is_some())
        {
            return Ok(json!({"done":true,"result":{"cancelled":true}}));
        }
        Ok(json!({"done":true,"result":result?}))
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().context("Choose a command")?;
        if op == "progress" {
            return self.progress();
        }
        if op == "cancel" {
            if let Some(job) = &self.job {
                job.progress.stop.store(true, Relaxed);
            }
            return Ok(json!(true));
        }
        if op == "languages" {
            return Ok(json!(ocr::languages()?));
        }
        if op == "location" {
            return Ok(json!(crate::data_dir()?.join("library.redb")));
        }
        ensure!(self.job.is_none(), "Wait for the active job or cancel it");
        if matches!(op, "review" | "discover") {
            let paths: Vec<PathBuf> = serde_json::from_value(request["paths"].clone())?;
            if op == "review" {
                ensure!(
                    request["handoff"] != true || paths.len() <= 64,
                    "Review up to 64 startup or Workset paths"
                );
                return intake::inspect(&paths);
            }
            ensure!(
                request["confirmed"] == true,
                "Approve the folder selection before reviewing its contents"
            );
            let recursive = request["recursive"] == true;
            return self.start(move |progress| intake::discover(paths, recursive, progress));
        }
        if op == "parse_clock" {
            return Ok(json!(
                rusty_frame_engine::subtitles::parse_clock(
                    request["time"].as_str().context("Enter a timestamp")?
                )
                .context("Use HH:MM:SS.mmm")?
            ));
        }
        ensure!(
            !matches!(
                op,
                "link" | "index" | "remove" | "capture" | "slides" | "ocr" | "speech" | "import"
            ) || request["confirmed"] == true,
            "Review and confirm this selection before continuing"
        );
        let db = self.catalog()?;
        let id = request["id"].as_u64();
        let selected = || -> Result<Video> {
            let id = id.context("Choose a video in the library")?;
            db.videos()?
                .into_iter()
                .find(|video| video.id == id)
                .context("The selected video is no longer in the library")
        };
        let offset = request["offset"].as_u64().unwrap_or_default() as usize;
        match op {
            "library" => Ok(json!(db.videos()?.iter().map(describe).collect::<Vec<_>>())),
            "link" => {
                let path = video_path(request)?;
                Ok(describe(&db.link_video(&path, &Runtime::start()?)?))
            }
            "index" => {
                let step = u32::try_from(
                    request["interval"]
                        .as_u64()
                        .context("Choose a sample interval")?,
                )?;
                ensure!(
                    (100..=60000).contains(&step),
                    "Choose an interval from 100 to 60,000 ms"
                );
                let paths: Vec<PathBuf> = if request["paths"].is_array() {
                    serde_json::from_value(request["paths"].clone())?
                } else {
                    vec![video_path(request)?]
                };
                intake::videos(&paths)?;
                let language = request["language"].as_str().unwrap_or_default().to_owned();
                ensure!(
                    language.len() <= 128
                        && language
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                    "Select an installed OCR language"
                );
                let force = request["force"] == true;
                self.start(move |progress| {
                    let runtime = Runtime::start()?;
                    let reader = ocr::Reader::new(&language)?;
                    let tag = reader.tag()?;
                    let existing = db.videos()?.into_iter().map(|v|(v.path.clone(),v)).collect::<HashMap<_,_>>();
                    let mut entries = Vec::new();
                    let (mut indexed,mut skipped,mut failed) = (0,0,0);
                    let mut selected = None;
                    let percent = |i: usize, fraction: f32| 100. * (i as f32 + fraction) / paths.len() as f32;
                    for (i,path) in paths.iter().enumerate() {
                        let prefix = format!("{} / {} · {}", i + 1, paths.len(), path.file_name().unwrap_or_default().to_string_lossy());
                        if !progress.report(format!("{prefix} · Opening…"), percent(i,0.)) {
                            break;
                        }
                        if !force && let Some(video) = existing.get(path)
                            && video.language == tag && video.step_ms == step && video.check_source().is_ok() {
                            skipped += 1;
                            selected.get_or_insert(video.id);
                            entries.push(format!("Unchanged · {}",path.display()));
                            continue;
                        }
                        let mut last = None;
                        let result = db.index(path,&runtime,&reader,step,|p| {
                            if last != Some(p.samples) {
                                last = Some(p.samples);
                                progress.report(format!("{prefix} · {} · {} samples · {} with text · {} chapters",
                                    timestamp(p.pts),p.samples,p.readable,p.chapters),percent(i,p.pts as f32 / p.duration.max(1) as f32));
                            }
                            !progress.stop.load(Relaxed)
                        });
                        match result {
                            Ok(Some(video)) => {
                                selected.get_or_insert(video.id);
                                indexed += 1;
                                entries.push(format!("Indexed · {} / {} with text · {} chapters · {}",video.readable,video.samples,video.chapters,path.display()));
                                if video.readable == 0 {
                                    entries.push(format!("No readable text in {}. Try another OCR language or a shorter interval. Visual chapters are still available.", video.name()));
                                }
                            }
                            Ok(None) => break,
                            Err(e) => {
                                failed += 1;
                                entries.push(format!("Failed · {} · {e:#}",path.display()));
                            }
                        }
                    }
                    Ok(json!({"cancelled":progress.stop.load(Relaxed),"selected":selected,"indexed":indexed,
                        "skipped":skipped,"failed":failed,"entries":entries}))
                })
            }
            "remove" => {
                db.remove(selected()?.id)?;
                Ok(json!(true))
            }
            "source" => {
                let video = selected()?;
                local(&video.path)?;
                video.check_source()?;
                Ok(describe(&video))
            }
            "still" => {
                let video = selected()?;
                local(&video.path)?;
                video.check_source()?;
                let pts = request["pts"].as_i64().context("Select a frame")?;
                ensure!(
                    (0..video.duration).contains(&pts),
                    "Choose a time inside the video"
                );
                let runtime = Runtime::start()?;
                let mut decoder = runtime.open(&video.path)?;
                let at = step(
                    &mut decoder,
                    pts,
                    request["direction"].as_i64().unwrap_or(0),
                )?;
                let frame = decoder.image()?;
                let (width, height) = fit(&frame, 960, 540);
                let preview = image::imageops::thumbnail(&frame, width, height);
                let mut bytes = Vec::new();
                JpegEncoder::new_with_quality(&mut bytes, 88).encode_image(&preview)?;
                Ok(
                    json!({"pts":at,"time":timestamp(at),"width":frame.width(),"height":frame.height(),"image":STANDARD.encode(bytes)}),
                )
            }
            "search" => {
                let query = request["query"].as_str().unwrap_or_default();
                ensure!(
                    query.chars().count() <= 500,
                    "Use up to 500 search characters"
                );
                ensure!(
                    id.is_some() || !query.trim().is_empty(),
                    "Enter words or choose a single video to browse"
                );
                let page = db.search(query, id, offset, || false)?;
                Ok(
                    json!({"total":page.total,"size":PAGE_SIZE,"items":page.items.into_iter().map(hit_data).collect::<Vec<_>>()}),
                )
            }
            "chapters" => {
                let page = db.chapters(selected()?.id, offset)?;
                let mut items = Vec::new();
                for chapter in page.items {
                    let mut row = hit_data(chapter.hit);
                    let mut bytes = Vec::new();
                    JpegEncoder::new_with_quality(&mut bytes, 85)
                        .encode_image(&chapter.thumbnail)?;
                    row["thumbnail"] = json!(STANDARD.encode(bytes));
                    items.push(row);
                }
                Ok(json!({"total":page.total,"size":PAGE_SIZE,"items":items}))
            }
            "capture" => {
                let video = selected()?;
                local(&video.path)?;
                let pts = request["pts"].as_i64().context("Select a frame")?;
                ensure!(
                    (0..video.duration).contains(&pts),
                    "Choose a time inside the video"
                );
                let default = slides::name(&video, pts);
                let output = new_output(request, default.trim_end_matches(".png"), "png")?;
                slides::capture(&video, pts, &output)?;
                Ok(json!({"path":output}))
            }
            "slides" => {
                let video = selected()?;
                local(&video.path)?;
                let folder = output_folder(request)?;
                ensure!(
                    fs::read_dir(&folder)?.next().is_none(),
                    "Choose an empty output folder"
                );
                let times = db.chapter_times(video.id)?;
                ensure!(!times.is_empty(), "Index this video to find chapters first");
                self.start(move |progress| {
                    let count = slides::export(&video, &times, &folder, |i| {
                        !progress.report(
                            format!("Saving slide {} of {}", i + 1, times.len()),
                            100. * i as f32 / times.len() as f32,
                        )
                    })?;
                    Ok(json!({"cancelled":count<times.len(),"count":count}))
                })
            }
            "draft" => {
                let (track, changed) = db
                    .load_track(&selected()?)?
                    .unwrap_or_else(|| (Track::new(Source::Manual), false));
                Ok(caption_data(track, changed))
            }
            "ocr" => {
                let video = selected()?;
                self.start(move |progress| {
                    progress.report("Grouping screen readings into cues".into(), 0.);
                    let track = db.ocr_track(&video, || progress.stop.load(Relaxed))?;
                    Ok(caption_data(track, false))
                })
            }
            "speech" => {
                let video = selected()?;
                local(&video.path)?;
                self.start(move |progress| {
                    let track = speech::transcribe(&video, |label, fraction| {
                        progress.report(label.into(), fraction * 100.)
                    })?;
                    Ok(caption_data(track, false))
                })
            }
            "import" => {
                let video = selected()?;
                let path = path_from(request)?;
                self.start(move |progress| {
                    progress.report("Reading timed captions".into(), 0.);
                    let track = Track::import(&path)?;
                    track.validate(i64::MAX)?;
                    let changed = track
                        .cues
                        .iter()
                        .any(|cue| cue.end_ms > video.duration_ms());
                    Ok(caption_data(track, changed))
                })
            }
            "save" | "export" => {
                let video = selected()?;
                ensure!(
                    request["modified"] == json!(video)["modified"]
                        && request["size"].as_u64() == Some(video.size)
                        && request["duration"].as_i64() == Some(video.duration_ms())
                        && request["path"].as_str().map(Path::new) == Some(video.path.as_path()),
                    "This library entry has changed. Reopen the video and review the draft first."
                );
                let track: Track = serde_json::from_value(request["track"].clone())?;
                track.validate(video.duration_ms())?;
                if op == "save" {
                    ensure!(
                        !track.cues.is_empty() || request["confirmed"] == true,
                        "Confirm clearing the saved draft first"
                    );
                    db.save_track(&video, track)?;
                    Ok(json!(true))
                } else {
                    publish_captions(request, &video, &track)
                }
            }
            _ => bail!("Unknown Frame command"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unconfirmed_or_remote_scans_and_unscoped_browsing() -> Result<()> {
        let fixture = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let mut engine = Engine {
            db: Some(Arc::new(Catalog::open(&fixture.path().join("test.redb"))?)),
            job: None,
        };
        assert!(
            engine
                .handle(&json!({"op":"index","path":r"F:\fixture.mp4"}))
                .is_err()
        );
        assert!(engine.handle(&json!({"op":"index","confirmed":true,"interval":500,"path":r"\\server\clip.mp4"})).is_err());
        assert!(engine.handle(&json!({"op":"search","query":" "})).is_err());
        assert_eq!(
            engine.handle(&json!({"op":"search","query":"word"}))?["total"],
            0
        );
        assert!(engine.handle(&json!({"op":"remove","id":1})).is_err());
        for op in ["link", "capture", "slides", "import", "ocr", "speech"] {
            let error = engine.handle(&json!({"op":op,"id":1})).unwrap_err();
            assert!(error.to_string().contains("confirm"), "{op}: {error}");
        }
        let paths = vec![fixture.path(); 65];
        assert!(
            engine
                .handle(&json!({"op":"review","handoff":true,"paths":paths}))
                .is_err()
        );
        assert!(engine.job.is_none());
        Ok(())
    }

    #[test]
    fn cancellation_after_worker_completion_discards_draft_but_keeps_export_report() -> Result<()> {
        let mut engine = Engine::default();
        for result in [
            json!({"track":{"cues":[]}}),
            json!({"count":2,"cancelled":true}),
        ] {
            engine.start({
                let value = result.clone();
                move |_| Ok(value)
            })?;
            engine.handle(&json!({"op":"cancel"}))?;
            let reply = loop {
                let status = engine.handle(&json!({"op":"progress"}))?;
                if status["done"] == true {
                    break status["result"].clone();
                }
                std::thread::yield_now();
            };
            assert_eq!(reply["cancelled"], true);
            assert!(reply.get("track").is_none());
            assert_eq!(reply.get("count"), result.get("count"));
        }
        Ok(())
    }

    #[test]
    fn export_preserves_vtt_placement_without_overwriting() -> Result<()> {
        let fixture = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let video = serde_json::from_value(
            json!({"id":1,"path":fixture.path().join("Lecture.mp4"),"size":1,"modified":42,"language":"en","step_ms":500,"duration":30_000_000,"samples":2,"readable":2,"chapters":1}),
        )?;
        let mut track = Track::parse("1\n00:00:00,000 --> 00:00:02,000\nTitle", Format::Srt)?;
        track.cues[0].lift(20);
        let request = json!({"folder":fixture.path(),"format":"vtt"});
        for name in [
            r"..\captions",
            "NUL",
            "COM3.log",
            "title:subtitle",
            "sample.",
        ] {
            let invalid = json!({"folder":fixture.path(),"format":"srt","name":name});
            assert!(publish_captions(&invalid, &video, &track).is_err());
        }
        let saved = publish_captions(&request, &video, &track)?;
        let path = Path::new(saved["path"].as_str().unwrap());
        assert_eq!(Track::import(path)?.cues, track.cues);
        assert!(publish_captions(&request, &video, &track).is_err());
        assert_eq!(fs::read_dir(fixture.path())?.count(), 1);
        Ok(())
    }
}
