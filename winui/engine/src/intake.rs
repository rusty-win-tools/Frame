use super::{Progress, local};
use anyhow::{Context, Result, ensure};
use rusty_frame_engine::{media::Runtime, subtitles::Track};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::Ordering::Relaxed,
};

const MAX_VIDEOS: usize = 2048;
const MAX_BYTES: u64 = 512 * 1024_u64.pow(3);
const MAX_ENTRIES: usize = 100_000;
pub(super) const PLACEHOLDER_OR_LINK: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000;

pub(super) fn supported(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        [
            "mp4", "mov", "m4v", "avi", "wmv", "mkv", "webm", "mpg", "mpeg", "m2ts",
        ]
        .iter()
        .any(|kind| ext.eq_ignore_ascii_case(kind))
    })
}

fn validate(path: &Path) -> Result<fs::Metadata> {
    local(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() || meta.is_dir(),
        "Select a local video or folder"
    );
    ensure!(
        !meta.is_file() || (1..=MAX_BYTES).contains(&meta.len()),
        "Choose a non-empty video up to 512 GiB"
    );
    Ok(meta)
}

fn review(paths: &[PathBuf]) -> Result<Value> {
    ensure!(
        (1..=256).contains(&paths.len()),
        "Choose 1–256 local videos or folders, or a single subtitle track"
    );
    let mut folders = 0;
    for path in paths {
        let meta = validate(path).with_context(|| format!("Cannot add {}", path.display()))?;
        if meta.is_dir() {
            ensure!(
                path.canonicalize()?.parent().is_some(),
                "Choose a specific folder, not an entire drive"
            );
            folders += 1;
        } else if paths.len() == 1
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("srt") || e.eq_ignore_ascii_case("vtt"))
        {
            ensure!(meta.len() <= 8 << 20, "Use a subtitle file up to 8 MiB");
            return Ok(json!({"subtitle":true,"folders":0}));
        } else {
            ensure!(
                supported(path),
                "Choose supported video files or folders. Import a single SRT or VTT separately."
            );
        }
    }
    Ok(json!({"subtitle":false,"folders":folders}))
}

pub(super) fn inspect(paths: &[PathBuf]) -> Result<Value> {
    let report = review(paths)?;
    if report["subtitle"] == true {
        Track::import(&paths[0])?;
    } else if report["folders"].as_u64() != Some(paths.len() as u64) {
        let runtime = Runtime::start()?;
        for path in paths.iter().filter(|path| !path.is_dir()) {
            runtime
                .open(path)
                .with_context(|| format!("Cannot read a video stream in {}", path.display()))?;
        }
    }
    Ok(report)
}

pub(super) fn videos(paths: &[PathBuf]) -> Result<()> {
    ensure!(
        (1..=MAX_VIDEOS).contains(&paths.len()),
        "Choose 1–{MAX_VIDEOS} videos"
    );
    for path in paths {
        ensure!(
            supported(path) && validate(path)?.is_file(),
            "Choose a supported offline video: {}",
            path.display()
        );
    }
    Ok(())
}

