use crate::media::SECOND;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

pub const TICKS_PER_MS: i64 = SECOND / 1000;
pub const MAX_CUES: usize = 20_000;
pub const MAX_CHARS: usize = 4096;
const MAX_BYTES: usize = 8 << 20;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Format {
    Srt,
    Vtt,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Vtt => "vtt",
        }
    }

    fn check(self, path: &Path) -> Result<()> {
        ensure!(
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(self.extension()))
                && path
                    .file_name()
                    .is_some_and(|n| !n.to_string_lossy().contains(':')),
            "Choose a .{} file",
            self.extension()
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Source {
    #[default]
    Manual,
    Screen,
    Speech,
    File(Format),
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::Screen => "On-screen OCR · not speech",
            Self::Speech => "Local Windows speech",
            Self::File(Format::Srt) => "Imported SRT",
            Self::File(Format::Vtt) => "Imported WebVTT",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Anchor {
    Start,
    Center,
    End,
}

impl Anchor {
    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Center => "center",
            Self::End => "end",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Cue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    // WebVTT line percentage is measured down from the top of the video.
    pub line: u8,
    pub anchor: Anchor,
}

pub struct Placement {
    pub top: f32,
    pub bottom: f32,
    pub covered: bool,
    pub clipped: bool,
}

impl Cue {
    pub fn new(start_ms: i64, end_ms: i64, text: String) -> Self {
        Self {
            start_ms,
            end_ms,
            text,
            line: 95,
            anchor: Anchor::End,
        }
    }

    pub fn problem(&self, duration_ms: i64) -> Option<&'static str> {
        if self.start_ms < 0 || self.end_ms <= self.start_ms || self.end_ms > duration_ms {
            Some("Start must precede end and both must be within the video.")
        } else if self.text.trim().is_empty()
            || self.text.trim().lines().any(|line| line.trim().is_empty())
        {
            Some("Enter cue text without empty lines.")
        } else if self.text.contains(['\0', '\r']) || self.text.chars().count() > MAX_CHARS {
            Some("Use up to 4,096 characters without control codes.")
        } else if self.line > 100 {
            Some("Choose a line between 0 and 100%.")
        } else {
            None
        }
    }

    pub fn place(&self, height: f32, controls: u8) -> Placement {
        let top = self.line as f32 / 100.
            - match self.anchor {
                Anchor::Start => 0.,
                Anchor::Center => height * 0.5,
                Anchor::End => height,
            };
        let bottom = top + height;
        Placement {
            top,
            bottom,
            covered: bottom > 1. - controls as f32 / 100. && top < 1. && controls > 0,
            clipped: top < -0.0001 || bottom > 1.0001,
        }
    }

    pub fn lift(&mut self, controls: u8) {
        self.line = 98_u8.saturating_sub(controls);
        self.anchor = Anchor::End;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Track {
    pub source: Source,
    pub cues: Vec<Cue>,
    pub controls: u8,
}

impl Track {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            cues: Vec::new(),
            controls: 15,
        }
    }

    pub fn validate(&self, duration_ms: i64) -> Result<()> {
        ensure!(
            self.cues.len() <= MAX_CUES && self.controls <= 40,
            "Unsupported subtitle track"
        );
        let mut bytes = 0;
        for (i, cue) in self.cues.iter().enumerate() {
            if let Some(reason) = cue.problem(duration_ms) {
                bail!("Cue {}: {reason}", i + 1);
            }
            bytes += cue.text.len();
            ensure!(bytes <= MAX_BYTES, "Subtitle text exceeds 8 MiB");
        }
        Ok(())
    }

    pub fn import(path: &Path) -> Result<Self> {
        let format = if Format::Srt.check(path).is_ok() {
            Format::Srt
        } else {
            Format::Vtt.check(path)?;
            Format::Vtt
        };
        let file = File::open(path).context("Cannot open subtitle file")?;
        ensure!(file.metadata()?.is_file(), "Choose a regular subtitle file");
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX_BYTES,
            "Choose a subtitle file up to 8 MiB"
        );
        Self::parse(
            std::str::from_utf8(&bytes).context("Save the subtitles as UTF-8 first")?,
            format,
        )
    }

    pub fn parse(text: &str, format: Format) -> Result<Self> {
        ensure!(
            text.len() <= MAX_BYTES && !text.contains('\0'),
            "Invalid or oversized subtitle file"
        );
        let normalized = text
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let mut lines = normalized.lines().enumerate().peekable();
        if format == Format::Vtt {
            let header = lines.next().context("Missing WEBVTT header")?.1;
            ensure!(
                header.split_whitespace().next() == Some("WEBVTT"),
                "Missing WEBVTT header"
            );
            while lines
                .peek()
                .is_some_and(|(_, line)| !line.trim().is_empty() && !line.contains("-->"))
            {
                lines.next();
            }
        }
        let mut track = Self::new(Source::File(format));
        while let Some((number, first)) = lines.next() {
            if first.trim().is_empty() {
                continue;
            }
            if format == Format::Vtt
                && matches!(
                    first.split_whitespace().next(),
                    Some("NOTE" | "STYLE" | "REGION")
                )
            {
                lines
                    .by_ref()
                    .take_while(|(_, l)| !l.trim().is_empty())
                    .for_each(drop);
                continue;
            }
            ensure!(
                track.cues.len() < MAX_CUES,
                "Choose a file with at most {MAX_CUES} cues"
            );
            let time = if first.contains("-->") {
                first
            } else {
                lines
                    .next()
                    .context("Expected a timestamp after the cue identifier")?
                    .1
            };
            let mut cue = parse_timing(time)
                .with_context(|| format!("Invalid timing near line {}", number + 1))?;
            let mut content = String::new();
            for (_, line) in lines.by_ref() {
                if line.trim().is_empty() {
                    break;
                }
                ensure!(
                    !line.contains("-->"),
                    "Separate each cue with a blank line (near line {})",
                    number + 1
                );
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(line.trim());
            }
            cue.text = plain_text(&content);
            if let Some(problem) = cue.problem(i64::MAX) {
                bail!("Near line {}: {problem}", number + 1);
            }
            track.cues.push(cue);
        }
        ensure!(!track.cues.is_empty(), "No timed subtitles found");
        track.cues.sort_by_key(|c| c.start_ms);
        Ok(track)
    }

    pub fn encode(&self, format: Format, duration_ms: i64) -> Result<String> {
        ensure!(!self.cues.is_empty(), "Add at least one cue");
        self.validate(duration_ms)?;
        let mut cues: Vec<_> = self.cues.iter().collect();
        cues.sort_by_key(|c| c.start_ms);
        let mut text = String::new();
        if format == Format::Vtt {
            text.push_str("WEBVTT\n\n");
        }
        for (index, cue) in cues.into_iter().enumerate() {
            let stamp = |time| match format {
                Format::Srt => clock(time).replace('.', ","),
                Format::Vtt => clock(time),
            };
            if format == Format::Srt {
                text.push_str(&format!("{}\n", index + 1));
            }
            text.push_str(&format!(
                "{} --> {}",
                stamp(cue.start_ms),
                stamp(cue.end_ms)
            ));
            if format == Format::Vtt {
                text.push_str(&format!(" line:{}%,{}", cue.line, cue.anchor.name()));
            }
            text.push('\n');
            let content = cue
                .text
                .trim()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            text.push_str(&content);
            text.push_str("\n\n");
            ensure!(
                text.len() <= MAX_BYTES,
                "Encoded subtitles exceed the 8 MiB limit"
            );
        }
        Ok(text)
    }

    pub fn export(&self, path: &Path, format: Format, duration_ms: i64) -> Result<()> {
        format.check(path)?;
        let encoded = self.encode(format, duration_ms)?;
        let mut file = File::create_new(path)
            .context("Choose a new subtitle filename; Frame never overwrites a file")?;
        if let Err(error) = file
            .write_all(encoded.as_bytes())
            .and_then(|()| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(error).context("Could not finish writing subtitles");
        }
        Ok(())
    }
}

