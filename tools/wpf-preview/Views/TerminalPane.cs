using System.Globalization;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace Yaac.WpfPreview.Views;

internal sealed class TerminalPane : DockPanel
{
    private readonly bool panel;
    private readonly TerminalGrid screen = new();
    private readonly TextBlock location = new() { TextTrimming = TextTrimming.CharacterEllipsis };
    private readonly TextBox query = new() { VerticalContentAlignment = VerticalAlignment.Center };
    private readonly TextBlock matches = new() { VerticalAlignment = VerticalAlignment.Center };
    private readonly Border searchPlate, banner;
    private readonly DockPanel searchBar;
    private readonly StackPanel searchButtons;
    private readonly Button restart;
    private readonly Button bannerRestart = new();
    private readonly TextBlock status = new() { TextTrimming = TextTrimming.CharacterEllipsis,
        VerticalAlignment = VerticalAlignment.Center, Name = "TerminalLabel" };
    private readonly Dictionary<string, Button> tools = new(StringComparer.Ordinal);
    private bool toolsBound, binding, focusSelectionSearch;
    internal event Action<string, object?>? Command;
    internal event Action<ulong>? Painted;
    internal bool GridFocused => screen.IsKeyboardFocused;
    internal bool HasCaptureFrame => screen.HasViewportFrame;
    internal void Paste() => screen.Paste();
    internal void FlushForCapture() => screen.FlushForCapture();
    internal void FocusScreen() => screen.Focus();

    internal TerminalPane(bool panel)
    {
        this.panel = panel;
        var side = Metric("space.s");
        var small = Metric("space.xs");
        var barHeight = Metric("shell.titlebar");
        var control = Metric("control.height");
        Background = Palette.Brush("YaacCanvas");

        var toolbar = new DockPanel { Height = barHeight, Margin = new Thickness(side, 0, side, 0) };
        SetDock(toolbar, Dock.Top);
        if (!panel) Children.Add(toolbar);
        var actions = ToolBar(toolbar);
        Tool(actions, "terminal.search.open", Find);
        Tool(actions, "terminal.clear", () => Command?.Invoke("clear", null));
        restart = Tool(actions, "terminal.restart", Restart);
        location.Height = control;
        location.VerticalAlignment = VerticalAlignment.Center;
        location.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
        location.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
        AutomationProperties.SetAutomationId(location, "terminal.location");
        toolbar.Children.Add(location);

        searchBar = new DockPanel { Height = barHeight, LastChildFill = true };
        searchButtons = ToolBar(searchBar);
        Tool(searchButtons, "terminal.search.previous", () => Next(true));
        Tool(searchButtons, "terminal.search.next", () => Next(false));
        Tool(searchButtons, "terminal.search.close", CloseSearch);
        matches.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
        matches.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
        matches.Margin = new Thickness(side, 0, 0, 0);
        SetDock(matches, Dock.Right);
        AutomationProperties.SetAutomationId(matches, "terminal.search.results");
        searchBar.Children.Add(matches);
        query.Style = (Style)FindResource("YaacSettingsPanelInput");
        query.SetResourceReference(Control.BackgroundProperty, panel ? "YaacRaisedInput" : "YaacInput");
        query.SetResourceReference(Control.FontSizeProperty, "Design.type.ui.size");
        query.BorderThickness = new Thickness();
        query.Height = control;
        query.Padding = new Thickness(Metric("control.inputPadX"), 0, Metric("control.inputPadX"), 0);
        AutomationProperties.SetAutomationId(query, "terminal.search.query");
        searchBar.Children.Add(query);

        searchPlate = new Border { Child = searchBar, Padding = new Thickness(side, 0, side, 0),
            Height = barHeight, VerticalAlignment = VerticalAlignment.Top };
        if (panel)
        {
            searchPlate.HorizontalAlignment = HorizontalAlignment.Right;
            searchPlate.Margin = new Thickness(side);
            searchPlate.CornerRadius = new CornerRadius(Metric("radius.card"));
            searchPlate.SetResourceReference(Border.BackgroundProperty, "YaacRaised");
            SizeChanged += (_, args) =>
                searchPlate.Width = Math.Min(Math.Max(0, args.NewSize.Width - 2 * side), Metric("pane.terminalSearchWidth"));
        }
        else
        {
            SetDock(searchPlate, Dock.Top);
            Children.Add(searchPlate);
        }
        searchBar.SizeChanged += (_, _) => LayoutSearchCount();

        var content = new Grid();
        Children.Add(content);
        screen.Margin = new Thickness(side, small, side, small);
        content.Children.Add(screen);
        if (panel) content.Children.Add(searchPlate);
        var message = new DockPanel { Margin = new Thickness(side, 0, side, 0) };
        SetDock(bannerRestart, Dock.Right);
        bannerRestart.Height = control;
        bannerRestart.VerticalAlignment = VerticalAlignment.Center;
        bannerRestart.Style = (Style)FindResource("YaacQuietButton");
        bannerRestart.Padding = new Thickness(Metric("control.padX"), 0, Metric("control.padX"), 0);
        AutomationProperties.SetAutomationId(bannerRestart, "terminal.status.restart");
        message.Children.Add(bannerRestart);
        status.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
        message.Children.Add(status);
        bannerRestart.Click += (_, _) => Restart();
        banner = new Border { VerticalAlignment = VerticalAlignment.Bottom, Height = barHeight,
            Background = Palette.Brush("YaacPanel"), Child = message, Visibility = Visibility.Collapsed };
        AutomationProperties.SetAutomationId(banner, "terminal.status");
        content.Children.Add(banner);

        ShowSearch(false);
        screen.Command += (name, data) =>
        {
            if (name == "searchSelection") focusSelectionSearch = true;
            Command?.Invoke(name, data);
        };
        screen.Painted += id =>
        {
            Painted?.Invoke(id);
        };
        screen.Find += Find;
        query.TextChanged += (_, _) =>
        {
            if (!binding) Command?.Invoke("search", new { query = query.Text });
        };
        query.PreviewKeyDown += (_, e) =>
        {
            if (e.Key == Key.Enter) Next(!Keyboard.Modifiers.HasFlag(ModifierKeys.Shift));
            else if (e.Key == Key.Escape) CloseSearch();
            else return;
            e.Handled = true;
        };
    }

