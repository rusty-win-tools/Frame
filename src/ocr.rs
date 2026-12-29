use anyhow::{Context, Result, ensure};
use image::{GrayImage, RgbImage, imageops};
use windows::{
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

pub struct Apartment;

impl Apartment {
    pub fn enter() -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.context("Starting Windows Runtime")?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

const HELP: &str = "Windows OCR unavailable. Install OCR for a language in Windows Settings → Time & language → Language options, then restart.";

pub fn languages() -> Result<Vec<String>> {
    let _apartment = Apartment::enter()?;
    let languages = OcrEngine::AvailableRecognizerLanguages().context(HELP)?;
    let mut tags = Vec::new();
    for language in languages {
        tags.push(language.LanguageTag()?.to_string());
    }
    ensure!(!tags.is_empty(), HELP);
    Ok(tags)
}

pub struct Reader {
    engine: OcrEngine,
    limit: u32,
}

impl Reader {
    pub fn new(tag: &str) -> Result<Self> {
        let engine = if tag.is_empty() {
            OcrEngine::TryCreateFromUserProfileLanguages().or_else(|_| {
                let first = OcrEngine::AvailableRecognizerLanguages()?.GetAt(0)?;
                OcrEngine::TryCreateFromLanguage(&first)
            })
        } else {
            OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&tag.into())?)
        }
        .context(HELP)?;
        Ok(Self {
            engine,
            limit: OcrEngine::MaxImageDimension()?,
        })
    }

    pub fn tag(&self) -> Result<String> {
        Ok(self.engine.RecognizerLanguage()?.LanguageTag()?.to_string())
    }

    pub fn read(&self, pixels: &RgbImage) -> Result<String> {
        let (w, h) = pixels.dimensions();
        ensure!(w > 0 && h > 0 && self.limit >= 64, "Invalid OCR image size");
        let mut gray: GrayImage = imageops::grayscale(pixels);
        // Give small UI text more pixels, while respecting the installed OCR engine's limit.
        let scale =
            (self.limit as f64 / w.max(h) as f64).min(if w < 640 || h < 96 { 2. } else { 1. });
        if scale != 1. {
            gray = imageops::resize(
                &gray,
                ((w as f64 * scale) as u32).max(1),
                ((h as f64 * scale) as u32).max(1),
                imageops::FilterType::Triangle,
            );
        }
        let (w, h) = gray.dimensions();
        if w < 64 || h < 64 {
            let mut padded = GrayImage::from_pixel(w.max(64), h.max(64), gray[(0, 0)]);
            imageops::replace(
                &mut padded,
                &gray,
                (64 - w as i64).max(0) / 2,
                (64 - h as i64).max(0) / 2,
            );
            gray = padded;
        }
        let writer = DataWriter::new()?;
        writer.WriteBytes(gray.as_raw())?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Gray8,
            gray.width() as i32,
            gray.height() as i32,
        )?;
        let result = self
            .engine
            .RecognizeAsync(&bitmap)?
            .get()
            .context("Reading pixels with Windows OCR")?;
        let mut lines = Vec::new();
        for line in result.Lines()? {
            lines.push(line.Text()?.to_string());
        }
        Ok(lines.join("\n"))
    }
}
