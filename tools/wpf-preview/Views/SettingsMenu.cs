using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private sealed record ChoiceMenuLayout(double MinOuterWidth, double? MaxOuterWidth, double OuterFrame,
        double TrailingGap, bool RightAligned);

    private Button? settingsMenuOpener;
    private Action<string?>? settingsMenuPreview;
    internal bool SettingsMenuOpen => settingsMenuOpener is not null;

    private void SettingsSizeChanged(object sender, SizeChangedEventArgs args)
    {
        if (args.WidthChanged) UpdateSettingsNavigation(args.NewSize.Width);
    }

    private void UpdateSettingsNavigation(double width)
    {
        bool settings = modeShown == "settings";
        bool compact = settings && width > 0 && width < DesignResources.Number("shell.splitFrom");
        bool wide = settings && !compact;
        Navigation.Visibility = wide ? Visibility.Visible : Visibility.Collapsed;
        if (wide)
        {
            var inset = Metric("settings.navContentEdge") - Metric("row.padX");
            var backTop = (Metric("shell.titlebar") - Metric("control.height")) / 2;
            WideSettingsContent.Margin = new Thickness(inset, backTop, inset - Navigation.BorderThickness.Right, inset);
            WideSettingsBack.Margin = new Thickness(0, 0, 0, backTop + Metric("space.s"));
            WideBackGlyph.FontFamily = YaacFonts.Icons;
        }
        if (!compact && CompactSettingsHeader.Visibility == Visibility.Visible)
            DismissSettingsMenu();
        CompactSettingsHeader.Visibility = compact ? Visibility.Visible : Visibility.Collapsed;
        NavigationColumn.Width = new GridLength(wide ? DesignResources.Number("settings.navWidth") : 0);
        Grid.SetColumn(Scroller, wide ? 1 : 0);
        Grid.SetColumnSpan(Scroller, wide ? 1 : 2);
        var caption = settings ? DesignResources.Number("shell.titlebar") : 0;
        var compactStrip = compact ? LayoutCompactPageStrip(width) : 0;
        Scroller.Margin = new Thickness(0, caption + compactStrip, 0, 0);
        var available = width - (wide ? NavigationColumn.Width.Value : 0);
        if (settings && current?.Mode == "settings") SetSettingsWidth(current, available);
        ResizePreferences(available);
    }

    private static void SetSettingsWidth(Surface surface, double available)
    {
        var pad = DesignResources.Number("space.xl");
        surface.Root.Width = Math.Clamp(available - pad * 2, 0, DesignResources.Number("shell.columnMax"));
        surface.ResizeKeyboard();
    }

    private double LayoutCompactPageStrip(double width)
    {
        var nav = DesignResources.Number("settings.navWidth");
        var gap = DesignResources.Number("space.s");
        var height = DesignResources.Number("control.height");
        var inset = DesignResources.Number("settings.navContentEdge") - DesignResources.Number("row.padX");
        CompactBackGlyph.FontFamily = YaacFonts.Icons;
        CompactSettingsBack.Width = Math.Max(0, Math.Min(nav - 2 * inset, width - 2 * inset));
        var room = Math.Max(0, width - 2 * DesignResources.Number("space.xl"));
        var needsWidth = CompactSettingsNeeds.Visibility == Visibility.Visible ? CompactSettingsNeeds.MinWidth : 0;
        var alongside = needsWidth > 0 && room >= needsWidth + gap + DesignResources.Number("menu.selectorMin");
        CompactSettingsPage.Width = Math.Min(nav, alongside ? room - needsWidth - gap : room);
        CompactSettingsPage.Margin = new Thickness(0, 0, alongside ? gap : 0, 0);
        return gap + height + (needsWidth > 0 && !alongside ? gap + height : 0);
    }

    internal void ShowCapturePageMenu()
    {
        if (CompactSettingsPage.Visibility == Visibility.Visible && settingsMenuOpener is null && pages.Length > 0)
            CompactPageClicked(CompactSettingsPage, new RoutedEventArgs());
    }

    internal void SetNeedsCount(int count)
    {
        CompactSettingsNeeds.Content = $"!  {count}";
        CompactSettingsNeeds.MinWidth = DesignResources.Number("control.height") + 11
            + 7 * Math.Max(0, count.ToString().Length - 1);
        CompactSettingsNeeds.Visibility = count > 0 ? Visibility.Visible : Visibility.Collapsed;
        UpdateSettingsNavigation(ActualWidth);
    }

    private void CompactNeedsClicked(object sender, RoutedEventArgs e) => Emit("shell.needs", null);

    private void CompactPageClicked(object sender, RoutedEventArgs e) =>
        OpenSettingsMenu(CompactSettingsPage, pages.Select(entry =>
            (entry.Id, entry.Label, entry.Id == activePage, (string?)null)), id => Emit("settings.page", new { id }),
            "pages", pageMenu: true);

    private void DismissSettingsMenuClicked(object sender, MouseButtonEventArgs args)
    {
        DismissSettingsMenu();
        args.Handled = true;
    }

    internal void DismissSettingsMenu()
    {
        if (settingsMenuOpener is not { } opener) return;
        settingsMenuOpener = null;
        settingsMenuPreview?.Invoke(null);
        settingsMenuPreview = null;
        SettingsMenuLayer.Visibility = Visibility.Collapsed;
        SettingsMenuCanvas.Children.Clear();
        if (opener.IsVisible) opener.Focus();
    }

    private void OpenSettingsMenu(Button opener, IEnumerable<(string Id, string Label, bool Checked, string? Reason)> entries,
        Action<string> choose, string scope, bool pageMenu = false, IReadOnlyDictionary<string, string>? trailing = null,
        Action<string?>? preview = null, double? preferredWidth = null, IReadOnlyDictionary<string, string>? aliases = null,
        ChoiceMenuLayout? layout = null)
    {
        if (settingsMenuOpener == opener)
        {
            DismissSettingsMenu();
            return;
        }
        DismissSettingsMenu();
        var bounds = opener.TransformToAncestor(SettingsRoot).TransformBounds(new Rect(opener.RenderSize));
        var padding = Metric("menu.pad");
        var minimum = layout?.MinOuterWidth ?? Metric("menu.selectorMin");
        var inset = DesignResources.Number("space.s");
        var caption = DesignResources.Number("shell.titlebar");
        var available = new Rect(0, caption, SettingsRoot.ActualWidth, Math.Max(0, SettingsRoot.ActualHeight - caption));
        var maxWidth = available.Width - 2 * inset;
        var maxOuterWidth = layout is null ? Metric("menu.width") : layout.MaxOuterWidth;
        if (maxOuterWidth is double limit) maxWidth = Math.Min(limit, maxWidth);
        var maxHeight = available.Height - 2 * inset;
        if (maxHeight <= 0 || maxWidth <= 0) return;
        var menu = new ListBox
        {
            Padding = new Thickness(padding),
            Style = (Style)FindResource("YaacSettingsMenuList"),
            ItemContainerStyle = (Style)FindResource("YaacSettingsMenuItem"),
            BorderThickness = new Thickness(0),
            Background = Brushes.Transparent,
        };
        AutomationProperties.SetAutomationId(menu, "menu.surface.settings." + scope);
        KeyboardNavigation.SetTabNavigation(menu, KeyboardNavigationMode.Cycle);
        ScrollViewer.SetCanContentScroll(menu, false);
        ScrollViewer.SetHorizontalScrollBarVisibility(menu, ScrollBarVisibility.Disabled);
        ScrollViewer.SetVerticalScrollBarVisibility(menu, ScrollBarVisibility.Auto);
        var measuredWidth = 0.0;
        foreach (var entry in entries)
        {
            var textWidth = layout is null ? 0 : SettingsTextWidth(entry.Label, "ui", shortcutSymbols: true);
            var content = new DockPanel();
            if (trailing?.GetValueOrDefault(entry.Id) is { Length: > 0 } after)
            {
                var value = PreferenceText(after, "caption");
                value.Margin = new Thickness(layout?.TrailingGap ?? Metric("space.s"), 0, 0, 0);
                if (layout is not null) textWidth += layout.TrailingGap + SettingsTextWidth(after, "caption", shortcutSymbols: true);
                DockPanel.SetDock(value, Dock.Right);
                content.Children.Add(value);
            }
            var check = new TextBlock { FontFamily = YaacFonts.Icons };
            check.SetResourceReference(WidthProperty, "Design.row.slot");
            check.SetResourceReference(MarginProperty, "Design.row.gap.right");
            if (entry.Checked) check.SetResourceReference(TextBlock.TextProperty, "Design.icons.check");
            content.Children.Add(check);
            var label = PreferenceText(entry.Label, "ui");
            label.Name = "SettingsMenuLabel";
            label.ClearValue(TextBlock.ForegroundProperty);
            content.Children.Add(label);
            var item = new ListBoxItem { Content = content,
                Tag = entry.Id, ToolTip = entry.Reason ?? aliases?.GetValueOrDefault(entry.Id), IsEnabled = entry.Reason is null };
            item.SetResourceReference(HeightProperty, "Design.row.one");
            AutomationProperties.SetName(item, entry.Label);
            AutomationProperties.SetAutomationId(item, "menu.item.settings." + scope + "." + entry.Id);
            if (preview is not null && item.IsEnabled)
            {
                item.MouseEnter += (_, _) => preview(entry.Id);
                item.GotKeyboardFocus += (_, _) => preview(entry.Id);
            }
            menu.Items.Add(item);
            if (entry.Checked) menu.SelectedItem = item;
            if (layout is not null) measuredWidth = Math.Max(measuredWidth, textWidth + layout.OuterFrame);
        }
        void Pick(ListBoxItem item)
        {
            if (!item.IsEnabled || item.Tag is not string id) return;
            DismissSettingsMenu();
            choose(id);
        }
        menu.PreviewKeyDown += (_, args) =>
        {
            if (args.Key is not (Key.Enter or Key.Space) || menu.SelectedItem is not ListBoxItem item) return;
            Pick(item);
            args.Handled = true;
        };
        menu.PreviewMouseLeftButtonUp += (_, args) =>
        {
            if (args.OriginalSource is not DependencyObject source
                || ItemsControl.ContainerFromElement(menu, source) is not ListBoxItem item) return;
            Pick(item);
            args.Handled = true;
        };
        if (aliases is { Count: > 0 })
        {
            menu.IsTextSearchEnabled = false;
            var query = "";
            long last = 0;
            var timeout = Metric("menu.typeAheadMs");
            menu.PreviewKeyDown += (_, args) =>
            {
                if (args.Key is Key.Up or Key.Down or Key.Home or Key.End) query = "";
            };
            menu.PreviewTextInput += (_, args) =>
            {
                var typed = args.Text;
                if (string.IsNullOrWhiteSpace(typed)) return;
                var now = Environment.TickCount64;
                query = (now - last < timeout ? query : "") + typed;
                var match = Find(query);
                if (match is null)
                {
                    query = typed;
                    match = Find(query);
                }
                last = now;
                if (match is not null)
                {
                    menu.SelectedItem = match;
                    menu.ScrollIntoView(match);
                    match.Focus();
                }
                args.Handled = true;

                ListBoxItem? Find(string prefix) => menu.Items.OfType<ListBoxItem>().FirstOrDefault(item =>
                    item.IsEnabled && item.Tag is string option &&
                    (AutomationProperties.GetName(item).StartsWith(prefix, StringComparison.OrdinalIgnoreCase) ||
                     aliases.GetValueOrDefault(option)?.StartsWith(prefix, StringComparison.OrdinalIgnoreCase) == true));
            };
        }
        menu.Measure(new Size(maxWidth, double.PositiveInfinity));
        var desired = menu.DesiredSize;
        var overflow = desired.Height > maxHeight ? DesignResources.Number("scroll.gutter") : 0;
        var width = layout is null ? preferredWidth ?? desired.Width : measuredWidth;
        menu.Width = Math.Min(maxWidth, Math.Max(minimum, width + overflow));
        if (preferredWidth.HasValue && overflow > 0) menu.Tag = "settings";
        menu.MaxHeight = maxHeight;
        var position = FloatingPlate.MenuPosition(available, bounds,
            new Size(menu.Width, Math.Min(desired.Height, maxHeight)), rightAligned: layout?.RightAligned ?? !pageMenu);
        var plate = FloatingPlate.Menu(menu);
        Canvas.SetLeft(plate, position.X);
        Canvas.SetTop(plate, position.Y);
        settingsMenuOpener = opener;
        settingsMenuPreview = preview;
        SettingsMenuCanvas.Children.Add(plate);
        SettingsMenuLayer.Visibility = Visibility.Visible;
        menu.SelectedItem ??= menu.Items.OfType<ListBoxItem>().FirstOrDefault(item => item.IsEnabled);
        if (menu.SelectedItem is ListBoxItem selected)
        {
            menu.ScrollIntoView(selected);
            selected.Focus();
        }
    }
}
