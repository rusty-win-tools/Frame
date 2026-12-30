use crate::ocr::Apartment;
use anyhow::{Context, Result, bail, ensure};
use image::{RgbImage, imageops};
use std::{os::windows::ffi::OsStrExt, path::Path, ptr::null_mut};
use windows::{
    Win32::Media::MediaFoundation::*,
    core::{GUID, Interface, PCWSTR},
};

/// Media Foundation presentation time, in 100 ns units. Never infer time from frame rate.
pub const SECOND: i64 = 10_000_000;
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

pub struct Runtime {
    _apartment: Apartment,
}

impl Runtime {
    pub fn start() -> Result<Self> {
        let apartment = Apartment::enter()?;
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
            .context("Starting Media Foundation. Windows N requires the Media Feature Pack")?;
        Ok(Self {
            _apartment: apartment,
        })
    }

    pub(crate) fn source_reader(&self, path: &Path) -> Result<IMFSourceReader> {
        ensure!(
            path.is_file(),
            "Video is missing or inaccessible: {}",
            path.display()
        );
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            let stream = MFCreateFile(
                MF_ACCESSMODE_READ,
                MF_OPENMODE_FAIL_IF_NOT_EXIST,
                MF_FILEFLAGS_NONE,
                PCWSTR(name.as_ptr()),
            )
            .context("Cannot open the selected file for reading")?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.context("Cannot allocate decoder attributes")?;
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromByteStream(&stream, &attrs)
                .context("Unsupported or damaged video. Try an unprotected H.264 MP4")?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            Ok(reader)
        }
    }

    pub fn open(&self, path: &Path) -> Result<Decoder<'_>> {
        let reader = self.source_reader(path)?;
        unsafe {
            reader
                .SetStreamSelection(VIDEO, true)
                .context("No readable video stream")?;
            let native = reader.GetNativeMediaType(VIDEO, 0)?;
            let rotation = native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0);
            let format = MFCreateMediaType()?;
            format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            format.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(VIDEO, None, &format).context(
                "Windows cannot decode this video. Check its installed codec or use an H.264 MP4",
            )?;
            let length = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .context("Video does not report a duration")?;
            let duration = i64::try_from(&length)?;
            ensure!(duration > 0, "Empty video");
            Ok(Decoder {
                _runtime: self,
                reader,
                duration,
                rotation,
                sample: None,
            })
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = unsafe { MFShutdown() };
    }
}

pub struct Decoder<'a> {
    _runtime: &'a Runtime,
    reader: IMFSourceReader,
    pub duration: i64,
    rotation: u32,
    sample: Option<IMFSample>,
}

impl Decoder<'_> {
    pub fn advance(&mut self) -> Result<Option<i64>> {
        // Stream ticks and format-change notifications can arrive without pixels.
        for _ in 0..1024 {
            let (mut sample, mut flags, mut pts) = (None, 0, 0);
            unsafe {
                self.reader.ReadSample(
                    VIDEO,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut pts),
                    Some(&mut sample),
                )
            }
            .context("Could not decode a video frame")?;
            ensure!(
                flags & MF_SOURCE_READERF_ERROR.0 as u32 == 0,
                "Video decoder failed"
            );
            if sample.is_some() {
                self.sample = sample;
                return Ok(Some(pts.max(0)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
        bail!("Video has no decodable frames")
    }

    pub fn seek(&mut self, target: i64, mut cancelled: impl FnMut() -> bool) -> Result<i64> {
        let target = target.clamp(0, self.duration - 1);
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &target.into())
        }
        .context("Video does not support seeking")?;
        self.sample = None;
        let mut last = None;
        // Source Reader seeks to a keyframe. Decode forward to the frame covering the target.
        while !cancelled() {
            let Some(pts) = self.advance()? else {
                return last.context("No frame at this position");
            };
            let duration = self
                .sample
                .as_ref()
                .and_then(|s| unsafe { s.GetSampleDuration().ok() })
                .unwrap_or(0);
            if pts >= target || pts.saturating_add(duration) > target {
                return Ok(pts);
            }
            last = Some(pts);
        }
        bail!("Seek cancelled")
    }

    pub fn image(&self) -> Result<RgbImage> {
        let sample = self
            .sample
            .as_ref()
            .context("Decode a frame before reading pixels")?;
        let pixels = unsafe {
            let format = self.reader.GetCurrentMediaType(VIDEO)?;
            ensure!(
                format.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_RGB32,
                "Unexpected video pixel format"
            );
            let size = format.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (width, height) = ((size >> 32) as u32, size as u32);
            ensure!(
                (1..=16_384).contains(&width)
                    && (1..=16_384).contains(&height)
                    && width * height <= 36_000_000,
                "Video frame is empty or larger than 36 MP"
            );
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut start, mut len) = (null_mut(), 0);
            if let Ok(surface) = buffer.cast::<IMF2DBuffer2>() {
                let (mut top, mut stride) = (null_mut(), 0);
                surface.Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &mut top,
                    &mut stride,
                    &mut start,
                    &mut len,
                )?;
                let rgb = read_locked(
                    start,
                    len,
                    top.addr() as i64 - start.addr() as i64,
                    stride,
                    width,
                    height,
                );
                surface.Unlock2D()?;
                rgb?
            } else {
                // A linear RGB32 DIB is bottom-up unless the type specifies a positive stride.
                let stride = format
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map(|s| s as i32)
                    .unwrap_or(-(width as i32 * 4));
                let offset = if stride < 0 {
                    -i64::from(stride) * i64::from(height - 1)
                } else {
                    0
                };
                buffer.Lock(&mut start, None, Some(&mut len))?;
                let rgb = read_locked(start, len, offset, stride, width, height);
                buffer.Unlock()?;
                rgb?
            }
        };
        Ok(match self.rotation {
            90 => imageops::rotate90(&pixels),
            180 => imageops::rotate180(&pixels),
            270 => imageops::rotate270(&pixels),
            _ => pixels,
        })
    }
}

// The caller holds an MF buffer lock over `start..start+len`; never read row padding.
unsafe fn read_locked(
    start: *const u8,
    len: u32,
    top: i64,
    stride: i32,
    width: u32,
    height: u32,
) -> Result<RgbImage> {
    ensure!(
        !start.is_null() && stride.unsigned_abs() >= width * 4,
        "Invalid video stride"
    );
    let bytes = unsafe { std::slice::from_raw_parts(start, len as usize) };
    let mut rgb = RgbImage::new(width, height);
    for (y, dest) in rgb
        .as_mut()
        .chunks_exact_mut(width as usize * 3)
        .enumerate()
    {
        let pos = top + y as i64 * i64::from(stride);
        ensure!(
            pos >= 0 && pos + i64::from(width) * 4 <= i64::from(len),
            "Truncated video frame"
        );
        let src = &bytes[pos as usize..][..width as usize * 4];
        for (pixel, bgra) in dest
            .as_chunks_mut::<3>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0)
        {
            *pixel = [bgra[2], bgra[1], bgra[0]];
        }
    }
    Ok(rgb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_padded_bottom_up_rgb_and_refuses_truncated_rows() {
        let data = [40, 30, 20, 0, 0, 0, 0, 0, 3, 2, 1, 0];
        unsafe {
            let img = read_locked(data.as_ptr(), data.len() as _, 8, -8, 1, 2).unwrap();
            assert_eq!(img.as_raw(), &[1, 2, 3, 20, 30, 40]);
            assert!(read_locked(data.as_ptr(), 11, 8, -8, 1, 2).is_err());
        }
    }
}
