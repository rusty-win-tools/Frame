using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private static TextBlock FrameNote(string value)
    {
        var text = Caption(value);
        text.TextWrapping = TextWrapping.Wrap;
        text.TextTrimming = TextTrimming.None;
        return text;
    }

    private static Grid FrameColumns(FrameworkElement primary, FrameworkElement detail, double breakpoint = 760,
        double weight = 1)
    {
        primary.VerticalAlignment = detail.VerticalAlignment = VerticalAlignment.Top;
        var panels = RustyUi.Pair(primary, detail, breakpoint, weight);
        panels.Padding = new Thickness(0, 0, 6, 2);
        return panels;
    }

    private static Border FrameHeader(Grid content)
    {
        var header = RustyUi.Inset(content);
        header.Padding = new Thickness(12, 5, 14, 5);
        return header;
    }

    private static Grid FrameScreen(params UIElement[] surfaces)
    {
        var screen = new Grid
        {
            Height = 232, CornerRadius = new CornerRadius(8),
            Background = new SolidColorBrush(Microsoft.UI.Colors.Black)
        };
        foreach (var surface in surfaces) screen.Children.Add(surface);
        screen.SizeChanged += (_, args) =>
        {
            if (args.NewSize.Width > 0) screen.Height = Math.Clamp(args.NewSize.Width * 9 / 16, 172, 518);
        };
        return screen;
    }

    private sealed class FramePager
    {
        private readonly Button previous = IconButton("\uE76B", "Previous page");
        private readonly Button next = IconButton("\uE76C", "Next page");
        private int offset, size;
        public Panel Commands { get; }

        public FramePager()
        {
            Commands = RustyUi.Toolbar(previous, next);
            Commands.Visibility = Visibility.Collapsed;
        }

        public void Bind(MainWindow owner, Func<int, Task> load)
        {
            previous.Click += async (_, _) => await owner.GuardAsync(() => load(Math.Max(0, offset - size)));
            next.Click += async (_, _) => await owner.GuardAsync(() => load(offset + size));
        }

        public void Update(int first = 0, int pageSize = 0, int total = 0)
        {
            offset = first;
            size = pageSize;
            previous.IsEnabled = first > 0;
            next.IsEnabled = first + pageSize < total;
            Commands.Visibility = ShowIf(total > pageSize);
        }
    }

    private void CopyFrameText(string value)
    {
        var data = new DataPackage();
        data.SetText(value);
        Clipboard.SetContent(data);
        Notify("Copied to the clipboard.");
    }

    private void FrameListMenu(ListView list, Func<int, List<(string Title, Func<Task> Action)>> actions)
    {
        list.RightTapped += (_, args) =>
        {
            var element = args.OriginalSource as DependencyObject;
            while (element != null && element != list && element is not ListViewItem)
                element = VisualTreeHelper.GetParent(element);
            if (element is not ListViewItem item) return;
            int row = list.IndexFromContainer(item);
            if (row < 0 || row >= list.Items.Count) return;
            var menu = new MenuFlyout();
            foreach (var (title, action) in actions(row))
            {
                var entry = new MenuFlyoutItem { Text = title };
                entry.Click += async (_, _) => await GuardAsync(action);
                menu.Items.Add(entry);
            }
            menu.ShowAt(item, args.GetPosition(item));
            args.Handled = true;
        };
    }
}
