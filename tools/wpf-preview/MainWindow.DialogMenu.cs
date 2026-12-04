using System.Text.Json;
using System.Globalization;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using Yaac.WpfPreview.Views;

namespace Yaac.WpfPreview;

public partial class MainWindow
{
    private FrameworkElement? dialogMenu;
    private FrameworkElement? dialogMenuOpener;

    private void DismissDialogMenu()
    {
        if (dialogMenu is null) return;
        dialogMenu = null;
        DialogMenuLayer.Visibility = Visibility.Collapsed;
        DialogMenuCanvas.Children.Clear();
        if (dialogMenuOpener is { IsVisible: true, IsEnabled: true } opener) opener.Focus();
        dialogMenuOpener = null;
    }

    private void DialogMenuOutside(object sender, MouseButtonEventArgs args)
    {
        if (dialogMenu is null || args.OriginalSource is DependencyObject source && dialogMenu.IsAncestorOf(source)) return;
        DismissDialogMenu();
        args.Handled = true;
    }

    internal void OpenDialogMenu(FrameworkElement opener, string scope, JsonElement entries, Action<string> choose,
        Point? pointer = null, bool leadingCheck = true)
    {
        DismissDialogMenu();
        var pad = DesignResources.Number("menu.pad");
        var menu = new ListBox
        {
            Style = (Style)FindResource("YaacVerticalList"),
            ItemContainerStyle = (Style)FindResource("YaacNavigationItem"),
            Padding = new Thickness(pad),
            BorderThickness = new Thickness(0),
            Background = Palette.Brush("YaacRaised"),
        };
        AutomationProperties.SetAutomationId(menu, "menu.surface." + scope);
        ScrollViewer.SetHorizontalScrollBarVisibility(menu, ScrollBarVisibility.Disabled);
        ScrollViewer.SetVerticalScrollBarVisibility(menu, ScrollBarVisibility.Auto);
        KeyboardNavigation.SetTabNavigation(menu, KeyboardNavigationMode.Cycle);
        foreach (var entry in entries.Elements())
        {
            var name = Text(entry, "label");
            var header = Text(entry, "type") == "header";
            var disabled = entry.Value("disabled");
            var item = new ListBoxItem { IsEnabled = !header && disabled.ValueKind != JsonValueKind.String,
                ToolTip = disabled.OptionalText() };
            ToolTipService.SetShowOnDisabled(item, true);
            var detail = entry.Value("detail").OptionalText();
            item.SetResourceReference(HeightProperty, header ? "Design.menu.header"
                : detail is null ? "Design.row.one" : "Design.row.two");
            if (header) item.Content = DialogText(name, caption: true);
            else
            {
                var id = Text(entry, "id");
                item.Tag = id;
                AutomationProperties.SetAutomationId(item, "menu.item." + id);
                AutomationProperties.SetName(item, name);
                var row = new DockPanel();
                if (leadingCheck)
                {
                    var check = DialogText("");
                    check.SetResourceReference(WidthProperty, "Design.row.slot");
                    check.SetResourceReference(MarginProperty, "Design.row.gap.right");
                    check.FontFamily = YaacFonts.Icons;
                    if (Flag(entry, "checked")) check.SetResourceReference(TextBlock.TextProperty, "Design.icons.check");
                    row.Children.Add(check);
                }
                var labels = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                var first = new DockPanel();
                if (entry.Value("trailing").OptionalText() is { } trailing)
                {
                    var after = DialogText(trailing, caption: true);
                    DockPanel.SetDock(after, Dock.Right);
                    first.Children.Add(after);
                }
                var label = DialogText(name);
                label.Name = "DialogMenuLabel";
                label.TextWrapping = TextWrapping.NoWrap;
                label.TextTrimming = TextTrimming.CharacterEllipsis;
                first.Children.Add(label);
                labels.Children.Add(first);
                if (detail is not null)
                {
                    var caption = DialogText(detail, caption: true);
                    caption.TextWrapping = TextWrapping.NoWrap;
                    caption.TextTrimming = TextTrimming.CharacterEllipsis;
                    labels.Children.Add(caption);
                }
                row.Children.Add(labels);
                item.Content = row;
            }
            menu.Items.Add(item);
            if (item.IsEnabled && Flag(entry, "checked")) menu.SelectedItem = item;
        }
        void Activate(ListBoxItem item)
        {
            if (item is not { IsEnabled: true, Tag: string value }) return;
            DismissDialogMenu();
            choose(value);
        }
        menu.PreviewKeyDown += (_, args) =>
        {
            if (args.Key is not (Key.Enter or Key.Space) || menu.SelectedItem is not ListBoxItem item) return;
            Activate(item);
            args.Handled = true;
        };
        menu.PreviewMouseLeftButtonUp += (_, args) =>
        {
            if (args.OriginalSource is not DependencyObject source
                || ItemsControl.ContainerFromElement(menu, source) is not ListBoxItem item) return;
            Activate(item);
            args.Handled = true;
        };
        if (!ShowDialogMenu(opener, menu, pointer)) return;
        menu.SelectedItem ??= menu.Items.OfType<ListBoxItem>().FirstOrDefault(item => item.IsEnabled);
        if (menu.SelectedItem is ListBoxItem selected)
        {
            menu.ScrollIntoView(selected);
            selected.Focus();
        }
        else menu.Focus();
    }

