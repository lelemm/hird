using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shell;
using Hird.WpfPreview.Views;

namespace Hird.WpfPreview;

public partial class MainWindow : Window
{
    private Controller? controller;
    private string? captureFile;
    private bool captureQueued;
    private WindowTray? tray;
    private bool trayOnClose;
    private bool quitting;
    private WindowState visibleState = WindowState.Maximized;
    private bool settingsOpen;
    private bool closed;
    private string? activeDialog;
    private ModalSurface? dialog;
    private double fontScale = 1;
    private bool firstRun;
    private readonly Cursor previewCursor;
    private readonly Dictionary<(string Key, ModifierKeys Modifiers), Shortcut> shortcuts = new();
    private sealed record Shortcut(string Id, bool InText, bool Repeat, bool InTerminal);

    internal MainWindow(Func<Controller> connect, bool demo, bool tray)
    {
        InitializeComponent();
        using (var stream = Application.GetResourceStream(new Uri("Assets/zoom-in.cur", UriKind.Relative)).Stream)
            previewCursor = new Cursor(stream, scaleWithDpi: true);
        InitializeRail();
        InitializeBrowser();
        PreviewMouseWheel += (_, _) => ReportBrowserInput(ThreadContent.IsMouseOver);
        Title = demo ? "HIRD · WPF demo" : "HIRD";
        if (tray) this.tray = WindowTray.TryCreate(ShowFromTray, QuitWindow);
        SidebarPane.Command += (command, payload) =>
        {
            Send(command, payload);
            if (command == "sidebar.open") CloseNarrowSidebar();
        };
        SidebarPane.BackButton.Click += BackClicked;
        SidebarPane.ForwardButton.Click += ForwardClicked;
        SidebarPane.NeedsButton.Click += NeedsClicked;
        SidebarPane.CollapseButton.Click += SidebarClicked;
        SidebarPane.SettingsButton.Click += SettingsClicked;
        InitializeSidebarFooter();
        TranscriptPane.Command += Send;
        DraftSentenceHost.Child = ComposerPane.DetachDraftSentence();
        TranscriptPane.ObserveVisibleRequests(QueueVisiblePrRows);
        TranscriptPreviewPane.ObserveVisibleRequests(QueueVisiblePrRows);
        Activated += (_, _) =>
        {
            QueueVisiblePrRows();
            ShowNextInboxDialog();
        };
        Deactivated += (_, _) => QueueVisiblePrRows();
        ImageOverlay.CloseRequested += () => Send("image.close");
        ChatSurface.AddHandler(MouseLeftButtonDownEvent, new MouseButtonEventHandler(ChatBackgroundClicked),
            handledEventsToo: true);
        ComposerPane.Command += Send;
        ComposerPane.DropOverlayChanged += visible =>
            ComposerDropOverlay.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
        AgentsPane.Command += Send;
        AgentsPane.AttachCard(AgentsOverlay);
        PreviewMouseDown += (_, args) => AgentsPane.DismissCardOutside(args.OriginalSource as DependencyObject);
        AgentsPane.HoverPreviewEnded += () => TranscriptPreview.Visibility = Visibility.Collapsed;
        TranscriptPreview.IsVisibleChanged += (_, _) => UpdatePreviewCursor();
        Deactivated += (_, _) => AgentsPane.CancelHoverPreview();
        SettingsPane.Command += Send;
        SidebarPane.ObservePrRows(QueueVisiblePrRows);
        AgentsPane.ObservePrRows(QueueVisiblePrRows);
        Loaded += async (_, _) => await StartAsync(connect);
        InitializeWindowGeometry();
        SourceInitialized += (_, _) => UpdateClientArea();
        LocationChanged += (_, _) => UpdateClientArea();
        DpiChanged += (_, _) => UpdateClientArea();
        StateChanged += (_, _) =>
        {
            if (WindowState != WindowState.Minimized) visibleState = WindowState;
            UpdateClientArea();
            UpdateCaption();
            UpdateVisibility();
        };
        SizeChanged += (_, _) => UpdateClientArea();
        Workspace.SizeChanged += (_, e) =>
        {
            if (e.WidthChanged) UpdatePaneLayout();
            if (paneSizingReady && e.HeightChanged) ComposerPane.ApplyViewport(ComposerColumn.Width, e.NewSize.Height);
            if (e.WidthChanged || e.HeightChanged) ReportViewport();
        };
        Workspace.GotKeyboardFocus += (_, _) => ReportPaneFocus();
        UpdateCaption();
        IsVisibleChanged += (_, _) => UpdateVisibility();
        Closing += (_, e) =>
        {
            if (quitting || !trayOnClose || this.tray is null) return;
            e.Cancel = true;
            HideToTray();
        };
        Closed += (_, _) =>
        {
            closed = true;
            if (Mouse.OverrideCursor == previewCursor) Mouse.OverrideCursor = null;
            previewCursor.Dispose();
            this.tray?.Dispose();
            this.tray = null;
            controller?.Dispose();
        };
    }

    private void UpdatePreviewCursor()
    {
        if (IsActive && TranscriptPreview.IsVisible)
            Mouse.OverrideCursor = previewCursor;
        else if (Mouse.OverrideCursor == previewCursor)
            Mouse.OverrideCursor = null;
    }

    private void UpdateClientArea()
    {
        var inset = WindowState == WindowState.Maximized
            ? WindowInsets.ForMaximized(this)
            : new Thickness();
        if (Padding != inset)
            Padding = inset;
    }

