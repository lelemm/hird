using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

namespace Yaac.WpfPreview.Views;

public partial class BrowserView : UserControl
{
    internal event Action<string, object?>? Command;
    internal Func<int>? ComposerCaret { get; set; }

    private string thread = "";
    private ulong? active;
    internal bool IsTerminalPanel { get; set; }
    internal bool Capturing { get; set; }
    private bool full, busy, focusNewTab, focusWhenConnected;
    private bool windowShown;
    private bool addressDirty, updatingAddress, composing;
    private bool browserActive, chat;
    private Control[] browserToolbarStops = [];
    private string chatTitle = "", chatLogo = "", chatLogoColor = "", dismissedError = "";
    private bool chatMarked;
    private string chatTone = "";
    private Border? selectedTab;
    private JsonElement browserHost;
    private JsonElement addPaneMenu;
    private JsonElement sharedTools;
    private string filesReason = "Open a thread to use Files.";
    private TerminalPane? terminal;
    private string terminalReason = "Open a thread to use Terminal.";
    private readonly FilesPane files = new();
    private string displayedUrl = "";
    private string tabSignature = "", portSignature = "";
    private (ulong Tab, int Width, int Height, double Dpi)? viewport;
    private readonly Dictionary<ulong, BitmapImage> icons = new();

    internal bool TerminalFocused => terminal?.GridFocused == true;
    internal bool OwnsKeyboard => PageInput.IsKeyboardFocused || AddressField.IsKeyboardFocused ||
        PortList.IsKeyboardFocusWithin || HtmlPermissions.IsKeyboardFocusWithin || files.OwnsKeyboard;

