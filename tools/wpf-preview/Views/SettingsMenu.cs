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
        var compactStrip = compact ? DesignResources.Number("control.height") + DesignResources.Number("space.s") : 0;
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

    private void CompactPageClicked(object sender, RoutedEventArgs e) =>
        OpenSettingsMenu(CompactSettingsPage, pages.Select(entry =>
            (entry.Id, entry.Label, entry.Id == activePage, (string?)null)), id => Emit("settings.page", new { id }));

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
        Action<string> choose)
    {
        if (settingsMenuOpener == opener)
        {
            DismissSettingsMenu();
            return;
        }
        DismissSettingsMenu();
        var bounds = opener.TransformToAncestor(SettingsRoot).TransformBounds(new Rect(opener.RenderSize));
        var width = Math.Max(0, Math.Min(SettingsRoot.ActualWidth, Math.Max(bounds.Width, DesignResources.Number("menu.selectorMin"))));
        var menu = new ListBox
        {
            Width = width,
            Padding = new Thickness(DesignResources.Number("menu.pad")),
            MaxHeight = Math.Max(0, SettingsRoot.ActualHeight - bounds.Bottom - 8),
            Style = (Style)FindResource("YaacVerticalList"),
            ItemContainerStyle = (Style)FindResource("YaacNavigationItem"),
            BorderThickness = new Thickness(1),
        };
        menu.SetResourceReference(BackgroundProperty, "YaacRaised");
        menu.SetResourceReference(BorderBrushProperty, "YaacRule");
        KeyboardNavigation.SetTabNavigation(menu, KeyboardNavigationMode.Cycle);
        ScrollViewer.SetHorizontalScrollBarVisibility(menu, ScrollBarVisibility.Disabled);
        ScrollViewer.SetVerticalScrollBarVisibility(menu, ScrollBarVisibility.Auto);
        foreach (var entry in entries)
        {
            var item = new ListBoxItem { Content = (entry.Checked ? "✓  " : "    ") + entry.Label,
                Tag = entry.Id, ToolTip = entry.Reason, IsEnabled = entry.Reason is null };
            item.SetResourceReference(HeightProperty, "Design.row.one");
            AutomationProperties.SetName(item, entry.Label);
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
        Canvas.SetTop(menu, bounds.Bottom);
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
