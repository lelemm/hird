using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using Yaac.WpfPreview.Views;
using static Yaac.WpfPreview.Views.UsageMeter;

namespace Yaac.WpfPreview;

public partial class MainWindow
{
    private JsonElement sidebarFooter;
    private FloatingPlate? sidebarUsagePlate;

    private void InitializeSidebarFooter()
    {
        foreach (var button in new[] { SidebarPane.Usage, RailUsage })
        {
            button.Click += SidebarUsageClicked;
            button.IsVisibleChanged += (_, _) =>
            {
                if (!button.IsVisible && ReferenceEquals(dialogMenuOpener, button))
                    DismissDialogMenu();
            };
        }
        SizeChanged += (_, _) =>
        {
            if (sidebarUsagePlate is not null) DismissDialogMenu();
        };
    }

    private void RenderSidebarFooter(JsonElement footer)
    {
        if (TranscriptJson.Same(sidebarFooter, footer)) return;
        sidebarFooter = footer.Snapshot();
        var settings = Text(footer, "settings");
        SidebarPane.SettingsLabel.Text = settings;
        foreach (var button in new[] { SidebarPane.SettingsButton, RailSettings })
        {
            AutomationProperties.SetName(button, settings);
            button.ToolTip = Text(footer, "settingsHelp");
        }
        SidebarPane.Usage.Render(footer);
        RailUsage.Render(footer);
        if (sidebarUsagePlate is not null && dialogMenuOpener is UsageMeter opener)
        {
            string? focus = (Keyboard.FocusedElement as DependencyObject) is { } element
                ? AutomationProperties.GetAutomationId(element) : null;
            OpenSidebarUsage(opener, focus);
        }
    }

    private void SidebarUsageClicked(object sender, RoutedEventArgs args) =>
        OpenSidebarUsage((UsageMeter)sender);

    private void OpenSidebarUsage(UsageMeter opener, string? focus = null)
    {
        DismissDialogMenu();
        var root = (FrameworkElement)Content;
        if (!IsIncludedInCapture(opener, root)) return;
        var inset = Metric("space.s");
        var window = new Rect(root.RenderSize);
        bool compactWindow = opener.Compact && NarrowWorkspace;
        var bodyTop = compactWindow ? Metric("shell.titlebar") : 0;
        var room = 2 * (compactWindow ? Metric("usage.popoverBodyInset") : inset);
        var width = Math.Min(Metric("usage.popover") + 2 * inset, window.Width - room);
        var height = window.Height - bodyTop - room;
        if (width <= 2 * inset || height <= 2 * inset) return;

        var contents = new StackPanel { Margin = new Thickness(inset) };
        var actions = new List<Button>();
        var accounts = sidebarFooter.Get("accounts").Elements().ToArray();
        if (accounts.Length > 0) contents.Children.Add(Heading("usageHeading", "usage"));
        foreach (var account in accounts)
        {
            foreach (var bar in account.Get("bars").Elements())
            {
                var row = Row();
                Put(row, Provider(account, Metric("row.icon")), Dock.Left, Metric("row.gap"));
                Put(row, Label(bar.Text("text"), caption: true, Flag(bar, "near") ? "YaacFailure" : "YaacMuted"), Dock.Right);
                var windowLabel = new StackPanel { Orientation = Orientation.Horizontal };
                var label = Label(bar.Text("label"));
                label.Margin = new Thickness(0, 0, Metric("row.gap"), 0);
                windowLabel.Children.Add(label);
                windowLabel.Children.Add(Bar(account, bar, Text(sidebarFooter, "raisedPressedColor")));
                row.Children.Add(windowLabel);
                contents.Children.Add(row);
            }
            foreach (var line in account.Text("tooltip").Split('\n'))
                contents.Children.Add(CaptionLine(line));
            contents.Children.Add(Gap());
        }

        contents.Children.Add(Heading("hubHeading", "hub"));
        var hub = Row();
        Put(hub, Hub(sidebarFooter, Metric("row.icon")), Dock.Left, Metric("row.gap"));
        Put(hub, Counts(Text(sidebarFooter, "counts")), Dock.Right);
        hub.Children.Add(Label(Text(sidebarFooter, "hubLabel")));
        contents.Children.Add(hub);
        foreach (var target in sidebarFooter.Get("targets").Elements())
            contents.Children.Add(CaptionLine(target.Text()));

        var entries = sidebarFooter.Get("actions").Elements().ToArray();
        if (entries.Length > 0) contents.Children.Add(Gap());
        foreach (var action in entries)
        {
            var id = Text(action, "id");
            var button = new Button
            {
                Content = StatusLabel(Text(action, "label")),
                Height = Metric("row.one"),
                HorizontalContentAlignment = HorizontalAlignment.Left,
                Padding = new Thickness(Metric("row.padX"), 0, Metric("row.padX"), 0),
                Style = (Style)FindResource("YaacQuietButton"),
                ToolTip = action.Get("detail").OptionalText(),
            };
            AutomationProperties.SetAutomationId(button, "menu.item." + id);
            AutomationProperties.SetName(button, Text(action, "label"));
            button.Click += (_, _) =>
            {
                DismissDialogMenu();
                if (Flag(action, "opensStory")) OpenSidebarStory(opener);
                else Send("sidebar.footerAction", new { id });
            };
            actions.Add(button);
            contents.Children.Add(button);
        }

        var menu = new ScrollViewer
        {
            Content = contents,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Template = (ControlTemplate)FindResource("YaacVerticalViewport"),
            Tag = "sidebar",
            Width = width,
            MaxHeight = height,
            Focusable = actions.Count == 0,
        };
        KeyboardNavigation.SetTabNavigation(menu, KeyboardNavigationMode.Cycle);
        AutomationProperties.SetAutomationId(menu, "menu.surface.sidebar.usage");
        var plate = FloatingPlate.Menu(menu);
        plate.Measure(new Size(width, height));
        var location = compactWindow ? new Point(inset, bodyTop + inset) :
            FloatingPlate.MenuPosition(window, BoundsIn(opener, root), plate.DesiredSize, rightAligned: false);
        Canvas.SetTop(plate, location.Y);
        Canvas.SetLeft(plate, location.X);
        sidebarUsagePlate = plate;
        dialogMenu = menu;
        dialogMenuOpener = opener;
        dialogMenuClosed = () =>
        {
            sidebarUsagePlate = null;
            opener.ClearValue(BackgroundProperty);
        };
        if (ColorOf(Text(sidebarFooter, "pressedColor")) is Color pressed)
            opener.Background = new SolidColorBrush(pressed);
        DialogMenuCanvas.Children.Add(plate);
        DialogMenuLayer.Visibility = Visibility.Visible;
        // The capture renders away from the keyboard. Preserve the same un-focused appearance as egui.
        if (captureFile is not null) return;
        if ((actions.FirstOrDefault(a => AutomationProperties.GetAutomationId(a) == focus)
            ?? actions.FirstOrDefault()) is { } chosen)
            chosen.Focus();
        else menu.Focus();
    }