    private static double Metric(string name) => DesignResources.Number(name);

    private static StackPanel ToolBar(DockPanel host)
    {
        var tools = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        SetDock(tools, Dock.Right);
        host.Children.Add(tools);
        return tools;
    }

    private Button Tool(Panel host, string id, Action activate)
    {
        var button = new Button
        {
            Width = Metric("row.iconHit"),
            Height = Metric("row.iconHit"),
            Margin = new Thickness(Metric("space.xs"), 0, 0, 0),
            Style = (Style)FindResource("YaacQuietButton"),
            Padding = new Thickness(),
        };
        button.Click += (_, _) => activate();
        AutomationProperties.SetAutomationId(button, id);
        tools.Add(id, button);
        host.Children.Add(button);
        return button;
    }

    private void BindTools(JsonElement source)
    {
        var descriptors = source.Value("tools");
        if (toolsBound || descriptors.ValueKind != JsonValueKind.Object) return;
        toolsBound = true;
        foreach (var (id, button) in tools)
        {
            var tool = descriptors.Value(id);
            string label = tool.Value("label").String();
            button.Content = new TextBlock { Text = tool.Value("glyph").String(), FontFamily = YaacFonts.Icons,
                FontSize = Metric("row.icon"), VerticalAlignment = VerticalAlignment.Center };
            button.ToolTip = label;
            AutomationProperties.SetName(button, label);
        }
        bannerRestart.Content = descriptors.Value("terminal.restart").Value("label").String();
        string searchLabel = source.Value("searchLabel").String();
        AutomationProperties.SetName(query, searchLabel);
        query.ToolTip = searchLabel;
    }

    private void LayoutSearchCount()
    {
        if (searchBar.ActualWidth == 0) return;
        var width = searchBar.ActualWidth - 3 * (Metric("row.iconHit") + Metric("space.xs"));
        var label = new FormattedText(matches.Text, CultureInfo.CurrentUICulture, FlowDirection.LeftToRight,
            new Typeface(YaacFonts.Ui, FontStyles.Normal, FontWeights.Normal, FontStretches.Normal),
            matches.FontSize, Brushes.Black, VisualTreeHelper.GetDpi(this).PixelsPerDip);
        var show = matches.Text.Length > 0 && width >= Metric("pane.addressMin") +
            label.Width + matches.Margin.Left + matches.Margin.Right;
        matches.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Restart() => Command?.Invoke("restart", null);
    private void Next(bool backward)
    {
        Command?.Invoke("next", new { backward });
        query.Focus();
    }
    private void Find()
    {
        ShowSearch(true);
        query.Focus();
        query.SelectAll();
    }
    private void CloseSearch()
    {
        query.Clear();
        ShowSearch(false);
        screen.Focus();
    }
    private void ShowSearch(bool show) => searchPlate.Visibility = show ? Visibility.Visible : Visibility.Collapsed;

    internal void Bind(JsonElement tab, bool switched)
    {
        BindTools(tab);
        location.Text = tab.Value("location").String();
        location.ToolTip = location.Text;
        status.Text = tab.Value("status").String();
        status.ToolTip = status.Text;
        screen.Exited = tab.Value("exitCode").ValueKind == JsonValueKind.Number || tab.Flag("failed");
        screen.Menu = tab.Value("menu") is { ValueKind: JsonValueKind.Array } menu ? menu.Clone() : default;
        screen.SelectionMenu = tab.Value("selectionMenu") is { ValueKind: JsonValueKind.Array } selectionMenu
            ? selectionMenu.Clone() : default;
        banner.Visibility = status.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        restart.Visibility = bannerRestart.Visibility = screen.Exited ? Visibility.Visible : Visibility.Collapsed;
        if (!switched) return;
        focusSelectionSearch = false;
        screen.CloseGridMenu();
        screen.Selection = false;
        screen.Reset();
        ShowSearch(false);
        binding = true;
        query.Clear();
        binding = false;
        if (Window.GetWindow(this) is not MainWindow { TerminalUnderDialog: true })
            screen.Focus();
        screen.ResizeGrid();
    }

    internal void Frame(TerminalFrame frame)
    {
        if (frame.Search != null && !query.IsKeyboardFocused)
        {
            binding = true;
            ShowSearch(true);
            query.Text = frame.Search;
            binding = false;
            if (focusSelectionSearch)
            {
                query.Focus();
                query.SelectAll();
                focusSelectionSearch = false;
            }
        }
        matches.Text = frame.SearchStatus;
        LayoutSearchCount();
        screen.MouseReporting = frame.Mouse;
        screen.Selection = frame.Selection;
        screen.Queue(frame);
    }
}