    public BrowserView()
    {
        InitializeComponent();
        PaneIcon.Set(AddTabButton, "New tab", strip: true);
        PaneIcon.Set(PanelClose, "Close", "Close terminal panel", strip: true);
        PanelClose.Click += (_, _) => Command?.Invoke("terminal.panelHide", new { thread });
        AddTabButton.Click += (_, _) =>
        {
            if (IsTerminalPanel) Command?.Invoke("terminal.panelNew", new { thread });
            else OpenAddMenu(AddTabButton);
        };
        PaneIcon.Set(Back, "Back", "Back (Alt+Left)");
        PaneIcon.Set(Forward, "Forward", "Forward (Alt+Right)");
        PaneIcon.Set(External, "Open in browser");
        PaneIcon.Set(Inspect, "Inspect", "Inspect (F12)");
        BrowserToolbar.SizeChanged += (_, args) =>
        {
            if (args.WidthChanged) UpdateBrowserTools(args.NewSize.Width);
        };
        MoreTools.Click += (_, _) => OpenBrowserTools();
        PaneIcon.Set(DismissError, "Close", "Dismiss error");
        AutomationProperties.SetName(DismissError, "Dismiss error");
        DismissError.Click += (_, _) => { dismissedError = ErrorBanner.Text; ErrorRow.Visibility = Visibility.Collapsed; };
        DiscoverySpinner.Content = new RunningSpinner();
        Landing.PreviewKeyDown += LandingKeyDown;
        BrowserToolbar.PreviewKeyDown += (_, args) => MoveTabFocus(args, browserToolbarStops);
        TabAvailable.SizeChanged += (_, _) => SizeTabs();
        TabStrip.PreviewKeyDown += TabStripKeyDown;
        TabViewport.MouseEnter += (_, _) => UpdateTabScrollbar();
        TabViewport.MouseLeave += (_, _) => UpdateTabScrollbar();
        TabScrollbar.IsMouseCaptureWithinChanged += (_, _) => UpdateTabScrollbar();
        TabScrollbar.ValueChanged += (_, e) =>
        {
            if (!updatingTabScrollbar) TabScroll.ScrollToHorizontalOffset(e.NewValue);
        };
        tabScrollLinger.Tick += (_, _) =>
        {
            tabScrollLinger.Stop();
            UpdateTabScrollbar();
        };
        TabScroll.ScrollChanged += (_, _) =>
        {
            LeftFade.Visibility = TabScroll.HorizontalOffset > .5 ? Visibility.Visible : Visibility.Collapsed;
            RightFade.Visibility = TabScroll.HorizontalOffset + .5 < TabScroll.ScrollableWidth ? Visibility.Visible : Visibility.Collapsed;
            UpdateTabScrollbar();
        };
        TabScroll.PreviewMouseWheel += (_, e) =>
        {
            if (TabScroll.ScrollableWidth <= 0) return;
            TabScroll.ScrollToHorizontalOffset(TabScroll.HorizontalOffset - e.Delta);
            tabScrollLinger.Stop();
            tabScrollLinger.Interval = TimeSpan.FromMilliseconds(DesignResources.Number("pane.tabScrollLingerMs"));
            tabScrollLinger.Start();
            UpdateTabScrollbar();
            e.Handled = true;
        };
        AddressField.GotKeyboardFocus += (_, _) => AddressField.SelectAll();
        AddressPlate.PreviewMouseLeftButtonDown += (_, e) =>
        {
            if (AddressField.IsReadOnly || AddressField.IsKeyboardFocused) return;
            AddressField.Focus();
            e.Handled = true;
        };
        FilesContent.Content = files;
        files.Command += (command, data) =>
        {
            if (active is ulong tab)
            {
                if (command == "add")
                    Command?.Invoke("files.add", new { thread, tab, data, caret = ComposerCaret?.Invoke() });
                else
                    Command?.Invoke("files." + command, new { thread, tab, data });
            }
        };
        PreviewKeyDown += (_, e) =>
        {
            if (!browserActive) return;
            var key = e.Key == Key.System ? e.SystemKey : e.Key;
            if (key == Key.L && Keyboard.Modifiers == ModifierKeys.Control && !AddressField.IsReadOnly)
            {
                AddressField.Focus();
                AddressField.SelectAll();
            }
            else if (key == Key.Left && Keyboard.Modifiers == ModifierKeys.Alt && Back.IsEnabled) SendInput("Back");
            else if (key == Key.Right && Keyboard.Modifiers == ModifierKeys.Alt && Forward.IsEnabled) SendInput("Forward");
            else if (Reload.IsEnabled && (key == Key.F5 && Keyboard.Modifiers == ModifierKeys.None ||
                key == Key.R && Keyboard.Modifiers == ModifierKeys.Control))
                SendInput(busy ? "Stop" : "Reload");
            else if (key == Key.F12 && Inspect.IsEnabled)
            {
                if (!e.IsRepeat) Send("inspect");
            }
            else return;
            e.Handled = true;
        };
        Back.Click += (_, _) => SendInput("Back");
        Forward.Click += (_, _) => SendInput("Forward");
        Reload.Click += (_, _) => SendInput(busy ? "Stop" : "Reload");
        External.Click += (_, _) => Send("external");
        Inspect.Click += (_, _) => Send("inspect");
        Fullscreen.Click += (_, _) =>
        {
            if (IsTerminalPanel) Command?.Invoke("terminal.panelMaximise", new { thread });
            else Command?.Invoke("browser.fullScreen", new { thread, fullScreen = !full });
        };

        AddressField.GotKeyboardFocus += (_, _) => AddressDisplay.Visibility = Visibility.Collapsed;
        AddressField.LostKeyboardFocus += (_, _) => AddressDisplay.Visibility = Visibility.Visible;
        AddressField.TextChanged += (_, _) =>
        {
            addressDirty |= !updatingAddress;
            AddressHint.Visibility = AddressField.Text.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        };
        AddressField.PreviewKeyDown += (_, e) =>
        {
            if (e.Key == Key.Enter && !AddressField.IsReadOnly)
            {
                focusWhenConnected = !Surface.IsVisible;
                Send("navigate", new { url = AddressField.Text });
                FocusPage();
                e.Handled = true;
            }
            else if (e.Key == Key.Escape)
            {
                SetAddress(displayedUrl);
                Keyboard.ClearFocus();
                e.Handled = true;
            }
        };

        Surface.SizeChanged += (_, _) => UpdateViewport();
        Surface.IsVisibleChanged += (_, _) =>
        {
            if (!Surface.IsVisible) DismissPageUi();
            viewport = null;
            UpdateViewport();
        };
        Surface.MouseMove += (_, e) => Pointer(e, "Move");
        Surface.MouseLeave += (_, e) => Pointer(e, "Leave");
        Surface.MouseDown += (_, e) => Button(e, false);
        Surface.MouseUp += (_, e) => Button(e, true);
        Surface.MouseWheel += (_, e) =>
        {
            bool horizontal = Keyboard.Modifiers.HasFlag(ModifierKeys.Shift);
            Pointer(e, new { Wheel = horizontal ? new[] { e.Delta, 0 } : new[] { 0, e.Delta } });
            e.Handled = true;
        };

        PageInput.PreviewKeyDown += (_, e) => KeyEvent(e, true);
        PageInput.PreviewKeyUp += (_, e) => KeyEvent(e, false);
        PageInput.GotKeyboardFocus += (_, _) => SendInput(new { Focus = true });
        PageInput.LostKeyboardFocus += (_, _) =>
        {
            if (composing) SendInput("CancelComposition");
            composing = false;
            // The WPF popup temporarily owns keyboard focus while CEF's menu is pending.
            if (pageMenu is null) SendInput(new { Focus = false });
        };
        TextCompositionManager.AddPreviewTextInputStartHandler(PageInput, (_, e) => Compose(e));
        TextCompositionManager.AddPreviewTextInputUpdateHandler(PageInput, (_, e) => Compose(e));
        TextCompositionManager.AddPreviewTextInputHandler(PageInput, (_, e) =>
        {
            var text = e.Text.Length > 0 ? e.Text : e.SystemText.Length > 0 ? e.SystemText : e.ControlText;
            if (composing) SendInput(new { Commit = text });
            else if (text.Length > 0) SendInput(new { Text = text });
            composing = false;
            e.Handled = true;
        });
    }

