using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Media.Core;
using Windows.Media.Playback;
using Windows.Storage;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed class CaptionPreview : IDisposable
    {
        private readonly MainWindow owner;
        private readonly Func<long, FrameCue?> active;
        private readonly Func<int> controls;
        public Action? VideoSizeChanged { get; set; }
        private readonly MediaPlayerElement video = new() { AutoPlay = false, AreTransportControlsEnabled = false };
        private readonly Image still = new() { Visibility = Visibility.Collapsed, Stretch = Stretch.Uniform };
        private readonly DispatcherTimer decode = new() { Interval = TimeSpan.FromMilliseconds(160) };
        private readonly DispatcherTimer timer = new() { Interval = TimeSpan.FromMilliseconds(100) };
        private readonly Canvas layer = new() { IsHitTestVisible = false };
        private readonly SolidColorBrush clearBand = new(Windows.UI.Color.FromArgb(150, 17, 85, 145));
        private readonly SolidColorBrush warningBand = new(Windows.UI.Color.FromArgb(170, 182, 86, 22));
        private readonly Border band = new();
        private readonly TextBlock text = new()
        {
            TextWrapping = TextWrapping.Wrap, TextAlignment = TextAlignment.Center,
            Foreground = new SolidColorBrush(Microsoft.UI.Colors.White)
        };
        private readonly Border label = new() { Background = new SolidColorBrush(Windows.UI.Color.FromArgb(206, 0, 0, 0)) };
        private readonly TextBlock info = FrameNote("Choose a video to preview captions.");
        private readonly Slider slider = new() { Minimum = 0, Maximum = 1, StepFrequency = 1 };
        private MediaPlayer? player;
        private MediaSource? source;
        private IndexedVideo? loaded;
        private long requested, decodedPts, requestVersion;
        private bool updating, disposed, fallback, decoding;
        private string? pictureMessage;
        public FrameworkElement Surface { get; }
        public double Aspect { get; private set; } = 16d / 9;
        public long Position => !fallback && player?.PlaybackSession.CanSeek == true ? (long)player.PlaybackSession.Position.TotalMilliseconds : requested;

        public CaptionPreview(MainWindow owner, Func<long, FrameCue?> active, Func<int> controls)
        {
            this.owner = owner;
            this.active = active;
            this.controls = controls;
            AutomationProperties.SetName(video, "Silent caption preview");
            AutomationProperties.SetName(still, "Decoded frame for caption placement");
            AutomationProperties.SetName(slider, "Subtitle playhead in milliseconds");
            label.Child = text;
            layer.Children.Add(band);
            layer.Children.Add(label);
            var screen = FrameScreen(video, still, layer);
            Task Transport(int step) { Move(step); return Task.CompletedTask; }
            var play = owner.ActionButton("Play / pause", () => Transport(0), true);
            ToolTipService.SetToolTip(play, "Toggle silent playback (Space)");
            var previous = IconButton("\uE892", "Decode previous frame");
            var next = IconButton("\uE893", "Decode next frame");
            previous.Click += async (_, _) => await owner.GuardAsync(() => DecodeAsync(-1));
            next.Click += async (_, _) => await owner.GuardAsync(() => DecodeAsync(1));
            Surface = FramePanel(screen, info, slider, RustyUi.Toolbar(previous,
                owner.ActionButton("−1 s", () => Transport(-1)), play, owner.ActionButton("+1 s", () => Transport(1)), next));
            slider.ValueChanged += (_, _) => { if (!updating) Seek((long)slider.Value); };
            layer.SizeChanged += (_, _) => Draw();
            timer.Tick += (_, _) => Draw();
            decode.Tick += async (_, _) =>
            {
                if (decoding) return;
                decode.Stop();
                if (disposed || !fallback || loaded == null || owner.frameBusy) return;
                await owner.GuardAsync(() => DecodeAsync(0));
            };
        }

        private void SizeChanged(double aspect)
        {
            if (Math.Abs(Aspect - aspect) < .0001) return;
            Aspect = aspect;
            VideoSizeChanged?.Invoke();
        }

        private async Task DecodeAsync(int direction)
        {
            if (loaded == null) throw new InvalidOperationException("Open a video first.");
            if (disposed || owner.frameBusy || decoding) return;
            Pause();
            var target = loaded;
            long version = ++requestVersion;
            long at = fallback ? decodedPts : player?.PlaybackSession.Position.Ticks ?? requested * 10000;
            at = Math.Clamp(at, 0, Math.Max(0, target.Duration - 1) * 10000);
            decoding = true;
            try
            {
                var response = await owner.CallAsync(new { op = "still", id = target.Id, pts = at, direction });
                var image = await FramePictureAsync(response);
                if (disposed || target != loaded || version != requestVersion) return;
                SizeChanged(response.GetProperty("width").GetDouble() / response.GetProperty("height").GetDouble());
                fallback = true;
                video.Visibility = Visibility.Collapsed;
                still.Source = image;
                still.Visibility = Visibility.Visible;
                if (direction != 0)
                {
                    decodedPts = response.GetProperty("pts").GetInt64();
                    requested = Math.Min((decodedPts + 9999) / 10000, target.Duration - 1);
                }
                pictureMessage = player?.PlaybackSession.CanSeek == true ? "Decoded still" : "Decoded still · playback unavailable";
                Draw(requested);
            }
            catch (Exception error) when (error is PreviewException or IOException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException)
            {
                if (disposed || target != loaded || version != requestVersion) return;
                pictureMessage = $"Frame unavailable · {error.Message}";
                Draw();
            }
            finally { decoding = false; }
        }

        private void UseStills()
        {
            Pause();
            fallback = true;
            video.Visibility = Visibility.Collapsed;
            Seek(requested);
        }

        public async Task LoadAsync(IndexedVideo? next, long position)
        {
            if (loaded == next && player?.Source != null) { Seek(position); return; }
            Pause();
            if (player != null) player.Source = null;
            source?.Dispose();
            source = null;
            still.Source = null;
            still.Visibility = Visibility.Collapsed;
            video.Visibility = Visibility.Visible;
            fallback = false;
            pictureMessage = null;
            loaded = next;
            requested = Math.Clamp(position, 0, Math.Max(0, (next?.Duration ?? 1) - 1));
            decodedPts = requested * 10000;
            SizeChanged(16d / 9);
            updating = true;
            slider.Maximum = Math.Max(1, (next?.Duration ?? 1) - 1);
            slider.Value = requested;
            updating = false;
            slider.IsEnabled = next != null;
            Draw();
            if (next == null) return;
            try
            {
                var checkedSource = await owner.CallAsync(new { op = "source", id = next.Id });
                var file = await StorageFile.GetFileFromPathAsync(checkedSource.GetProperty("path").GetString());
                if (disposed || next != loaded) return;
                if (player == null)
                {
                    player = new MediaPlayer { AutoPlay = false, IsMuted = true };
                    video.SetMediaPlayer(player);
                    player.MediaOpened += (_, _) => owner.DispatcherQueue.TryEnqueue(() =>
                    {
                        if (disposed || player == null || loaded == null || source == null) return;
                        var session = player.PlaybackSession;
                        if (!session.CanSeek) { UseStills(); return; }
                        if (session.NaturalVideoWidth > 0 && session.NaturalVideoHeight > 0)
                            SizeChanged((double)session.NaturalVideoWidth / session.NaturalVideoHeight);
                        Seek(requested);
                    });
                    player.MediaFailed += (_, _) => owner.DispatcherQueue.TryEnqueue(() =>
                    {
                        if (disposed || loaded == null || source == null) return;
                        UseStills();
                    });
                }
                source = MediaSource.CreateFromStorageFile(file);
                player.Source = source;
            }
            catch (Exception error) when (error is PreviewException or IOException or UnauthorizedAccessException or System.Runtime.InteropServices.COMException)
            {
                if (error is not PreviewException) UseStills();
                else
                {
                    pictureMessage = $"No picture · {error.Message}. You can still edit the draft.";
                    Draw();
                }
            }
        }

        public void Seek(long ms)
        {
            Pause();
            requested = Math.Clamp(ms, 0, (long)slider.Maximum);
            decodedPts = requested * 10000;
            if (fallback)
            {
                still.Source = null;
                pictureMessage = "Checking frame…";
                decode.Start();
            }
            else if (player?.PlaybackSession.CanSeek == true) player.PlaybackSession.Position = TimeSpan.FromMilliseconds(requested);
            Draw(requested);
        }

        public void ResumePreview()
        {
            if (fallback && still.Source == null) decode.Start();
            Draw();
        }

        public void Pause()
        {
            requestVersion++;
            timer.Stop();
            decode.Stop();
            player?.Pause();
        }

        public void Move(int seconds)
        {
            if (loaded == null) throw new InvalidOperationException("Open a video first.");
            if (seconds != 0) { Seek(Position + seconds * 1000); return; }
            if (player?.PlaybackSession.CanSeek != true)
                throw new InvalidOperationException("Playback unavailable. Use the playhead or one-second steps to review captions.");
            if (fallback)
            {
                Pause();
                player.PlaybackSession.Position = TimeSpan.FromTicks(decodedPts);
                fallback = false;
                pictureMessage = null;
                still.Visibility = Visibility.Collapsed;
                video.Visibility = Visibility.Visible;
            }
            if (player.PlaybackSession.PlaybackState == MediaPlaybackState.Playing) Pause();
            else { player.Play(); timer.Start(); }
        }

        public void Draw(long? at = null)
        {
            if (disposed) return;
            long now = at ?? Position;
            updating = true;
            slider.Value = Math.Min(slider.Maximum, now);
            updating = false;
            if (player?.PlaybackSession.PlaybackState == MediaPlaybackState.Paused && !at.HasValue) timer.Stop();
            var w = Math.Min(layer.ActualWidth, layer.ActualHeight * Aspect);
            var h = w / Aspect;
            if (h <= 0) return;
            var x = (layer.ActualWidth - w) / 2;
            var y = (layer.ActualHeight - h) / 2;
            layer.Clip = new RectangleGeometry { Rect = new Windows.Foundation.Rect(x, y, w, h) };
            band.Background = clearBand;
            band.Width = w;
            band.Height = h * controls() / 100;
            Canvas.SetLeft(band, x);
            Canvas.SetTop(band, y + h - band.Height);
            var cue = active(now);
            var picture = pictureMessage == null ? "" : $" · {pictureMessage}";
            string clock = $"{FrameTime(now)} / {loaded?.Time}";
            label.Visibility = ShowIf(cue != null);
            if (cue == null)
            {
                info.Text = loaded == null ? "Choose a video to preview captions." : $"{clock} · No active cue.{picture}";
                return;
            }
            text.FontSize = Math.Max(10, h * .046);
            if (text.Text != cue.Text) text.Text = cue.Text;
            label.Padding = new Thickness(6, h * .009, 6, h * .009);
            label.MaxWidth = w * .86;
            label.Measure(new Windows.Foundation.Size(w * .86, double.PositiveInfinity));
            var size = label.DesiredSize;
            double top = h * cue.Line / 100 - size.Height * (cue.Anchor == "Start" ? 0 : cue.Anchor == "Center" ? .5 : 1);
            Canvas.SetLeft(label, x + (w - size.Width) / 2);
            Canvas.SetTop(label, y + top);
            bool covered = controls() > 0 && top < h && top + size.Height > h - band.Height;
            if (covered) band.Background = warningBand;
            var state = top < 0 || top + size.Height > h ? "Clipped at this size" :
                covered ? "Overlaps the reserved control area" : "Clear of controls";
            info.Text = $"{clock} · {state}{picture}";
        }

        public void Dispose()
        {
            disposed = true;
            Pause();
            player?.Dispose();
            source?.Dispose();
        }
    }
}
