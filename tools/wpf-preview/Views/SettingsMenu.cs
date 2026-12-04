using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private Button? settingsMenuOpener;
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
        var gutter = DesignResources.Number("scroll.gutter");
        surface.Root.Width = Math.Clamp(available - pad * 2 - gutter, 0, DesignResources.Number("shell.columnMax"));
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
            pageMenu: true);

    private void DismissSettingsMenuClicked(object sender, MouseButtonEventArgs args)
    {
        DismissSettingsMenu();
        args.Handled = true;
    }

    internal void DismissSettingsMenu()
    {
        if (settingsMenuOpener is not { } opener) return;
        settingsMenuOpener = null;
        SettingsMenuLayer.Visibility = Visibility.Collapsed;
        SettingsMenuCanvas.Children.Clear();
        if (opener.IsVisible) opener.Focus();
    }

    private void OpenSettingsMenu(Button opener, IEnumerable<(string Id, string Label, bool Checked, string? Reason)> entries,
        Action<string> choose, bool pageMenu = false)
    {
        if (settingsMenuOpener == opener)
        {
            DismissSettingsMenu();
            return;
        }
        DismissSettingsMenu();
        var bounds = opener.TransformToAncestor(SettingsRoot).TransformBounds(new Rect(opener.RenderSize));
        var minimum = DesignResources.Number("menu.selectorMin");
        var width = Math.Max(0, Math.Min(SettingsRoot.ActualWidth, pageMenu ? minimum : Math.Max(bounds.Width, minimum)));
        var top = bounds.Bottom + DesignResources.Number("space.xs");
        var menu = new ListBox
        {
            Width = width,
            Padding = new Thickness(DesignResources.Number("menu.pad")),
            MaxHeight = Math.Max(0, SettingsRoot.ActualHeight - top - DesignResources.Number("space.s")),
            Style = (Style)FindResource("YaacVerticalList"),
            ItemContainerStyle = (Style)FindResource("YaacNavigationItem"),
            BorderThickness = new Thickness(0),
        };
        if (pageMenu) AutomationProperties.SetAutomationId(menu, "menu.surface.settings.pages");
        menu.SetResourceReference(BackgroundProperty, "YaacRaised");
        menu.SetResourceReference(BorderBrushProperty, "YaacRule");
        KeyboardNavigation.SetTabNavigation(menu, KeyboardNavigationMode.Cycle);
        ScrollViewer.SetHorizontalScrollBarVisibility(menu, ScrollBarVisibility.Disabled);
        ScrollViewer.SetVerticalScrollBarVisibility(menu, ScrollBarVisibility.Auto);
        foreach (var entry in entries)
        {
            var content = new StackPanel { Orientation = Orientation.Horizontal };
            var check = new TextBlock { FontFamily = YaacFonts.Icons };
            check.SetResourceReference(WidthProperty, "Design.row.slot");
            check.SetResourceReference(MarginProperty, "Design.row.gap.right");
            if (entry.Checked) check.SetResourceReference(TextBlock.TextProperty, "Design.icons.check");
            content.Children.Add(check);
            content.Children.Add(new TextBlock { Name = "SettingsMenuLabel", Text = entry.Label });
            var item = new ListBoxItem { Content = content,
                Tag = entry.Id, ToolTip = entry.Reason, IsEnabled = entry.Reason is null };
            item.SetResourceReference(HeightProperty, "Design.row.one");
            AutomationProperties.SetName(item, entry.Label);
            if (pageMenu) AutomationProperties.SetAutomationId(item, "menu.item.settings.pages." + entry.Id);
            menu.Items.Add(item);
            if (entry.Checked) menu.SelectedItem = item;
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
        Canvas.SetLeft(menu, Math.Clamp(bounds.Left, 0, Math.Max(0, SettingsRoot.ActualWidth - width)));
        Canvas.SetTop(menu, top);
        settingsMenuOpener = opener;
        SettingsMenuCanvas.Children.Add(menu);
        SettingsMenuLayer.Visibility = Visibility.Visible;
        menu.Focus();
        if (menu.SelectedItem is ListBoxItem selected)
        {
            menu.ScrollIntoView(selected);
            selected.Focus();
        }
    }
}
