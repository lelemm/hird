using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;

namespace Hird.WpfPreview.Views;

internal sealed class FilesPane : DockPanel
{
    private readonly DockPanel tools = new() { Margin = new Thickness(4,0,4,0), LastChildFill = false };
    private string path = "";
    private JsonElement descriptors;
    private JsonElement layoutModes;
    private readonly TextBlock counter = new() { VerticalAlignment = VerticalAlignment.Center };
    private int changeCount;
    private int ordinal;
    private int? changeRow;
    private readonly TextBlock status = new() { Margin = new Thickness(12, 8, 12, 8), TextWrapping = TextWrapping.Wrap };
    private readonly FilesTree tree = new();
    private readonly FilesEditor editor = new();
    private string kind = "";
    private bool sideBySide, ignored, canNavigate, canCollapse;
    private ulong? expected, displayed;
    private string treeSignature = "";

    internal event Action<string, object?>? Command;
    internal bool OwnsKeyboard => editor.IsKeyboardFocusWithin;
    internal bool CaptureReady => kind is not ("file" or "diff") || displayed is not null ||
        status.Text != "Loading…";

    internal FilesPane()
    {
        var toolbar = new Border { Child = tools };
        toolbar.SetResourceReference(HeightProperty, "Design.shell.titlebar");
        toolbar.SetResourceReference(BackgroundProperty, "HirdCanvas");
        tools.SetResourceReference(MarginProperty, "Design.space.s.horizontal");
        SetDock(toolbar, Dock.Top);
        counter.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
        counter.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
        status.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
        SetDock(status, Dock.Top);
        Children.Add(toolbar);
        Children.Add(status);
        var body = new Grid();
        editor.SetResourceReference(FrameworkElement.MarginProperty, "Design.pane.fileBodyInset.vertical");
        body.Children.Add(tree);
        body.Children.Add(editor);
        Children.Add(body);
        tree.Command += (command, data) => Command?.Invoke(command, data);
        editor.Command += (command, data) => Command?.Invoke(command, data);
    }

    internal void Render(JsonElement state, JsonElement tab, string thread)
    {
        var files = state.Value("files");
        var nextKind = tab.Value("kind").GetString()!;
        var nextMode = files.Value("sideBySide").ValueKind == JsonValueKind.True;
        var showIgnored = files.Value("showIgnored").ValueKind == JsonValueKind.True;
        bool expanded = files.Value("canCollapse").ValueKind == JsonValueKind.True;
        var next = FileDocumentReader.Expected(state);
        if (expected != next)
        {
            expected = next;
            ordinal = 0;
            changeRow = files.Value("firstChange") is { ValueKind: JsonValueKind.Number } first ? first.GetInt32() : null;
            displayed = null;
            editor.Clear();
        }
        bool treeTab = nextKind == "files";
        bool navigate = files.Value("changes").ValueKind == JsonValueKind.True;
        var message = files.Value("status") is { ValueKind: JsonValueKind.String } text ? text.GetString()! : "";
        if (!treeTab && message.Length == 0)
            message = displayed == expected && displayed is not null ? "" : "Loading…";
        status.Text = message;
        status.Visibility = message.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        tree.Visibility = treeTab ? Visibility.Visible : Visibility.Collapsed;
        editor.Visibility = displayed == expected && displayed is not null ? Visibility.Visible : Visibility.Collapsed;

        if (treeTab)
        {
            var signature = thread + ":" + files.Value("folders").GetRawText() + files.Value("errors").GetRawText();
            if (treeSignature != signature)
            {
                treeSignature = signature;
                tree.Render(files, thread);
            }
        }
        descriptors = files.Value("tools") is { ValueKind: JsonValueKind.Object } toolsView ? toolsView.Clone() : default;
        layoutModes = files.Value("modes") is { ValueKind: JsonValueKind.Array } modes ? modes.Clone() : default;
        editor.Menu = files.Value("menu") is { ValueKind: JsonValueKind.Object } menu ? menu.Clone() : default;

        int count = files.Value("changeCount") is { ValueKind: JsonValueKind.Number } n ? n.GetInt32() : 0;
        var nextPath = tab.Value("path").OptionalText() ?? "";
        counter.Text = $"{(ordinal == 0 && count > 0 ? 1 : ordinal)} of {count}";
        if (kind == nextKind && path == nextPath && changeCount == count && sideBySide == nextMode && ignored == showIgnored
            && canNavigate == navigate && canCollapse == expanded) return;
        kind = nextKind;
        path = nextPath;
        changeCount = count;
        sideBySide = nextMode;
        ignored = showIgnored;
        canNavigate = navigate;
        canCollapse = expanded;
        RenderToolbar();
    }

    internal void ReceiveDocument(IncomingFileDocument value)
    {
        if (expected != value.Id) return;
        displayed = value.Id;
        editor.Render(value);
        if (changeRow is int row) editor.GoTo(value.Id, row);
        editor.Visibility = Visibility.Visible;
        status.Visibility = Visibility.Collapsed;
    }

    internal void DocumentFailed(ulong id)
    {
        if (expected != id) return;
        status.Text = "Could not display the document.";
        status.Visibility = Visibility.Visible;
    }

    internal void Navigate(ulong id, int row, int change)
    {
        if (id != expected) return;
        changeRow = row;
        if (id == displayed) editor.GoTo(id, row);
        ordinal = change;
        counter.Text = $"{ordinal} of {changeCount}";
    }

    internal bool Shortcut(Key key, ModifierKeys modifiers)
    {
        if (key == Key.F5 && modifiers == ModifierKeys.None)
        {
            Command?.Invoke(kind == "files" ? "refresh" : "reload", null);
            return true;
        }
        if (kind == "diff" && canNavigate && key == Key.F7 &&
            modifiers is ModifierKeys.None or ModifierKeys.Shift)
        {
            editor.Navigate(modifiers == ModifierKeys.None);
            return true;
        }
        return false;
    }

