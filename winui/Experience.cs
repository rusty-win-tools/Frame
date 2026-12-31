using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using System.Text.Json;
using Windows.Media.Core;
using Windows.Media.Playback;
using Windows.Storage;
using Windows.Storage.Streams;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record IndexedVideo(ulong Id, string Name, string Path, ulong Size, ulong Modified, long Duration,
        string Time, string Language, int Interval, long Samples, long Readable, long Chapters)
    {
        public string Summary => Samples == 0 ? $"{Name}   ·   {Time}   ·   Linked for subtitles" :
            $"{Name}   ·   {Time}   ·   {Readable}/{Samples} with text   ·   {Chapters} chapters";
        public bool SameSource(IndexedVideo other) =>
            Path == other.Path && Size == other.Size && Modified == other.Modified && Duration == other.Duration;
    }

    private sealed record Moment(ulong Id, long Pts, string Time, string Text, string? Thumbnail);
    private static readonly JsonSerializerOptions FrameJson = new() { PropertyNameCaseInsensitive = true };
    private static readonly string[] VideoTypes = [".mp4", ".mov", ".m4v", ".avi", ".wmv", ".mkv", ".webm", ".mpg", ".mpeg", ".m2ts"];
    private IndexedVideo[] videos = [];
    private MediaPlayer? framePlayer;
    private MediaSource? frameSource;
    private ulong? previewId;
    private bool frameBusy, frameClosed, captionsBusy, captionsDirty, reviewingFrame;
    private ulong? editingVideoId;
    private Action<string, string[]>? frameReport;
    private Action<string, double?>? frameProgress;
    private readonly HashSet<ulong> unsavedCaptions = [];
    private CaptionPreview? captionPreview;

    partial void OnPreviewClosed()
    {
        frameClosed = true;
        captionPreview?.Dispose();
        framePlayer?.Dispose();
        frameSource?.Dispose();
    }

    private static StackPanel FramePanel(params UIElement[] elements)
    {
        var panel = new StackPanel { Spacing = 10 };
        foreach (var element in elements) panel.Children.Add(element);
        return panel;
    }

    private static StackPanel FrameBar(params UIElement[] elements)
    {
        var panel = FramePanel(elements);
        panel.Spacing = 8;
        panel.Orientation = Orientation.Horizontal;
        return panel;
    }

    private static ListView FrameList(string label, int height)
    {
        var list = new ListView { Height = height };
        AutomationProperties.SetName(list, label);
        return list;
    }

    private static async Task<BitmapImage> FramePictureAsync(JsonElement response)
    {
        var bytes = response.GetProperty("image").GetString() ?? throw new InvalidDataException("Missing decoded frame.");
        using var stream = new MemoryStream(Convert.FromBase64String(bytes)).AsRandomAccessStream();
        var image = new BitmapImage();
        await image.SetSourceAsync(stream);
        return image;
    }

    private Button CancelFrameJob() => ActionButton("Cancel", async () => await CallAsync(new { op = "cancel" }));

    private void ReportFrame(string message, params string[] details) => frameReport?.Invoke(message, details);

    private async Task<JsonElement?> RunFrameJobAsync(object request, Button cancel, TextBlock status)
    {
        if (frameBusy) throw new InvalidOperationException("Finish the current operation first.");
        frameBusy = true;
        cancel.Visibility = Visibility.Visible;
        status.Text = "Preparing…";
        frameProgress?.Invoke(status.Text, 0);
        try
        {
            framePlayer?.Pause();
            captionPreview?.Pause();
            await CallAsync(request);
            while (!frameClosed)
            {
                await Task.Delay(220);
                if (frameClosed) return null;
                var state = await CallAsync(new { op = "progress" });
                if (!state.GetProperty("done").GetBoolean())
                {
                    double progress = state.GetProperty("percent").GetDouble();
                    status.Text = $"{progress:0}%  ·  {state.GetProperty("label")}";
                    frameProgress?.Invoke(status.Text, progress);
                    continue;
                }
                var result = state.GetProperty("result");
                if (!result.TryGetProperty("entries", out _) && result.TryGetProperty("cancelled", out var stopped) && stopped.GetBoolean())
                {
                    status.Text = result.TryGetProperty("count", out var n) ? $"Stopped. Kept {n} finished slides." : "Cancelled. Previous work was kept.";
                    ReportFrame(status.Text);
                    return null;
                }
                status.Text = "Complete.";
                return result;
            }
            return null;
        }
        catch (Exception ex) { status.Text = ex.Message; ReportFrame("Task failed", ex.Message); throw; }
        finally
        {
            frameProgress?.Invoke("", null);
            cancel.Visibility = Visibility.Collapsed;
            frameBusy = false;
        }
    }

    private void BuildPages()
    {
        CanClosePreviewAsync = async () =>
        {
            if (frameBusy || captionsBusy || reviewingFrame) { Notify("Finish or cancel the active task first."); return false; }
            int dirty = unsavedCaptions.Count + (captionsDirty ? 1 : 0);
            return dirty == 0 || await ConfirmAsync("Discard caption edits?",
                $"{dirty} unsaved draft(s). Cancel to save each draft in Subtitles. Exported copies will not be affected.", "Discard");
        };
        var library = FrameList("Indexed and linked videos", 246);
        var path = new TextBlock { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
        var details = FrameNote("Add videos or link a local video for subtitles. You can also drop files and folders here.");
        var libraryCount = Heading("Your library");
        var libraryInfo = Caption("Add a local video. Searching pictures requires Windows OCR.");
        libraryInfo.TextWrapping = TextWrapping.Wrap;
        var lang = new ComboBox { Header = "OCR language", ItemsSource = new[] { "Windows default" }, SelectedIndex = 0 };
        var interval = new ComboBox { Header = "Sample every", ItemsSource = new[] { "250 ms", "500 ms", "1 second", "2 seconds", "5 seconds", "10 seconds", "30 seconds" }, SelectedIndex = 2 };
        var indexCancel = CancelFrameJob();
        indexCancel.Visibility = Visibility.Collapsed;
        var searchInput = new TextBox { PlaceholderText = "Words visible in a video", MaxLength = 500, Width = 272 };
        AutomationProperties.SetName(searchInput, "Search on-screen text");
        var scope = new ComboBox { Width = 190 };
        AutomationProperties.SetName(scope, "Search scope");
        var results = FrameList("Recognized text by timestamp", 310);
        results.IsItemClickEnabled = true;
        var resultInfo = Caption("Enter words, or choose one video and leave the search blank.");
        resultInfo.TextWrapping = TextWrapping.Wrap;
        var player = new MediaPlayerElement { AutoPlay = false, AreTransportControlsEnabled = false, Height = 238 };
        var still = new Image { Height = 238, Stretch = Stretch.Uniform, Visibility = Visibility.Collapsed };
        var stepInfo = FrameNote("");
        var frameSlider = new Slider { Minimum = 0, Maximum = 1, IsEnabled = false, StepFrequency = 1 };
        AutomationProperties.SetName(frameSlider, "Selected frame time in milliseconds");
        AutomationProperties.SetName(player, "Video at selected reading");
        var matched = Heading("No moment selected");
        matched.TextTrimming = TextTrimming.CharacterEllipsis;
        var words = new TextBlock { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
        var chapterList = FrameList("Chapter thumbnails", 340);
        chapterList.IsItemClickEnabled = true;
        var chapterVideo = new ComboBox { Header = "Chapter video", HorizontalAlignment = HorizontalAlignment.Stretch };
        var chapterInfo = FrameNote("Index a video to identify scene changes.");
        var slideName = new TextBox { Header = "PNG name · optional", PlaceholderText = "Video name and timestamp", MaxLength = 240 };
        var slidesCancel = CancelFrameJob();
        slidesCancel.Visibility = Visibility.Collapsed;
        int offset = 0, chapterOffset = 0, searchPage = 0, chapterPage = 0, searchTotal = 0, chapterTotal = 0;
        bool initialized = false, seeking = false, showingStill = false, settingSlider = false;
        bool refreshing = false, choosingChapter = false;
        long requested = 0, stillPts = 0, stillRequest = 0, queryVersion = 0, chapterVersion = 0;
        var seekDelay = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(180) };
        var searchDelay = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(220) };
        IndexedVideo? playing = null;
        Moment? activeMoment = null;
        IndexedVideo? CurrentVideo() => library.SelectedIndex >= 0 && library.SelectedIndex < videos.Length ? videos[library.SelectedIndex] : null;
        IndexedVideo Selected() => CurrentVideo() ?? throw new InvalidOperationException("Choose a video in Library first.");
        void SelectVideo(IndexedVideo video)
        {
            int row = Array.IndexOf(videos, video);
            if (row < 0) throw new InvalidOperationException("This video changed. Choose it in Library again.");
            library.SelectedIndex = row;
        }
        library.SelectionChanged += (_, _) =>
        {
            var selection = CurrentVideo();
            path.Text = selection?.Path ?? "";
            details.Text = selection == null ? "Choose a local video or folder to begin." :
                selection.Samples == 0 ? "Linked for subtitles · No screen text indexed. Use Reindex selected to add OCR and chapters." :
                $"{selection.Size / 1048576d:N1} MiB · {selection.Language} OCR every {selection.Interval:N0} ms · {selection.Readable:N0} of {selection.Samples:N0} frames with text";
        };

        void ClearMoment()
        {
            stillRequest++;
            seekDelay.Stop();
            playing = null;
            previewId = null;
            framePlayer?.Pause();
            if (framePlayer != null) framePlayer.Source = null;
            frameSource?.Dispose();
            frameSource = null;
            activeMoment = null;
            still.Source = null;
            still.Visibility = Visibility.Collapsed;
            player.Visibility = Visibility.Visible;
            showingStill = false;
            frameSlider.IsEnabled = false;
            stepInfo.Text = words.Text = slideName.Text = "";
            matched.Text = "Choose a result or chapter";
        }

        async Task RefreshAsync(ulong? active = null)
        {
            active ??= CurrentVideo()?.Id;
            var updated = (await CallAsync(new { op = "library" })).Deserialize<IndexedVideo[]>(FrameJson) ?? [];
            if (frameClosed) return;
            ulong? scoped = scope.SelectedIndex > 0 ? videos[scope.SelectedIndex - 1].Id : null;
            refreshing = true;
            try
            {
                ClearMoment();
                queryVersion++;
                chapterVersion++;
                searchDelay.Stop();
                videos = updated;
                libraryCount.Text = videos.Length == 0 ? "No videos yet" : $"Your library · {videos.Length:N0} videos";
                library.ItemsSource = videos.Select(v => v.Summary).ToArray();
                library.SelectedIndex = videos.Length == 0 ? -1 : Math.Max(0, Array.FindIndex(videos, v => v.Id == active));
                scope.ItemsSource = videos.Select(v => v.Name).Prepend("All indexed videos").ToArray();
                scope.SelectedIndex = Array.FindIndex(videos, v => v.Id == scoped) + 1;
                results.Items.Clear();
                chapterList.Items.Clear();
                resultInfo.Text = videos.Length == 0 ? "Add videos or drop a folder in Library to index words in the picture." : "Enter words or browse one video.";
                searchTotal = offset = chapterTotal = chapterOffset = 0;
                initialized = true;
            }
            finally { refreshing = false; }
            if (scope.SelectedIndex > 0 || !string.IsNullOrWhiteSpace(searchInput.Text)) searchDelay.Start();
        }

        void SetSlider(long pts)
        {
            settingSlider = true;
            frameSlider.Value = Math.Min(pts / 10000, frameSlider.Maximum);
            settingSlider = false;
        }
        async Task StillAsync(long pts, int direction = 0)
        {
            if (playing is not IndexedVideo video || frameBusy) return;
            var request = ++stillRequest;
            framePlayer?.Pause();
            pts = Math.Clamp(pts, 0, Math.Max(0, video.Duration - 1) * 10000);
            var response = await CallAsync(new { op = "still", id = video.Id, pts, direction });
            var image = await FramePictureAsync(response);
            if (frameClosed || playing != video || stillRequest != request) return;
            showingStill = true;
            player.Visibility = Visibility.Collapsed;
            still.Visibility = Visibility.Visible;
            still.Source = image;
            stillPts = response.GetProperty("pts").GetInt64();
            stepInfo.Text = $"{response.GetProperty("time")} / {video.Time} · {response.GetProperty("width")} × {response.GetProperty("height")} · Decoded still";
            SetSlider(stillPts);
        }
        async Task MoveAsync(long pts)
        {
            if (playing is not IndexedVideo video) return;
            pts = Math.Clamp(pts, 0, Math.Max(0, video.Duration - 1) * 10000);
            if (showingStill || framePlayer?.PlaybackSession.CanSeek != true)
            {
                await StillAsync(pts);
                return;
            }
            stillRequest++;
            framePlayer.Pause();
            framePlayer.PlaybackSession.Position = TimeSpan.FromTicks(pts);
            SetSlider(pts);
        }
        long DisplayedTime() => seekDelay.IsEnabled ? (long)frameSlider.Value * 10000 :
            showingStill ? stillPts : framePlayer?.PlaybackSession.CanSeek == true ? framePlayer.PlaybackSession.Position.Ticks : requested;
        async Task TransportAsync(int step)
        {
            if (playing == null) throw new InvalidOperationException("Select an indexed result or chapter first.");
            if (step != 0) { await MoveAsync(DisplayedTime() + step * TimeSpan.TicksPerSecond); return; }
            if (framePlayer?.PlaybackSession.CanSeek != true) throw new InvalidOperationException("Playback unavailable. Use the frame slider or step buttons.");
            if (showingStill)
            {
                stillRequest++;
                framePlayer.PlaybackSession.Position = TimeSpan.FromTicks(stillPts);
                still.Visibility = Visibility.Collapsed;
                player.Visibility = Visibility.Visible;
                showingStill = false;
            }
            if (framePlayer.PlaybackSession.PlaybackState == MediaPlaybackState.Playing) framePlayer.Pause();
            else framePlayer.Play();
        }
        seekDelay.Tick += async (_, _) =>
        {
            seekDelay.Stop();
            if (!frameClosed) await GuardAsync(() => MoveAsync((long)frameSlider.Value * 10000));
        };
        frameSlider.ValueChanged += (_, _) =>
        {
            if (settingSlider || playing == null) return;
            framePlayer?.Pause();
            seekDelay.Stop();
            seekDelay.Start();
        };
        Closed += (_, _) => { seekDelay.Stop(); searchDelay.Stop(); };
        async Task ShowMomentAsync(Moment match)
        {
            if (seeking) return;
            if (frameBusy) throw new InvalidOperationException("Finish or cancel the current task before seeking.");
            seeking = true;
            try
            {
                var video = videos.First(v => v.Id == match.Id);
                SelectVideo(video);
                if (previewId != video.Id) ClearMoment();
                long request = ++stillRequest;
                playing = null;
                activeMoment = match;
                seekDelay.Stop();
                framePlayer?.Pause();
                still.Visibility = Visibility.Collapsed;
                player.Visibility = Visibility.Visible;
                showingStill = false;
                frameSlider.IsEnabled = false;
                stepInfo.Text = "Checking source…";
                matched.Text = $"{match.Time} · {video.Name}";
                ToolTipService.SetToolTip(matched, video.Path);
                words.Text = match.Text;
                var info = await CallAsync(new { op = "source", id = match.Id });
                if (frameClosed || request != stillRequest) return;
                requested = match.Pts;
                playing = video;
                settingSlider = true;
                frameSlider.Maximum = Math.Max(1, video.Duration - 1);
                frameSlider.IsEnabled = true;
                SetSlider(requested);
                if (framePlayer == null)
                {
                    framePlayer = new MediaPlayer { AutoPlay = false, IsMuted = true };
                    player.SetMediaPlayer(framePlayer);
                    framePlayer.MediaOpened += (_, _) => DispatcherQueue.TryEnqueue(async () =>
                    {
                        if (frameClosed || playing == null || playing.Id != previewId) return;
                        if (framePlayer.PlaybackSession.CanSeek)
                        {
                            framePlayer.PlaybackSession.Position = TimeSpan.FromTicks(requested);
                            stepInfo.Text = $"{FrameTime(requested / 10000)} / {playing.Time} · Silent preview";
                        }
                        else await GuardAsync(() => StillAsync(requested));
                    });
                    framePlayer.MediaFailed += (_, _) => DispatcherQueue.TryEnqueue(async () =>
                    {
                        if (frameClosed || playing == null || playing.Id != previewId) return;
                        Notify("Live playback unavailable. Trying decoded stills.", InfoBarSeverity.Warning);
                        await GuardAsync(() => StillAsync(requested));
                    });
                    framePlayer.PlaybackSession.PositionChanged += (_, _) => DispatcherQueue.TryEnqueue(() =>
                    {
                        if (frameClosed || showingStill || playing == null || seekDelay.IsEnabled) return;
                        var session = framePlayer.PlaybackSession;
                        var pts = session.Position.Ticks;
                        SetSlider(pts);
                        stepInfo.Text = $"{FrameTime(pts / 10000)} / {playing.Time} · {session.NaturalVideoWidth} × {session.NaturalVideoHeight} · Silent";
                    });
                }
                framePlayer.Pause();
                if (previewId != video.Id)
                {
                    try
                    {
                        var file = await StorageFile.GetFileFromPathAsync(info.GetProperty("path").GetString());
                        if (frameClosed || playing != video || request != stillRequest) return;
                        frameSource = MediaSource.CreateFromStorageFile(file);
                        previewId = video.Id;
                        framePlayer.Source = frameSource;
                    }
                    catch (Exception error) when (error is IOException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException)
                    {
                        if (frameClosed || playing != video) return;
                        previewId = video.Id;
                        Notify($"Live playback unavailable. Trying decoded stills. {error.Message}", InfoBarSeverity.Warning);
                        await StillAsync(requested);
                    }
                }
                else if (framePlayer.PlaybackSession.CanSeek)
                {
                    framePlayer.PlaybackSession.Position = TimeSpan.FromTicks(requested);
                    stepInfo.Text = $"{match.Time} / {video.Time} · Silent preview";
                }
                else await StillAsync(requested);
            }
            catch (PreviewException error)
            {
                if (playing == null)
                {
                    previewId = null;
                    if (framePlayer != null) framePlayer.Source = null;
                    frameSource?.Dispose();
                    frameSource = null;
                }
                stepInfo.Text = $"{error.Message} The indexed text is still available.";
                throw;
            }
            finally { seeking = false; }
        }
        async void ChooseMoment(object sender, ItemClickEventArgs args)
        {
            if (args.ClickedItem is FrameworkElement { Tag: Moment match }) await GuardAsync(() => ShowMomentAsync(match));
        }
        results.ItemClick += ChooseMoment;
        chapterList.ItemClick += ChooseMoment;
        void MomentMenu(ListView list)
        {
            FrameListMenu(list, row =>
            {
                var moment = (Moment)((FrameworkElement)list.Items[row]).Tag;
                var actions = new List<(string, Func<Task>)> { ("Copy timestamp", () => { CopyFrameText(moment.Time); return Task.CompletedTask; }) };
                if (moment.Text.Length > 0) actions.Add(("Copy text", () => { CopyFrameText(moment.Text); return Task.CompletedTask; }));
                return actions;
            });
        }
        MomentMenu(results);
        MomentMenu(chapterList);

        async Task SearchAsync(int pageOffset, bool seekFirst = false)
        {
            searchDelay.Stop();
            long version = ++queryVersion;
            if (frameBusy) { resultInfo.Text = "Finish the active task before searching."; return; }
            if (!initialized)
            {
                await RefreshAsync();
                searchDelay.Stop();
                version = ++queryVersion;
            }
            ulong? id = scope.SelectedIndex > 0 ? videos[scope.SelectedIndex - 1].Id : null;
            if (id == null && string.IsNullOrWhiteSpace(searchInput.Text))
            {
                searchTotal = offset = 0;
                results.Items.Clear();
                resultInfo.Text = "Enter words in the picture, or choose one video to browse every reading.";
                return;
            }
            resultInfo.Text = "Searching the local index…";
            var response = await CallAsync(new { op = "search", query = searchInput.Text, id, offset = pageOffset });
            if (frameClosed || version != queryVersion) return;
            offset = pageOffset;
            searchPage = response.GetProperty("size").GetInt32();
            searchTotal = response.GetProperty("total").GetInt32();
            results.Items.Clear();
            foreach (var item in response.GetProperty("items").Deserialize<Moment[]>(FrameJson) ?? [])
            {
                var snippet = item.Text.Replace('\n', ' ');
                var text = new TextBlock { Text = snippet, TextWrapping = TextWrapping.Wrap, MaxLines = 2, TextTrimming = TextTrimming.CharacterEllipsis };
                var video = videos.First(v => v.Id == item.Id);
                var row = FramePanel(Caption($"{item.Time}   ·   {video.Name}"), text);
                row.Tag = item;
                ToolTipService.SetToolTip(row, video.Path);
                row.Spacing = 3;
                row.Margin = new Thickness(0, 5, 0, 5);
                results.Items.Add(row);
            }
            resultInfo.Text = searchTotal == 0 ? "No matching text. Try a shorter phrase or a smaller sample interval." :
                $"Showing {offset + 1}–{offset + results.Items.Count} of {searchTotal} readings";
            if (seekFirst && results.Items.Count > 0 && results.Items[0] is FrameworkElement { Tag: Moment first })
            {
                results.SelectedIndex = 0;
                await ShowMomentAsync(first);
            }
        }
        void SearchChanged()
        {
            if (refreshing || !initialized || frameClosed) return;
            queryVersion++;
            searchDelay.Stop();
            ClearMoment();
            results.Items.Clear();
            searchTotal = offset = 0;
            searchDelay.Start();
        }
        searchDelay.Tick += async (_, _) =>
        {
            searchDelay.Stop();
            if (!frameClosed) await GuardAsync(() => SearchAsync(0));
        };
        scope.SelectionChanged += (_, _) => SearchChanged();
        searchInput.TextChanging += (_, _) => SearchChanged();
        searchInput.KeyDown += async (_, args) =>
        {
            if (args.Key == VirtualKey.Enter) { args.Handled = true; await GuardAsync(() => SearchAsync(0, true)); }
        };

        async Task ChaptersAsync(int pageOffset)
        {
            if (frameBusy) { chapterInfo.Text = "Finish the active task, then refresh chapters."; return; }
            long version = ++chapterVersion;
            chapterList.Items.Clear();
            chapterTotal = 0;
            if (CurrentVideo() is not IndexedVideo video) { chapterInfo.Text = "Choose a video in Library."; return; }
            if (playing != null && playing.Id != video.Id) ClearMoment();
            chapterInfo.Text = "Reading chapter thumbnails…";
            var response = await CallAsync(new { op = "chapters", id = video.Id, offset = pageOffset });
            if (frameClosed || version != chapterVersion) return;
            chapterOffset = pageOffset;
            chapterPage = response.GetProperty("size").GetInt32();
            chapterTotal = response.GetProperty("total").GetInt32();
            foreach (var chapter in response.GetProperty("items").Deserialize<Moment[]>(FrameJson) ?? [])
            {
                var image = new Image { Width = 112, Height = 76 };
                if (chapter.Thumbnail != null)
                {
                    using var stream = new InMemoryRandomAccessStream();
                    using var writer = new DataWriter(stream);
                    writer.WriteBytes(Convert.FromBase64String(chapter.Thumbnail));
                    await writer.StoreAsync();
                    writer.DetachStream();
                    stream.Seek(0);
                    var bitmap = new BitmapImage();
                    await bitmap.SetSourceAsync(stream);
                    if (frameClosed || version != chapterVersion) return;
                    image.Source = bitmap;
                }
                var text = new TextBlock { Text = string.IsNullOrWhiteSpace(chapter.Text) ? "Scene change" : chapter.Text, MaxLines = 2, TextWrapping = TextWrapping.Wrap };
                var row = Row(image, FramePanel(Heading(chapter.Time), text), new Border());
                row.Tag = chapter;
                chapterList.Items.Add(row);
            }
            chapterInfo.Text = chapterTotal == 0 ? "Linked for subtitles only. Choose Reindex selected in Library to find chapters." : $"Chapters {chapterOffset + 1}–{chapterOffset + chapterList.Items.Count} of {chapterTotal}";
        }

        var searchCard = Card(FramePanel(resultInfo, results, FrameTools(
            ActionButton("Previous", () => SearchAsync(Math.Max(0, offset - searchPage))),
            ActionButton("Next", () => offset + searchPage < searchTotal ? SearchAsync(offset + searchPage) : Task.CompletedTask))));
        async Task SaveSlideAsync()
        {
            if (frameBusy || captionsBusy || reviewingFrame) throw new InvalidOperationException("Finish the active task first.");
            if (playing == null || previewId != playing.Id) throw new InvalidOperationException("Choose a result or chapter first.");
            framePlayer?.Pause();
            long pts = Math.Clamp(DisplayedTime(), 0, Math.Max(0, playing.Duration - 1) * 10000);
            var video = playing;
            var name = string.IsNullOrWhiteSpace(slideName.Text) ? null : slideName.Text.Trim();
            if (await OpenFolderAsync() is not string folder) return;
            if (video != playing || frameBusy || captionsBusy) throw new InvalidOperationException("Select the frame again.");
            frameBusy = true;
            try
            {
                var saved = await CallAsync(new { op = "capture", id = video.Id, pts, folder, name, confirmed = true });
                ReportFrame($"Saved a slide from {video.Name}", saved.GetProperty("path").GetString() ?? "");
                Notify($"Saved {saved.GetProperty("path")}", InfoBarSeverity.Success);
            }
            finally { frameBusy = false; }
        }
        var videoCard = Card(FramePanel(matched, player, still, stepInfo, frameSlider,
            FrameTools(ActionButton("−1 s", () => TransportAsync(-1)), ActionButton("Play / pause", () => TransportAsync(0)),
                ActionButton("+1 s", () => TransportAsync(1))),
            FrameTools(ActionButton("Previous frame", () => StillAsync(DisplayedTime(), -1)),
                ActionButton("Still", () => StillAsync(DisplayedTime())),
                ActionButton("Next frame", () => StillAsync(DisplayedTime(), 1))),
            new ScrollViewer { Content = words, MaxHeight = 132 },
            FrameTools(ActionButton("Match", () => playing != null ? MoveAsync(requested) :
                activeMoment != null ? ShowMomentAsync(activeMoment) : Task.CompletedTask),
            ActionButton("Copy text", () =>
            {
                if (!string.IsNullOrEmpty(activeMoment?.Text)) CopyFrameText(activeMoment.Text);
                return Task.CompletedTask;
            }), ActionButton("Copy time", () =>
            {
                if (activeMoment != null) CopyFrameText(activeMoment.Time);
                return Task.CompletedTask;
            })), slideName, ActionButton("Save slide", SaveSlideAsync, true)));
        var searchSlot = new Border();
        var chapterSlot = new Border();
        void PlacePreview(Border target)
        {
            if (target.Child == videoCard) return;
            searchSlot.Child = chapterSlot.Child = null;
            target.Child = videoCard;
        }
        var searchPageView = new ScrollViewer
        {
            Content = FramePanel(FrameTools(searchInput, scope, ActionButton("Search", () => SearchAsync(0), true),
                ActionButton("Clear", () => { searchInput.Text = ""; return Task.CompletedTask; })),
                FrameNote("Search sampled words in the picture. Case and repeated spaces are ignored. Enter seeks the first result."),
                FrameColumns(searchCard, searchSlot))
        };
        void PauseWhenHidden(FrameworkElement page) => page.RegisterPropertyChangedCallback(UIElement.VisibilityProperty, (_, _) =>
        {
            if (page.Visibility != Visibility.Visible)
            {
                framePlayer?.Pause();
                seekDelay.Stop();
                stillRequest++;
                if (page != searchPageView) chapterVersion++;
            }
        });
        PauseWhenHidden(searchPageView);
        AddPage("Search video text", "\uE721", searchPageView, async () =>
        {
            PlacePreview(searchSlot);
            if (!initialized) await RefreshAsync();
        }, ActionButton("Library", () => { GoTo(1); return Task.CompletedTask; }));

        var importer = FrameImport(lang, interval, libraryInfo, indexCancel, Selected, RefreshAsync);
        ReceivePathsAsync = importer.Receive;
        library.DoubleTapped += (_, _) => { if (CurrentVideo() is IndexedVideo item) GoTo(item.Samples == 0 ? 3 : 2); };
        async Task BrowseAsync(IndexedVideo video)
        {
            SelectVideo(video);
            scope.SelectedIndex = library.SelectedIndex + 1;
            searchInput.Text = "";
            GoTo(0);
            await SearchAsync(0);
        }
        FrameListMenu(library, row =>
        {
            var video = videos[row];
            var actions = new List<(string, Func<Task>)>
            {
                ("Edit subtitles", () => { SelectVideo(video); GoTo(3); return Task.CompletedTask; })
            };
            if (video.Samples > 0)
            {
                actions.Add(("Browse recognized text", () => BrowseAsync(video)));
                actions.Add(("View chapters", () => { SelectVideo(video); GoTo(2); return Task.CompletedTask; }));
            }
            actions.Add(("Copy path", () => { CopyFrameText(video.Path); return Task.CompletedTask; }));
            return actions;
        });
        var management = Card(FramePanel(libraryCount, library, path, details, FrameTools(
            ActionButton("Browse text", () => BrowseAsync(Selected())),
            ActionButton("Chapters", () => { Selected(); GoTo(2); return Task.CompletedTask; }),
            ActionButton("Subtitles", () => { Selected(); GoTo(3); return Task.CompletedTask; }),
            ActionButton("Copy path", () => { CopyFrameText(Selected().Path); return Task.CompletedTask; }),
            ActionButton("Show file", async () =>
            {
                var info = await CallAsync(new { op = "source", id = Selected().Id });
                var item = await StorageFile.GetFileFromPathAsync(info.GetProperty("path").GetString());
                var folder = await item.GetParentAsync() ?? throw new IOException("The video's folder is unavailable.");
                var options = new FolderLauncherOptions();
                options.ItemsToSelect.Add(item);
                if (!await Launcher.LaunchFolderAsync(folder, options)) Notify("Cannot open this folder.", InfoBarSeverity.Warning);
            }),
            ActionButton("Remove", async () =>
            {
                var video = Selected();
                if (frameBusy || captionsBusy || reviewingFrame || (captionsDirty && editingVideoId == video.Id) || unsavedCaptions.Contains(video.Id))
                    throw new InvalidOperationException("Finish processing and save or discard your subtitle edits first.");
                if (!await ConfirmAsync($"Remove {video.Name}?", $"{video.Path}\n\nRemove its local index, thumbnails and saved captions permanently? Original video and exported copies will not be touched.", "Remove")) return;
                frameBusy = true;
                try
                {
                    await CallAsync(new { op = "remove", id = video.Id, confirmed = true });
                    if (editingVideoId == video.Id && forgetFrameDraft != null) await forgetFrameDraft();
                    await RefreshAsync();
                    ReportFrame($"Removed {video.Name} from the local index.");
                }
                finally { frameBusy = false; }
            }))));
        AddPage("Library", "\uE8F1", new ScrollViewer { Content = FramePanel(importer.Options, management) },
            async () =>
            {
                if (!initialized) await RefreshAsync();
                await importer.Initialize();
            },
            commands: ActionButton("Link without OCR", importer.Link));
        var chapters = FramePanel(chapterVideo, chapterInfo, chapterList, FrameTools(
            ActionButton("Previous", () => ChaptersAsync(Math.Max(0, chapterOffset - chapterPage))),
            ActionButton("Next", () => chapterOffset + chapterPage < chapterTotal ? ChaptersAsync(chapterOffset + chapterPage) : Task.CompletedTask),
            ActionButton("Refresh", () => ChaptersAsync(0)), slidesCancel),
            FrameNote("Chapters mark the first sampled frame and visual changes. Select a thumbnail to seek or export all full-resolution PNGs."));
        var chapterView = new ScrollViewer { Content = FrameColumns(Card(chapters), chapterSlot) };
        PauseWhenHidden(chapterView);
        chapterVideo.SelectionChanged += async (_, _) =>
        {
            if (choosingChapter || chapterVideo.SelectedIndex < 0 || chapterVideo.SelectedIndex >= videos.Length) return;
            library.SelectedIndex = chapterVideo.SelectedIndex;
            await GuardAsync(() => ChaptersAsync(0));
        };
        AddPage("Chapters", "\uE8A9", chapterView, async () =>
        {
            PlacePreview(chapterSlot);
            if (!initialized) await RefreshAsync();
            choosingChapter = true;
            chapterVideo.ItemsSource = videos.Select(v => v.Name).ToArray();
            chapterVideo.SelectedIndex = library.SelectedIndex;
            choosingChapter = false;
            await ChaptersAsync(0);
        },
            ActionButton("Export slides", async () =>
            {
                if (frameBusy || captionsBusy || reviewingFrame) throw new InvalidOperationException("Finish the active task first.");
                var video = Selected();
                if (video.Chapters == 0) throw new InvalidOperationException("Index this video before exporting chapters.");
                if (await OpenFolderAsync() is not string folder) return;
                if (!await ConfirmAsync("Export chapter slides?", $"Write {video.Chapters} full-resolution PNGs from {video.Name} to this empty folder:\n{folder}\n\nExisting files are never replaced. Cancelling keeps completed slides.", "Export")) return;
                var result = await RunFrameJobAsync(new { op = "slides", id = video.Id, folder, confirmed = true }, slidesCancel, chapterInfo);
                if (!result.HasValue) return;
                chapterInfo.Text = $"Saved {result.Value.GetProperty("count")} slides in {folder}";
                ReportFrame(chapterInfo.Text);
            }, true));
        BuildFrameCaptions(CurrentVideo, SelectVideo, importer.Link);
        AddPage("Activity", "\uE9F9", importer.Activity, importer.Initialize);
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
        {
            if (captionView?.Visibility == Visibility.Visible) findCaption?.Invoke();
            else { GoTo(0); searchInput.Focus(FocusState.Keyboard); searchInput.SelectAll(); }
        });
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, async () =>
        {
            if (captionView?.Visibility == Visibility.Visible && saveCaptionDraft != null) await GuardAsync(saveCaptionDraft);
            else if (searchPageView.Visibility == Visibility.Visible || chapterView.Visibility == Visibility.Visible) await GuardAsync(SaveSlideAsync);
        });
        Root.KeyDown += async (_, args) =>
        {
            if (args.Handled || args.Key is not (VirtualKey.Space or VirtualKey.Left or VirtualKey.Right)) return;
            for (var element = args.OriginalSource as DependencyObject; element != null; element = VisualTreeHelper.GetParent(element))
                if (element is TextBox or NumberBox or ComboBox or Slider or Button or CheckBox or ContentDialog) return;
            int step = args.Key switch { VirtualKey.Left => -1, VirtualKey.Right => 1, _ => 0 };
            if (captionView?.Visibility == Visibility.Visible)
            {
                args.Handled = true;
                await GuardAsync(() => { captionTransport?.Invoke(step); return Task.CompletedTask; });
            }
            else if (searchPageView.Visibility == Visibility.Visible || chapterView.Visibility == Visibility.Visible)
            {
                args.Handled = true;
                await GuardAsync(() => TransportAsync(step));
            }
        };
    }
}