pub(super) fn discover(paths: Vec<PathBuf>, recursive: bool, progress: &Progress) -> Result<Value> {
    ensure!(
        review(&paths)?["subtitle"] == false,
        "Import a single SRT or VTT separately"
    );
    let mut files = BTreeMap::new();
    let mut dirs = HashSet::new();
    let mut pending = paths;
    let mut visited = 0;
    let mut omitted = 0;
    let mut issues = Vec::new();
    while let Some(path) = pending.pop() {
        if progress.stop.load(Relaxed) {
            return Ok(json!({"cancelled":true}));
        }
        if validate(&path)?.is_file() {
            ensure!(
                supported(&path),
                "Not a supported video: {}",
                path.display()
            );
            files
                .entry(path.to_string_lossy().to_lowercase())
                .or_insert(path);
            ensure!(
                files.len() <= MAX_VIDEOS,
                "Over {MAX_VIDEOS} videos. Review a smaller folder."
            );
            continue;
        }
        let real = fs::canonicalize(&path)?;
        if !dirs.insert(real) {
            continue;
        }
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(err) => {
                omitted += 1;
                if issues.len() < 100 {
                    issues.push(format!("{}: {err}", path.display()));
                }
                continue;
            }
        };
        for entry in entries {
            visited += 1;
            ensure!(
                visited <= MAX_ENTRIES,
                "Over {MAX_ENTRIES} folder entries. Review a smaller selection."
            );
            if visited % 100 == 1
                && !progress.report(format!("Reviewing {visited} folder entries"), 0.)
            {
                return Ok(json!({"cancelled":true}));
            }
            let candidate =
                entry.and_then(|item| Ok((item.path(), fs::symlink_metadata(item.path())?)));
            match candidate {
                Ok((child, meta)) if meta.file_attributes() & PLACEHOLDER_OR_LINK != 0 => {
                    omitted += 1;
                    if issues.len() < 100 {
                        issues.push(format!(
                            "Skipped link or offline entry: {}",
                            child.display()
                        ));
                    }
                }
                Ok((child, meta)) if meta.is_dir() && recursive => pending.push(child),
                Ok((child, meta)) if meta.is_file() && supported(&child) => {
                    if (1..=MAX_BYTES).contains(&meta.len()) && crate::store::local(&child) {
                        pending.push(child);
                    } else {
                        omitted += 1;
                        if issues.len() < 100 {
                            issues.push(format!(
                                "Empty, oversized or unsupported path: {}",
                                child.display()
                            ));
                        }
                    }
                }
                Err(err) => {
                    omitted += 1;
                    if issues.len() < 100 {
                        issues.push(format!("{}: {err}", path.display()));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(json!({"paths":files.into_values().collect::<Vec<_>>(), "omitted":omitted, "issues":issues}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_rejects_disguised_files_before_replacing_an_input_list() -> Result<()> {
        let dir = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let video = dir.path().join("not-video.mp4");
        let subtitle = dir.path().join("draft.vtt");
        fs::write(&video, b"not media")?;
        fs::write(&subtitle, b"not timed captions")?;
        assert!(inspect(&[dir.path().to_owned(), video]).is_err());
        assert!(inspect(std::slice::from_ref(&subtitle)).is_err());
        fs::write(&subtitle, b"WEBVTT\n\n00:01.000 --> 00:02.000\nA cue")?;
        assert_eq!(inspect(&[subtitle])?["subtitle"], true);
        assert_eq!(inspect(&[dir.path().to_owned()])?["folders"], 1);
        Ok(())
    }

    #[test]
    fn review_requires_a_valid_whole_selection_and_scan_respects_depth_and_cancel() -> Result<()> {
        let dir = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let nested = dir.path().join("nested");
        fs::create_dir(&nested)?;
        let movie = dir.path().join("sample.MP4");
        let other = nested.join("clip.webm");
        let unrelated = dir.path().join("notes.txt");
        let subtitle = dir.path().join("captions.srt");
        for path in [&movie, &other, &unrelated, &subtitle] {
            fs::write(path, b"synthetic inventory entry")?;
        }
        assert!(review(&[movie.clone(), unrelated]).is_err());
        assert!(review(&[movie.clone(), subtitle.clone()]).is_err());
        assert_eq!(review(&[subtitle])?["subtitle"], true);
        let inputs = vec![dir.path().to_owned(), movie.clone()];
        assert_eq!(review(&inputs)?["folders"], 1);
        let status = Progress::default();
        assert_eq!(
            discover(inputs.clone(), false, &status)?["paths"],
            json!([movie])
        );
        assert_eq!(
            discover(inputs.clone(), true, &status)?["paths"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        status.stop.store(true, Relaxed);
        assert_eq!(discover(inputs, true, &status)?["cancelled"], true);
        Ok(())
    }
}