    internal void ShowCaptureDocumentMenu(bool selected) => editor.ShowCaptureMenu(selected);

    internal void Clear()
    {
        if (expected is not null) editor.Clear();
        expected = displayed = null;
    }

    private void RenderToolbar()
    {
        tools.Children.Clear();
        tools.LastChildFill = kind != "files";
        if (kind == "files")
        {
            var eye = ActionButton("pane.files.ignored", () => Command?.Invoke("ignored", new { show = !ignored }));
            eye.SetResourceReference(MarginProperty, "Design.space.xs.right");
            if (ignored) eye.SetResourceReference(BackgroundProperty, "HirdSelected");
            AutomationProperties.SetItemStatus(eye, ignored ? "On" : "Off");
            AutomationProperties.SetAutomationId(eye, "pane.files.ignored");
            ActionButton("pane.files.refresh", () => Command?.Invoke("refresh", null))
                .SetResourceReference(MarginProperty, "Design.space.xs.right");
            var collapse = ActionButton("pane.files.collapse.all", () => Command?.Invoke("collapse", null));
            AutomationProperties.SetAutomationId(collapse, "pane.files.collapse.all");
            collapse.IsEnabled = canCollapse;
            return;
        }

        // Dock from the right so the path yields space to the controls.
        var reload = ActionButton("pane.document.reload", () => Command?.Invoke("reload", null));
        SetDock(reload, Dock.Right);
        if (kind == "diff")
        {
            var next = ActionButton("pane.diff.next", () => editor.Navigate(true));
            SetDock(next, Dock.Right);
            next.SetResourceReference(MarginProperty, "Design.space.xs.right");
            next.IsEnabled = canNavigate;
            SetDock(counter, Dock.Right);
            counter.SetResourceReference(MarginProperty, "Design.space.xs.right");
            tools.Children.Add(counter);
            var prev = ActionButton("pane.diff.previous", () => editor.Navigate(false));
            SetDock(prev, Dock.Right);
            prev.SetResourceReference(MarginProperty, "Design.space.xs.right");
            prev.IsEnabled = canNavigate;
            var modes = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            foreach (var mode in layoutModes.Elements())
            {
                var paired = mode.Value("sideBySide").Flag();
                var label = mode.Value("label").String();
                var caption = new TextBlock { Text = label };
                caption.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
                var selected = sideBySide == paired;
                var segment = new RadioButton { Content = caption, IsChecked = selected };
                segment.SetResourceReference(StyleProperty, "HirdButtonBase");
                segment.SetResourceReference(HeightProperty, "Design.row.one");
                segment.SetResourceReference(Control.PaddingProperty, "Design.space.s.horizontal");
                if (modes.Children.Count > 0)
                    segment.Margin = new Thickness(DesignResources.Number("space.xs"), 0, 0, 0);
                if (selected) segment.SetResourceReference(BackgroundProperty, "HirdSelected");
                else segment.SetResourceReference(Control.ForegroundProperty, "HirdMuted");
                segment.MouseEnter += (_, _) => segment.SetResourceReference(Control.ForegroundProperty, "HirdText");
                segment.MouseLeave += (_, _) => segment.SetResourceReference(Control.ForegroundProperty, selected ? "HirdText" : "HirdMuted");
                AutomationProperties.SetName(segment, label);
                AutomationProperties.SetAutomationId(segment, mode.Value("anchor").String());
                segment.Click += (_, _) =>
                {
                    if (!selected) Command?.Invoke("mode", new { sideBySide = paired });
                };
                modes.Children.Add(segment);
            }
            SetDock(modes, Dock.Right);
            modes.SetResourceReference(MarginProperty, "Design.space.xs.right");
            tools.Children.Add(modes);
        }
        var text = new TextBlock { Text = path, FlowDirection = FlowDirection.LeftToRight,
            Foreground = Palette.Brush("HirdMuted"), VerticalAlignment = VerticalAlignment.Center };
        var clip = new Grid { ClipToBounds = true, ToolTip = path, Margin = new Thickness(5,0,6,0) };
        clip.Children.Add(text);
        clip.SizeChanged += (_, _) =>
        {
            text.Text = path;
            text.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
            if (text.DesiredSize.Width <= clip.ActualWidth) return;
            var basename = path.Split('/', (char)92)[^1];
            text.Text = basename;
            text.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
            if (text.DesiredSize.Width > clip.ActualWidth)
            {
                text.Text = "";
                return;
            }
            int low = basename.Length, high = path.Length;
            while (low < high)
            {
                int length = (low + high + 1) / 2;
                text.Text = "…" + path[^length..];
                text.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
                if (text.DesiredSize.Width <= clip.ActualWidth) low = length;
                else high = length - 1;
            }
            text.Text = low == basename.Length ? basename : "…" + path[^low..];
        };
        tools.Children.Add(clip);
    }

    private Button ActionButton(string id, Action action)
    {
        var descriptor = descriptors.Value(id);
        var label = descriptor.Value("label").String();
        var size = DesignResources.Number("row.iconHit");
        var button = new Button { Content = new TextBlock
            {
                Text = descriptor.Value("glyph").String(), FontFamily = HirdFonts.Icons,
                FontSize = DesignResources.Number("row.icon"),
            },
            Width = size, Height = size, Padding = new Thickness(),
            ToolTip = label, Style = (Style)FindResource("HirdQuietButton"),
        };
        AutomationProperties.SetName(button, label);
        AutomationProperties.SetAutomationId(button, id);
        button.Click += (_, _) => action();
        tools.Children.Add(button);
        return button;
    }
}
