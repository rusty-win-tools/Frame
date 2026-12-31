using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private static TextBlock FrameNote(string value)
    {
        var text = Caption(value);
        text.TextWrapping = TextWrapping.Wrap;
        return text;
    }

    private static Panel FrameTools(params UIElement[] items)
    {
        var row = new FrameToolRow();
        foreach (var item in items) row.Children.Add(item);
        return row;
    }

    private sealed class FrameToolRow : Panel
    {
        protected override Size MeasureOverride(Size available)
        {
            foreach (var child in Children) child.Measure(available);
            return Place(available.Width, false);
        }

        protected override Size ArrangeOverride(Size finalSize)
        {
            Place(finalSize.Width, true);
            return finalSize;
        }

        private Size Place(double width, bool arrange)
        {
            double x = 0, y = 0, height = 0, used = 0;
            foreach (var child in Children)
            {
                if (child.Visibility != Visibility.Visible) continue;
                var size = child.DesiredSize;
                if (x > 0 && x + size.Width > width)
                {
                    y += height + 8;
                    x = height = 0;
                }
                if (arrange) child.Arrange(new Rect(x, y, size.Width, size.Height));
                used = Math.Max(used, x + size.Width);
                height = Math.Max(height, size.Height);
                x += size.Width + 8;
            }
            return new Size(used, y + height);
        }
    }

    private static Grid FrameColumns(FrameworkElement primary, FrameworkElement detail, double breakpoint = 760)
    {
        var grid = new Grid { RowSpacing = 12, ColumnSpacing = 12 };
        grid.ColumnDefinitions.Add(new ColumnDefinition());
        grid.ColumnDefinitions.Add(new ColumnDefinition());
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetColumn(detail, 1);
        grid.Children.Add(primary);
        grid.Children.Add(detail);
        grid.SizeChanged += (_, args) =>
        {
            bool wide = args.NewSize.Width >= breakpoint;
            Grid.SetColumn(detail, wide ? 1 : 0);
            Grid.SetRow(detail, wide ? 0 : 1);
            grid.ColumnDefinitions[1].Width = wide ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            grid.ColumnSpacing = wide ? 12 : 0;
        };
        return grid;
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