    private void OpenDialogCalendar(Button opener, TextBox input, string earliest)
    {
        DismissDialogMenu();
        var calendar = new System.Windows.Controls.Calendar
        {
            SelectionMode = CalendarSelectionMode.SingleDate,
            FirstDayOfWeek = DayOfWeek.Monday,
            Background = Palette.Brush("YaacRaised"),
        };
        if (DateTime.TryParseExact(earliest, "yyyy-MM-dd", CultureInfo.InvariantCulture, DateTimeStyles.None, out var start))
            calendar.DisplayDateStart = start;
        if (DateTime.TryParseExact(input.Text, "yyyy-MM-dd", CultureInfo.InvariantCulture, DateTimeStyles.None, out var selected)
            && (calendar.DisplayDateStart is null || selected >= calendar.DisplayDateStart))
        {
            calendar.DisplayDate = selected;
            calendar.SelectedDate = selected;
        }
        AutomationProperties.SetAutomationId(calendar, "dialog.mute.calendar");
        KeyboardNavigation.SetTabNavigation(calendar, KeyboardNavigationMode.Cycle);
        void Pick(DateTime date)
        {
            if (calendar.DisplayDateStart is { } first && date < first) return;
            DismissDialogMenu();
            input.Text = date.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
        }
        calendar.PreviewKeyDown += (_, args) =>
        {
            if (args.Key is not (Key.Enter or Key.Space) || calendar.DisplayMode != CalendarMode.Month ||
                calendar.SelectedDate is not { } date) return;
            Pick(date);
            args.Handled = true;
        };
        calendar.PreviewMouseLeftButtonUp += (_, args) =>
        {
            if (TranscriptView.FindAncestor<CalendarDayButton>(args.OriginalSource as DependencyObject)
                is not { IsEnabled: true, DataContext: DateTime date }) return;
            Pick(date);
            args.Handled = true;
        };
        if (ShowDialogMenu(opener, calendar) && !calendar.MoveFocus(new TraversalRequest(FocusNavigationDirection.First)))
            calendar.Focus();
    }

    private bool ShowDialogMenu(FrameworkElement opener, FrameworkElement menu, Point? pointer = null)
    {
        var root = (FrameworkElement)Content;
        var bounds = pointer is { } at ? new Rect(at, new Size())
            : opener.TransformToAncestor(root).TransformBounds(new Rect(opener.RenderSize));
        var gap = DesignResources.Number("space.xs");
        var width = Math.Min(root.ActualWidth, DesignResources.Number("menu.width"));
        if (width <= 0 || root.ActualHeight <= 0) return false;
        menu.Measure(new Size(width, double.PositiveInfinity));
        menu.Width = Math.Min(width, Math.Max(DesignResources.Number("menu.selectorMin"), menu.DesiredSize.Width));
        var below = root.ActualHeight - bounds.Bottom - gap;
        var above = bounds.Top - gap;
        var preferBelow = below >= menu.DesiredSize.Height || below >= above;
        menu.MaxHeight = Math.Max(0, preferBelow ? below : above);
        Canvas.SetTop(menu, preferBelow ? bounds.Bottom + gap : Math.Max(0, above - menu.DesiredSize.Height));
        Canvas.SetLeft(menu, Math.Clamp(bounds.Left, 0, root.ActualWidth - menu.Width));
        dialogMenu = menu;
        dialogMenuOpener = opener;
        DialogMenuCanvas.Children.Add(menu);
        DialogMenuLayer.Visibility = Visibility.Visible;
        return true;
    }
}