pub fn clock(ms: i64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

pub fn parse_clock(text: &str) -> Option<i64> {
    let (whole, fraction) = text.trim().split_once(['.', ','])?;
    let mut parts = whole.rsplit(':');
    let seconds = parts.next()?;
    let minutes = parts.next()?;
    let hours = parts.next().unwrap_or("0");
    if parts.next().is_some()
        || ![seconds, minutes, hours, fraction]
            .iter()
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        || !(1..=3).contains(&fraction.len())
        || seconds.len() != 2
        || minutes.len() != 2
        || hours.len() > 9
    {
        return None;
    }
    let seconds: i64 = seconds.parse().ok()?;
    let minutes: i64 = minutes.parse().ok()?;
    let hours: i64 = hours.parse().ok()?;
    if seconds >= 60 || minutes >= 60 {
        return None;
    }
    let millis = fraction.parse::<i64>().ok()? * 10_i64.pow(3 - fraction.len() as u32);
    Some(((hours * 60 + minutes) * 60 + seconds) * 1000 + millis)
}

fn parse_timing(line: &str) -> Result<Cue> {
    let (from, rest) = line.split_once("-->").context("Expected start --> end")?;
    let start = parse_clock(from).context("Invalid cue start")?;
    let mut parts = rest.split_whitespace();
    let end = parts
        .next()
        .and_then(parse_clock)
        .context("Invalid cue end")?;
    let mut cue = Cue::new(start, end, String::new());
    for setting in parts {
        if let Some(line) = setting.strip_prefix("line:") {
            let (value, anchor) = line.split_once(',').unwrap_or((line, "start"));
            if let Some(value) = value.strip_suffix('%') {
                let n = value.parse::<f32>()?;
                ensure!((0.0..=100.).contains(&n), "Invalid line percentage");
                cue.line = n.round() as u8;
                cue.anchor = match anchor {
                    "start" => Anchor::Start,
                    "center" => Anchor::Center,
                    "end" => Anchor::End,
                    _ => bail!("Invalid line anchor"),
                };
            }
        }
    }
    Ok(cue)
}

// Subtitles are edited as plain text. Remove recognized span markup before decoding entities
// so that literal angle brackets in an OCR reading are not treated as tags on reimport.
fn plain_text(mut input: &str) -> String {
    let mut text = String::new();
    while let Some((prefix, rest)) = input.split_once('<') {
        text.push_str(prefix);
        if let Some(end) = rest.find(['<', '>'])
            && rest.as_bytes()[end] == b'>'
        {
            let tag = &rest[..end];
            let key = tag
                .trim_start_matches('/')
                .split([' ', '.'])
                .next()
                .unwrap_or_default();
            if matches!(
                key,
                "b" | "i" | "u" | "c" | "v" | "lang" | "font" | "ruby" | "rt"
            ) || parse_clock(tag).is_some()
            {
                input = &rest[end + 1..];
                continue;
            }
        }
        text.push('<');
        input = rest;
    }
    text.push_str(input);
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_srt_to_vtt_preserves_multiline_unicode_and_chronology() -> Result<()> {
        let original = "\u{feff}9\r\n01:01:02,003 --> 01:01:04,110\r\n<i>First line</i>\r\n第二行\r\n\r\n3\r\n00:00:00,120 --> 00:00:01,900\r\nA &amp; B";
        let mut track = Track::parse(original, Format::Srt)?;
        assert_eq!(track.cues[1].start_ms, 3_662_003);
        assert_eq!(track.cues[1].text, "First line\n第二行");
        track.cues[0].text.push_str(" <v> --> C");
        track.cues[0].lift(20);
        let vtt = track.encode(Format::Vtt, 4_000_000)?;
        assert!(vtt.starts_with("WEBVTT\n\n00:00:00.120 --> 00:00:01.900 line:78%,end\n"));
        assert_eq!(Track::parse(&vtt, Format::Vtt)?.cues, track.cues);
        let srt = track.encode(Format::Srt, 4_000_000)?;
        assert!(srt.contains("\n\n2\n01:01:02,003 --> 01:01:04,110\nFirst line\n第二行"));
        assert!(!srt.contains("line:"));
        Ok(())
    }

    #[test]
    fn vtt_settings_and_box_height_change_the_control_warning() -> Result<()> {
        let track = Track::parse(
            "WEBVTT\n\nNOTE not a cue\n\nscene\n00:04.500 --> 00:05.890 line:74% align:center\nA\nB",
            Format::Vtt,
        )?;
        let mut cue = track.cues[0].clone();
        assert!(!cue.place(0.07, 15).covered);
        assert!(cue.place(0.15, 15).covered);
        assert!(!cue.place(0.15, 10).covered);
        cue.lift(25);
        assert!(!cue.place(0.15, 25).covered);
        assert!(cue.place(0.80, 25).clipped);
        assert_eq!(cue.start_ms, 4500);
        Ok(())
    }

    #[test]
    fn broken_files_or_invalid_edits_are_not_partially_exported() {
        for bad in [
            "00:00:00,000 --> 00:00:00,000\nempty range",
            "00:00:00,500 --> 00:00:01,000\nok\n\n2\n00:70:00,000 --> 00:01:01,000\nbad",
            "00:00:00,000 --> 00:00:01,000\n\n",
            "00:00:00,000 --> 00:00:01,000\nok\n00:00:02,000 --> 00:00:03,000\nmissing separator",
            "999999999999999999999:01:00.000 --> 00:00:01.123\nbad",
        ] {
            assert!(Track::parse(bad, Format::Srt).is_err());
        }
        let mut track = Track::new(Source::Manual);
        track.cues.push(Cue::new(1, 1000, "hello".into()));
        assert!(track.encode(Format::Vtt, 900).is_err());
        track.cues[0].text = "one\n\nthree".into();
        assert!(track.encode(Format::Srt, 1000).is_err());
    }
}
