using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record FrameCue(
        [property: JsonPropertyName("start_ms")] long Start,
        [property: JsonPropertyName("end_ms")] long End,
        [property: JsonPropertyName("text")] string Text,
        [property: JsonPropertyName("line")] int Line,
        [property: JsonPropertyName("anchor")] string Anchor);

    private static string FrameTime(long ms) =>
        $"{ms / 3_600_000:00}:{ms / 60_000 % 60:00}:{ms / 1000 % 60:00}.{ms % 1000:000}";

    private sealed record CaptionCache(IndexedVideo Video, List<FrameCue> Cues, JsonElement Source, int Controls,
        string Origin, int Selected, bool Pending, double Start, double End, string Text, double Line, int Anchor, string Name,
        bool Stale, string Query, bool Flagged);

    private static string NormalizeCue(string value) =>
        string.Join(' ', value.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries));

    private static string? CueIssue(FrameCue cue, long duration)
    {
        if (cue.Start < 0 || cue.End <= cue.Start || cue.End > duration) return "Check timing against the video duration.";
        if (cue.Text.Split('\n').Any(string.IsNullOrWhiteSpace)) return "Enter text without any blank lines.";
        if (cue.Text.Contains('\0') || cue.Text.EnumerateRunes().Count() > 4096) return "Use up to 4,096 characters.";
        return null;
    }

    private void BuildFrameCaptions(Func<IndexedVideo?> selectedVideo, Action<IndexedVideo> selectVideo, Func<Task> linkVideo)
    {
        var drafts = new Dictionary<ulong, CaptionCache>();
        IndexedVideo? current = null;
        var cues = new List<FrameCue>();
        var source = JsonSerializer.SerializeToElement("Manual");
        var heading = Heading("Choose a video in Library");
        heading.TextTrimming = TextTrimming.CharacterEllipsis;
        var choice = new ComboBox { Header = "Subtitle video", HorizontalAlignment = HorizontalAlignment.Stretch };
        var status = Caption("Use an existing index, a sidecar file or local speech to start a track.");
        status.TextWrapping = TextWrapping.Wrap;
        var staleNotice = FrameNote("The source changed since this draft was saved. Check timing before saving against this version.");
        staleNotice.Visibility = Visibility.Collapsed;
        var find = new TextBox { PlaceholderText = "Find words in this draft", Width = 254, MaxLength = 500 };
        AutomationProperties.SetName(find, "Search draft captions");
        var list = FrameList("Draft captions", 180);
        var flagged = new CheckBox { Content = "Flagged only" };
        var warnings = FrameNote("");
        var cueInfo = FrameNote("");
        var fix = new Button { Visibility = Visibility.Collapsed };
        var name = new TextBox { Header = "Export name, without extension", MaxLength = 200 };
        var clock = new TextBox { Header = "Timestamp", PlaceholderText = "HH:MM:SS.mmm", Width = 166, MaxLength = 19 };
        var begin = new NumberBox { Header = "Start (ms)", Width = 146, Minimum = 0, SmallChange = 100, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var finish = new NumberBox { Header = "End (ms)", Width = 146, Minimum = 1, SmallChange = 100, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var line = new NumberBox { Header = "VTT line (%)", Width = 112, Minimum = 0, Maximum = 100, Value = 95, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var anchor = new ComboBox { Header = "Anchor", ItemsSource = new[] { "Start", "Center", "End" }, SelectedIndex = 2 };
        var reserved = new Slider { Header = "Reserve controls · 15%", Minimum = 0, Maximum = 40, StepFrequency = 1, Value = 15, Width = 218 };
        var text = new TextBox { Header = "Caption", AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, MinHeight = 76, MaxHeight = 150, MaxLength = 8192 };
        var cancel = CancelFrameJob();
        cancel.Visibility = Visibility.Collapsed;
        var editArea = new ScrollViewer { VerticalScrollMode = ScrollMode.Disabled, VerticalScrollBarVisibility = ScrollBarVisibility.Disabled };
        var listArea = new ContentControl { HorizontalContentAlignment = HorizontalAlignment.Stretch };
        int selected = -1, controls = 15, firstIssue = -1, clipped = 0;
        bool rendering = false, changed = false, choosingVideo = false, stale = false;
        string origin = "Manual";
        int[] visible = [];
        var review = new List<(string Words, string Label, bool Flagged)>();
        var risks = new HashSet<int>();
        IndexedVideo Video() => current ?? throw new InvalidOperationException("Choose a video in Library first.");
        void UpdateChoice()
        {
            choosingVideo = true;
            try
            {
                choice.ItemsSource = videos.Select(video =>
                    video.Name + (unsavedCaptions.Contains(video.Id) || (current?.Id == video.Id && captionsDirty) ? " · unsaved" : "")).ToArray();
                choice.SelectedIndex = Array.FindIndex(videos, v => v.Id == current?.Id);
            }
            finally { choosingVideo = false; }
        }
        FrameCue? Active(long at)
        {
            if (selected >= 0 && selected < cues.Count)
            {
                var cue = cues[selected];
                if (changed && double.IsFinite(begin.Value) && double.IsFinite(finish.Value) && double.IsFinite(line.Value))
                    cue = new FrameCue((long)begin.Value, (long)finish.Value, text.Text, (int)line.Value, (string)anchor.SelectedItem);
                if (cue.Start <= at && at < cue.End) return cue;
            }
            FrameCue? active = null;
            for (int i = 0; i < cues.Count; i++)
            {
                var cue = cues[i];
                if (i != selected && cue.Start <= at && at < cue.End && (active == null || cue.Start >= active.Start)) active = cue;
            }
            return active;
        }
        var monitor = new CaptionPreview(this, Active, () => controls);
        captionPreview = monitor;
        void Filter()
        {
            bool previous = rendering;
            rendering = true;
            var query = NormalizeCue(find.Text);
            var labels = new List<string>();
            var indices = new List<int>();
            for (int index = 0; index < review.Count; index++)
            {
                var item = review[index];
                if ((flagged.IsChecked == true && !item.Flagged) || !item.Words.Contains(query, StringComparison.OrdinalIgnoreCase)) continue;
                labels.Add(item.Label);
                indices.Add(index);
            }
            visible = indices.ToArray();
            list.ItemsSource = labels;
            list.SelectedIndex = Array.IndexOf(visible, selected);
            warnings.Text = review.Count == 0 ? "No cues yet. Import, transcribe or add a cue here." :
                visible.Length == 0 ? "No matching cues. Clear the search or change the filter." :
                $"{visible.Length:N0} / {review.Count:N0} shown · {risks.Count:N0} likely covered · {clipped:N0} clipped";
            rendering = previous;
        }
        void Rebuild()
        {
            int columns = Math.Max(1, (int)(monitor.Aspect * .86 / (.046 * .56)));
            review.Clear();
            risks.Clear();
            firstIssue = -1;
            clipped = 0;
            for (int i = 0; i < cues.Count; i++)
            {
                var cue = cues[i];
                int rows = 0;
                foreach (var lineText in cue.Text.Split('\n'))
                {
                    int width = 0;
                    foreach (var rune in lineText.EnumerateRunes()) width += rune.Value >= 0x2e80 ? 2 : 1;
                    rows += Math.Max(1, (width + columns - 1) / columns);
                }
                double height = .018 + .058 * rows;
                double top = cue.Line / 100d - height * (cue.Anchor == "Start" ? 0 : cue.Anchor == "Center" ? .5 : 1);
                bool cut = top < -.0001 || top + height > 1.0001;
                bool covered = controls > 0 && top < 1 && top + height > 1 - controls / 100d;
                if (covered) risks.Add(i);
                if (cut) clipped++;
                var issue = CueIssue(cue, Video().Duration);
                if (issue != null && firstIssue < 0) firstIssue = i;
                var flag = issue != null ? "Fix · " : cut ? "Clips · " : covered ? "Control risk · " : "";
                var words = NormalizeCue(cue.Text);
                review.Add((words, $"{i + 1:00}   {FrameTime(cue.Start)} – {FrameTime(cue.End)}   {flag}{words}", cut || covered || issue != null));
            }
            fix.Visibility = ShowIf(firstIssue >= 0);
            if (firstIssue >= 0) fix.Content = $"Fix cue {firstIssue + 1} before saving";
            Filter();
        }
        monitor.VideoSizeChanged = Rebuild;
        flagged.Click += (_, _) => Filter();
        find.TextChanging += (_, _) => { if (!rendering) Filter(); };

        void Dirty()
        {
            if (rendering || selected < 0) return;
            if (!captionsDirty)
            {
                captionsDirty = true;
                UpdateChoice();
            }
            changed = true;
            status.Text = "Unsaved changes · Select another cue to apply valid edits.";
            monitor.Draw();
        }
        foreach (var number in new[] { begin, finish, line }) number.ValueChanged += (_, _) => Dirty();
        anchor.SelectionChanged += (_, _) => Dirty();
        reserved.ValueChanged += (_, _) =>
        {
            controls = (int)reserved.Value;
            reserved.Header = $"Reserve controls · {controls}%";
            if (!rendering && current != null)
            {
                if (!captionsDirty)
                {
                    captionsDirty = true;
                    UpdateChoice();
                }
                status.Text = "Control area changed · Save your draft to keep it.";
                Rebuild();
                monitor.Draw();
            }
        };
        text.TextChanging += (_, _) => Dirty();

        void ShowCue(int index)
        {
            rendering = true;
            selected = index;
            var cue = index < 0 ? null : cues[index];
            cueInfo.Text = cue == null ? "Select a cue to edit it." :
                $"Cue {index + 1} · {FrameTime(cue.Start)} – {FrameTime(cue.End)}   {CueIssue(cue, Video().Duration)}";
            list.SelectedIndex = Array.IndexOf(visible, selected);
            begin.Value = cue?.Start ?? 0;
            finish.Value = cue?.End ?? 1;
            text.Text = cue?.Text ?? "";
            line.Value = cue?.Line ?? 95;
            anchor.SelectedItem = cue?.Anchor ?? "End";
            reserved.IsEnabled = current != null;
            begin.IsEnabled = finish.IsEnabled = text.IsEnabled = line.IsEnabled = anchor.IsEnabled = cue != null;
            changed = false;
            rendering = false;
            monitor.Draw();
        }
        void Refresh(int index)
        {
            rendering = true;
            Rebuild();
            ShowCue(cues.Count == 0 ? -1 : Math.Clamp(index, 0, cues.Count - 1));
            if (list.SelectedItem != null) list.ScrollIntoView(list.SelectedItem);
            heading.Text = $"{current?.Name} · {cues.Count} cues";
            status.Text = $"{origin}{(captionsDirty ? " · Unsaved draft" : " · Local draft")}";
            staleNotice.Visibility = ShowIf(stale);
            UpdateChoice();
        }
        void Apply()
        {
            if (!changed || selected < 0) return;
            if (!double.IsFinite(begin.Value) || !double.IsFinite(finish.Value) || !double.IsFinite(line.Value) ||
                begin.Value != Math.Truncate(begin.Value) || finish.Value != Math.Truncate(finish.Value) || line.Value != Math.Truncate(line.Value))
                throw new InvalidOperationException("Enter times as whole milliseconds and a whole line percentage.");
            var words = text.Text.Trim().Replace("\r\n", "\n").Replace('\r', '\n');
            var update = new FrameCue((long)begin.Value, (long)finish.Value, words, (int)line.Value, (string)anchor.SelectedItem);
            if (CueIssue(update, Video().Duration) is string issue) throw new InvalidOperationException($"Cue {selected + 1}: {issue}");
            cues[selected] = update;
            changed = false;
            Refresh(selected);
        }
        void Load(JsonElement result, IndexedVideo video, bool modified)
        {
            var track = result.GetProperty("track");
            var incoming = track.GetProperty("cues").Deserialize<List<FrameCue>>() ?? [];
            current = video;
            editingVideoId = video.Id;
            drafts.Remove(video.Id);
            unsavedCaptions.Remove(video.Id);
            cues = incoming;
            source = track.GetProperty("source").Clone();
            controls = track.GetProperty("controls").GetInt32();
            rendering = true;
            reserved.Value = controls;
            flagged.IsChecked = false;
            find.Text = "";
            name.Text = $"{Path.GetFileNameWithoutExtension(video.Name)} - captions";
            rendering = false;
            origin = result.GetProperty("label").GetString() ?? "Manual";
            captionsDirty = modified;
            stale = !modified && result.GetProperty("changed").GetBoolean();
            Refresh(0);
        }
        void CacheCurrent()
        {
            if (current == null || !captionsDirty) return;
            drafts[current.Id] = new CaptionCache(current, cues, source, controls, origin, selected, changed, begin.Value,
                finish.Value, text.Text, line.Value, anchor.SelectedIndex, name.Text, stale, find.Text, flagged.IsChecked == true);
            unsavedCaptions.Add(current.Id);
        }
        void Restore(IndexedVideo video, CaptionCache draft)
        {
            current = video;
            editingVideoId = video.Id;
            cues = draft.Cues;
            source = draft.Source;
            origin = draft.Origin;
            stale = draft.Stale || !video.SameSource(draft.Video);
            captionsDirty = true;
            rendering = true;
            flagged.IsChecked = draft.Flagged;
            find.Text = draft.Query;
            controls = draft.Controls;
            reserved.Value = controls;
            name.Text = draft.Name;
            Refresh(draft.Selected);
            rendering = true;
            if (draft.Pending)
            {
                begin.Value = draft.Start;
                finish.Value = draft.End;
                text.Text = draft.Text;
                line.Value = draft.Line;
                anchor.SelectedIndex = draft.Anchor;
                changed = true;
            }
            rendering = false;
            drafts.Remove(video.Id);
            unsavedCaptions.Remove(video.Id);
            monitor.Draw();
        }
        async Task RunDraftAsync(Func<Task> work)
        {
            if (captionsBusy || frameBusy) throw new InvalidOperationException("Finish or cancel the active task first.");
            captionsBusy = true;
            editArea.IsEnabled = listArea.IsEnabled = choice.IsEnabled = name.IsEnabled = false;
            monitor.Pause();
            try { await work(); }
            finally
            {
                editArea.IsEnabled = listArea.IsEnabled = choice.IsEnabled = name.IsEnabled = true;
                captionsBusy = false;
                UpdateChoice();
            }
        }
        async Task ClearDraftAsync()
        {
            current = null;
            editingVideoId = null;
            captionsDirty = stale = false;
            cues = [];
            origin = "Manual";
            name.Text = "";
            Refresh(-1);
            heading.Text = "Choose a video in Library";
            status.Text = "Open a video without OCR, import timed subtitles, use local speech or type your own cues.";
            await monitor.LoadAsync(null, 0);
        }
        forgetFrameDraft = ClearDraftAsync;
        Task LoadDraftAsync(bool reload = false) => RunDraftAsync(async () =>
        {
            var video = selectedVideo();
            if (video != null && video == current && !reload) { monitor.ResumePreview(); return; }
            if (reload && captionsDirty && !await ConfirmAsync("Discard caption changes?", "Your current edits are not saved to the index.", "Discard")) return;
            if (video == null)
            {
                CacheCurrent();
                await ClearDraftAsync();
                return;
            }
            if (!reload && (drafts.ContainsKey(video.Id) || (current?.Id == video.Id && captionsDirty)))
            {
                CacheCurrent();
                Restore(video, drafts[video.Id]);
            }
            else
            {
                var result = await CallAsync(new { op = "draft", id = video.Id });
                if (!reload) CacheCurrent();
                Load(result, video, false);
            }
            await monitor.LoadAsync(video, selected >= 0 ? cues[selected].Start : 0);
        });
        choice.SelectionChanged += async (_, _) =>
        {
            if (choosingVideo || choice.SelectedIndex < 0 || choice.SelectedIndex >= videos.Length) return;
            if (captionsBusy || frameBusy) { UpdateChoice(); return; }
            var video = videos[choice.SelectedIndex];
            selectVideo(video);
            await GuardAsync(() => LoadDraftAsync());
        };
        Task ReplaceAsync(string op, string? input = null, Action? applied = null) => RunDraftAsync(async () =>
        {
            var video = input != null ? selectedVideo() ?? throw new InvalidOperationException("Choose a video in Library before importing a subtitle file.") : Video();
            string? path = input;
            if (op == "import" && path == null)
            {
                path = await OpenFileAsync(".srt", ".vtt");
                if (path == null) return;
            }
            if (op == "ocr" && video.Readable == 0)
                throw new InvalidOperationException("This video has no readable picture text. Index it in Library, or choose speech or a timed subtitle file.");
            var explanation = op switch
            {
                "speech" => "Decode the first audio track in memory and use the first installed Microsoft desktop dictation recognizer. Up to one hour. No microphone, upload or model download. Review the words and timings.",
                "ocr" => "Group on-screen words into captions. These are approximate readings of the picture, not speech.",
                _ => $"Import {path} as plain UTF-8 captions. Only percentage line placement from WebVTT is preserved, not other formatting or settings."
            };
            if (!await ConfirmAsync("Replace working captions?", $"{video.Path}\n\n{explanation}\n\nSuccess replaces any unsaved edits for this video. The saved draft stays unchanged until Save draft.", "Continue")) return;
            var request = new { op, id = video.Id, path, confirmed = true };
            JsonElement? result = await RunFrameJobAsync(request, cancel, status);
            if (!result.HasValue) return;
            if (result.Value.GetProperty("changed").GetBoolean() && !await ConfirmAsync("Cues extend beyond the video?",
                "You will need to correct their timing before saving or exporting. Cancel to keep your current draft.", "Import for editing"))
            {
                status.Text = "Import cancelled. Previous draft kept.";
                return;
            }
            if (current?.Id != video.Id) CacheCurrent();
            Load(result.Value, video, true);
            await monitor.LoadAsync(video, selected >= 0 ? cues[selected].Start : 0);
            if (selected >= 0) monitor.Seek(cues[selected].Start);
            ReportFrame($"{cues.Count} cues from {origin} · Review before saving.", video.Path);
            applied?.Invoke();
        });
        Task WriteAsync(string? format) => RunDraftAsync(async () =>
        {
            Apply();
            var video = Video();
            if (firstIssue >= 0) throw new InvalidOperationException($"Fix cue {firstIssue + 1} before saving or exporting.");
            string? folder = null;
            if (format != null)
            {
                if (cues.Count == 0) throw new InvalidOperationException("Add at least one cue before exporting.");
                folder = await OpenFolderAsync();
                if (folder == null) return;
            }
            else if (!captionsDirty && !stale) { Notify("No changes to save."); return; }
            else if (cues.Count == 0)
            {
                if (!await ConfirmAsync("Clear saved draft?", $"The stored captions for {video.Name} will be removed.", "Clear")) return;
            }
            else if (stale && !await ConfirmAsync("Save for this version?", "The source changed. Confirm that you reviewed the timing for this version of the video.", "Save")) return;
            var result = await CallAsync(new
            {
                op = format == null ? "save" : "export", id = video.Id, format, folder, name = name.Text,
                modified = video.Modified, size = video.Size, path = video.Path, duration = video.Duration,
                confirmed = true, track = new { source, controls, cues }
            });
            if (format == null)
            {
                captionsDirty = stale = false;
                staleNotice.Visibility = Visibility.Collapsed;
                drafts.Remove(video.Id);
                unsavedCaptions.Remove(video.Id);
                status.Text = $"Saved {cues.Count} cues to the local index.";
                ReportFrame(status.Text, video.Path);
            }
            else
            {
                ReportFrame($"Exported {cues.Count} captions from {video.Name}", result.GetProperty("path").GetString() ?? "");
                Notify($"Saved {result.GetProperty("path")}", InfoBarSeverity.Success);
            }
        });
        void VisitCue(int index)
        {
            ShowCue(index);
            monitor.Seek(cues[index].Start);
            if (list.SelectedItem != null) list.ScrollIntoView(list.SelectedItem);
        }
        list.SelectionChanged += async (_, _) =>
        {
            if (rendering || list.SelectedIndex < 0 || list.SelectedIndex >= visible.Length) return;
            int index = visible[list.SelectedIndex];
            await GuardAsync(() =>
            {
                if (changed)
                {
                    rendering = true;
                    list.SelectedIndex = Array.IndexOf(visible, selected);
                    rendering = false;
                    Apply();
                }
                VisitCue(index);
                return Task.CompletedTask;
            });
        };
        FrameListMenu(list, row =>
        {
            var cue = cues[visible[row]];
            return [
                ("Copy cue text", () => { CopyFrameText(cue.Text); return Task.CompletedTask; }),
                ("Copy start time", () => { CopyFrameText(FrameTime(cue.Start)); return Task.CompletedTask; })
            ];
        });
        ShowCue(-1);
        fix.Click += async (_, _) => await GuardAsync(() =>
        {
            if (firstIssue < 0) return Task.CompletedTask;
            if (changed && selected == firstIssue) { text.Focus(FocusState.Keyboard); return Task.CompletedTask; }
            Apply();
            if (firstIssue < 0) return Task.CompletedTask;
            find.Text = "";
            flagged.IsChecked = false;
            Filter();
            VisitCue(firstIssue);
            return Task.CompletedTask;
        });
        Task FindAsync(int direction)
        {
            Apply();
            if (visible.Length == 0) { Notify("No matching captions in this draft."); return Task.CompletedTask; }
            int active = Array.IndexOf(visible, selected);
            if (active < 0 && direction < 0) active = 0;
            VisitCue(visible[(active + direction + visible.Length) % visible.Length]);
            return Task.CompletedTask;
        }
        find.KeyDown += async (_, args) =>
        {
            if (args.Key != VirtualKey.Enter) return;
            args.Handled = true;
            await GuardAsync(() => FindAsync(1));
        };
        var actions = FrameTools(
            ActionButton("From screen OCR", () => ReplaceAsync("ocr")),
            ActionButton("Transcribe speech", () => ReplaceAsync("speech")),
            ActionButton("Import SRT / VTT", () => ReplaceAsync("import")),
            ActionButton("Reload", () => LoadDraftAsync(true)), cancel);
        var editing = FrameTools(
            ActionButton("Apply", () => { Apply(); return Task.CompletedTask; }, true),
            ActionButton("New cue here", () =>
            {
                Apply();
                var video = Video();
                if (cues.Count >= 20000) throw new InvalidOperationException("A draft can contain at most 20,000 cues.");
                monitor.Pause();
                long ms = monitor.Position;
                ms = Math.Clamp(ms, 0, video.Duration - 1);
                cues.Add(new FrameCue(ms, Math.Min(ms + 2500, video.Duration), "", 95, "End"));
                captionsDirty = true;
                flagged.IsChecked = false;
                find.Text = "";
                Refresh(cues.Count - 1);
                changed = true;
                text.Focus(FocusState.Keyboard);
                return Task.CompletedTask;
            }),
            ActionButton("Seek", () =>
            {
                Apply();
                if (selected < 0) throw new InvalidOperationException("Select a cue.");
                monitor.Seek(cues[selected].Start);
                return Task.CompletedTask;
            }),
            ActionButton("Move clear", () =>
            {
                Apply();
                if (selected < 0) throw new InvalidOperationException("Select a cue.");
                cues[selected] = cues[selected] with { Line = 98 - controls, Anchor = "End" };
                captionsDirty = true;
                Refresh(selected);
                return Task.CompletedTask;
            }),
            ActionButton("Delete cue", async () =>
            {
                if (selected < 0 || !await ConfirmAsync("Remove this cue?", "Only the working draft will change.", "Remove")) return;
                cues.RemoveAt(selected);
                captionsDirty = true;
                Refresh(selected);
            }));
        Button UseTime(string title, NumberBox destination, bool typed) => ActionButton(title, async () =>
        {
            if (selected < 0) throw new InvalidOperationException("Select a cue first.");
            var before = cues[selected];
            long time = typed ? (await CallAsync(new { op = "parse_clock", time = clock.Text })).GetInt64() : monitor.Position;
            if (captionsBusy || selected < 0 || !ReferenceEquals(before, cues[selected])) return;
            destination.Value = time;
        });
        var liftAll = ActionButton("Move all at risk", async () =>
        {
            Apply();
            if (risks.Count == 0) { Notify("No estimated overlaps with the control bar."); return; }
            if (!await ConfirmAsync("Move all at-risk cues clear?", $"Move {risks.Count} cues, including hidden ones, above the reserved band. Check tall cues for clipping.", "Move")) return;
            foreach (var index in risks) cues[index] = cues[index] with { Line = 98 - controls, Anchor = "End" };
            captionsDirty = true;
            Refresh(selected);
        });
        listArea.Content = FramePanel(find,
            FrameTools(ActionButton("Previous", () => FindAsync(-1)), ActionButton("Next", () => FindAsync(1)), flagged),
            warnings, fix, list, FrameTools(reserved, liftAll));
        editArea.Content = FramePanel(cueInfo, text, editing,
            FrameTools(begin, finish, UseTime("Start here", begin, false), UseTime("End here", finish, false)),
            FrameTools(clock, UseTime("Set start", begin, true), UseTime("Set end", finish, true), line, anchor),
            FrameNote("Flags estimate wrapping and control-bar overlap. Move clear places captions above the reserved area. WebVTT requests this placement; SRT stores text and timing only."));
        var panel = new ScrollViewer { Content = FramePanel(Card(FramePanel(choice, heading, actions, status, staleNotice)),
            FrameColumns(Card(listArea), Card(monitor.Surface)), Card(editArea),
            Card(FramePanel(name, FrameTools(ActionButton("Export SRT", () => WriteAsync("srt")),
                ActionButton("Export WebVTT", () => WriteAsync("vtt"))),
                FrameNote("Export the whole draft to a new UTF-8 file, in time order. Existing files and saved drafts are never replaced by export.")))) };
        panel.RegisterPropertyChangedCallback(UIElement.VisibilityProperty, (_, _) =>
        {
            if (panel.Visibility != Visibility.Visible) monitor.Pause();
        });
        captionView = panel;
        captionTransport = monitor.Move;
        findCaption = () => { find.Focus(FocusState.Keyboard); find.SelectAll(); };
        saveCaptionDraft = () => WriteAsync(null);
        importCaptionFile = async path =>
        {
            bool replaced = false;
            await ReplaceAsync("import", path, () => replaced = true);
            if (replaced) GoTo(3);
        };
        AddPage("Subtitles", "\uE7F0", panel, () => LoadDraftAsync(),
            FrameBar(ActionButton("Open video", linkVideo), ActionButton("Save draft", saveCaptionDraft, true)));
    }
}