    internal void Render(JsonElement state)
    {
        var nextThread = Text(state, "thread");
        if (thread != nextThread) focusNewTab = false;
        var selected = state.Value("active");
        ulong? next = selected.ValueKind == JsonValueKind.Number ? selected.GetUInt64() : null;
        bool nextChat = Flag(state, "fullScreen") && Flag(state, "chat");
        bool switched = chat != nextChat || next != active || nextThread != thread;
        bool hadPageFocus = PageInput.IsKeyboardFocused;
        if (switched)
        {
            dismissedError = "";
            focusWhenConnected = false;
            DismissPageUi();
            active = next;
            viewport = null;
            Page.Source = null;
            Surface.Cursor = Cursors.Arrow;
        }

        thread = nextThread;
        full = Flag(state, "fullScreen");
        chat = nextChat;
        PanelClose.Visibility = IsTerminalPanel ? Visibility.Visible : Visibility.Collapsed;
        var oneView = Flag(state, "oneView");
        chatTitle = oneView ? Text(state, "conversation") : Text(state, "chatTitle");
        if (!IsTerminalPanel) Fullscreen.IsEnabled = !oneView;
        chatLogo = Text(state, "chatLogo");
        chatLogoColor = Text(state, "chatLogoColor");
        chatMarked = Flag(state, "chatMarked");
        chatTone = Text(state, "chatTone");
        ChatHost.Visibility = chat ? Visibility.Visible : Visibility.Collapsed;
        if (IsTerminalPanel)
        {
            SetTool(Fullscreen, state.Value("maximiseTool"));
            SetTool(PanelClose, state.Value("hideTool"));
        }
        else
        {
            var buttonTip = oneView ? Text(state, "splitReason") : full ? "Restore" : "Full screen";
            if ((string?)Fullscreen.ToolTip != buttonTip)
                PaneIcon.Set(Fullscreen, full ? "Restore" : "Full screen", buttonTip, strip: true);
        }
        var tabs = state.GetProperty("tabs");
        tabState = tabs.Clone();
        tabReason = Text(state, "reason");
        browserHost = state.TryGetProperty("host", out var host) ? host.Clone() : default;
        if (tabReason.Length == 0 && Text(browserHost, "device").Length > 0 && !Flag(browserHost, "here"))
            tabReason = "Switch the browser to this PC first";
        filesReason = Text(state, "filesReason");
        terminalReason = Text(state, "terminalReason");
        addPaneMenu = state.Value("addMenu") is { ValueKind: JsonValueKind.Array } menu ? menu.Clone() : default;
        RenderTabs(tabs, tabReason);
        var current = active is ulong tabId
            ? tabs.EnumerateArray().FirstOrDefault(t => t.GetProperty("id").GetUInt64() == tabId)
            : default;
        var kind = Text(current, "kind");
        browserActive = !chat && active is not null && (kind is "" or "browser");
        BrowserToolbar.Visibility = browserActive ? Visibility.Visible : Visibility.Collapsed;
        DemoPage.Visibility = Visibility.Collapsed;
        bool isTerminal = !chat && kind == "terminal";
        TerminalContent.Visibility = isTerminal ? Visibility.Visible : Visibility.Collapsed;
        if (isTerminal)
        {
            FilesContent.Visibility = Landing.Visibility = Surface.Visibility = ConnectingStatus.Visibility = Visibility.Collapsed;
            files.Clear();
            EnsureTerminal().Bind(current, switched);
            return;
        }
        if (!browserActive)
        {
            Surface.Visibility = Landing.Visibility = ConnectingStatus.Visibility = Visibility.Collapsed;
            FilesContent.Visibility = active is null || chat ? Visibility.Collapsed : Visibility.Visible;
            if (!chat && active is not null) files.Render(state, current, thread);
            else files.Clear();
            return;
        }
        FilesContent.Visibility = Visibility.Collapsed;
        files.Clear();
        var tab = active!.Value;
        var url = Text(current, "url");
        var newTab = url.Length == 0;
        PlaceAddress(newTab);
        RenderHtmlPermissions(current.Value("htmlToggles"));
        var artifact = Flag(current, "artifact");
        var addressModeChanged = AddressField.IsReadOnly != artifact;
        if (addressModeChanged || switched)
        {
            AddressField.IsReadOnly = artifact;
            AddressField.Focusable = !artifact;
            AddressField.ToolTip = artifact ? url : "Address (Ctrl+L)";
            AutomationProperties.SetName(AddressField, artifact ? "Document name" : "Address");
        }
        if (switched || !addressDirty || displayedUrl != url) SetAddress(url);
        displayedUrl = url;
        busy = Flag(current, "loading");
        var error = Text(current, "error");
        var demo = state.Value("demoPage");
        var showDemo = !newTab && demo.ValueKind == JsonValueKind.Object;
        var hasSurface = !showDemo && Flag(current, "surface");
        if (showDemo) DemoPage.Show(demo);
        if (ErrorBanner.Text != error) dismissedError = "";
        ErrorBanner.Text = error;
        ErrorRow.Visibility = error != dismissedError && error.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        Surface.Visibility = hasSurface ? Visibility.Visible : Visibility.Collapsed;
        Landing.Visibility = newTab ? Visibility.Visible : Visibility.Collapsed;
        ConnectingStatus.Visibility = !newTab && !showDemo && !hasSurface && error.Length == 0
            ? Visibility.Visible : Visibility.Collapsed;
        Reload.IsEnabled = hasSurface || showDemo;
        var reloadTool = busy ? "pane.browser.stop" : "pane.browser.reload";
        var reloadHint = busy ? "Stop (F5 or Ctrl+R)" : "Reload (F5 or Ctrl+R)";
        var refreshIcon = sharedTools.ValueKind == JsonValueKind.Object
            ? AutomationProperties.GetAutomationId(Reload) != reloadTool : (string?)Reload.ToolTip != reloadHint;
        if (addressModeChanged || switched || refreshIcon || AddressIcon.Content is null)
        {
            if (!SetTool(Reload, reloadTool))
                PaneIcon.Set(Reload, busy ? "Stop" : "Reload", reloadHint);
            if (busy)
                AddressIcon.Content = new RunningSpinner { Width = 16, Height = 16 };
            else
            {
                var glyph = new TextBlock { FontFamily = YaacFonts.Icons, HorizontalAlignment = HorizontalAlignment.Center };
                glyph.SetResourceReference(TextBlock.FontSizeProperty, "Design.row.icon");
                glyph.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
                glyph.SetResourceReference(TextBlock.TextProperty, artifact ? "Design.icons.file" : "Design.icons.globe");
                AddressIcon.Content = glyph;
            }
        }
        ProgressLine.Visibility = busy ? Visibility.Visible : Visibility.Collapsed;
        Back.IsEnabled = Flag(current, "back");
        Forward.IsEnabled = Flag(current, "forward");
        External.IsEnabled = !artifact && url.Length > 0;
        Inspect.IsEnabled = hasSurface || showDemo;

        if (newTab) RenderPorts(state.Value("serverList"));
        if (switched && hasSurface && hadPageFocus) SendInput(new { Focus = true });
        if (hasSurface && focusWhenConnected)
        {
            focusWhenConnected = false;
            FocusPage();
        }
        UpdateViewport();
        if (focusNewTab && switched && url.Length == 0)
        {
            focusNewTab = false;
            Dispatcher.BeginInvoke(DispatcherPriority.Input, () =>
            {
                if (active == tab && IsVisible)
                {
                    AddressField.Focus();
                }
            });
        }
    }