    private void ApplyFontScale(JsonElement shell)
    {
        // Parity captures use the host scale while still showing the fixture's chosen font size.
        if (captureFile is not null) return;
        if (!shell.TryGetProperty("fontScale", out var value) || value.ValueKind != JsonValueKind.Number
            || !value.TryGetDouble(out var scale) || !double.IsFinite(scale) || scale <= 0 || fontScale == scale)
            return;

        fontScale = scale;
        Application.Current.Resources["HirdUiScale"] = new ScaleTransform(scale, scale);
        WindowChrome.GetWindowChrome(this).CaptionHeight = DesignResources.Number("shell.titlebar") * scale;

        // In-tree popups copy the accumulated layout transform when they open.
        ComposerPane.DismissPickers();
        AgentsPane.DismissFloatingCard();
        CloseRailHover();
    }

    private readonly FileDocumentReader fileDocuments = new();

    private async Task DecodeFileDocument(ulong id, string data, CancellationToken cancel)
    {
        try
        {
            cancel.ThrowIfCancellationRequested();
            var source = FileDocument.Read(data);
            var layout = source.Layout(source.InitialFolds(), cancel);
            await Dispatcher.InvokeAsync(() =>
            {
                if (!closed && !cancel.IsCancellationRequested)
                    BrowserPane.ReceiveFileDocument(new IncomingFileDocument(id, source, layout));
            }, System.Windows.Threading.DispatcherPriority.Background);
        }
        catch (OperationCanceledException) when (cancel.IsCancellationRequested)
        {
        }
        catch (JsonException)
        {
            await Dispatcher.InvokeAsync(() =>
            {
                if (!closed) BrowserPane.FileDocumentFailed(id);
            }, System.Windows.Threading.DispatcherPriority.Background);
        }
    }

    internal async Task CaptureDemoAsync(Func<Controller> connect, string file)
    {
        captureFile = file;
        BrowserPane.Capturing = true;
        await StartAsync(connect);
        if (!closed && !captureQueued)
            FailCapture("The controller closed before returning a demo frame.");
    }

    private Size captureSize = new(1280, 800);
    private bool captureSidebarDrawer;
    private bool captureSettingsPages;
    private double? captureSettingsScroll;
    private string captureSettingsChoice = "";
    private string captureSectionMenu = "";
    private bool captureBrowserTools;
    private bool capturePaneAdd;
    private string capturePaneTabScroll = "";
    private bool? captureDocumentMenu;
    private bool capturedShell, capturedTranscript, capturedBrowser;

    private async void SaveDemoCapture()
    {
        try
        {
            var root = (FrameworkElement)Content;
            // The ordinary window's template supplies this backing brush.
            if (root is Panel panel)
                panel.Background = Background;
            var dimensions = captureSize;
            root.Measure(dimensions);
            root.Arrange(new Rect(dimensions));
            root.UpdateLayout();
            // The workspace's responsive layout also reacts to its first arranged size.
            if (captureSidebarDrawer && NarrowWorkspace) OpenNarrowSidebar();
            else UpdatePaneLayout();
            root.UpdateLayout();
            AgentsPane.PrepareCapture();
            root.UpdateLayout();
            // Document decoding and terminal painting run independently of the first browser view.
            // Let their dispatcher work finish before recording the fixture.
            for (int attempt = 0; attempt < 24 &&
                (!BrowserPane.PaneCaptureReady || panelTabs is { PaneCaptureReady: false } ||
                 settingsOpen && SettingsPane.CatalogueLoading); attempt++)
                await Task.Delay(50);
            ApplyCommanderCapturePose();
            if (IsIncludedInCapture(BrowserPane, root)) BrowserPane.RevealSelectedTab();
            if (panelTabs is { } terminalTabs && IsIncludedInCapture(terminalTabs, root)) terminalTabs.RevealSelectedTab();
            root.UpdateLayout();
            if (capturePaneTabScroll.Length > 0) BrowserPane.ShowCaptureTabScrollbar(capturePaneTabScroll);
            if (settingsOpen)
            {
                SettingsPane.PrepareCaptureScroll(captureSettingsScroll);
                root.UpdateLayout();
            }
            if (captureSettingsPages && settingsOpen) SettingsPane.ShowCapturePageMenu();
            if (settingsOpen && captureSettingsChoice.Length > 0) SettingsPane.ShowCaptureChoice(captureSettingsChoice);
            if (captureCalendarOpen) captureCalendar?.Invoke();
            if (captureBrowserTools) BrowserPane.ShowCaptureToolMenu();
            if (capturePaneAdd) BrowserPane.ShowCaptureAddMenu();
            if (captureDocumentMenu is bool selected) BrowserPane.ShowCaptureDocumentMenu(selected);
            if (Flag(sidebarFooter, "captureOpen") && !settingsOpen)
                await OpenSidebarUsage(sidebarCollapsed && !narrowSidebarOpen ? RailUsage : SidebarPane.Usage);
            if (captureSectionMenu.Length > 0 && IsIncludedInCapture(SidebarPane, root))
                SidebarPane.ShowCaptureHeaderMenu(captureSectionMenu);
            root.UpdateLayout();
            if (IsIncludedInCapture(TranscriptPane, root))
            {
                TranscriptPane.PrepareCapture();
                for (int attempt = 0; attempt < 40 && !TranscriptPane.TimelineCaptureReady; attempt++)
                    await Task.Delay(50);
                if (!TranscriptPane.TimelineCaptureReady)
                    throw new InvalidOperationException("The controller did not project the measured timeline viewport.");
                TranscriptPane.ApplyTimelineCapturePose(this);
            }
            if (IsIncludedInCapture(TranscriptPreviewPane, root)) TranscriptPreviewPane.PrepareCapture();
            root.UpdateLayout();
            var bitmap = new RenderTargetBitmap((int)dimensions.Width, (int)dimensions.Height, 96, 96, PixelFormats.Pbgra32);
            bitmap.Render(root);
            SaveCaptureAnchors(root, captureFile!, dimensions);
            // The capture backing surface fills the frame. A zero-alpha center means WPF did not paint it.
            var centerPixel = new byte[4];
            bitmap.CopyPixels(new Int32Rect(bitmap.PixelWidth / 2, bitmap.PixelHeight / 2, 1, 1), centerPixel, centerPixel.Length, 0);
            if (centerPixel[3] == 0)
            {
                FailCapture("WPF rendered a transparent frame. Anchor diagnostics were saved without an image.");
                return;
            }
            var png = new PngBitmapEncoder();
            png.Frames.Add(BitmapFrame.Create(bitmap));
            using (var file = System.IO.File.Create(captureFile!))
                png.Save(file);
            Application.Current.Shutdown();
        }
        catch (Exception error)
        {
            FailCapture(error.ToString());
        }
    }