    private void OpenSidebarStory(UsageMeter opener)
    {
        var story = sidebarFooter.Get("story");
        OpenDialogMenu(opener, "sidebar.demo", story, id =>
        {
            var entry = story.Elements().FirstOrDefault(item => Text(item, "id") == id);
            if (Text(entry, "command") is { Length: > 0 } command)
                Send(command, entry.Get("payload").ValueKind == JsonValueKind.Object ? entry.Get("payload") : null);
        }, leadingCheck: false);
    }

    private FrameworkElement Heading(string key, string suffix)
    {
        var row = new Border { Height = Metric("menu.header"), Padding = new Thickness(Metric("row.padX"), 0, 0, 0) };
        row.Child = StatusLabel(Text(sidebarFooter, key), caption: true);
        AutomationProperties.SetAutomationId(row, "menu.header.sidebar.usage." + suffix);
        return row;
    }

    private static TextBlock StatusLabel(string text, bool caption = false)
    {
        var label = Label(text, caption);
        label.Name = "SidebarStatusLabel";
        return label;
    }

    private static FrameworkElement CaptionLine(string text)
    {
        var line = Label(text, caption: true);
        line.TextTrimming = TextTrimming.CharacterEllipsis;
        return new Border { Height = Metric("type.caption.line"), Padding = new Thickness(Metric("row.padX"), 0, Metric("row.padX"), 0), Child = line };
    }

    private static Border Gap() => new() { Height = Metric("space.s") };

    private static DockPanel Row() => new()
    {
        Height = Metric("row.one"),
        Margin = new Thickness(Metric("row.padX"), 0, Metric("row.padX"), 0),
    };

    private static void Put(DockPanel row, FrameworkElement child, Dock side, double gap = 0)
    {
        if (side == Dock.Left)
        {
            var slot = new Grid { Width = Metric("row.slot"), Margin = new Thickness(0, 0, gap, 0) };
            slot.Children.Add(child);
            child = slot;
        }
        DockPanel.SetDock(child, side);
        row.Children.Add(child);
    }
}
