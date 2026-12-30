use crate::{
    catalog::Video,
    media::{Runtime, SECOND},
    subtitles::{Cue, MAX_CUES, Source, TICKS_PER_MS, Track},
};
use anyhow::{Context, Result, ensure};
use std::{
    path::Path,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Media::{
            Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX},
            MediaFoundation::*,
            Speech::*,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, STREAM_SEEK_SET,
            StructuredStorage::CreateStreamOnHGlobal,
        },
    },
    core::{GUID, HRESULT, Interface, PCWSTR, PWSTR, w},
};

const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const RATE: usize = 16_000;
const HELP: &str = "Local dictation requires an installed Microsoft desktop SAPI recognizer. Check Windows speech language options or import SRT/WebVTT instead.";

pub fn transcribe(video: &Video, mut progress: impl FnMut(&str, f32) -> bool) -> Result<Track> {
    video.check_source()?;
    ensure!(
        video.duration <= 3600 * SECOND,
        "Local speech supports videos up to one hour. For longer videos, import subtitles."
    );
    let runtime = Runtime::start()?;
    let recognizer = local_recognizer().context(HELP)?;
    let pcm = decode(&runtime, &video.path, video.duration, |fraction| {
        progress("Decoding the first audio track", fraction * 0.25)
    })?;
    video.check_source()?;
    let stream = speech_stream(&pcm)?;
    drop(pcm);
    let result = recognize(&recognizer, &stream, video.duration_ms(), |fraction| {
        progress("Recognizing speech on this PC", 0.25 + fraction * 0.75)
    });
    let _ = unsafe { recognizer.SetRecoState(SPRST_INACTIVE_WITH_PURGE) };
    result
}

fn decode(
    runtime: &Runtime,
    path: &Path,
    duration: i64,
    mut progress: impl FnMut(f32) -> bool,
) -> Result<Vec<i16>> {
    let reader = runtime.source_reader(path)?;
    let limit = (duration * RATE as i64 / SECOND) as usize;
    let mut pcm = Vec::new();
    unsafe {
        reader
            .SetStreamSelection(AUDIO, true)
            .context("No readable audio track in this video")?;
        let requested = MFCreateMediaType()?;
        requested.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        requested.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        requested.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        reader.SetCurrentMediaType(AUDIO, None, &requested)
            .context("Windows cannot decode this audio as 16-bit PCM. Check the audio codec or import subtitles.")?;
        let ty = reader.GetCurrentMediaType(AUDIO)?;
        let rate = ty.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)? as usize;
        let channels = ty.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as usize;
        ensure!(
            ty.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_PCM
                && ty.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)? == 16
                && (8000..=192_000).contains(&rate)
                && (1..=8).contains(&channels),
            "Unsupported PCM format"
        );
        let mut empty = 0;
        while pcm.len() < limit {
            ensure!(
                progress(pcm.len() as f32 / limit as f32),
                "Speech transcription cancelled"
            );
            let (mut sample, mut flags, mut pts) = (None, 0, 0);
            reader.ReadSample(
                AUDIO,
                0,
                None,
                Some(&mut flags),
                Some(&mut pts),
                Some(&mut sample),
            )?;
            ensure!(
                flags
                    & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0)
                        as u32
                    == 0,
                "Audio decoder failed or changed format"
            );
            if let Some(sample) = sample {
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut data, mut len) = (null_mut(), 0);
                buffer.Lock(&mut data, None, Some(&mut len))?;
                let ok = !data.is_null() && (len as usize).is_multiple_of(2 * channels);
                if ok {
                    // Never retain a view into the locked MF buffer.
                    let bytes = std::slice::from_raw_parts(data, len as usize);
                    append_pcm(&mut pcm, bytes, channels, rate, pts, limit);
                }
                buffer.Unlock()?;
                ensure!(ok, "Truncated audio packet");
                empty = 0;
            } else {
                empty += 1;
                ensure!(empty < 1024, "Audio stream contains no samples");
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
        }
    }
    ensure!(!pcm.is_empty(), "No audio samples were decoded");
    Ok(pcm)
}

fn append_pcm(
    pcm: &mut Vec<i16>,
    bytes: &[u8],
    channels: usize,
    rate: usize,
    pts: i64,
    limit: usize,
) {
    // Address each packet by presentation time, not packet count. This retains delayed
    // audio starts and discontinuities without accumulating resampling drift.
    let start = (i128::from(pts) * RATE as i128 / i128::from(SECOND)) as i64;
    let frames = bytes.len() / (2 * channels);
    let end = start + (frames * RATE).div_ceil(rate) as i64;
    if start >= limit as i64 || end <= pcm.len() as i64 {
        return;
    }
    if start > pcm.len() as i64 {
        pcm.resize(start as usize, 0);
    }
    while pcm.len() < limit && (pcm.len() as i64) < end {
        let offset = (pcm.len() as i64 - start) as usize;
        let a = offset * rate / RATE;
        let b = ((offset + 1) * rate / RATE).max(a + 1).min(frames);
        let values = &bytes[a * channels * 2..b * channels * 2];
        let sum: i32 = values
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| i32::from(i16::from_le_bytes(*s)))
            .sum();
        pcm.push((sum / (values.len() / 2) as i32) as i16);
    }
}

