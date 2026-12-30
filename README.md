# Rusty Frame

![Rusty Frame](docs/images/banner.svg)

Find words in a video and prepare searchable, timed subtitles. **Search** reads words in the picture with Windows OCR. **Subtitles** searches the active video’s editable cues, whether typed, imported, derived from on-screen text or transcribed separately from audio. OCR is never presented as speech.

[Download the latest release](https://github.com/rusty-win-tools/Frame/releases/latest) for Windows x64 or ARM64. Extract the ZIP and open **Frame.exe**. No FFmpeg installation or cloud account is required.

## Find a moment

1. **Add videos** (`Ctrl+O`), **Add folder**, or drop files or folders into Frame. Review the import, choose the installed OCR language and sampling interval, and confirm. Folder imports can include subfolders.
2. Follow progress in the app. Each video is committed separately. Cancelling keeps finished videos and preserves an older index for the current video. Unchanged sources with the same settings are skipped unless you choose to reindex. **Activity** reports problems from the latest task.
3. **Search** (`Ctrl+F`) for a word or phrase. Matching ignores case and repeated whitespace. Consecutive identical readings are collapsed to the first matching sample. Choose a single video with an empty query to browse all its recognized text. Right-click a result to copy the text or timestamp.
4. Select a result to seek the source. Inspect the frame, use **Space** for silent playback, **Left/Right** for one-second steps, or scrub the timeline. Click the recognized timestamp to return to the match. **Save slide** (`Ctrl+S`) exports the selected frame at source resolution as PNG.
5. **Chapters** shows thumbnail-based scene and slide changes for one video. Select a thumbnail to seek, or **Export slides** to save one full-resolution PNG per chapter. Choose a new or empty folder: existing files are never overwritten, and completed files remain if cancelled.

**Library** shows sampled frames with readable text, duration and chapter counts. Double-click an indexed video for chapters or select it for **Subtitles**, **Browse text**, **Show file**, **Reindex** or **Remove**. Removal asks for confirmation and removes its local index entries and subtitle drafts, never the original video or exported files. `Ctrl+B` toggles the sidebar.

## Create and check subtitles

1. Select **Library → Subtitles**, or **Subtitles → Open video** to link one local video without an OCR scan. The latter stores only video metadata until you save cues; **Library → Index OCR** adds the picture index and chapters later.
2. Choose a starting point. Importing or generating cues asks before replacing the working draft, and a failed or cancelled job keeps your current cues.
   - **Import SRT / VTT** or drop one `.srt` or `.vtt` file for the selected video. Use UTF-8. Numbered SRT, WebVTT identifiers, multiline text and millisecond timing are supported. Import simplifies captions to plain text. Formatting, comments, regions, styles, identifiers and settings other than WebVTT percentage lines are not round-tripped.
   - **From screen OCR** uses the existing index, not the audio. Adjacent identical readings become one cue. Changes, blank samples and sampling gaps end a cue. These can include slide text or other visible labels, with approximate intervals rather than exact dialogue timing.
   - **Transcribe speech** explicitly decodes the first audio track in memory and uses the first installed Microsoft desktop SAPI dictation recognizer. It uses neither microphone nor cloud recognition, and downloads no model. Limit: one hour. Results use the local engine’s phrase times. Check language, names, accuracy and timing. If no compatible engine, codec or speech is available, check Windows language/speech options or import a transcript with timestamps. An installed OCR language or text-to-speech voice alone is not a dictation engine.
   - **New cue here** starts a manual cue at the playhead.
3. Use `Ctrl+F` inside Subtitles to search the entire draft, ignoring case and repeated whitespace. Select a result to seek. Edit the text, drag the time fields, type `HH:MM:SS.mmm` or use **Use playhead**. **Seek** previews the edited start. `Space` toggles silent playback and `Left/Right` step one second outside text fields. Invalid times, blank text and blank lines must be resolved before saving. If cues overlap, preview prioritizes the selected active cue, then the latest start.
4. Adjust **Control bar** to reserve the bottom 0–40% of the video. The list estimates caption height from wrapping, explicit lines and video shape; **Flagged only** shows likely overlap or clipping. The live preview measures the rendered caption against the shaded band on the image. **Line** is a percentage from the top, with a top (`start`), middle (`center`) or bottom (`end`) anchor. **Move clear** places one cue above the band. The bulk action affects all at-risk cues, not just search matches. These are estimates, not detection of another player’s controls: fonts, resizing, player settings and reserved space can differ.
5. **Save draft** (`Ctrl+S`) keeps one editable track per video in the local index. Switching videos retains unsaved edits in memory; closing warns about them. Reindexing preserves saved drafts and flags a changed video for timing review. **Export SRT** or **Export VTT** writes the whole track in time order to a *new* UTF-8 file. SRT carries text and timing only. WebVTT requests the previewed percentage line and anchor; some players override them. Exports never change the video or replace the local draft. Limits: 20,000 cues, 4,096 characters per cue and 8 MiB per subtitle file.

## Accuracy, storage and privacy

- Index timestamps come from actual decoded sample presentation times, not assumed frame rates. Windows seeks to a keyframe; Frame decodes forward to the requested time. A match marks when text was **sampled**, not the exact instant it first appeared. Text shorter than the interval can be missed. Try 0.25–0.5 s for brief titles or a few seconds for mostly static slides.
- Chapter detection compares reduced images and text changes, at most once per second. Fast motion can create extra chapters, and subtle cuts can be missed. Preview playback is silent and may skip frames to stay on time; exports use the full decoded image.
- The persistent, unencrypted local index at `%LOCALAPPDATA%\Frame\library.redb` contains paths, source size and modification time, timestamps, recognized text, saved subtitle drafts and small JPEG chapter previews. It can contain sensitive material. No uploads, telemetry, automatic folder monitoring or external transcription service. Explicit clipboard copies use the Windows clipboard.
- Existing search results, thumbnails, saved subtitle text and subtitle export work without the source. Playback, speech recognition and slide export require the original unchanged file. Reindex changed recordings; for moved recordings export the subtitles first, add the new path, reimport and then remove the old entry. To discard the entire index, close Frame before deleting its index file. Removing entries is not secure erasure.

## Windows requirements and limits

Use Windows 10/11 with Media Foundation and the appropriate video codec. Windows N editions require the Media Feature Pack. Picture indexing additionally requires a Windows OCR language: install it through **Settings → Time & language → Language options** and restart if needed. MP4/H.264 is recommended. MOV, M4V, AVI, WMV, MKV, WebM, MPG, MPEG and M2TS depend on installed Windows support. Protected, damaged, unsupported or inaccessible recordings can fail. Make cloud placeholders available offline first. OCR quality depends on resolution, language, contrast and text size.

## Local build

Use stable Rust MSVC, Visual Studio C++ build tools and the Windows SDK including `rc.exe`. This repo contains its own UI shell and local OCR implementation.

```powershell
.\release.ps1
cargo test --locked
cargo test --locked -- --include-ignored
```

The optional native tests generate isolated videos in the project build directory. The silent H.264 test requires Windows Arial and en-US OCR; it covers decoding, timestamps, persisted search and drafts, rollback, chapters, seeking, PNG and subtitle export and no-overwrite checks. The speech test needs H.264/AAC codecs and installed Microsoft desktop SAPI voice and dictation support. It synthesizes speech into memory, encodes a video with a delayed voice track, then verifies real transcription and timing without OCR. Neither test uses a personal video or microphone.
