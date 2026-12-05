using System.Text.Json;
using System.Globalization;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using Hird.WpfPreview.Views;

namespace Hird.WpfPreview;

public partial class MainWindow
{
    private FrameworkElement? dialogMenu;
    private FrameworkElement? dialogMenuOpener;
    private Action? dialogMenuClosed;

    internal void DismissDialogMenu()
    {
        if (dialogMenu is null) return;
        dialogMenu = null;
        DialogMenuLayer.Visibility = Visibility.Collapsed;
        DialogMenuCanvas.Children.Clear();
        if (dialogMenuOpener is { IsVisible: true, IsEnabled: true } opener) opener.Focus();
        dialogMenuOpener = null;
        var closed = dialogMenuClosed;
        dialogMenuClosed = null;
        closed?.Invoke();
    }

    private void DialogMenuOutside(object sender, MouseButtonEventArgs args)
    {
        if (dialogMenu is null || args.OriginalSource is DependencyObject source && dialogMenu.IsAncestorOf(source)) return;
        DismissDialogMenu();
        args.Handled = true;
    }

    internal void OpenDialogMenu(FrameworkElement opener, string scope, JsonElement entries, Action<string> choose,
        Point? pointer = null, bool leadingCheck = true, Action? onClose = null, bool fixedWidth = false, Rect? anchor = null, Style? itemStyle = null)
    {
        DismissDialogMenu();
        var pad = DesignResources.Number("menu.pad");
        var menu = new ListBox
        {
            Style = (Style)FindResource("HirdVerticalList"),
            ItemContainerStyle = itemStyle ?? (Style)FindResource("HirdNavigationItem"),
            Padding = new Thickness(pad),
            BorderThickness = new Thickness(0),
            Background = Brushes.Transparent,
        };
        AutomationProperties.SetAutomationId(menu, "menu.surface." + scope);
        ScrollViewer.SetHorizontalScrollBarVisibility(menu, ScrollBarVisibility.Disabled);
        ScrollViewer.SetVerticalScrollBarVisibility(menu, ScrollBarVisibility.Auto);
        KeyboardNavigation.SetTabNavigation(menu, KeyboardNavigationMode.Cycle);
        foreach (var entry in entries.Elements())
        {
            var name = Text(entry, "label");
            if (Text(entry, "type") == "gap")
            {
                var gap = new ListBoxItem { Focusable = false, IsEnabled = false };
                gap.SetResourceReference(HeightProperty, "Design.space.s");
                menu.Items.Add(gap);
                continue;
            }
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
                    check.FontFamily = HirdFonts.Icons;
                    if (Flag(entry, "checked")) check.SetResourceReference(TextBlock.TextProperty, "Design.icons.check");
                    row.Children.Add(check);
                }
                var labels = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                var first = new DockPanel();
                if (entry.Value("trailing").OptionalText() is { } trailing)
                {
                    var after = DialogText(trailing, caption: true);
                    if (itemStyle is not null) after.SetResourceReference(MarginProperty, "Design.row.gap.left");
                    DockPanel.SetDock(after, Dock.Right);
                    first.Children.Add(after);
                }
                var label = DialogText(name);
                label.Name = "DialogMenuLabel";
                if (Flag(entry, "danger")) label.SetResourceReference(TextBlock.ForegroundProperty, "HirdFailure");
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
        if (!ShowDialogMenu(opener, menu, pointer, fixedWidth, anchor))
        {
            onClose?.Invoke();
            return;
        }
        dialogMenuClosed = onClose;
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
            Background = Palette.Brush("HirdRaised"),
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

    private bool ShowDialogMenu(FrameworkElement opener, FrameworkElement menu, Point? pointer = null, bool fixedWidth = false, Rect? anchor = null)
    {
        var root = (FrameworkElement)Content;
        var bounds = anchor ?? (pointer is { } at ? new Rect(at, new Size())
            : opener.TransformToAncestor(root).TransformBounds(new Rect(opener.RenderSize)));
        var inset = DesignResources.Number("space.s");
        var width = Math.Min(root.ActualWidth - 2 * inset, DesignResources.Number("menu.width"));
        var height = root.ActualHeight - 2 * inset;
        if (width <= 0 || height <= 0) return false;
        menu.Measure(new Size(width, double.PositiveInfinity));
        menu.Width = fixedWidth ? width : Math.Min(width, Math.Max(DesignResources.Number("menu.selectorMin"), menu.DesiredSize.Width));
        menu.MaxHeight = height;
        var location = FloatingPlate.MenuPosition(new Rect(root.RenderSize), bounds,
            new Size(menu.Width, Math.Min(height, menu.DesiredSize.Height)), rightAligned: false);
        var plate = FloatingPlate.Menu(menu);
        Canvas.SetTop(plate, location.Y);
        Canvas.SetLeft(plate, location.X);
        dialogMenu = menu;
        dialogMenuOpener = opener;
        DialogMenuCanvas.Children.Add(plate);
        DialogMenuLayer.Visibility = Visibility.Visible;
        return true;
    }
}