    private void RenderHtmlPermissions(JsonElement toggles)
    {
        var descriptors = toggles.Elements().ToArray();
        HtmlPermissions.Visibility = descriptors.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        if (descriptors.Length == 0) return;

        var previous = HtmlPermissions.Children.OfType<CheckBox>().ToDictionary(AutomationProperties.GetAutomationId);
        var ordered = new List<CheckBox>(descriptors.Length);
        foreach (var descriptor in descriptors)
        {
            var id = Text(descriptor, "id");
            if (!previous.TryGetValue(id, out var control))
            {
                control = new CheckBox();
                control.SetResourceReference(StyleProperty, "YaacDialogCheck");
                control.SetResourceReference(MarginProperty, "Design.space.s.right");
                control.Click += (_, _) =>
                {
                    if (control.Tag is string permission)
                        Send("htmlPermission", new { permission, enabled = control.IsChecked == true });
                };
            }
            SetHtmlPermission(control, descriptor);
            ordered.Add(control);
        }
        if (HtmlPermissions.Children.OfType<CheckBox>().SequenceEqual(ordered)) return;
        HtmlPermissions.Children.Clear();
        foreach (var control in ordered) HtmlPermissions.Children.Add(control);
        UpdateBrowserToolbarStops();
    }

    private static void SetHtmlPermission(CheckBox control, JsonElement toggle)
    {
        control.Tag = Text(toggle, "action");
        var label = Text(toggle, "label");
        control.Content = label;
        control.ToolTip = Text(toggle, "hint");
        control.IsChecked = Flag(toggle, "enabled");
        AutomationProperties.SetName(control, label);
        AutomationProperties.SetAutomationId(control, Text(toggle, "id"));
    }