    private void FailCapture(string error)
    {
        captureQueued = true;
        try { System.IO.File.WriteAllText(captureFile + ".error.txt", error); }
        finally { Application.Current.Shutdown(1); }
    }

    private async Task StartAsync(Func<Controller> connect)
    {
        try
        {
            var session = await Task.Run(connect);
            controller = session;
            if (closed)
            {
                session.Dispose();
                await session.RunAsync(_ => Task.CompletedTask);
                return;
            }
            Send("shell.ready", new { tray = tray is not null });
            ReportViewport();
            QueueWindowGeometry();
            ReportSystemTheme();
            UpdateVisibility();
            await Task.Run(() => session.RunAsync(
                frame =>
                {
                    if (frame.TryGetProperty("terminalFrame", out var terminal))
                    {
                        var decoded = TerminalFrame.Read(terminal);
                        return Dispatcher.InvokeAsync(() =>
                        {
                            var pane = decoded.Panel ? panelTabs : BrowserPane;
                            if (pane != null) pane.ReceiveTerminal(decoded);
                            else Send("terminal.ack", new { tab = decoded.Tab, panel = decoded.Panel, frame = decoded.Serial });
                        },
                            System.Windows.Threading.DispatcherPriority.Render).Task;
                    }
                    if (frame.TryGetProperty("filesDocument", out var part))
                    {
                        if (fileDocuments.Accept(part) is { } data)
                            _ = Task.Run(() => DecodeFileDocument(data.Id, data.Text, data.Cancel));
                        return Task.CompletedTask;
                    }
                    if (frame.Value("views").Value("browser") is { ValueKind: JsonValueKind.Object } sidePane)
                        fileDocuments.Retain(FileDocumentReader.Expected(sidePane));
                    var image = ImageViewerFrame.Read(frame.Value("imageViewer"));
                    var browserFrame = BrowserFrame.Read(frame.Value("browserFrame"));
                    return Dispatcher.InvokeAsync(() => Receive(frame, image, browserFrame),
                        System.Windows.Threading.DispatcherPriority.Background).Task;
                }));
        }
        catch (Exception error) when (!closed)
        {
            if (captureFile is not null)
            {
                FailCapture(error.ToString());
                return;
            }
            SetLocalStatus($"Controller disconnected · {error.Message}");
            Workspace.IsEnabled = false;
            SettingsPane.IsEnabled = false;
        }
        catch (Exception) when (closed)
        {
        }
    }

