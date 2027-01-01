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

    private static Grid LibraryRow(IndexedVideo? video)
    {
        bool header = video == null;
        string readable = video == null ? "With text" : video.Samples == 0 ? "Linked" : $"{video.Readable:N0}/{video.Samples:N0}";
        var row = RustyUi.Cells((RustyUi.Cell(video?.Name ?? "Video", muted: header), 2),
            (RustyUi.Cell(video?.Time ?? "Duration", true, header), 1.48),
            (RustyUi.Cell(readable, true, header), 1.42),
            (RustyUi.Cell(video?.Chapters.ToString("N0") ?? "Chapters", true, header), 1));
        if (video != null)
        {
            AutomationProperties.SetName(row, video.Summary);
            ToolTipService.SetToolTip(row, video.Path);
        }
        return row;
    }

    private static ListView FrameList(string label, int height)
    {
        var list = new ListView { MaxHeight = height, ItemContainerStyle = StyleFor("ResultItem") };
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
        cancel.StartBringIntoView();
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
        var library = FrameList("Indexed and linked videos", 382);
        library.Header = FrameHeader(LibraryRow(null));
        library.ContainerContentChanging += (_, args) =>
        {
            if (args.InRecycleQueue || args.Item is not IndexedVideo video) return;
            args.ItemContainer.Content = LibraryRow(video);
            args.Handled = true;
        };
        var libraryBody = new Grid();
        var emptyLibrary = RustyUi.Empty("\uE8F1", "No videos in the library",
            "Add videos or a folder to review them for indexing. Link a video without OCR to work on subtitles only.");
        var path = new TextBlock { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
        var details = FrameNote("Add videos or link a local video for subtitles. You can also drop files and folders here.");
        var libraryCount = Heading("Your library");
        var libraryInfo = Caption("Add a local video. Searching pictures requires Windows OCR.");
        libraryInfo.TextWrapping = TextWrapping.Wrap;
        var lang = new ComboBox { Header = "OCR language", ItemsSource = new[] { "Windows default" }, SelectedIndex = 0, HorizontalAlignment = HorizontalAlignment.Stretch };
        var interval = new ComboBox { Header = "Sample every", ItemsSource = new[] { "250 ms", "500 ms", "1 second", "2 seconds", "5 seconds", "10 seconds", "30 seconds" }, SelectedIndex = 2, HorizontalAlignment = HorizontalAlignment.Stretch };
        var indexCancel = CancelFrameJob();
        indexCancel.Visibility = Visibility.Collapsed;
        var searchInput = new TextBox { PlaceholderText = "Find words in the picture  ·  Ctrl+F", MaxLength = 500 };
        AutomationProperties.SetName(searchInput, "Search on-screen text");
        var scope = new ComboBox { HorizontalAlignment = HorizontalAlignment.Stretch };
        AutomationProperties.SetName(scope, "Search scope");
        var results = FrameList("Recognized text by timestamp", 512);
        var resultPager = new FramePager();
        results.Visibility = Visibility.Collapsed;
        results.Header = FrameHeader(RustyUi.Cells((RustyUi.Cell("Video", muted: true), 1.9), (RustyUi.Cell("Time", true, true), 1)));
        results.IsItemClickEnabled = true;
        var resultInfo = FrameNote("Enter words, or choose one video and leave the search blank.");
        var player = new MediaPlayerElement { AutoPlay = false, AreTransportControlsEnabled = false };
        var still = new Image { Stretch = Stretch.Uniform, Visibility = Visibility.Collapsed };
        AutomationProperties.SetName(still, "Decoded frame for slide export");
        var momentBody = new Grid { Visibility = Visibility.Collapsed };
        var noMoment = RustyUi.Empty("\uE714", "Inspect a frame",
            "Select a reading or chapter to see its video, step through frames and save a full-resolution PNG.");
        var transport = new Grid();
        var saveControls = new Grid();
        var stepInfo = FrameNote("");
        var frameSlider = new Slider { Minimum = 0, Maximum = 1, IsEnabled = false, StepFrequency = 1 };
        AutomationProperties.SetName(frameSlider, "Selected frame time in milliseconds");
        AutomationProperties.SetName(player, "Video at selected reading");
        var matched = Heading("No moment selected");
        matched.TextTrimming = TextTrimming.CharacterEllipsis;
        var words = new TextBlock { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
        var recognized = RustyUi.Inset(new ScrollViewer { Content = words, MaxHeight = 120 });
        var chapterList = FrameList("Chapter thumbnails", 498);
        var chapterPager = new FramePager();
        chapterList.IsItemClickEnabled = true;
        var chapterVideo = new ComboBox { Header = "Chapter video", HorizontalAlignment = HorizontalAlignment.Stretch };
        var chapterInfo = FrameNote("Index a video to identify scene changes.");
        var slideName = new TextBox { Header = "PNG name · optional", PlaceholderText = "Video name and timestamp", MaxLength = 240 };
        var slidesCancel = CancelFrameJob();
        slidesCancel.Visibility = Visibility.Collapsed;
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
            momentBody.Visibility = Visibility.Collapsed;
            noMoment.Visibility = Visibility.Visible;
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
                libraryCount.Text = videos.Length == 1 ? "1 video" : $"{videos.Length:N0} videos";
                libraryBody.Visibility = ShowIf(videos.Length > 0);
                emptyLibrary.Visibility = ShowIf(videos.Length == 0);
                library.ItemsSource = videos;
                library.SelectedIndex = videos.Length == 0 ? -1 : Math.Max(0, Array.FindIndex(videos, v => v.Id == active));
                scope.ItemsSource = videos.Select(v => v.Name).Prepend("All indexed videos").ToArray();
                scope.SelectedIndex = Array.FindIndex(videos, v => v.Id == scoped) + 1;
                results.Items.Clear();
                results.Visibility = Visibility.Collapsed;
                chapterList.Items.Clear();
                resultInfo.Text = videos.Length == 0 ? "Add videos (Ctrl+O) or drop a folder to review it for indexing." : "Enter words or browse one video.";
                resultPager.Update();
                chapterPager.Update();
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
                noMoment.Visibility = Visibility.Collapsed;
                momentBody.Visibility = Visibility.Visible;
                transport.Visibility = saveControls.Visibility = Visibility.Collapsed;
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
                recognized.Visibility = ShowIf(!string.IsNullOrEmpty(match.Text));
                var info = await CallAsync(new { op = "source", id = match.Id });
                if (frameClosed || request != stillRequest) return;
                requested = match.Pts;
                playing = video;
                transport.Visibility = saveControls.Visibility = Visibility.Visible;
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
                results.Items.Clear();
                results.Visibility = Visibility.Collapsed;
                resultPager.Update();
                resultInfo.Text = "Enter words in the picture, or choose one video to browse every reading.";
                return;
            }
            resultInfo.Text = "Searching the local index…";
            var response = await CallAsync(new { op = "search", query = searchInput.Text, id, offset = pageOffset });
            if (frameClosed || version != queryVersion) return;
            int searchTotal = response.GetProperty("total").GetInt32();
            resultPager.Update(pageOffset, response.GetProperty("size").GetInt32(), searchTotal);
            results.Items.Clear();
            foreach (var item in response.GetProperty("items").Deserialize<Moment[]>(FrameJson) ?? [])
            {
                var snippet = item.Text.Replace('\n', ' ');
                var text = new TextBlock { Text = snippet, TextWrapping = TextWrapping.Wrap, MaxLines = 2, TextTrimming = TextTrimming.CharacterEllipsis };
                var video = videos.First(v => v.Id == item.Id);
                var row = FramePanel(RustyUi.Cells((RustyUi.Cell(video.Name, muted: true), 1.9),
                    (RustyUi.Cell(item.Time, numeric: true), 1)), text);
                row.Tag = item;
                ToolTipService.SetToolTip(row, video.Path);
                AutomationProperties.SetName(row, $"{video.Name}, {item.Time}, {snippet}");
                row.Spacing = 3;
                results.Items.Add(row);
            }
            results.Visibility = ShowIf(results.Items.Count > 0);
            resultInfo.Text = searchTotal == 0 ? "No matching text. Try a shorter phrase or a smaller sample interval." :
                $"Showing {pageOffset + 1:N0}–{pageOffset + results.Items.Count:N0} of {searchTotal:N0} readings";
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
            results.Visibility = Visibility.Collapsed;
            resultPager.Update();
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
            chapterPager.Update();
            chapterList.Visibility = Visibility.Collapsed;
            if (CurrentVideo() is not IndexedVideo video) { chapterInfo.Text = "Choose a video in Library."; return; }
            if (playing != null && playing.Id != video.Id) ClearMoment();
            chapterInfo.Text = "Reading chapter thumbnails…";
            var response = await CallAsync(new { op = "chapters", id = video.Id, offset = pageOffset });
            if (frameClosed || version != chapterVersion) return;
            int chapterTotal = response.GetProperty("total").GetInt32();
            foreach (var chapter in response.GetProperty("items").Deserialize<Moment[]>(FrameJson) ?? [])
            {
                var image = new Image { Height = 80, Stretch = Stretch.Uniform };
                AutomationProperties.SetName(image, $"Chapter at {chapter.Time}");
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
                var text = RustyUi.Cell(string.IsNullOrWhiteSpace(chapter.Text) ? "Scene change" : chapter.Text);
                text.MaxLines = 2;
                text.TextWrapping = TextWrapping.Wrap;
                var summary = FramePanel(RustyUi.Cell(chapter.Time, numeric: true), text);
                summary.Spacing = 4;
                var row = RustyUi.Cells((image, 1), (summary, 1.45));
                row.Tag = chapter;
                AutomationProperties.SetName(row, $"{chapter.Time}, {text.Text}");
                chapterList.Items.Add(row);
            }
            chapterList.Visibility = ShowIf(chapterList.Items.Count > 0);
            chapterPager.Update(pageOffset, response.GetProperty("size").GetInt32(), chapterTotal);
            chapterInfo.Text = chapterTotal == 0 ? "No chapters. Choose Reindex selected in Library to find scene changes." :
                $"Chapters {pageOffset + 1:N0}–{pageOffset + chapterList.Items.Count:N0} of {chapterTotal:N0}";
        }

        resultPager.Bind(this, offset => SearchAsync(offset));
        chapterPager.Bind(this, ChaptersAsync);
        var searchCard = Card(FramePanel(Row(new Grid(), resultInfo, resultPager.Commands), results));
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
        var play = ActionButton("Play / pause", () => TransportAsync(0));
        ToolTipService.SetToolTip(play, "Toggle silent playback (Space)");
        transport.Children.Add(FramePanel(FrameScreen(player, still), frameSlider,
            RustyUi.Toolbar(ActionButton("−1 s", () => TransportAsync(-1)), play,
                ActionButton("+1 s", () => TransportAsync(1)), ActionButton("Still", () => StillAsync(DisplayedTime())),
                ActionButton("Previous frame", () => StillAsync(DisplayedTime(), -1)),
                ActionButton("Next frame", () => StillAsync(DisplayedTime(), 1)))));
        var saveSlide = ActionButton("Save slide", SaveSlideAsync, true);
        ToolTipService.SetToolTip(saveSlide, "Save this frame as a new PNG (Ctrl+S)");
        saveSlide.VerticalAlignment = VerticalAlignment.Bottom;
        saveControls.Children.Add(RustyUi.Pair(slideName, saveSlide, 366, 2));
        var momentActions = RustyUi.Toolbar(
            ActionButton("Return to match", () => playing != null ? MoveAsync(requested) :
                activeMoment != null ? ShowMomentAsync(activeMoment) : Task.CompletedTask),
            ActionButton("Copy text", () =>
            {
                if (!string.IsNullOrEmpty(activeMoment?.Text)) CopyFrameText(activeMoment.Text);
                return Task.CompletedTask;
            }), ActionButton("Copy time", () =>
            {
                if (activeMoment != null) CopyFrameText(activeMoment.Time);
                return Task.CompletedTask;
            }));
        momentBody.Children.Add(Card(FramePanel(matched, transport, stepInfo, recognized, momentActions, saveControls)));
        var videoCard = new Grid { Children = { noMoment, momentBody } };
        var searchSlot = new Border();
        var chapterSlot = new Border();
        void PlacePreview(Border target)
        {
            if (target.Child == videoCard) return;
            searchSlot.Child = chapterSlot.Child = null;
            target.Child = videoCard;
        }
        var searchActions = RustyUi.Toolbar(ActionButton("Search", () => SearchAsync(0), true),
            ActionButton("Clear", () => { searchInput.Text = ""; return Task.CompletedTask; }));
        var searchFields = RustyUi.Pair(searchInput, scope, 454, 1.55);
        var searchPageView = new ScrollViewer
        {
            Content = FramePanel(Card(FramePanel(Row(new Grid(), searchFields, searchActions),
                FrameNote("Search sampled words in the picture. Enter seeks the first result. Select one video and leave the search blank to browse."))),
                FrameColumns(searchCard, searchSlot, 754, .84))
        };
        searchPageView.SizeChanged += (_, args) => results.MaxHeight = Math.Clamp(args.NewSize.Height - 204, 216, 920);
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
        var importer = FrameImport(lang, interval, libraryInfo, indexCancel, Selected, RefreshAsync);
        ReceivePathsAsync = importer.Receive;
        AddPage("Search video text", "\uE721", searchPageView, async () =>
        {
            PlacePreview(searchSlot);
            if (!initialized) await RefreshAsync();
        }, RustyUi.Toolbar(ActionButton("Library", () => { GoTo(1); return Task.CompletedTask; }),
            ActionButton("Add videos", importer.Pick, true)));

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
        var management = Card(FramePanel(libraryCount, library, RustyUi.Inset(FramePanel(path, details)), RustyUi.Toolbar(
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
        libraryBody.Children.Add(management);
        var libraryView = new ScrollViewer
        {
            Content = FrameColumns(new Grid { Children = { emptyLibrary, libraryBody } }, importer.Options, 842, 1.42)
        };
        libraryView.SizeChanged += (_, args) => library.MaxHeight = Math.Clamp(args.NewSize.Height - 264, 184, 860);
        AddPage("Library", "\uE8F1", libraryView,
            async () =>
            {
                if (!initialized) await RefreshAsync();
                await importer.Initialize();
            },
            commands: ActionButton("Link without OCR", importer.Link));
        var chapters = FramePanel(chapterVideo, chapterInfo,
            RustyUi.Toolbar(ActionButton("Refresh", () => ChaptersAsync(0)), chapterPager.Commands, slidesCancel), chapterList,
            FrameNote("Chapters mark the first sampled frame and visual changes. Select a thumbnail to seek or export all full-resolution PNGs."));
        var chapterView = new ScrollViewer { Content = FrameColumns(Card(chapters), chapterSlot, 754, .83) };
        chapterView.SizeChanged += (_, args) => chapterList.MaxHeight = Math.Clamp(args.NewSize.Height - 238, 206, 900);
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
