use crate::{
    catalog::Catalog,
    media::{Runtime, SECOND},
    ocr::Reader,
    slides,
};
use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::Result;
use std::{
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows::{
    Win32::Media::MediaFoundation::*,
    core::{GUID, PCWSTR},
};

const W: u32 = 640;
const H: u32 = 352;
const FPS: u32 = 4;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Result<Self> {
        let root = std::env::current_dir()?.join("target");
        fs::create_dir_all(&root)?;
        let path = root.join(format!("frame-native-{}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slide(title: &str, bg: u8) -> Result<Vec<u8>> {
    let font = fs::read(Path::new(&std::env::var_os("WINDIR").unwrap()).join(r"Fonts\arial.ttf"))?;
    let face = FontRef::try_from_slice(&font)?;
    let scaled = face.as_scaled(52.);
    let mut data = vec![bg; (W * H * 4) as usize];
    let mut x = 60.;
    for ch in title.chars() {
        let glyph = face
            .glyph_id(ch)
            .with_scale_and_position(52., point(x, 160.));
        x += scaled.h_advance(glyph.id);
        if let Some(shape) = face.outline_glyph(glyph) {
            let at = shape.px_bounds().min;
            shape.draw(|x, y, coverage| {
                let index = ((H - 1 - (at.y as u32 + y)) * W + at.x as u32 + x) as usize * 4;
                data[index..index + 3].fill(((1. - coverage) * f32::from(bg)) as u8);
            });
        }
    }
    Ok(data)
}

fn format(subtype: &GUID) -> Result<IMFMediaType> {
    unsafe {
        let ty = MFCreateMediaType()?;
        ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        ty.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        ty.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as _)?;
        ty.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(W) << 32) | u64::from(H))?;
        ty.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(FPS) << 32) | 1)?;
        ty.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
        Ok(ty)
    }
}

// A silent, generated H.264 file. Neither its path nor an audio track contains the search term.
fn encode(path: &Path) -> Result<()> {
    let output: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let first = slide("Initial heading", 255)?;
    let second = slide("Volcano research", 170)?;
    unsafe {
        let writer = MFCreateSinkWriterFromURL(PCWSTR(output.as_ptr()), None, None)?;
        let h264 = format(&MFVideoFormat_H264)?;
        h264.SetUINT32(&MF_MT_AVG_BITRATE, 1_000_000)?;
        let stream = writer.AddStream(&h264)?;
        let rgb = format(&MFVideoFormat_RGB32)?;
        writer.SetInputMediaType(stream, &rgb, None)?;
        writer.BeginWriting()?;
        for frame in 0..12 {
            let data = if frame < 6 { &first } else { &second };
            let buffer = MFCreateMemoryBuffer(data.len() as _)?;
            let mut dst = null_mut();
            buffer.Lock(&mut dst, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as _)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(frame * SECOND / i64::from(FPS))?;
            sample.SetSampleDuration(SECOND / i64::from(FPS))?;
            writer.WriteSample(stream, &sample)?;
        }
        writer.Finalize()?;
    }
    Ok(())
}

#[test]
#[ignore = "Needs the Windows H.264 encoder/decoder and en-US OCR language pack"]
fn decode_and_seek_generated_video_with_real_ocr() -> Result<()> {
    let fixture = Fixture::new()?;
    let runtime = Runtime::start()?;
    let path = fixture.0.join("slides.mp4");
    encode(&path)?;
    let ocr = Reader::new("en-US")?;
    let mut decoder = runtime.open(&path)?;
    assert_eq!(decoder.advance()?, Some(0));
    let initial = ocr.read(&decoder.image()?)?;
    assert!(initial.to_lowercase().contains("initial"), "{initial:?}");
    let pts = decoder.seek(SECOND * 3 / 2, || false)?;
    assert_eq!(pts, SECOND * 3 / 2);
    let second = ocr.read(&decoder.image()?)?;
    assert!(second.to_lowercase().contains("volcano"), "{second:?}");
    drop(decoder);

    let db = fixture.0.join("local.redb");
    let index = Catalog::open(&db)?;
    let video = index.index(&path, &runtime, &ocr, 500, |_| true)?.unwrap();
    assert_eq!((video.samples, video.chapters), (6, 2));
    assert!(
        index
            .index(&path, &runtime, &ocr, 500, |p| p.samples == 0)?
            .is_none()
    );
    drop(index);
    let reopened = Catalog::open(&db)?;
    let hits = reopened.search("VOLCANO", None, 0, || false)?;
    assert_eq!(hits.items.len(), 1);
    assert_eq!(hits.items[0].pts, pts);
    assert!(
        reopened
            .search("slides.mp4", None, 0, || false)?
            .items
            .is_empty()
    );
    let chapters = reopened.chapters(video.id, 0)?;
    assert_eq!(chapters.items[1].hit.pts, pts);
    assert_eq!(chapters.items[1].thumbnail.width(), 240);
    let png = fixture.0.join("picked.png");
    slides::capture(&video, pts, &png)?;
    let frame = image::open(&png)?.into_rgb8();
    assert_eq!(frame.dimensions(), (W, H));
    assert!(ocr.read(&frame)?.to_lowercase().contains("volcano"));
    assert!(slides::capture(&video, 0, &png).is_err());
    let times = reopened.chapter_times(video.id)?;
    assert_eq!(slides::export(&video, &times, &fixture.0, |_| false)?, 2);
    reopened.remove(video.id)?;
    assert!(path.exists());
    assert!(
        reopened
            .search("volcano", None, 0, || false)?
            .items
            .is_empty()
    );
    assert!(reopened.chapter_times(video.id)?.is_empty());
    Ok(())
}