    private void Receive(JsonElement frame, ImageViewerFrame? image, BrowserFrame? browserFrame)
    {
        if (closed) return;
        if (frame.TryGetProperty("terminalPasteConfirm", out var pastePrompt)) ConfirmTerminalPaste(pastePrompt);
        if (TopModal is null && frame.TryGetProperty("terminalFocus", out var focus))
        {
            if (focus.Flag("composer")) ComposerPane.Editor.Focus();
            else
            {
                var pane = focus.Flag("panel") ? panelTabs : BrowserPane;
                if (pane?.DisplaysTerminal(focus.GetProperty("tab").GetUInt64()) == true) pane.FocusTerminal();
            }
        }
        if (frame.TryGetProperty("terminalReadPaste", out var pasteRequest))
            (pasteRequest.Flag("panel") ? panelTabs : BrowserPane)?.PasteTerminal(pasteRequest.GetProperty("tab").GetUInt64());
        if (frame.TryGetProperty("terminalCopy", out var copied) && copied.GetString() is string text
            && WriteClipboard(text) && frame.TryGetProperty("terminalNotice", out var notice))
            SetLocalStatus(notice.GetString());
        if (browserFrame is { } browserPixels) BrowserPane.Paint(browserPixels);
        if (frame.TryGetProperty("browserEvent", out var browserEvent)) BrowserPane.ReceiveEvent(browserEvent);
        if (frame.TryGetProperty("filesChange", out var change))
            BrowserPane.NavigateDiff(change.GetProperty("id").GetUInt64(), change.GetProperty("row").GetInt32(),
                change.TryGetProperty("ordinal", out var ordinal) ? ordinal.GetInt32() : 0);
        if (image is { } viewer)
        {
            ImageOverlay.Render(viewer);
            ShowNextInboxDialog();
        }
        if (frame.TryGetProperty("window", out var command))
        {
            switch (command.GetString())
            {
                case "show": ShowFromTray(); break;
                case "hide": HideToTray(); break;
                case "quit": QuitWindow(); break;
            }
            if (closed) return;
        }
        if (frame.TryGetProperty("error", out var error))
        {
            if (dialog is { Visibility: Visibility.Visible }) ShowDialogError(error.GetString() ?? "");
            else SetLocalStatus(error.GetString());
        }
        if (frame.TryGetProperty("copy", out var copy)) Send("shell.copy", copy.GetString());
        if (frame.TryGetProperty("sidebarUsageLayout", out var usageLayout)) ReceiveSidebarUsageLayout(usageLayout);
        if (frame.TryGetProperty("windowGeometry", out var geometry)) ApplyWindowGeometry(geometry);
        DesignResources.Apply(frame.Value("designMetrics"));
        Palette.SetDesignColors(frame.Value("designPalettes"));
        if (frame.Value("browserTools") is { ValueKind: JsonValueKind.Object } tools) BrowserPane.SetSharedTools(tools);
        if (captureFile is not null && frame.Value("captureSize") is { ValueKind: JsonValueKind.Array } size)
        {
            captureSize = new Size(size[0].GetDouble(), size[1].GetDouble());
            captureSidebarDrawer = Flag(frame, "captureDrawer");
            captureSettingsPages = Flag(frame, "captureSettingsPages");
            captureSettingsScroll = frame.Value("captureSettingsScroll") is { ValueKind: JsonValueKind.Number } settingsScroll
                ? settingsScroll.GetDouble() : null;
            captureSettingsChoice = Text(frame, "captureSettingsChoice");
            captureSectionMenu = Text(frame, "captureSectionMenu");
            captureBrowserTools = Flag(frame, "captureBrowserTools");
            capturePaneAdd = Flag(frame, "capturePaneAdd");
            capturePaneTabScroll = Text(frame, "capturePaneTabScroll");
            captureDocumentMenu = frame.Value("captureDocumentMenu").ValueKind is JsonValueKind.True or JsonValueKind.False
                ? Flag(frame, "captureDocumentMenu") : null;
            if (frame.Value("captureCommanderScroll") is { ValueKind: JsonValueKind.Number } scroll)
                captureCommanderScroll = scroll.GetDouble();
        }
        if (!frame.TryGetProperty("views", out var views)) return;
        if (views.TryGetProperty("paneSizing", out var panes)) RenderPaneSizing(panes);
        bool hasShell = views.TryGetProperty("shell", out var shell);
        var commanderReply = frame.Value("commanderReply");
        if (hasShell) RenderShell(shell, commanderReply);
        if (views.TryGetProperty("browser", out var browser)) RenderBrowser(browser);
        if (views.TryGetProperty("captionUpdate", out var update)) RenderCaptionUpdate(update);
        if (views.TryGetProperty("captionLayout", out var layout)) RenderCaptionLayout(layout);
        if (views.TryGetProperty("shortcuts", out var bindings)) RenderShortcuts(bindings);
        if (views.TryGetProperty("sidebar", out var sidebar))
        {
            SidebarPane.Render(sidebar);
            RenderSidebarFooter(sidebar.Get("footer"));
            SetRailData(sidebar);
        }
        if (views.TryGetProperty("transcript", out var transcript)) TranscriptPane.Render(transcript);
        if (views.TryGetProperty("transcriptPreview", out var preview))
        {
            if (preview.ValueKind != JsonValueKind.Object)
                TranscriptPreview.Visibility = Visibility.Collapsed;
            else
            {
                TranscriptPreviewTitle.Text = $"Previewing {preview.GetProperty("previewTitle").GetString()}";
                TranscriptPreviewPane.Render(preview);
                if (IsActive && preview.GetProperty("threadId").GetString() == AgentsPane.HoveredThread)
                    TranscriptPreview.Visibility = Visibility.Visible;
            }
        }
        if (views.TryGetProperty("composerMessageHistory", out var composerHistory))
            ComposerPane.SetMessageHistory(composerHistory);
        if (views.TryGetProperty("composer", out var composer))
        {
            ComposerPane.Render(composer);
            if (Flag(composer, "focus")) Send("shell.focusComposerDone");
        }
        if (views.TryGetProperty("agents", out var agents))
        {
            AgentsPane.Render(agents);
            UpdateDockLayout();
        }
        if (views.TryGetProperty("settings", out var settings)) SettingsPane.Render(settings);
        if (hasShell && Flag(shell, "focusSearch"))
        {
            if (!settingsOpen && SidebarPane.SearchEnabled)
            {
                if (NarrowWorkspace) OpenNarrowSidebar();
                SidebarPane.FocusSearch();
            }
            Send("shell.focusSearchDone");
        }
        if (commanderReply.ValueKind == JsonValueKind.Object) ApplyCommanderReply(commanderReply);
        if (captureFile is not null && !captureQueued)
        {
            capturedShell |= hasShell;
            capturedTranscript |= views.TryGetProperty("transcript", out _);
            capturedBrowser |= views.TryGetProperty("browser", out _);
            if (capturedShell && capturedTranscript && capturedBrowser)
            {
                captureQueued = true;
                Dispatcher.InvokeAsync(SaveDemoCapture, System.Windows.Threading.DispatcherPriority.ApplicationIdle);
            }
        }
        if (views.TryGetProperty("sidebar", out _) || views.TryGetProperty("agents", out _)
            || views.TryGetProperty("shell", out _) || views.TryGetProperty("transcript", out _) || views.TryGetProperty("transcriptPreview", out _))
            QueueVisiblePrRows();
    }

