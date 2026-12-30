use crate::{
    catalog::Catalog,
    media::{Runtime, SECOND},
    ocr::Reader,
    slides, speech,
    subtitles::{Format, Source, Track},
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
    Win32::{
        Media::{
            MediaFoundation::*,
            Speech::{ISpVoice, SPF_IS_NOT_XML, SpVoice},
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, STREAM_SEEK_SET},
    },
    core::{GUID, PCWSTR, w},
};

const W: u32 = 640;
const H: u32 = 352;
const FPS: u32 = 4;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Result<Self> {
        let root = std::env::current_dir()?.join("target");
        fs::create_dir_all(&root)?;
        let path = root.join(format!(
            "frame-native-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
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

fn audio_format(subtype: &GUID, rate: u32) -> Result<IMFMediaType> {
    unsafe {
        let ty = MFCreateMediaType()?;
        ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        ty.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        ty.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        ty.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        ty.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)?;
        ty.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate)?;
        Ok(ty)
    }
}

fn sample(data: &[u8], frame: i64) -> Result<IMFSample> {
    unsafe {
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
        Ok(sample)
    }
}

fn encode(path: &Path, speech: Option<&[u8]>) -> Result<()> {
    let output: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let first = slide("Initial heading", 255)?;
    let second = slide("Volcano research", 170)?;
    unsafe {
        let writer = MFCreateSinkWriterFromURL(PCWSTR(output.as_ptr()), None, None)?;
        let h264 = format(&MFVideoFormat_H264)?;
        h264.SetUINT32(&MF_MT_AVG_BITRATE, 1_000_000)?;
        let stream = writer.AddStream(&h264)?;
        let audio = if speech.is_some() {
            let audio = writer.AddStream(&audio_format(&MFAudioFormat_AAC, 16000)?)?;
            let pcm = audio_format(&MFAudioFormat_PCM, 192000)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            writer.SetInputMediaType(audio, &pcm, None)?;
            Some(audio)
        } else {
            None
        };
        let rgb = format(&MFVideoFormat_RGB32)?;
        writer.SetInputMediaType(stream, &rgb, None)?;
        writer.BeginWriting()?;
        for frame in 0..if audio.is_some() { 28 } else { 12 } {
            let data = if frame < 6 { &first } else { &second };
            writer.WriteSample(stream, &sample(data, frame)?)?;
            if let (Some(audio), Some(speech)) = (audio, speech) {
                // Expand 16 kHz mono to 48 kHz stereo, with one second of leading silence.
                let mut packet = vec![0; 192000 / FPS as usize];
                if frame >= i64::from(FPS) {
                    let index = (frame as usize - FPS as usize) * packet.len() / 6;
                    for (i, value) in packet.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        let start = index + i / 6 * 2;
                        if let Some(src) = speech.get(start..start + 2) {
                            value.copy_from_slice(src);
                        }
                    }
                }
                writer.WriteSample(audio, &sample(&packet, frame)?)?;
            }
        }
        writer.Finalize()?;
    }
    Ok(())
}

#[test]
#[ignore = "Requires Windows H.264/AAC and installed Microsoft desktop SAPI voice and recognizer"]
fn transcribe_generated_video_audio_without_ocr() -> Result<()> {
    let fixture = Fixture::new()?;
    let runtime = Runtime::start()?;
    let audio = speech::speech_stream(&[])?;
    let mut data = vec![0; 16000 * 2 * 6];
    unsafe {
        let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_INPROC_SERVER)?;
        voice.SetOutput(&audio, false)?;
        voice.Speak(
            w!("The weather is sunny today. Please open the window."),
            SPF_IS_NOT_XML.0 as u32,
            None,
        )?;
        audio.Seek(0, STREAM_SEEK_SET, None)?;
        let mut count = 0;
        audio
            .Read(
                data.as_mut_ptr().cast(),
                data.len() as u32,
                Some(&mut count),
            )
            .ok()?;
        data.truncate(count as usize);
    }
    let path = fixture.0.join("speech.mp4");
    encode(&path, Some(&data))?;
    let db = Catalog::open(&fixture.0.join("speech.redb"))?;
    let video = db.link_video(&path, &runtime)?;
    assert_eq!(video.samples, 0);
    let track = speech::transcribe(&video, |_, _| true)?;
    assert_eq!(track.source, Source::Speech);
    assert!(!track.cues.is_empty());
    let cue = &track.cues[0];
    assert!(
        cue.start_ms >= 500 && cue.end_ms > cue.start_ms + 100,
        "{cue:?}"
    );
    assert!(!cue.text.to_lowercase().contains("volcano"));
    Ok(())
}

#[test]
#[ignore = "Needs the Windows H.264 encoder/decoder and en-US OCR language pack"]
fn decode_and_seek_generated_video_with_real_ocr() -> Result<()> {
    let fixture = Fixture::new()?;
    let runtime = Runtime::start()?;
    let path = fixture.0.join("slides.mp4");
    encode(&path, None)?;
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
    let linked = index.link_video(&path, &runtime)?;
    let video = index.index(&path, &runtime, &ocr, 500, |_| true)?.unwrap();
    assert_eq!(video.id, linked.id);
    assert_eq!((video.samples, video.chapters), (6, 2));
    let mut track = index.ocr_track(&video, || false)?;
    assert_eq!(track.source, Source::Screen);
    assert_eq!((track.cues[0].end_ms, track.cues[1].start_ms), (1500, 1500));
    track.cues[1].text = "Edited subtitle".into();
    track.cues[1].lift(20);
    index.save_track(&video, track.clone())?;
    for format in [Format::Srt, Format::Vtt] {
        let output = fixture.0.join(format!("captions.{}", format.extension()));
        track.export(&output, format, video.duration_ms())?;
        assert!(track.export(&output, format, video.duration_ms()).is_err());
        let imported = Track::import(&output)?;
        assert_eq!(imported.cues[1].start_ms, 1500);
        assert_eq!(imported.cues[1].text, "Edited subtitle");
        if format == Format::Vtt {
            assert_eq!(imported.cues, track.cues);
        }
    }
    assert!(
        index
            .index(&path, &runtime, &ocr, 500, |p| p.samples == 0)?
            .is_none()
    );
    drop(index);
    let reopened = Catalog::open(&db)?;
    assert_eq!(reopened.load_track(&video)?, Some((track, false)));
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