pub(crate) fn speech_stream(pcm: &[i16]) -> Result<ISpStream> {
    // SPDFID_WaveFormatEx from sapi.h. A memory stream is the only recognizer input.
    const WAVE_FORMAT: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE as u32,
        nAvgBytesPerSec: (2 * RATE) as u32,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        let memory = CreateStreamOnHGlobal(Default::default(), true)?;
        if !pcm.is_empty() {
            let bytes = u32::try_from(std::mem::size_of_val(pcm))?;
            let mut written = 0;
            memory
                .Write(pcm.as_ptr().cast(), bytes, Some(&mut written))
                .ok()?;
            ensure!(written == bytes, "Could not buffer this audio track");
            memory.Seek(0, STREAM_SEEK_SET, None)?;
        }
        let stream: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_INPROC_SERVER)?;
        stream.SetBaseStream(&memory, &WAVE_FORMAT, &format)?;
        Ok(stream)
    }
}

fn local_recognizer() -> Result<ISpRecognizer> {
    unsafe {
        let category: ISpObjectTokenCategory =
            CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_INPROC_SERVER)?;
        category.SetId(SPCAT_RECOGNIZERS, false)?;
        let installed = category.EnumTokens(w!("Vendor=Microsoft"), PCWSTR::null())?;
        let mut token = None;
        installed.Next(1, &mut token, None)?;
        let token = token.context("No installed Microsoft speech recognizer")?;
        let recognizer: ISpRecognizer =
            CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER)?;
        recognizer.SetRecognizer(&token)?;
        let _ = recognizer.SetPropertyNum(SPPROP_ADAPTATION_ON, 0);
        Ok(recognizer)
    }
}

fn recognize(
    recognizer: &ISpRecognizer,
    stream: &ISpStream,
    duration_ms: i64,
    mut progress: impl FnMut(f32) -> bool,
) -> Result<Track> {
    unsafe {
        recognizer
            .SetInput(stream, false)
            .context("Could not use the decoded audio as speech input")?;
        let context = recognizer.CreateRecoContext().context(HELP)?;
        context.SetNotifyWin32Event()?;
        // SPFEI_FLAGCHECK is mandatory in both masks.
        let mask = (1_u64 << SPEI_RESERVED1.0)
            | (1_u64 << SPEI_RESERVED2.0)
            | (1_u64 << SPEI_RECOGNITION.0)
            | (1_u64 << SPEI_END_SR_STREAM.0);
        context.SetInterest(mask, mask)?;
        let grammar = context.CreateGrammar(1)?;
        grammar
            .LoadDictation(PCWSTR::null(), SPLO_STATIC)
            .context(HELP)?;
        grammar.SetDictationState(SPRS_ACTIVE).context(HELP)?;
        recognizer.SetRecoState(SPRST_ACTIVE).context(HELP)?;
        let mut track = Track::new(Source::Speech);
        let mut last = (0, Instant::now());
        loop {
            let mut status = SPRECOGNIZERSTATUS::default();
            recognizer.GetStatus(&mut status)?;
            if last.0 != status.ullRecognitionStreamPos {
                last = (status.ullRecognitionStreamPos, Instant::now());
            }
            ensure!(
                last.1.elapsed() < Duration::from_secs(90),
                "Windows speech stopped making progress. Try a shorter clip or import subtitles."
            );
            let fraction =
                status.ullRecognitionStreamTime as f32 / (duration_ms * TICKS_PER_MS) as f32;
            ensure!(progress(fraction.min(1.)), "Speech transcription cancelled");
            context.WaitForNotifyEvent(150)?;
            loop {
                let mut event = SPEVENT::default();
                let mut fetched = 0;
                context.GetEvents(1, &mut event, &mut fetched)?;
                if fetched == 0 {
                    break;
                }
                let kind = SPEVENTENUM(event._bitfield & 0xffff);
                if kind == SPEI_END_SR_STREAM {
                    HRESULT(event.lParam.0 as i32)
                        .ok()
                        .context("The speech engine stopped early")?;
                    ensure!(
                        !track.cues.is_empty(),
                        "Windows recognized no speech. Check the installed recognizer’s language or import subtitles."
                    );
                    track.validate(duration_ms)?;
                    return Ok(track);
                }
                ensure!(
                    kind == SPEI_RECOGNITION
                        && (event._bitfield >> 16) == SPET_LPARAM_IS_OBJECT.0
                        && event.lParam.0 != 0,
                    "Unexpected speech event"
                );
                // SPEI_RECOGNITION transfers one ISpRecoResult reference to the event consumer.
                let result = ISpRecoResult::from_raw(event.lParam.0 as *mut _);
                let mut times = SPRECORESULTTIMES::default();
                result.GetResultTimes(&mut times)?;
                let mut words = PWSTR::null();
                result.GetText(0, u32::MAX, true, &mut words, None)?;
                ensure!(!words.is_null(), "Empty speech result");
                let phrase = words.to_string();
                CoTaskMemFree(Some(words.0.cast()));
                let text = phrase?.trim().to_owned();
                let start = i64::try_from(times.ullStart)? / TICKS_PER_MS;
                let end =
                    i64::try_from(times.ullStart.saturating_add(times.ullLength))? / TICKS_PER_MS;
                if !text.is_empty() && start < end.min(duration_ms) {
                    ensure!(
                        track.cues.len() < MAX_CUES,
                        "Too many speech cues. Try a shorter clip."
                    );
                    track.cues.push(Cue::new(start, end.min(duration_ms), text));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_keeps_audio_gaps_and_ignores_duplicate_packets() {
        let mut mono = Vec::new();
        let packet: Vec<_> = [200_i16, 100, 80, 20, -25, -55, -10, -30]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        for _ in 0..2 {
            append_pcm(&mut mono, &packet, 2, 32_000, 2 * SECOND / RATE as i64, 50);
        }
        assert_eq!(mono, [0, 0, 100, -30]);
    }
}