    private void RenderShell(JsonElement shell, JsonElement commanderReply)
    {
        HirdFonts.Apply(shell.Value("fonts"));
        ApplyFontScale(shell);
        RenderHeader(shell);
        SidebarPane.RenderHubs(shell.TryGetProperty("hubs", out var hubs) ? hubs : default);
        settingsOpen = Flag(shell, "settings");
        firstRun = Flag(shell, "firstRun") && !settingsOpen;
        Workspace.Visibility = settingsOpen ? Visibility.Collapsed : Visibility.Visible;
        ThreadContent.Visibility = firstRun ? Visibility.Collapsed : Visibility.Visible;
        SettingsPane.Visibility = settingsOpen || firstRun ? Visibility.Visible : Visibility.Collapsed;
        PositionFirstRun();
        SidebarPane.BackButton.IsEnabled = RailBack.IsEnabled = Flag(shell, "canBack");
        SidebarPane.ForwardButton.IsEnabled = RailForward.IsEnabled = Flag(shell, "canForward");
        var count = shell.TryGetProperty("needs", out var needs) ? needs.GetInt32() : 0;
        SettingsPane.SetNeedsCount(count);
        trayOnClose = Flag(shell, "trayOnClose");
        tray?.Update(count, Text(shell, "trayTooltip"));
        SidebarPane.RenderNavigation(shell.Value("sidebarNavigation"), count);
        RailNeedsNumber.Text = count.ToString();
        RailNeeds.ToolTip = SidebarPane.NeedsButton.ToolTip;
        System.Windows.Automation.AutomationProperties.SetName(RailNeeds,
            System.Windows.Automation.AutomationProperties.GetName(SidebarPane.NeedsButton));
        RailNeeds.Visibility = count > 0 ? Visibility.Visible : Visibility.Collapsed;
        var status = shell.Value("status");
        var id = status.Value("id");
        statusId = id.ValueKind == JsonValueKind.Number ? id.GetUInt64() : null;
        controllerStatus = Text(status, "text");
        controllerStatusTone = Text(status, "tone");
        var dismissStatus = Text(shell, "dismissStatusLabel");
        AutomationProperties.SetName(DismissStatusNotice, dismissStatus);
        DismissStatusNotice.ToolTip = dismissStatus;
        RenderStatusNotice();
        if (shell.TryGetProperty("stoppedWsl", out var stoppedWsl)) RenderWslNotifications(stoppedWsl);
        Palette.SetTheme(Text(shell, "theme"), shell.Value("customPalette"));
        if (shell.TryGetProperty("commander", out var commands)) RenderCommander(commands, commanderReply);
        RenderHistory(SidebarPane.BackButton, shell, "back");
        RenderHistory(SidebarPane.ForwardButton, shell, "forward");
        RenderHistory(RailBack, shell, "back");
        RenderHistory(RailForward, shell, "forward");
        if (shell.TryGetProperty("dialog", out var dialogView))
            RenderDialog(dialogView);
        RenderInbox(shell.TryGetProperty("inbox", out var inboxRows) ? inboxRows : default);
        RenderInboxDialog(shell.TryGetProperty("inboxDialog", out var inboxDialog) ? inboxDialog : default);
    }

    private void Send(string command, object? payload = null)
    {
        if (command == "shell.copy")
        {
            if (payload is string text) WriteClipboard(text);
            return;
        }

        controller?.Send(command, payload);
    }

    private bool WriteClipboard(string text)
    {
        try { Clipboard.SetText(text); return true; }
        catch (System.Runtime.InteropServices.ExternalException) { SetLocalStatus("Clipboard is busy."); return false; }
    }

    private ulong? statusId;
    private string? controllerStatus;
    private string? controllerStatusTone;
    private string? localStatus;

    private void SetLocalStatus(string? text)
    {
        localStatus = text;
        RenderStatusNotice();
    }

