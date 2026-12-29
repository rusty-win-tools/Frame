# Rusty Frame

![Rusty Frame](docs/images/banner.svg)

Find words that appeared **in the picture** of a recording, talk or slide deck. Frame decodes local videos with Windows Media Foundation and reads sampled frames using offline Windows OCR. It does not search transcripts, audio or filenames.

[Download the latest release](https://github.com/rusty-win-tools/Frame/releases/latest) for Windows x64 or ARM64. Extract the ZIP and open **Frame.exe**. No FFmpeg installation or cloud account is required.

## Find a moment

1. **Add videos** (`Ctrl+O`), **Add folder**, or drop files or folders into Frame. Review the import, choose the installed OCR language and sampling interval, and confirm. Folder imports can include subfolders.
2. Follow progress in the app. Each video is committed separately. Cancelling keeps finished videos and preserves an older index for the current video. Unchanged sources with the same settings are skipped unless you choose to reindex. **Activity** reports problems from the latest task.
3. **Search** (`Ctrl+F`) for a word or phrase. Matching ignores case and repeated whitespace. Consecutive identical readings are collapsed to the first matching sample. Choose a single video with an empty query to browse all its recognized text. Right-click a result to copy the text or timestamp.
4. Select a result to seek the source. Inspect the frame, use **Space** for silent playback, **Left/Right** for one-second steps, or scrub the timeline. Click the recognized timestamp to return to the match. **Save slide** (`Ctrl+S`) exports the selected frame at source resolution as PNG.
5. **Chapters** shows thumbnail-based scene and slide changes for one video. Select a thumbnail to seek, or **Export slides** to save one full-resolution PNG per chapter. Choose a new or empty folder: existing files are never overwritten, and completed files remain if cancelled.

**Library** shows sampled frames with readable text, duration and chapter counts. Double-click a video for chapters, or select it to **Browse text**, **Show file**, **Reindex** or **Remove**. Removal asks for confirmation and only removes the local index entries, never the original video or exported slides. `Ctrl+B` toggles the sidebar.

## Accuracy, storage and privacy

- Index timestamps come from actual decoded sample presentation times, not assumed frame rates. Windows seeks to a keyframe; Frame decodes forward to the requested time. A match marks when text was **sampled**, not the exact instant it first appeared. Text shorter than the interval can be missed. Try 0.25–0.5 s for brief titles or a few seconds for mostly static slides.
- Chapter detection compares reduced images and text changes, at most once per second. Fast motion can create extra chapters, and subtle cuts can be missed. Preview playback is silent and may skip frames to stay on time; exports use the full decoded image.
- The persistent, unencrypted local index at `%LOCALAPPDATA%\Frame\library.redb` contains paths, source size and modification time, timestamps, recognized text and small JPEG chapter previews. It can contain sensitive material. No uploads, telemetry, automatic folder monitoring or external transcription. Explicit clipboard copies use the Windows clipboard.
- Existing search results and thumbnails work without the source. Playback and export require the original unchanged file. Reindex changed recordings; for moved recordings add the new path and remove the old entry. To discard the entire index, close Frame before deleting its index file. Removing entries is not secure erasure.

## Windows requirements and limits

Use Windows 10/11 with Media Foundation, the appropriate video codec and an installed Windows OCR language. Windows N editions require the Media Feature Pack. Install OCR through **Settings → Time & language → Language options** and restart if needed. MP4/H.264 is recommended. MOV, M4V, AVI, WMV, MKV, WebM, MPG, MPEG and M2TS depend on installed Windows support. Protected, damaged, unsupported or inaccessible recordings can fail. Make cloud placeholders available offline first. OCR quality depends on resolution, language, contrast and text size.

## Local build

Use stable Rust MSVC, Visual Studio C++ build tools and the Windows SDK including `rc.exe`. This repo contains its own UI shell and local OCR implementation.

```powershell
.\release.ps1
cargo test --locked
cargo test --locked -- --include-ignored
```

The optional native test requires Windows H.264 encoding/decoding, the Windows Arial font and en-US OCR. It generates a silent video in the project's build directory and verifies frame decoding, exact timestamps, OCR, persisted search, rollback, chapter previews, seeking, PNG export and removal without using your video collection.
