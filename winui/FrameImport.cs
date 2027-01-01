using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Text.Json;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private Func<string, Task>? importCaptionFile;
    private Func<Task>? saveCaptionDraft;
    private Func<Task>? forgetFrameDraft;
    private Action? findCaption;
    private Action<int>? captionTransport;
    private FrameworkElement? captionView;

    private (FrameworkElement Options, FrameworkElement Activity, Func<Task> Link, Func<string[], Task> Receive,
        Func<Task> Initialize, Func<Task> Pick)
        FrameImport(ComboBox lang, ComboBox interval, TextBlock status, Button cancel,
            Func<IndexedVideo> selected, Func<ulong?, Task> refresh)
    {
        int[] intervals = [250, 500, 1000, 2000, 5000, 10000, 30000];
        string[] roots = [], files = [], skipped = [];
        var pending = FrameList("Selected input paths", 188);
        var selectedPath = FrameNote("");
        selectedPath.IsTextSelectionEnabled = true;
        selectedPath.Visibility = Visibility.Collapsed;
        pending.SelectionChanged += (_, _) =>
        {
            selectedPath.Text = pending.SelectedItem as string ?? "";
            selectedPath.Visibility = ShowIf(selectedPath.Text.Length > 0);
        };
        var log = FrameList("Latest activity details", 310);
        var summary = FrameNote("No completed tasks in this session.");
        var detail = FrameNote("");
        detail.IsTextSelectionEnabled = true;
        log.SelectionChanged += (_, _) => detail.Text = log.SelectedItem as string ?? "";
        var task = FrameNote("");
        var progress = new ProgressBar { Minimum = 0, Maximum = 100 };
        var indexing = new ProgressBar { Minimum = 0, Maximum = 100, Visibility = Visibility.Collapsed };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(indexing, "Local indexing progress");
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(progress, "Active task progress");
        var active = Card(FramePanel(Heading("Active task"), task, progress, CancelFrameJob()));
        active.Visibility = log.Visibility = Visibility.Collapsed;
        frameReport = (message, entries) =>
        {
            summary.Text = message;
            detail.Text = "";
            log.ItemsSource = entries;
            log.Visibility = ShowIf(entries.Length != 0);
        };
        frameProgress = (message, percent) =>
        {
            active.Visibility = ShowIf(percent.HasValue);
            task.Text = message;
            progress.IsIndeterminate = percent == 0;
            progress.Value = percent ?? 0;
            indexing.Visibility = ShowIf(percent.HasValue && cancel.Visibility == Visibility.Visible);
            indexing.IsIndeterminate = progress.IsIndeterminate;
            indexing.Value = progress.Value;
        };
        var location = FrameNote("");
        location.IsTextSelectionEnabled = true;
        var ocrStatus = FrameNote("");
        var languageHelp = FrameNote("");
        languageHelp.Visibility = Visibility.Collapsed;
        bool languagesLoaded = false;
        async Task LanguagesAsync()
        {
            try
            {
                var languages = (await CallAsync(new { op = "languages" })).Deserialize<string[]>() ?? [];
                var current = lang.SelectedItem as string;
                lang.ItemsSource = languages.Prepend("Windows default").ToArray();
                lang.SelectedIndex = Array.IndexOf(languages, current) + 1;
                languageHelp.Visibility = Visibility.Collapsed;
                ocrStatus.Text = $"Installed picture OCR languages: {string.Join(", ", languages)}";
            }
            catch (PreviewException error) when (!error.Disconnected)
            {
                languageHelp.Text = ocrStatus.Text = error.Message;
                languageHelp.Visibility = Visibility.Visible;
            }
            languagesLoaded = true;
        }
        async Task InitializeAsync()
        {
            if (location.Text.Length == 0)
                location.Text = (await CallAsync(new { op = "location" })).GetString() ?? "";
            if (!languagesLoaded) await LanguagesAsync();
        }
        var count = Heading("No pending videos");
        var recursive = new CheckBox { Content = "Include subfolders" };
        var force = new CheckBox { Content = "Reindex even when unchanged" };
        var tray = FramePanel(count, pending, selectedPath);
        tray.Visibility = Visibility.Collapsed;
        bool awaitingFolders = false;
        void CheckIdle()
        {
            if (frameBusy || captionsBusy || reviewingFrame) throw new InvalidOperationException("Finish or cancel the current task first.");
        }
        void Display()
        {
            var items = awaitingFolders ? roots : files;
            tray.Visibility = ShowIf(items.Length > 0);
            pending.ItemsSource = items;
            count.Text = awaitingFolders ? $"Review selection · {roots.Length} paths" : $"Ready for OCR · {files.Length} videos";
            recursive.Visibility = ShowIf(awaitingFolders);
            force.Visibility = ShowIf(!awaitingFolders);
        }
        async Task StageAsync(string[] paths, bool handoff = false)
        {
            CheckIdle();
            reviewingFrame = true;
            try
            {
                var reviewed = await CallAsync(new { op = "review", paths, handoff });
                if (reviewed.GetProperty("subtitle").GetBoolean())
                {
                    if (importCaptionFile == null) throw new InvalidOperationException("Select a video in Library first.");
                    await importCaptionFile(paths[0]);
                    return;
                }
                if (tray.Visibility == Visibility.Visible && !await ConfirmAsync("Replace the pending selection?",
                    "Only the input list will be replaced. Indexed videos and drafts will stay unchanged.", "Replace")) return;
                roots = paths.Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
                awaitingFolders = reviewed.GetProperty("folders").GetInt32() > 0;
                files = awaitingFolders ? [] : roots;
                skipped = [];
                force.IsChecked = recursive.IsChecked = false;
                Display();
                GoTo(1);
                tray.StartBringIntoView();
                status.Text = awaitingFolders
                    ? "Review folder contents to list local videos. No folder contents are scanned until you approve."
                    : "Choose language and sampling, then confirm Index reviewed. No OCR has started.";
            }
            finally { reviewingFrame = false; }
        }
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!frameBusy && !captionsBusy && !reviewingFrame && args.DataView.Contains(StandardDataFormats.StorageItems))
                args.AcceptedOperation = DataPackageOperation.Copy;
        };
        Root.Drop += async (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            await GuardAsync(async () =>
            {
                var deferral = args.GetDeferral();
                IReadOnlyList<IStorageItem> items;
                try { items = await args.DataView.GetStorageItemsAsync(); }
                finally { deferral.Complete(); }
                await StageAsync(items.Select(item => item.Path).ToArray());
            });
        };
        async Task PickAsync()
        {
            CheckIdle();
            var picker = new FileOpenPicker { SuggestedStartLocation = PickerLocationId.VideosLibrary };
            WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
            foreach (var extension in VideoTypes) picker.FileTypeFilter.Add(extension);
            var videos = await picker.PickMultipleFilesAsync();
            if (videos.Count > 0) await StageAsync(videos.Select(file => file.Path).ToArray());
        }
        async Task LinkAsync(string path)
        {
            CheckIdle();
            if (!await ConfirmAsync("Link this video for subtitles?", $"{path}\n\nKeep its local path and video metadata. This does not index visible text or transcribe audio.", "Link")) return;
            frameBusy = true;
            try
            {
                var video = await CallAsync(new { op = "link", path, confirmed = true });
                await refresh(video.GetProperty("id").GetUInt64());
                status.Text = video.GetProperty("samples").GetInt64() == 0
                    ? "Linked for captions. Index to search picture text and chapters."
                    : "Opened existing indexed video for captions.";
                ReportFrame(status.Text, path);
            }
            finally { frameBusy = false; }
            GoTo(3);
        }
        async Task LinkFileAsync()
        {
            if (await OpenFileAsync(VideoTypes) is string source) await LinkAsync(source);
        }
        async Task DiscoverAsync()
        {
            CheckIdle();
            if (!awaitingFolders || roots.Length == 0) throw new InvalidOperationException("Choose a folder first.");
            bool recurse = recursive.IsChecked == true;
            if (!await ConfirmAsync("Review folder contents?", $"List supported local videos in the {roots.Length} selected paths" +
                (recurse ? " including subfolders." : " without subfolders.") +
                "\n\nSkip links and offline placeholders. Review up to 100,000 entries and 2,048 videos. No indexing yet.", "Review")) return;
            var response = await RunFrameJobAsync(new { op = "discover", paths = roots, recursive = recurse, confirmed = true }, cancel, status);
            if (!response.HasValue) return;
            var report = response.Value;
            files = report.GetProperty("paths").Deserialize<string[]>() ?? [];
            skipped = report.GetProperty("issues").Deserialize<string[]>() ?? [];
            status.Text = $"{files.Length} videos found · {report.GetProperty("omitted")} skipped. See Activity for details.";
            ReportFrame(status.Text, skipped);
            if (files.Length == 0) return;
            awaitingFolders = false;
            Display();
        }
        async Task IndexAsync(bool reindex)
        {
            CheckIdle();
            string[] paths = reindex ? [selected().Path] : files;
            if (paths.Length == 0) throw new InvalidOperationException("Review the folder contents or add videos first.");
            if (interval.SelectedIndex < 0) throw new InvalidOperationException("Choose a sample interval.");
            int step = intervals[interval.SelectedIndex];
            string language = lang.SelectedIndex > 0 ? (string)lang.SelectedItem : "";
            bool repeat = reindex || force.IsChecked == true;
            if (!await ConfirmAsync("Index on-screen text?",
                $"{(paths.Length == 1 ? paths[0] : $"{paths.Length} reviewed videos")}\n\nSample every {step} ms using {lang.SelectedItem}. Keep the path, OCR text and chapter thumbnails in the local index. " +
                (repeat ? "Reindex even unchanged files." : "Skip unchanged files.") + " This is not speech recognition.", "Index")) return;
            var result = await RunFrameJobAsync(new { op = "index", paths, interval = step, language, confirmed = true, force = repeat }, cancel, status);
            if (!result.HasValue) return;
            var report = result.Value;
            var selection = report.GetProperty("selected");
            var id = selection.ValueKind == JsonValueKind.Number ? selection.GetUInt64() : (ulong?)null;
            var stopped = report.GetProperty("cancelled").GetBoolean();
            var label = $"{(stopped ? "Stopped · " : "")}{report.GetProperty("indexed")} indexed · {report.GetProperty("skipped")} unchanged · {report.GetProperty("failed")} failed";
            status.Text = label;
            ReportFrame(label, (reindex ? Array.Empty<string>() : skipped)
                .Concat(report.GetProperty("entries").Deserialize<string[]>() ?? []).ToArray());
            if (!stopped && !reindex && report.GetProperty("failed").GetInt32() == 0)
            {
                roots = files = skipped = [];
                Display();
            }
            await refresh(id);
            Notify($"{label} · See Activity.");
        }
        var review = ActionButton("Review folder contents", DiscoverAsync);
        var index = ActionButton("Index reviewed", () => IndexAsync(false), true);
        var link = ActionButton("Link for subtitles", async () =>
        {
            if (files.Length != 1) throw new InvalidOperationException("Choose one video to link.");
            await LinkAsync(files[0]);
        });
        var remove = ActionButton("Remove from list", () =>
        {
            CheckIdle();
            var i = pending.SelectedIndex;
            if (i < 0 || awaitingFolders) throw new InvalidOperationException("Select a reviewed video first.");
            files = files.Where((_, index) => index != i).ToArray();
            Display();
            return Task.CompletedTask;
        });
        void UpdateButtons()
        {
            review.Visibility = ShowIf(awaitingFolders);
            index.Visibility = remove.Visibility = ShowIf(!awaitingFolders);
            link.Visibility = ShowIf(!awaitingFolders && files.Length == 1);
        }
        pending.RegisterPropertyChangedCallback(ItemsControl.ItemsSourceProperty, (_, _) => UpdateButtons());
        tray.Children.Add(RustyUi.Toolbar(recursive, force));
        tray.Children.Add(RustyUi.Toolbar(review, index, remove, link, ActionButton("Clear selection", () =>
        {
            CheckIdle();
            roots = files = skipped = [];
            awaitingFolders = false;
            Display();
            return Task.CompletedTask;
        })));
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => await GuardAsync(PickAsync));
        var options = Card(FramePanel(Heading("Picture text and chapters"),
            RustyUi.Toolbar(ActionButton("Add videos", PickAsync, true), ActionButton("Add folder", async () =>
            {
                CheckIdle();
                if (await OpenFolderAsync() is string folder) await StageAsync([folder]);
            }), cancel),
            status, indexing, RustyUi.Pair(lang, interval, 338, 1.2),
            RustyUi.Toolbar(ActionButton("Refresh languages", LanguagesAsync), ActionButton("Use selected settings", () =>
            {
                CheckIdle();
                var video = selected();
                interval.SelectedIndex = Array.IndexOf(intervals, video.Interval);
                lang.SelectedItem = string.IsNullOrEmpty(video.Language) ? "Windows default" : video.Language;
                if (lang.SelectedIndex < 0)
                {
                    lang.SelectedIndex = 0;
                    Notify($"{video.Language} OCR is unavailable. Choose an installed language.", InfoBarSeverity.Warning);
                }
                return Task.CompletedTask;
            }), ActionButton("Reindex selected", () => IndexAsync(true))), languageHelp,
            FrameNote("Brief titles need shorter intervals. Only sampled frames are indexed. Cancelling keeps finished videos and the previous index for the current video."),
            tray));
        var storage = Card(FramePanel(Heading("Local storage and privacy"),
            FrameNote("Media Foundation and Windows OCR read the picture only. Optional Windows desktop dictation reads the first audio stream in memory, not the microphone. There are no uploads or automatic folder scans."),
            FrameNote("The unencrypted index contains paths, sizes, modification times, recognized text, timestamps, chapter thumbnails and saved drafts. Library → Remove forgets a video and its drafts, not its source or exported copies."),
            RustyUi.Inset(location), ocrStatus,
            FrameNote("Search results, saved drafts and thumbnail previews work offline without the source. Playback, transcription and slide export need the original, unchanged video.")));
        static Grid Shortcut(string key, string action) => RustyUi.Cells((FrameNote(key), 1), (FrameNote(action), 2));
        var keyboard = Card(FramePanel(Heading("Keyboard"),
            Shortcut("Ctrl+O", "Add videos"), Shortcut("Ctrl+F", "Find text or cues"), Shortcut("Ctrl+B", "Toggle sidebar"),
            Shortcut("Space", "Play or pause silently"), Shortcut("Left / Right", "Step one second"), Shortcut("Ctrl+S", "Save slide or draft")));
        var history = Card(FramePanel(Heading("Latest task"), summary, log, detail));
        var activity = new ScrollViewer { Content = FrameColumns(FramePanel(active, history, keyboard), storage) };
        return (options, activity, LinkFileAsync, paths => StageAsync(paths, true), InitializeAsync, PickAsync);
    }
}
