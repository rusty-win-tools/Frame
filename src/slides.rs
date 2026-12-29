use crate::{
    catalog::{Video, timestamp},
    media::Runtime,
};
use anyhow::{Context, Result, ensure};
use image::{ImageEncoder, RgbImage, codecs::png::PngEncoder};
use std::{fs, io::Write, path::Path};

pub fn name(video: &Video, pts: i64) -> String {
    let stem = video.path.file_stem().unwrap_or_default().to_string_lossy();
    format!("{stem} - {}.png", timestamp(pts).replace(':', "-"))
}

fn save(path: &Path, image: &RgbImage) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("png")),
        "Choose a .png filename"
    );
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes).write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    let mut file = fs::File::create_new(path).with_context(|| {
        format!(
            "Choose an unused filename in a writable folder. Cannot create {}",
            path.display()
        )
    })?;
    if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error).context("Writing the slide");
    }
    Ok(())
}

pub fn capture(video: &Video, pts: i64, path: &Path) -> Result<()> {
    video.check_source()?;
    let runtime = Runtime::start()?;
    let mut decoder = runtime.open(&video.path)?;
    decoder.seek(pts, || false)?;
    save(path, &decoder.image()?)
}

pub fn export(
    video: &Video,
    times: &[i64],
    folder: &Path,
    mut cancelled: impl FnMut(usize) -> bool,
) -> Result<usize> {
    video.check_source()?;
    ensure!(folder.is_dir(), "Choose an existing output folder");
    let runtime = Runtime::start()?;
    let mut decoder = runtime.open(&video.path)?;
    for (i, &pts) in times.iter().enumerate() {
        if cancelled(i) {
            return Ok(i);
        }
        let result = decoder.seek(pts, || cancelled(i));
        if cancelled(i) {
            return Ok(i);
        }
        result?;
        save(&folder.join(name(video, pts)), &decoder.image()?)
            .with_context(|| format!("Stopped after {i} slide(s)"))?;
    }
    Ok(times.len())
}