    internal void SetSharedTools(JsonElement tools)
    {
        sharedTools = tools.Clone();
        SetTool(Back, "pane.browser.back");
        SetTool(Forward, "pane.browser.forward");
        SetTool(Reload, busy ? "pane.browser.stop" : "pane.browser.reload");
        SetTool(External, "pane.browser.external");
        SetTool(Inspect, "pane.browser.inspect");
        SetTool(MoreTools, "pane.browser.more");
        UpdateBrowserToolbarStops();
        UpdateBrowserTools(BrowserToolbar.ActualWidth);
    }

    private void UpdateBrowserToolbarStops()
    {
        var htmlControls = HtmlPermissions.Children.OfType<CheckBox>().ToDictionary(AutomationProperties.GetAutomationId);
        browserToolbarStops = sharedTools.Value("focusOrder").Elements().Select(item => item.GetString() switch
        {
            "pane.browser.back" => Back,
            "pane.browser.forward" => Forward,
            "pane.browser.reload" => Reload,
            "pane.browser.address" => (Control)AddressField,
            "pane.browser.external" => External,
            "pane.browser.inspect" => Inspect,
            "pane.browser.more" => MoreTools,
            { } id when htmlControls.TryGetValue(id, out var control) => control,
            _ => null,
        }).OfType<Control>().ToArray();
    }

    private bool SetTool(Button button, string id) => SetTool(button, sharedTools.Value(id));

    private static bool SetTool(Button button, JsonElement tool)
    {
        if (tool.ValueKind != JsonValueKind.Object) return false;
        var id = Text(tool, "id");
        var label = Text(tool, "label");
        if (AutomationProperties.GetAutomationId(button) == id && AutomationProperties.GetName(button) == label) return true;
        var shortcut = tool.Value("shortcut").OptionalText();
        var glyph = new TextBlock { Text = Text(tool, "glyph"), FontFamily = YaacFonts.Icons };
        glyph.SetResourceReference(TextBlock.FontSizeProperty, "Design.row.icon");
        button.Content = glyph;
        button.Padding = new Thickness(0);
        button.SetResourceReference(WidthProperty, "Design.row.iconHit");
        button.SetResourceReference(HeightProperty, "Design.row.iconHit");
        button.SetResourceReference(StyleProperty, "YaacQuietButton");
        button.ToolTip = shortcut is null ? label : $"{label} ({shortcut})";
        AutomationProperties.SetName(button, label);
        AutomationProperties.SetAutomationId(button, id);
        return true;
    }

    private void UpdateBrowserTools(double width)
    {
        if (sharedTools.ValueKind != JsonValueKind.Object) return;
        var compact = width < DesignResources.Number("pane.browserToolsMinWidth");
        MoreTools.Visibility = compact ? Visibility.Visible : Visibility.Collapsed;
        External.Visibility = Inspect.Visibility = compact ? Visibility.Collapsed : Visibility.Visible;
    }

