<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Frame: Search for on-screen text in local videos"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Frame</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Frame/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Frame/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Frame/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Frame/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#find-a-moment">Find a moment</a> &middot; <a href="#create-and-check-subtitles">Create and check subtitles</a> &middot; <a href="#accuracy-storage-and-privacy">Privacy</a> &middot; <a href="#local-build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Frame/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Find words in a video and prepare searchable, timed subtitles. **Search** reads words in the picture with Windows OCR. **Subtitles** searches the active video’s editable cues, whether typed, imported, derived from on-screen text or transcribed separately from audio. OCR is never presented as speech.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Frame/releases/latest/download/Frame-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Frame/releases/latest/download/Frame-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Frame/releases/latest/download/Frame-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Frame/releases/latest/download/Frame-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Frame** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Frame.exe`. Keep `rusty-frame-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Frame.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Frame-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Frame/releases/latest/download/SHA256SUMS.txt) from the same release.

No FFmpeg installation or cloud account is required.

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
- The persistent, unencrypted local index at `%LOCALAPPDATA%\Rusty\Frame.WinUI\library.redb` contains paths, source size and modification time, timestamps, recognized text, saved subtitle drafts and small JPEG chapter previews. It can contain sensitive material. No uploads, telemetry, automatic folder monitoring or external transcription service. Explicit clipboard copies use the Windows clipboard.
- Existing search results, thumbnails, saved subtitle text and subtitle export work without the source. Playback, speech recognition and slide export require the original unchanged file. Reindex changed recordings; for moved recordings export the subtitles first, add the new path, reimport and then remove the old entry. To discard the entire index, close Frame before deleting its index file. Removing entries is not secure erasure.

## Windows requirements and limits

Use Windows 10/11 with Media Foundation and the appropriate video codec. Windows N editions require the Media Feature Pack. Picture indexing additionally requires a Windows OCR language: install it through **Settings → Time & language → Language options** and restart if needed. MP4/H.264 is recommended. MOV, M4V, AVI, WMV, MKV, WebM, MPG, MPEG and M2TS depend on installed Windows support. Protected, damaged, unsupported or inaccessible recordings can fail. Make cloud placeholders available offline first. OCR quality depends on resolution, language, contrast and text size.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

From Hub or a shortcut, `Frame.exe --handoff "C:\Example\input"` routes local
paths through the same import flow at startup. Use supported input types only.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Frame.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyFrame.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Frame.exe` in the build output. Keep `rusty-frame-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Local build

Use stable Rust MSVC, Visual Studio C++ build tools and the Windows SDK including `rc.exe`. This repo contains its own UI shell and local OCR implementation.

```powershell
.\release.ps1
cargo test --locked
cargo test --locked -- --include-ignored
```

The optional native tests generate isolated videos in the project build directory. The silent H.264 test requires Windows Arial and en-US OCR; it covers decoding, timestamps, persisted search and drafts, rollback, chapters, seeking, PNG and subtitle export and no-overwrite checks. The speech test needs H.264/AAC codecs and installed Microsoft desktop SAPI voice and dictation support. It synthesizes speech into memory, encodes a video with a delayed voice track, then verifies real transcription and timing without OCR. Neither test uses a personal video or microphone.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
