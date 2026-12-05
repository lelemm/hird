using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using Hird.WpfPreview.Views;
using static Hird.WpfPreview.Views.UsageMeter;

namespace Hird.WpfPreview;

public partial class MainWindow
{
    private JsonElement sidebarFooter;
    private FloatingPlate? sidebarUsagePlate;
    private ulong sidebarUsageRequest;
    private TaskCompletionSource<Rect?>? sidebarUsageLayout;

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
            if (sidebarUsageLayout is not null || sidebarUsagePlate is not null) DismissDialogMenu();
        };
    }

    private async void RenderSidebarFooter(JsonElement footer)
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
            await OpenSidebarUsage(opener, focus);
        }
    }

    private async void SidebarUsageClicked(object sender, RoutedEventArgs args) =>
        await OpenSidebarUsage((UsageMeter)sender);

    private void ReceiveSidebarUsageLayout(JsonElement reply)
    {
        if (sidebarUsageLayout is null || !reply.Get("request").TryGetUInt64(out var request)
            || request != sidebarUsageRequest) return;
        var bounds = reply.Get("bounds");
        sidebarUsageLayout.TrySetResult(bounds.ValueKind == JsonValueKind.Array && bounds.GetArrayLength() == 4
            ? new Rect(bounds[0].GetDouble(), bounds[1].GetDouble(), bounds[2].GetDouble(), bounds[3].GetDouble())
            : null);
    }

    private async Task OpenSidebarUsage(UsageMeter opener, string? focus = null)
    {
        DismissDialogMenu();
        var root = (FrameworkElement)Content;
        if (!IsIncludedInCapture(opener, root)) return;
        var inset = Metric("space.s");
        var window = root.RenderSize;
        var anchor = BoundsIn(opener, root);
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
                Put(row, Label(bar.Text("text"), caption: true, Flag(bar, "near") ? "HirdFailure" : "HirdMuted"), Dock.Right);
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

        Button? highlighted = null;
        void Highlight(Button button)
        {
            if (ReferenceEquals(highlighted, button)) return;
            highlighted?.ClearValue(BackgroundProperty);
            button.SetResourceReference(BackgroundProperty, "HirdRaisedHover");
            highlighted = button;
        }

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
                Style = (Style)FindResource("HirdQuietButton"),
                ToolTip = action.Get("detail").OptionalText(),
            };
            AutomationProperties.SetAutomationId(button, "menu.item." + id);
            AutomationProperties.SetName(button, Text(action, "label"));
            button.GotKeyboardFocus += (_, _) => Highlight(button);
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
            Template = (ControlTemplate)FindResource("HirdVerticalViewport"),
            Tag = "sidebar",
            Focusable = actions.Count == 0,
        };
        KeyboardNavigation.SetTabNavigation(menu, KeyboardNavigationMode.Cycle);
        AutomationProperties.SetAutomationId(menu, "menu.surface.sidebar.usage");
        menu.PreviewKeyDown += (_, args) =>
        {
            if (actions.Count == 0 || args.Handled || Keyboard.Modifiers != ModifierKeys.None) return;
            int current = actions.FindIndex(button => button.IsKeyboardFocusWithin);
            int count = actions.Count;
            int next = args.Key switch
            {
                Key.Up => current <= 0 ? count - 1 : current - 1,
                Key.Down => (current + 1) % count,
                Key.Home => 0,
                Key.End => count - 1,
                _ => -1,
            };
            if (next >= 0)
            {
                actions[next].Focus();
                actions[next].BringIntoView();
                args.Handled = true;
            }
            else if (args.Key == Key.Enter && current >= 0)
            {
                actions[current].RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                args.Handled = true;
            }
        };
        // Measure the fixed-height rows locally. The shared controller fits and places the surface.
        contents.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
        var request = ++sidebarUsageRequest;
        var pending = new TaskCompletionSource<Rect?>(TaskCreationOptions.RunContinuationsAsynchronously);
        sidebarUsageLayout = pending;
        dialogMenu = menu;
        dialogMenuOpener = opener;
        dialogMenuClosed = () =>
        {
            sidebarUsageLayout = null;
            pending.TrySetResult(null);
            sidebarUsagePlate = null;
            opener.ClearValue(BackgroundProperty);
        };
        Send("sidebar.usageLayout", new
        {
            request, width = window.Width, height = window.Height, compact = opener.Compact,
            anchor = new { left = anchor.Left, top = anchor.Top, width = anchor.Width, height = anchor.Height },
            contentHeight = contents.DesiredSize.Height - 2 * inset,
        });
        Rect? result;
        try { result = await pending.Task.WaitAsync(TimeSpan.FromSeconds(3)); }
        catch (TimeoutException) { result = null; }
        if (!ReferenceEquals(dialogMenu, menu)) return;
        sidebarUsageLayout = null;
        if (result is not { Width: > 0, Height: > 0 } bounds)
        {
            DismissDialogMenu();
            if (captureFile is not null) throw new InvalidOperationException("The controller did not place the sidebar Usage and hub popover.");
            return;
        }
        menu.Width = bounds.Width;
        menu.MaxHeight = bounds.Height;
        var plate = FloatingPlate.Menu(menu);
        Canvas.SetTop(plate, bounds.Top);
        Canvas.SetLeft(plate, bounds.Left);
        sidebarUsagePlate = plate;
        if (ColorOf(Text(sidebarFooter, "pressedColor")) is Color pressed)
            opener.Background = new SolidColorBrush(pressed);
        DialogMenuCanvas.Children.Add(plate);
        DialogMenuLayer.Visibility = Visibility.Visible;
        var chosen = actions.FirstOrDefault(a => AutomationProperties.GetAutomationId(a) == focus)
            ?? actions.FirstOrDefault();
        if (chosen is not null) Highlight(chosen);
        if (captureFile is not null) return;
        // The scroll viewer attaches its action children when its template is arranged.
        await Dispatcher.InvokeAsync(() =>
        {
            if (!ReferenceEquals(dialogMenu, menu)) return;
            if (chosen is not null) chosen.Focus();
            else menu.Focus();
        }, System.Windows.Threading.DispatcherPriority.Loaded);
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