    private void OpenBrowserTools()
    {
        if (Window.GetWindow(this) is not MainWindow owner) return;
        var descriptors = new[] { ("pane.browser.external", External), ("pane.browser.inspect", Inspect) };
        var entries = JsonSerializer.SerializeToElement(descriptors.Select(entry =>
        {
            var tool = sharedTools.Value(entry.Item1);
            return new { id = entry.Item1, label = Text(tool, "label"), trailing = tool.Value("shortcut").OptionalText(),
                disabled = entry.Item2.IsEnabled ? null : "", type = "item" };
        }));
        owner.OpenDialogMenu(MoreTools, "pane.browser", entries, id =>
        {
            var action = descriptors.FirstOrDefault(entry => entry.Item1 == id).Item2;
            if (action?.IsEnabled == true)
                action.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));
        });
    }

    internal void ShowCaptureToolMenu()
    {
        if (MoreTools.Visibility == Visibility.Visible && BrowserToolbar.Visibility == Visibility.Visible)
            OpenBrowserTools();
    }

    internal bool FilesShortcut(Key key, ModifierKeys modifiers)
    {
        if (!FilesContent.IsVisible) return false;
        return files.Shortcut(key, modifiers);
    }

    internal void ShowCaptureAddMenu()
    {
        if (AddTabButton.Visibility == Visibility.Visible) OpenAddMenu(AddTabButton);
    }

    internal void OpenAddMenu(FrameworkElement target)
    {
        var window = Window.GetWindow(target) as MainWindow ?? (Capturing ? Application.Current.MainWindow as MainWindow : null);
        if (window is null || addPaneMenu.ValueKind != JsonValueKind.Array) return;
        var items = addPaneMenu;
        var scope = thread;
        window.OpenDialogMenu(target, "pane.add", items, id =>
        {
            if (thread != scope) return;
            var item = items.Elements().FirstOrDefault(row => Text(row, "id") == id);
            switch (Text(item, "choice"))
            {
                case "browser":
                    OpenNewTab();
                    break;
                case "files":
                    Command?.Invoke("files.new", new { thread });
                    break;
                case "terminal":
                    Command?.Invoke("terminal.new", new { thread, shell = item.Value("shell").OptionalText() });
                    break;
                case "host":
                    Command?.Invoke("browser.hostSelect", new { thread, device = Text(item, "device") });
                    break;
            }
        }, leadingCheck: false);
    }

    private TerminalPane EnsureTerminal()
    {
        if (terminal != null) return terminal;
        terminal = new(IsTerminalPanel);
        TerminalContent.Content = terminal;
        terminal.Command += (name, data) =>
        {
            if (active is ulong tab && (TerminalContent.IsVisible
                || Capturing && name == "resize" && TerminalContent.Visibility == Visibility.Visible))
                Command?.Invoke("terminal." + name, new { thread, tab, panel = IsTerminalPanel, data, caret = name == "add" ? ComposerCaret?.Invoke() : null });
        };
        terminal.Painted += frame => Command?.Invoke("terminal.ack", new { thread, tab = active, panel = IsTerminalPanel, frame });
        return terminal;
    }

    internal bool DisplaysTerminal(ulong tab) => active == tab && TerminalContent.IsVisible;
    internal void PasteTerminal(ulong tab) { if (DisplaysTerminal(tab)) terminal?.Paste(); }
    internal void FocusTerminal() => terminal?.FocusScreen();

    internal void ReceiveTerminal(TerminalFrame frame)
    {
        if (frame.Tab == active && (TerminalContent.IsVisible ||
            Capturing && TerminalContent.Visibility == Visibility.Visible))
            EnsureTerminal().Frame(frame);
        else Command?.Invoke("terminal.ack", new { tab = frame.Tab, panel = frame.Panel, frame = frame.Serial });
    }

    internal bool PaneCaptureReady
    {
        get
        {
            var terminalPose = TerminalContent.Visibility == Visibility.Visible;
            if (terminalPose) terminal?.FlushForCapture();
            return (FilesContent.Visibility != Visibility.Visible || files.CaptureReady) &&
                (!terminalPose || terminal?.HasCaptureFrame == true);
        }
    }
    internal void ShowCaptureDocumentMenu(bool selected) => files.ShowCaptureDocumentMenu(selected);
    internal void ReceiveFileDocument(IncomingFileDocument document) => files.ReceiveDocument(document);
    internal void FileDocumentFailed(ulong id) => files.DocumentFailed(id);
    internal void NavigateDiff(ulong id, int row, int ordinal) => files.Navigate(id, row, ordinal);

    internal void OpenNewTab()
    {
        focusNewTab = true;
        Command?.Invoke("browser.new", new { thread });
    }

    private void LandingKeyDown(object sender, KeyEventArgs e) =>
        MoveTabFocus(e, PortList.Children.OfType<Button>().Cast<Control>().Prepend(AddressField));

    private static void MoveTabFocus(KeyEventArgs e, IEnumerable<Control> controls)
    {
        if (e.Key != Key.Tab || Keyboard.Modifiers is not (ModifierKeys.None or ModifierKeys.Shift))
            return;

        var stops = controls.Where(control => control.IsVisible && control.IsEnabled && control.Focusable).ToArray();
        var focused = Array.IndexOf(stops, Keyboard.FocusedElement as Control);
        var next = focused + (Keyboard.Modifiers == ModifierKeys.Shift ? -1 : 1);
        if (focused >= 0 && next >= 0 && next < stops.Length)
            e.Handled = stops[next].Focus();
    }

    private void PlaceAddress(bool landing)
    {
        Panel target = landing ? Landing : NavigationTools;
        if (AddressPlate.Parent != target)
        {
            var hadAddressFocus = AddressField.IsKeyboardFocused;
            ((Panel)AddressPlate.Parent).Children.Remove(AddressPlate);
            AddressPlate.Margin = landing
                ? new Thickness(DesignResources.Number("space.l"), DesignResources.Number("space.l"),
                    DesignResources.Number("space.l"), 0)
                : new Thickness();
            target.Children.Add(AddressPlate);
            ((Panel)ErrorRow.Parent).Children.Remove(ErrorRow);
            if (landing)
            {
                Grid.SetRow(ErrorRow, 1);
                Landing.Children.Add(ErrorRow);
            }
            else BrowserToolbar.Children.Add(ErrorRow);
            if (hadAddressFocus)
                Dispatcher.BeginInvoke(DispatcherPriority.Input, () =>
                {
                    if (AddressField.IsVisible) AddressField.Focus();
                });
        }
        BrowserToolbar.Visibility = landing ? Visibility.Collapsed : Visibility.Visible;
    }

    private void RenderPorts(JsonElement list)
    {
        if (list.ValueKind != JsonValueKind.Object) return;
        var signature = $"{thread}:{active}:{list.GetRawText()}";
        if (signature == portSignature) return;
        portSignature = signature;
        var ports = list.Value("ports");
        var error = Text(list, "error");
        var discovering = Flag(list, "discovering");
        var empty = ports.GetArrayLength() == 0 && !discovering && error.Length == 0;
        LandingStatus.Text = Text(list, "heading");
        AddressHint.Text = Text(list, "addressHint");
        AddressHint.Visibility = AddressField.Text.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        DiscoverySpinner.Visibility = discovering ? Visibility.Visible : Visibility.Collapsed;
        ServerInfo.Text = error.Length > 0 ? error : Text(list, "empty");
        ServerInfo.SetResourceReference(TextBlock.ForegroundProperty, error.Length > 0 ? "YaacFailure" : "YaacMuted");
        ServerMessages.Visibility = ServerInfoRow.Visibility = empty || error.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        AutomationProperties.SetAutomationId(ServerInfoRow, error.Length > 0 ? "pane.browser.servers.error" : "pane.browser.servers.empty");
        ServerStart.Text = Text(list, "start");
        ServerStartRow.Visibility = empty ? Visibility.Visible : Visibility.Collapsed;
        PortScroll.Visibility = error.Length == 0 && ports.GetArrayLength() > 0 ? Visibility.Visible : Visibility.Collapsed;
        PortList.Children.Clear();
        foreach (var port in ports.EnumerateArray())
        {
            var detail = Text(port, "detail");
            var row = new DockPanel { VerticalAlignment = VerticalAlignment.Center };
            var globe = new TextBlock { FontFamily = YaacFonts.Icons, TextAlignment = TextAlignment.Center,
                VerticalAlignment = VerticalAlignment.Top, Height = DesignResources.Number("type.ui.line") };
            globe.SetResourceReference(TextBlock.TextProperty, "Design.icons.globe");
            globe.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
            globe.SetResourceReference(TextBlock.FontSizeProperty, "Design.row.icon");
            globe.SetResourceReference(WidthProperty, "Design.row.slot");
            globe.SetResourceReference(MarginProperty, "Design.row.gap.right");
            row.Children.Add(globe);
            var lines = new StackPanel();
            lines.Children.Add(ServerLine("ServerTitle", Text(port, "title"), "ui"));
            if (detail.Length > 0)
            {
                var caption = ServerLine("ServerDetail", detail, "caption");
                caption.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
                lines.Children.Add(caption);
            }
            row.Children.Add(lines);

            var description = Text(port, "accessibleName");
            var button = QuietButton(row, description);
            button.HorizontalContentAlignment = HorizontalAlignment.Stretch;
            button.SetResourceReference(HeightProperty, "Design.row.two");
            button.SetResourceReference(MarginProperty, "Design.space.xs.horizontal");
            button.SetResourceReference(PaddingProperty, "Design.row.padX.horizontal");
            AutomationProperties.SetAutomationId(button, Text(port, "anchor"));
            var url = Text(port, "url");
            button.Click += (_, _) => Send("navigate", new { url });
            PortList.Children.Add(button);
        }
    }

    private static TextBlock ServerLine(string name, string value, string type)
    {
        var label = new TextBlock { Name = name, Text = value, TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center, LineStackingStrategy = LineStackingStrategy.BlockLineHeight };
        label.SetResourceReference(TextBlock.FontSizeProperty, $"Design.type.{type}.size");
        label.SetResourceReference(TextBlock.LineHeightProperty, $"Design.type.{type}.line");
        label.SetResourceReference(HeightProperty, $"Design.type.{type}.line");
        return label;
    }

    private Button QuietButton(object label, string description)
    {
        var button = new Button { Content = label, Padding = new Thickness(6, 2, 6, 2), ToolTip = description };
        button.SetResourceReference(StyleProperty, "YaacQuietButton");
        AutomationProperties.SetName(button, description);
        return button;
    }

    private void SetAddress(string url)
    {
        updatingAddress = true;
        AddressField.Text = url;
        updatingAddress = false;
        addressDirty = false;
    }

    private void FocusPage()
    {
        if (Surface.IsVisible) PageInput.Focus();
    }

    private void Send(string command, object? data = null)
    {
        if (active is ulong tab) SendFor(tab, command, data);
    }

    private void SendFor(ulong tab, string command, object? data = null) =>
        Command?.Invoke(IsTerminalPanel ? "terminal.panel" + char.ToUpperInvariant(command[0]) + command[1..] : "browser." + command, new { thread, tab, data });

    private void SendInput(object input) => Send("input", input);

    internal void SetWindowShown(bool shown)
    {
        if (windowShown == shown) return;
        windowShown = shown;
        if (!shown) DismissPageUi();
        else
        {
            viewport = null;
            UpdateViewport();
        }
    }

    private double LayoutScale => (TryFindResource("YaacUiScale") as ScaleTransform)?.ScaleX ?? 1;

    internal void UpdateViewport()
    {
        if (!windowShown || !Surface.IsVisible || active is not ulong tab || Surface.ActualWidth < 1 || Surface.ActualHeight < 1) return;
        var scale = LayoutScale;
        var width = Math.Max(1, (int)Math.Round(Surface.ActualWidth * scale));
        var height = Math.Max(1, (int)Math.Round(Surface.ActualHeight * scale));
        var dpi = VisualTreeHelper.GetDpi(Surface).DpiScaleX;
        var current = (tab, width, height, dpi);
        if (viewport == current) return;
        viewport = current;
        ArrangePopup();
        PositionImeInput();
        SendInput(new { Bounds = new { width, height, scale = dpi } });
    }

    private void Button(MouseButtonEventArgs e, bool up)
    {
        var button = e.ChangedButton switch
        {
            MouseButton.Left => 0, MouseButton.Middle => 1, MouseButton.Right => 2, _ => -1,
        };
        if (button < 0)
        {
            if (up) SendInput(e.ChangedButton == MouseButton.XButton1 ? "Back" : "Forward");
        }
        else
        {
            var count = up ? clicks[button] : e.ClickCount;
            if (!up)
            {
                clicks[button] = count;
                FocusPage();
                Surface.CaptureMouse();
            }
            Pointer(e, new { Button = new { button, up, count } });
            if (up && (InputFlags() & (16 | 32 | 64)) == 0) Surface.ReleaseMouseCapture();
        }
        e.Handled = true;
    }

    private readonly int[] clicks = new int[3];

    private void Pointer(MouseEventArgs e, object kind)
    {
        var pos = e.GetPosition(Surface);
        SendInput(new { Pointer = new { x = (int)Math.Floor(pos.X * LayoutScale),
            y = (int)Math.Floor(pos.Y * LayoutScale), flags = InputFlags(), kind } });
    }

    private static int InputFlags()
    {
        var mods = Keyboard.Modifiers;
        return (Keyboard.IsKeyToggled(Key.CapsLock) ? 1 : 0)
             | (mods.HasFlag(ModifierKeys.Shift) ? 2 : 0)
             | (mods.HasFlag(ModifierKeys.Control) ? 4 : 0)
             | (mods.HasFlag(ModifierKeys.Alt) ? 8 : 0)
             | (Mouse.LeftButton == MouseButtonState.Pressed ? 16 : 0)
             | (Mouse.MiddleButton == MouseButtonState.Pressed ? 32 : 0)
             | (Mouse.RightButton == MouseButtonState.Pressed ? 64 : 0)
             | (mods.HasFlag(ModifierKeys.Windows) ? 128 : 0)
             | (Keyboard.IsKeyToggled(Key.NumLock) ? 256 : 0);
    }

    private void KeyEvent(KeyEventArgs e, bool pressed)
    {
        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        if (key == Key.F12)
        {
            e.Handled = true;
            return;
        }
        if (key is Key.ImeProcessed or Key.DeadCharProcessed or Key.None) return;
        var vk = KeyInterop.VirtualKeyFromKey(key);
        if (vk == 0) return;
        var flags = InputFlags();
        if (key is >= Key.NumPad0 and <= Key.Divide) flags |= 512;
        if (key is Key.LeftShift or Key.LeftCtrl or Key.LeftAlt or Key.LWin) flags |= 1024;
        if (key is Key.RightShift or Key.RightCtrl or Key.RightAlt or Key.RWin) flags |= 2048;
        SendInput(new { Key = new { vk, flags, pressed } });
        // Let WPF translate printable keys and feed the IME. Consume keys which
        // would otherwise navigate the WPF control tree or invoke a TextBox command.
        e.Handled = !pressed || key is Key.Tab or Key.Escape or Key.Enter or Key.Back or Key.Delete
            or Key.Up or Key.Down or Key.Left or Key.Right or Key.PageUp or Key.PageDown or Key.Home or Key.End
            || Keyboard.Modifiers.HasFlag(ModifierKeys.Control) && !Keyboard.Modifiers.HasFlag(ModifierKeys.Alt);
    }

    private void Compose(TextCompositionEventArgs e)
    {
        var text = e.TextComposition.CompositionText;
        if (text.Length == 0 && !composing) return;
        composing = true;
        SendInput(new { Compose = text });
    }

    private static string Text(JsonElement source, string name) => source.Value(name) is
        { ValueKind: JsonValueKind.String } value ? value.GetString()! : "";

    private static bool Flag(JsonElement source, string name) => source.Value(name).ValueKind == JsonValueKind.True;
}