    private void RenderStatusNotice()
    {
        Status.Text = localStatus ?? controllerStatus ?? "";
        Status.SetResourceReference(TextBlock.ForegroundProperty, localStatus is not null ? "HirdFailure" : controllerStatusTone switch
        {
            "warning" => "HirdWarning",
            "info" => "HirdText",
            _ => "HirdFailure",
        });
        StatusNotice.Visibility = Status.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void DismissStatusClicked(object sender, RoutedEventArgs args)
    {
        if (localStatus is not null)
            localStatus = null;
        else if (statusId is { } id)
        {
            statusId = null;
            controllerStatus = null;
            Send("shell.dismissStatus", new { id });
        }
        RenderStatusNotice();
    }

    private void RenderHistory(Button button, JsonElement shell, string key)
    {
        if (!shell.TryGetProperty(key, out var places) || places.GetArrayLength() == 0)
        {
            button.ContextMenu = null;
            return;
        }
        var menu = new ContextMenu();
        foreach (var place in places.EnumerateArray())
        {
            int steps = place.GetProperty("steps").GetInt32();
            var item = new MenuItem { Header = Text(place, "label"), ToolTip = Text(place, "detail") };
            item.Click += (_, _) => Send("shell.history", new { steps });
            menu.Items.Add(item);
        }
        button.ContextMenu = menu;
    }

    private void SettingsClicked(object sender, RoutedEventArgs args) =>
        Send(settingsOpen ? "settings.close" : "shell.settings");
    private void BackClicked(object sender, RoutedEventArgs args) => Send("shell.back");
    private void ForwardClicked(object sender, RoutedEventArgs args) => Send("shell.forward");
    private void NeedsClicked(object sender, RoutedEventArgs args) => Send("shell.needs");

    private bool? systemLight;
    private bool readingSystemTheme;
    internal async void ReportSystemTheme()
    {
        // Report the OS preference independently of the window's forced light/dark mode.
        if (controller is null || readingSystemTheme) return;
        readingSystemTheme = true;
        try
        {
            var light = await Task.Run(() => Microsoft.Win32.Registry.GetValue(
                @"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "AppsUseLightTheme", 1) is not 0);
            if (!closed && systemLight != light)
            {
                systemLight = light;
                Send("shell.systemTheme", new { light });
            }
        }
        catch (System.Security.SecurityException) { }
        catch (UnauthorizedAccessException) { }
        catch (System.IO.IOException) { }
        finally { readingSystemTheme = false; }
    }

    private void UpdateVisibility()
    {
        bool shown = IsVisible && WindowState != WindowState.Minimized;
        if (!shown)
            visiblePrRows = [];
        Send("shell.visible", new { shown, hidden = !IsVisible });
        BrowserPane.SetWindowShown(shown);
        QueueVisiblePrRows();
        if (shown)
            ShowNextInboxDialog();
    }

    private void HideToTray()
    {
        AgentsPane.DismissFloatingCard();
        CloseRailHover();
        Hide();
    }

    private void ShowFromTray()
    {
        if (closed) return;
        if (!IsVisible) Show();
        if (WindowState == WindowState.Minimized) WindowState = visibleState;
        Activate();
    }

    private void QuitWindow()
    {
        if (closed) return;
        quitting = true;
        Close();
    }

    private void PositionFirstRun()
    {
        SettingsPane.Margin = new Thickness(firstRun ? SidebarColumn.Width.Value : 0, 0, 0, 0);
    }

    // The collapsed rail's + opens the same New menu as the sidebar (P607).
    private void RailNewClicked(object sender, RoutedEventArgs args) => SidebarPane.ShowNewMenu(RailNew);

    private void RailSearchClicked(object sender, RoutedEventArgs args) => Send("shell.focusSearch");
    private double? preferredChatWidth;
    private bool chatAlignedLeft;
    private bool draggingComposer;
    private double draggedComposerWidth;
    private (double PointerX, double Width) composerResizeStart;

    private void ThreadContentSizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (AgentsPane != null) UpdateDockLayout();
    }

    private void ChatRegionSizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (e.WidthChanged && AgentsPane != null) UpdateDockLayout();
    }

    private void ComposerResizeStarted(object sender, DragStartedEventArgs e)
    {
        if (e.OriginalSource is not Thumb { Name: "ComposerResizeLeft" or "ComposerResizeRight" }) return;
        composerResizeStart = (Mouse.GetPosition(BrowserChat).X, ComposerColumn.ActualWidth);
        draggingComposer = true;
        draggedComposerWidth = ComposerColumn.ActualWidth;
        e.Handled = true;
    }

    private void ComposerResize(object sender, DragDeltaEventArgs e)
    {
        if (e.OriginalSource is not Thumb { Name: "ComposerResizeLeft" or "ComposerResizeRight" } edge) return;
        var viewport = BrowserChat.ActualWidth;
        var direction = edge.Name == "ComposerResizeLeft" ? -1 : 1;
        var delta = Mouse.GetPosition(BrowserChat).X - composerResizeStart.PointerX;
        draggedComposerWidth = Math.Max(0, composerResizeStart.Width + delta * direction * (chatAlignedLeft ? 1 : 2));
        ApplyChatWidth(viewport);
        e.Handled = true;
    }

    private void ComposerResizeCompleted(object sender, DragCompletedEventArgs args)
    {
        if (!draggingComposer) return;
        draggingComposer = false;
        var viewport = BrowserChat.ActualWidth;
        if (!args.Canceled)
            Send("shell.resizeChat", new { width = draggedComposerWidth, viewport });
        else ApplyChatWidth(viewport);
    }

    private void ComposerGripPressed(object sender, MouseButtonEventArgs args)
    {
        if (args.ClickCount != 2 || args.OriginalSource is not DependencyObject source
            || TranscriptView.FindAncestor<Thumb>(source) is not { Name: "ComposerResizeLeft" or "ComposerResizeRight" })
            return;
        Send("shell.toggleChatWidth");
        args.Handled = true;
    }

    private void ApplyChatWidth(double viewport)
    {
        if (!paneSizingReady || viewport <= 0 || ComposerColumn is null || TranscriptPane is null || TranscriptPreviewPane is null) return;
        if (floatingChatGutter && BrowserDivider.Visibility == Visibility.Visible)
            viewport += BrowserDividerColumn.ActualWidth;
        var gutter = DesignResources.Number(floatingChatGutter ? "shell.pillGutter" : "space.chatGutter");
        var rail = DesignResources.Number("timeline.column");
        var minimum = Math.Min(DesignResources.Number("shell.columnMin"), Math.Max(0, viewport - rail - DesignResources.Number("scroll.gutter")));
        var max = Math.Max(minimum, viewport - Math.Max(gutter, rail) - gutter);
        var width = Math.Clamp(draggingComposer ? draggedComposerWidth : preferredChatWidth ?? max, minimum, max);
        var free = Math.Max(0, viewport - width);
        var left = Math.Min(free, Math.Max(chatAlignedLeft ? gutter : free / 2, rail));
        ComposerPane.ShowLeftResizeGrip(!chatAlignedLeft);
        var right = free - left;
        var leadingGutter = Math.Min(rail, left);
        var trailingGutter = Math.Min(rail, right);
        ComposerColumn.Width = width;
        var composerMargin = ComposerColumn.Margin;
        ComposerColumn.Margin = new Thickness(left, composerMargin.Top, 0, composerMargin.Bottom);
        ComposerPane.ApplyViewport(width, Workspace.ActualHeight);
        TranscriptPane.Width = width + leadingGutter + trailingGutter;
        TranscriptPane.Margin = TranscriptPreviewPane.Margin = new Thickness(left - leadingGutter, 0, 0, 0);
        TranscriptPane.SetChatGutters(leadingGutter, trailingGutter);
        TranscriptPreviewPane.Width = TranscriptPane.Width;
        TranscriptPreviewPane.SetChatGutters(leadingGutter, trailingGutter);
        var detailsMargin = HeaderDetails.Margin;
        HeaderDetails.Margin = new Thickness(left, detailsMargin.Top, right, detailsMargin.Bottom);
        if (BrowserChat.IsDescendantOf(ThreadContent))
        {
            var titleLeft = BrowserChat.TranslatePoint(new Point(left, 0), ThreadContent).X;
            var margin = CaptionThreadHeader.Margin;
            CaptionThreadHeader.Margin = new Thickness(Math.Max(0, titleLeft - ThreadMarkSlot.Width - ThreadMarkSlot.Margin.Right),
                margin.Top, margin.Right, margin.Bottom);
        }
    }

    private void MinimizeClicked(object sender, RoutedEventArgs args) => SystemCommands.MinimizeWindow(this);
    private void CaptionUpdateClicked(object sender, RoutedEventArgs args)
    {
        if (CaptionUpdateButton.Tag is string action)
            Send("shell.update", new { action });
    }

    private void RenderCaptionUpdate(JsonElement update)
    {
        var visible = update.ValueKind == JsonValueKind.Object;
        CaptionUpdate.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
        if (!visible) return;

        var action = Text(update, "action");
        var tooltip = Text(update, "tooltip");
        var downloading = action.Length == 0;
        CaptionUpdate.ToolTip = tooltip;
        CaptionUpdateButton.Tag = action;
        CaptionUpdateButton.SetResourceReference(ContentControl.ContentProperty,
            action == "install" ? "Design.icons.refresh" : "Design.icons.download");
        CaptionUpdateButton.Visibility = downloading ? Visibility.Collapsed : Visibility.Visible;
        System.Windows.Automation.AutomationProperties.SetName(CaptionUpdateButton, tooltip);
        CaptionUpdateProgress.Visibility = downloading ? Visibility.Visible : Visibility.Collapsed;
        CaptionUpdateProgress.Value = update.GetProperty("progress").GetDouble();
        System.Windows.Automation.AutomationProperties.SetName(CaptionUpdateProgress, tooltip);
    }

    private void CloseClicked(object sender, RoutedEventArgs args) => SystemCommands.CloseWindow(this);
    private void MaximizeClicked(object sender, RoutedEventArgs args)
    {
        if (WindowState == WindowState.Maximized) SystemCommands.RestoreWindow(this);
        else SystemCommands.MaximizeWindow(this);
    }

    private void UpdateCaption()
    {
        var restore = WindowState == WindowState.Maximized;
        MaximizeButton.SetResourceReference(ContentControl.ContentProperty,
            restore ? "Design.icons.restore" : "Design.icons.maximize");
        MaximizeButton.ToolTip = restore ? "Restore" : "Maximize";
        System.Windows.Automation.AutomationProperties.SetName(MaximizeButton, (string)MaximizeButton.ToolTip);
    }

    private void RenderShortcuts(JsonElement bindings)
    {
        shortcuts.Clear();
        foreach (var binding in bindings.EnumerateArray())
        {
            var modifiers = ModifierKeys.None;
            if (Flag(binding, "ctrl")) modifiers |= ModifierKeys.Control;
            if (Flag(binding, "alt")) modifiers |= ModifierKeys.Alt;
            if (Flag(binding, "shift")) modifiers |= ModifierKeys.Shift;
            shortcuts.TryAdd((Text(binding, "key"), modifiers),
                new Shortcut(Text(binding, "id"), Flag(binding, "inText"), Flag(binding, "repeat"), Flag(binding, "inTerminal")));
        }
        UpdateTerminalTip();
    }

    private void ReportBrowserInput(bool inThread)
    {
        bool threadVisible = !SettingsPane.IsVisible && !CommanderOverlay.IsVisible && !ImageOverlay.IsVisible;
        Send("shell.browserInteraction", new { threadId = inThread && threadVisible ? headerKey : "" });
    }

    private void WindowKey(object sender, KeyEventArgs args)
    {
        ReportBrowserInput(ThreadContent.IsKeyboardFocusWithin);
        var key = args.Key == Key.System ? args.SystemKey : args.Key;
        if (dialogMenu is { } menu)
        {
            if (key == Key.Escape && Keyboard.Modifiers == ModifierKeys.None)
            {
                DismissDialogMenu();
                args.Handled = true;
            }
            else if (!menu.IsKeyboardFocusWithin)
            {
                menu.Focus();
                args.Handled = true;
            }
            return;
        }
        if (TopModal is { } modal)
        {
            if (modal.HandleTab(args)) return;
            if (!modal.IsKeyboardFocusWithin)
            {
                modal.Focus();
                args.Handled = true;
            }
            else modal.HandleEscape(args);
            return;
        }
        if (ImageOverlay.IsVisible)
        {
            if (key == Key.Escape)
            {
                ImageOverlay.CloseViewer();
                args.Handled = true;
            }
            else if (!ImageOverlay.IsKeyboardFocusWithin)
                args.Handled = true;
            return;
        }
        if (CommanderOverlay.IsVisible)
        {
            if (key == Key.Apps || key == Key.F10 && Keyboard.Modifiers == ModifierKeys.Shift)
            {
                args.Handled = true;
                return;
            }
            var commanderKey = Views.SettingsView.CanonicalKey(key, Keyboard.Modifiers) ?? key.ToString();
            if (!args.IsRepeat && shortcuts.TryGetValue((commanderKey, Keyboard.Modifiers), out var shortcut)
                && shortcut.Id == "commander")
            {
                OpenCommander(keyed: true);
                args.Handled = true;
            }
            return;
        }
        if (SettingsPane.SettingsMenuOpen || BrowserPane.IsRenamingTerminal || panelTabs?.IsRenamingTerminal == true) return;
        var logical = Views.SettingsView.CanonicalKey(key, Keyboard.Modifiers) ?? key.ToString();
        if (CycleFullscreenTabs(logical, Keyboard.Modifiers, args.IsRepeat))
        {
            args.Handled = true;
            return;
        }
        if (key == Key.F2 && Keyboard.Modifiers == ModifierKeys.None && !CommanderOverlay.IsVisible
            && (BrowserPane.RenameFocusedTab() || panelTabs?.RenameFocusedTab() == true))
        {
            args.Handled = true;
            return;
        }
        if (!TerminalFocused && !CommanderOverlay.IsVisible && (BrowserPane.IsKeyboardFocusWithin || Keyboard.FocusedElement is not (TextBoxBase or PasswordBox))
            && BrowserPane.FilesShortcut(key, Keyboard.Modifiers))
        {
            args.Handled = true;
            return;
        }
        if (SettingsPane.IsRecordingShortcut || BrowserPane.OwnsKeyboard ||
            (key == Key.F12 && BrowserPane.IsKeyboardFocusWithin && !TerminalFocused)) return;
        if (key == Key.Escape && Keyboard.Modifiers == ModifierKeys.None &&
            narrowSidebarOpen && !SidebarPane.SearchHasText)
        {
            CloseNarrowSidebar();
            args.Handled = true;
            return;
        }
        args.Handled = InvokeShortcut(logical, Keyboard.Modifiers, args.IsRepeat);
    }

    private void ChatBackgroundClicked(object sender, MouseButtonEventArgs args)
    {
        var source = args.OriginalSource as DependencyObject;
        if (TranscriptView.FindAncestor<TextBoxBase>(source) is not null ||
            TranscriptView.FindAncestor<ButtonBase>(source) is not null ||
            TranscriptView.FindAncestor<ScrollBar>(source) is not null)
            return;
        TranscriptPane.FocusBackground();
    }

    private void WindowMouse(object sender, MouseButtonEventArgs args)
    {
        ReportBrowserInput(ThreadContent.IsMouseOver);
        if (TopModal is not null || SettingsPane.IsRecordingShortcut || CommanderOverlay.IsVisible || ImageOverlay.IsVisible ||
            BrowserPane.IsMouseOver) return;
        var logical = args.ChangedButton switch
        {
            MouseButton.XButton1 => "MouseBack",
            MouseButton.XButton2 => "MouseForward",
            _ => null,
        };
        if (logical != null) args.Handled = InvokeShortcut(logical, ModifierKeys.None, false);
    }

    private bool InvokeShortcut(string key, ModifierKeys modifiers, bool repeat)
    {
        if (!shortcuts.TryGetValue((key, modifiers), out var shortcut)
            && ((modifiers & ModifierKeys.Shift) == 0
                || !shortcuts.TryGetValue((key, modifiers & ~ModifierKeys.Shift), out shortcut)))
            return false;
        var inText = TerminalFocused || Keyboard.FocusedElement is TextBoxBase or PasswordBox;
        if (shortcut.Id is "next-terminal" or "prev-terminal" && !TerminalFocused) return false;
        if (TerminalFocused ? !shortcut.InTerminal : inText && !shortcut.InText) return false;
        if (repeat && !shortcut.Repeat) return true;
        if (shortcut.Id == "commander")
        {
            OpenCommander(keyed: key is not "MouseBack" and not "MouseForward");
            return true;
        }
        if (!settingsOpen)
        {
            switch (shortcut.Id)
            {
                case "jump-to-bottom": TranscriptPane.JumpToBottom(); return true;
                case "prev-message": TranscriptPane.NavigatePrompt(-1); return true;
                case "next-message": TranscriptPane.NavigatePrompt(1); return true;
                case "search-threads" when NarrowWorkspace: Send("shell.focusSearch"); return true;
                case "toggle-sidebar" when NarrowWorkspace: ToggleNarrowSidebar(); return true;
            }
        }
        var approval = TranscriptPane.FocusedApproval;
        Send("shell.shortcut", new { id = shortcut.Id, inText, terminalFocus = TerminalFocused, card = approval?.ActionId, threadId = approval?.ThreadId });
        return true;
    }

    private static string Text(JsonElement element, string key) =>
        element.ValueKind == JsonValueKind.Object && element.TryGetProperty(key, out var value)
            && value.ValueKind == JsonValueKind.String ? value.GetString()! : "";

    private static bool Flag(JsonElement element, string key) =>
        element.ValueKind == JsonValueKind.Object && element.TryGetProperty(key, out var value)
            && value.ValueKind == JsonValueKind.True;
}
