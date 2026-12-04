using System.Globalization;
using System.IO;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Media;

namespace Yaac.WpfPreview;

public partial class MainWindow
{
    internal bool IsPreparingCapture => captureFile is not null;

    private void SaveCaptureAnchors(FrameworkElement root, string file, Size size)
    {
        var anchors = new Dictionary<string, object>();
        var regions = new Dictionary<string, double[]>();
        void Record(string id, Rect visual, bool hit = false, Rect? text = null, Rect? hitBounds = null)
        {
            if (visual.IsEmpty || visual.Width <= 0 || visual.Height <= 0) return;
            var fields = new Dictionary<string, double[]> { ["visual"] = RectValues(visual) };
            var hitRect = hitBounds ?? visual;
            if (hit && !hitRect.IsEmpty && hitRect.Width > 0 && hitRect.Height > 0)
                fields["hit"] = RectValues(hitRect);
            if (text is Rect bounds && !bounds.IsEmpty) fields["text"] = RectValues(bounds);
            anchors[id] = fields;
        }
        void Surface(string id, FrameworkElement control, bool hit = false, TextBlock? label = null)
        {
            if (!IsIncludedInCapture(control, root)) return;
            var bounds = Rect.Intersect(BoundsIn(control, root), new Rect(size));
            Record(id, bounds, hit, label is null ? null : TextBounds(label, root));
        }
        void Region(string id, FrameworkElement control)
        {
            if (!IsIncludedInCapture(control, root)) return;
            var bounds = Rect.Intersect(BoundsIn(control, root), new Rect(size));
            if (!bounds.IsEmpty) regions[id] = RectValues(bounds);
        }

        if (statusId is { } noticeId)
        {
            Surface($"window.notice.{noticeId}", StatusNotice, label: Status);
            Surface($"window.notice.{noticeId}.dismiss", DismissStatusNotice, true);
        }
        if (WslNotifications.Children.Count > 0)
        {
            Surface("wsl.notices", WslNotifications);
            foreach (var card in WslNotifications.Children.OfType<Border>())
            {
                Surface($"wsl.notice.{card.Tag}", card);
                foreach (var action in CaptureControls(card).OfType<Button>())
                    Surface(AutomationProperties.GetAutomationId(action), action, true);
            }
        }
        if (CaptureControls(ComposerPane).OfType<Button>().FirstOrDefault(element =>
                AutomationProperties.GetAutomationId(element) == "composer.notice.startWsl") is { } startWsl)
            Surface("composer.notice.startWsl", startWsl, true);

        Region("titlebar", CaptionActions);
        Surface("titlebar.close", CloseButton, true);
        Surface("titlebar.maximize", MaximizeButton, true);
        Surface("titlebar.minimize", MinimizeButton, true);
        Surface("titlebar.add-pane", CaptionAddPane, true);
        Surface("titlebar.update", CaptionUpdate, true);
        var sidebar = sidebarCollapsed ? (FrameworkElement)SidebarRail : SidebarPane;
        Surface("shell.sidebar", sidebar);
        Region("sidebar", sidebar);
        var workspaceBounds = BoundsIn(Workspace, root);
        var sidebarBounds = BoundsIn(sidebar, root);
        Record("shell.divider.sidebar", Rect.Intersect(new Rect(sidebarBounds.Right - 1, workspaceBounds.Top, 1, workspaceBounds.Height), new Rect(size)));
        if (IsIncludedInCapture(BrowserDivider, root) && CaptureDescendant<Border>(BrowserDivider, "DividerRule") is { } dividerRule)
        {
            var bounds = BoundsIn(dividerRule, root);
            if (IsIncludedInCapture(PaneCaptionRule, root)) bounds.Union(BoundsIn(PaneCaptionRule, root));
            Record("shell.divider.pane", Rect.Intersect(bounds, new Rect(size)));
        }
        bool useRailControls = sidebarCollapsed && !narrowSidebarOpen;
        if (narrowSidebarOpen)
        {
            Surface("sidebar.drawer", SidebarDrawerCard);
            Region("sidebar-drawer", SidebarDrawerCard);
        }
        if (useRailControls)
        {
            Surface("sidebar.bar.wordmark", RailWordmark, false, RailWordmark);
            Surface("sidebar.bar.expand", RailExpand, true);
            Surface("sidebar.bar.search", RailSearch, true);
        }
        else
        {
            Surface("sidebar.bar.wordmark", SidebarPane.Wordmark, false, SidebarPane.Wordmark);
            Surface("sidebar.bar.collapse", SidebarPane.CollapseButton, true);
            Surface("sidebar.bar.overflow", SidebarPane.NavigationOverflow, true);
        }
        Surface("sidebar.bar.back", useRailControls ? RailBack : SidebarPane.BackButton, true);
        Surface("sidebar.bar.forward", useRailControls ? RailForward : SidebarPane.ForwardButton, true);
        if (useRailControls && IsIncludedInCapture(RailNeeds, root))
            Record("sidebar.bar.needs", Rect.Intersect(BoundsIn(RailNeeds, root), new Rect(size)), true,
                Rect.Union(TextBounds(RailNeedsIcon, root), TextBounds(RailNeedsNumber, root)));
        else if (!useRailControls)
            Surface("sidebar.bar.needs", SidebarPane.NeedsButton, true);
        Surface("sidebar.bar.new", useRailControls ? RailNew : SidebarPane.NewButton, true);
        if (IsIncludedInCapture(SidebarPane.SearchSurface, root))
        {
            var bounds = BoundsIn(SidebarPane.SearchSurface, root);
            var editor = SidebarPane.SearchBox;
            var editorBounds = BoundsIn(editor, root);
            var field = new Rect(editorBounds.Left + editor.Padding.Left, editorBounds.Top,
                Math.Max(0, editorBounds.Width - editor.Padding.Left), editorBounds.Height);
            var text = editor.Text.Length == 0 ? SidebarPane.SearchPlaceholder.Text : editor.Text;
            Record("sidebar.search", bounds, true, MeasureCaptureText(editor, text, field));
            void SearchOption(string id, Button button)
            {
                if (!IsIncludedInCapture(button, root)) return;
                var buttonBounds = Rect.Intersect(BoundsIn(button, root), new Rect(size));
                var textBounds = MeasureCaptureText(button, button.Content?.ToString() ?? "", buttonBounds);
                textBounds.X += (buttonBounds.Width - textBounds.Width) / 2;
                Record(id, buttonBounds, true, textBounds);
            }
            SearchOption("sidebar.search.order", SidebarPane.OrderButton);
            SearchOption("sidebar.search.group", SidebarPane.GroupButton);
            Surface("sidebar.search.clear", SidebarPane.ClearSearch, true);
        }
        Surface("sidebar.footer.settings", useRailControls ? RailSettings : SidebarPane.SettingsButton, true,
            useRailControls ? RailSettingsIcon : SidebarPane.SettingsLabel);
        Surface("sidebar.footer.status", useRailControls ? RailUsage : SidebarPane.Usage, true);
        if (sidebarUsagePlate is { } status)
        {
            Surface("menu.surface.sidebar.usage", status);
            foreach (var element in CaptureControls(status))
            {
                var id = AutomationProperties.GetAutomationId(element);
                if (id.StartsWith("menu.header.sidebar.usage.", StringComparison.Ordinal) ||
                    id is "menu.item.shell.story" or "menu.item.status.components")
                    Surface(id, element, element is Button, CaptureDescendant<TextBlock>(element, "SidebarStatusLabel"));
            }
        }
        if (IsIncludedInCapture(SidebarPane, root))
        {
            var clip = BoundsIn(SidebarPane.ListHost, root);
            Surface("sidebar.list.viewport", SidebarPane.ListHost);
            Region("sidebar-list", SidebarPane.ListHost);
            if (CaptureDescendant<ScrollViewer>(SidebarPane.Threads, "ScrollViewer") is { } sidebarScroll
                && sidebarScroll.Template.FindName("PART_VerticalScrollBar", sidebarScroll) is ScrollBar { Visibility: Visibility.Visible } bar
                && bar.Template.FindName("PART_Track", bar) is Track track
                && CaptureDescendant<Border>(track.Thumb, "Grip") is { } grip)
            {
                anchors["sidebar.scroll"] = new
                {
                    visual = RectValues(BoundsIn(grip, root)),
                    hit = RectValues(BoundsIn(bar, root)),
                };
            }
            foreach (var element in CaptureControls(SidebarPane.ListHost))
            {
                var id = AutomationProperties.GetAutomationId(element);
                if ((!id.StartsWith("sidebar.row.", StringComparison.Ordinal) &&
                     !id.StartsWith("sidebar.group.", StringComparison.Ordinal)) || !IsIncludedInCapture(element, root))
                    continue;
                if (element.Name == "HeaderEye" && element is Button eye
                    && CaptureDescendant<Border>(eye, "EyeFace") is { } face)
                {
                    var glyph = CaptureDescendant<TextBlock>(eye, "EyeGlyph");
                    var number = CaptureDescendant<TextBlock>(eye, "EyeNumber");
                    var text = glyph is null ? Rect.Empty : TextBounds(glyph, root);
                    if (number is not null) text.Union(TextBounds(number, root));
                    Record(id, Rect.Intersect(BoundsIn(face, root), clip), true,
                        Rect.Intersect(text, clip), hitBounds: Rect.Intersect(BoundsIn(eye, root), clip));
                    continue;
                }
                var isCaption = id.EndsWith(".discovered.header", StringComparison.Ordinal);
                var label = CaptureDescendant<TextBlock>(element,
                    id.StartsWith("sidebar.row.", StringComparison.Ordinal) ? "Title" : isCaption ? "Status" : "HeaderInteractiveTitle");
                if (label is null || !IsIncludedInCapture(label, root))
                    label = CaptureDescendant<TextBlock>(element, "HeaderTitle");
                var toggle = CaptureDescendant<Button>(element, "Toggle");
                var eyeButton = CaptureDescendant<Button>(element, "HeaderEye");
                Rect? disclosureHit = toggle is not null && eyeButton is not null
                    && IsIncludedInCapture(toggle, root) && IsIncludedInCapture(eyeButton, root)
                    ? Rect.Intersect(BoundsIn(toggle, root), clip) : null;
                Record(id, Rect.Intersect(BoundsIn(element, root), clip), !isCaption,
                    label is null ? null : Rect.Intersect(TextBounds(label, root), clip), hitBounds: disclosureHit);
            }
        }
        Surface("thread.title", ThreadTitle, label: ThreadTitle);
        if (IsIncludedInCapture(ThreadSubtitle, root))
        {
            var bounds = Rect.Intersect(BoundsIn(ThreadSubtitle, root), new Rect(size));
            Record("thread.subtitle", bounds, text: bounds);
        }
        if (TranscriptPane.CaptureViewport is { } transcriptViewport && IsIncludedInCapture(transcriptViewport, root))
        {
            var host = BoundsIn(TranscriptPane, root);
            var content = BoundsIn(transcriptViewport, root);
            var view = new Rect(host.Left, content.Top, host.Width, content.Height);
            var hit = TranscriptPane.CaptureScrollbar is { } bar && IsIncludedInCapture(bar, root)
                ? Rect.Intersect(BoundsIn(bar, root), new Rect(size)) : (Rect?)null;
            Record("thread.transcript", Rect.Intersect(view, new Rect(size)), hit.HasValue, hitBounds: hit);
            Region("transcript.viewport", transcriptViewport);
        }
        else Surface("thread.transcript", TranscriptPane);
        if (IsIncludedInCapture(TranscriptPane.Latest, root))
        {
            var text = TextBounds(TranscriptPane.LatestLabel, root);
            if (TranscriptPane.LatestHint.Visibility == Visibility.Visible) text.Union(TextBounds(TranscriptPane.LatestHint, root));
            Record("transcript.jump", BoundsIn(TranscriptPane.Latest, root), true, text);
        }
        if (TranscriptPane.Timeline.Children.Count > 0) Surface("timeline", TranscriptPane.Timeline);
        foreach (var element in CaptureControls(TranscriptPane))
        {
            if (element is Views.TranscriptRowView { RequestCardForCapture: { } request }
                && IsIncludedInCapture(request.Plate, root))
            {
                var viewport = Rect.Intersect(BoundsIn(TranscriptPane.Rows, root), new Rect(size));
                Record("transcript.card." + request.Id, Rect.Intersect(BoundsIn(request.Plate, root), viewport));
            }
            var id = AutomationProperties.GetAutomationId(element);
            if (id == "timeline.tooltip" && element is FloatingPlate { Child: StackPanel body } && IsIncludedInCapture(element, root))
            {
                var text = Rect.Empty;
                foreach (var line in body.Children.OfType<TextBlock>()) text.Union(TextBounds(line, root));
                Record(id, BoundsIn(element, root), text: text);
            }
            else if (id.StartsWith("timeline.", StringComparison.Ordinal) || id.StartsWith("transcript.compaction.", StringComparison.Ordinal))
                Surface(id, element, element is Button, (element as Views.TranscriptRowView)?.CompactionCaptionForCapture);
            if (id.StartsWith("transcript.card.", StringComparison.Ordinal) && IsIncludedInCapture(element, root))
            {
                var clip = Rect.Intersect(BoundsIn(TranscriptPane.Rows, root), new Rect(size));
                var label = element as TextBlock ?? CaptureDescendant<TextBlock>(element, "AgentLabel")
                    ?? CaptureDescendant<TextBlock>(element, "ApprovalButtonLabel");
                var text = label is null ? (Rect?)null : TextBounds(label, root);
                if (id.EndsWith(".origin", StringComparison.Ordinal) && text is Rect originText)
                {
                    foreach (var name in new[] { "ApprovalOriginPrefix", "ApprovalOriginSuffix" })
                        if (CaptureDescendant<TextBlock>(element, name) is { } part)
                            originText.Union(TextBounds(part, root));
                    text = originText;
                }
                var visual = text.HasValue && (element is TextBlock || id.EndsWith(".origin", StringComparison.Ordinal))
                    ? text.Value : BoundsIn(element, root);
                Record(id, Rect.Intersect(visual, clip), element is Button,
                    text.HasValue ? Rect.Intersect(text.Value, clip) : null);
            }
            else if (id.StartsWith("transcript.agent.", StringComparison.Ordinal) ||
                id.StartsWith("transcript.row.", StringComparison.Ordinal) && id.Contains(".agent.", StringComparison.Ordinal))
                Surface(id, element, element is Button, id.EndsWith(".logo", StringComparison.Ordinal)
                    ? null : CaptureDescendant<TextBlock>(element, "AgentLabel"));
            else if (element is Views.TranscriptRowView && id.StartsWith("transcript.row.", StringComparison.Ordinal))
            {
                var viewport = Rect.Intersect(BoundsIn(TranscriptPane.Rows, root), new Rect(size));
                Record(id, Rect.Intersect(BoundsIn(element, root), viewport));
            }
            else if (id.StartsWith("transcript.row.", StringComparison.Ordinal) &&
                !id.EndsWith(".raw-trigger", StringComparison.Ordinal))
                Surface(id, element, !id.EndsWith(".raw", StringComparison.Ordinal));
        }
        Surface("composer", ComposerPane.EditorPlate);
        Surface("composer.editor", ComposerPane.Editor, true);
        Surface("composer.actions", ComposerPane.EditorActions);
        foreach (var button in ComposerPane.EditorActions.Children.OfType<Button>())
        {
            var id = AutomationProperties.GetAutomationId(button);
            if (id.Length > 0)
                Surface(id, button, button.IsEnabled);
        }
        Surface("composer.controls", ComposerPane.ControlActions);
        Surface("composer.controls.context", ComposerPane.ContextMeter, label: ComposerPane.ContextLabel);
        foreach (var button in CaptureControls(ComposerPane.ControlActions).OfType<Button>())
        {
            var id = AutomationProperties.GetAutomationId(button);
            if (id.StartsWith("composer.controls.", StringComparison.Ordinal))
                Surface(id, button, button.IsEnabled);
        }
        foreach (var button in CaptureControls(ComposerPane.CommandArea).OfType<Button>())
        {
            var id = AutomationProperties.GetAutomationId(button);
            if (id.StartsWith("composer.commands.", StringComparison.Ordinal))
                Surface(id, button, button.IsEnabled);
        }
        if (IsIncludedInCapture(CaptionAgents, root) || IsIncludedInCapture(RailAgents, root))
        {
            var trigger = IsIncludedInCapture(CaptionAgents, root) ? CaptionAgents : RailAgents;
            Surface("agents.compact", trigger, true, CaptureDescendant<TextBlock>(trigger, "CompactAgentsCount"));
        }
        Surface("agents.floating.pill", AgentsPane.Pill);
        Surface(AgentsPane.CompactCard ? "agents.compact.card" : "agents.floating.card", AgentsPane.Card);
        Surface("agents.dock-button", AgentsPane.DockButton, true);
        if (IsIncludedInCapture(AgentsPane.Docked, root))
        {
            var dock = BoundsIn(AgentsPane.Docked, root);
            if (IsIncludedInCapture(AgentsCaptionFill, root)) dock.Union(BoundsIn(AgentsCaptionFill, root));
            Record("agents.dock", Rect.Intersect(dock, new Rect(size)));
            if (IsIncludedInCapture(AgentsCaptionRule, root))
            {
                var rule = BoundsIn(AgentsCaptionRule, root);
                if (IsIncludedInCapture(DockSplitter, root) && CaptureDescendant<Border>(DockSplitter, "Rule") is { } bodyRule)
                    rule.Union(BoundsIn(bodyRule, root));
                Record("shell.divider.agents", Rect.Intersect(rule, new Rect(size)));
            }
        }
        Surface("agents.dock.resize", DockSplitter, true);
        for (int i = 0, rowIndex = 0; i < AgentsPane.PillItems.Items.Count; i++)
        {
            if (AgentsPane.PillItems.Items[i] is not Views.AgentsEntry { Kind: "pillRow" })
                continue;
            var anchor = $"agents.pill.row.{rowIndex++}";
            if (AgentsPane.PillItems.ItemContainerGenerator.ContainerFromIndex(i) is FrameworkElement row
                && CaptureDescendant<Button>(row, "PillRowButton") is { } button)
                Surface(anchor, button, true);
        }
        foreach (var element in CaptureControls(AgentsPane.Docked))
        {
            var id = AutomationProperties.GetAutomationId(element);
            if (element is Button { Name: "OpenRow", DataContext: Views.AgentsEntry agent }
                && IsIncludedInCapture(element, root))
            {
                var extent = Views.TranscriptView.FindAncestor<Border>(element) is { Name: "Row" } row ? row : element;
                var clip = new Rect(size);
                var label = CaptureDescendant<TextBlock>(element, "Title");
                Record("agents.row." + agent.CommandId, Rect.Intersect(BoundsIn(extent, root), clip),
                    element.IsEnabled, label is null ? null : TextBounds(label, root), Rect.Intersect(BoundsIn(element, root), clip));
            }
            else if (id.StartsWith("agents.", StringComparison.Ordinal))
                Surface(id, element, element is ButtonBase, element as TextBlock ?? CaptureDescendant<TextBlock>(element, "SectionText"));
        }
        Region("chat", ChatRegion);
        if (panelOpen && !panelMaximised && IsIncludedInCapture(BrowserChat, root))
        {
            var chat = BoundsIn(BrowserChat, root);
            chat.Height = Math.Max(0, BoundsIn(ChatRegion, root).Bottom - chat.Top);
            var extent = Rect.Intersect(chat, new Rect(size));
            if (!extent.IsEmpty) regions["chat-surface"] = RectValues(extent);
        }
        else Region("chat-surface", ChatWork);
        Region("composer", ComposerColumn);

        void Pane(Views.BrowserView pane, bool terminal)
        {
            if (!IsIncludedInCapture(pane, root)) return;
            Region(terminal ? "terminal-panel" : "side-pane", pane);
            var scope = terminal ? "terminal.panel" : "pane";
            void Tool(string id, Button button) => Surface(id, button, true, button.Content as TextBlock);
            Surface(scope + ".strip", pane.TabsBar);
            Tool(scope + ".add", pane.AddTabButton);
            Tool(scope + (terminal ? ".maximise" : ".fullscreen"), pane.Fullscreen);
            if (terminal) Tool(scope + ".hide", pane.PanelClose);
            else
            {
                foreach (var editor in CaptureControls(pane).OfType<Views.FilesEditor>())
                {
                    if (IsIncludedInCapture(editor, root))
                        editor.CaptureDiffAnchors(root, (id, visual, text) => Record(id, visual, text: text));
                    foreach (var bar in CaptureControls(editor).OfType<ScrollBar>())
                    {
                        if (bar.Maximum <= bar.Minimum || !IsIncludedInCapture(bar, root) ||
                            bar.Template?.FindName("PART_Track", bar) is not Track track ||
                            CaptureDescendant<Border>(track.Thumb, "Grip") is not { } grip) continue;
                        var id = bar.Orientation == Orientation.Vertical ? "pane.document.scrollbar"
                            : editor.IsRightColumn(bar) ? "pane.document.scrollbar.right" : "pane.document.scrollbar.left";
                        Record(id, BoundsIn(grip, root), true, hitBounds: BoundsIn(bar, root));
                    }
                }
                foreach (var control in new[] { pane.Back, pane.Forward, pane.Reload, pane.External, pane.Inspect, pane.MoreTools })
                {
                    var id = AutomationProperties.GetAutomationId(control);
                    if (id.Length > 0) Tool(id, control);
                }
                Surface("pane.browser.address", pane.AddressPlate, !pane.AddressField.IsReadOnly,
                    pane.AddressLabel.Text.Length > 0 ? pane.AddressLabel : null);
                Surface("pane.browser.servers", pane.LandingHeader, label: pane.LandingStatus);
                Surface(AutomationProperties.GetAutomationId(pane.ServerInfoRow), pane.ServerInfoRow, label: pane.ServerInfo);
                Surface("pane.browser.servers.start", pane.ServerStartRow, label: pane.ServerStart);
                foreach (var server in pane.PortList.Children.OfType<Button>())
                {
                    if (!IsIncludedInCapture(server, root)) continue;
                    var portViewport = BoundsIn(pane.PortScroll, root);
                    var title = CaptureDescendant<TextBlock>(server, "ServerTitle");
                    var caption = CaptureDescendant<TextBlock>(server, "ServerDetail");
                    var text = title is null ? Rect.Empty : TextBounds(title, root);
                    if (caption is not null) text.Union(TextBounds(caption, root));
                    Record(AutomationProperties.GetAutomationId(server), Rect.Intersect(BoundsIn(server, root), portViewport),
                        true, Rect.Intersect(text, portViewport));
                }
                foreach (var element in CaptureControls(pane))
                {
                    var id = AutomationProperties.GetAutomationId(element);
                    if (id.StartsWith("pane.files.row.", StringComparison.Ordinal) &&
                        element is Border && IsIncludedInCapture(element, root))
                    {
                        var row = Rect.Intersect(BoundsIn(element, root), new Rect(size));
                        var hit = row;
                        if (!hit.IsEmpty && CaptureDescendant<Button>(element, "FileGitAction") is { } git &&
                            IsIncludedInCapture(git, root))
                            hit.Width = Math.Max(0, BoundsIn(git, root).Left - hit.Left);
                        var label = CaptureDescendant<TextBlock>(element, "FileRowLabel");
                        Record(id, row, true, label is null ? null : TextBounds(label, root), hitBounds: hit);
                    }
                    else if (id.StartsWith("pane.files.", StringComparison.Ordinal) ||
                        id.StartsWith("pane.diff.", StringComparison.Ordinal) ||
                        id == "pane.document.reload")
                        Surface(id, element, element.IsEnabled, (element as ButtonBase)?.Content as TextBlock);
                }
            }
            foreach (var element in CaptureControls(pane))
            {
                var id = AutomationProperties.GetAutomationId(element);
                if (!id.StartsWith("terminal.", StringComparison.Ordinal) ||
                    id.StartsWith("terminal.panel.", StringComparison.Ordinal) || id == "terminal.grid")
                    continue;
                if (element is TextBox query && IsIncludedInCapture(query, root))
                {
                    var bounds = BoundsIn(query, root);
                    var left = query.BorderThickness.Left + query.Padding.Left;
                    var right = query.BorderThickness.Right + query.Padding.Right;
                    var field = new Rect(bounds.Left + left, bounds.Top, Math.Max(0, bounds.Width - left - right), bounds.Height);
                    Record(id, bounds, true, query.Text.Length == 0 ? null : MeasureCaptureText(query, query.Text, field));
                    continue;
                }
                var label = element as TextBlock ?? (element as ButtonBase)?.Content as TextBlock
                    ?? CaptureDescendant<TextBlock>(element, "TerminalLabel");
                Surface(id, element, element is ButtonBase, label);
            }
            var clip = BoundsIn(pane.TabScroll, root);
            var tabScrollbar = pane.TabScrollbar;
            if (tabScrollbar.Visibility == Visibility.Visible &&
                tabScrollbar.Template.FindName("PART_Track", tabScrollbar) is Track tabTrack &&
                CaptureDescendant<Border>(tabTrack.Thumb, "Grip") is { } tabGrip)
                Record(scope + ".tabs.scroll", BoundsIn(tabGrip, root), true, null, hitBounds: BoundsIn(tabScrollbar, root));
            foreach (var element in CaptureControls(pane.TabStrip))
            {
                var id = AutomationProperties.GetAutomationId(element);
                if (!id.StartsWith(scope + ".tab.", StringComparison.Ordinal) || !IsIncludedInCapture(element, root)) continue;
                var label = CaptureDescendant<TextBlock>(element, "PaneTabLabel");
                if (element is Button close && close.Content is TextBlock glyph) label = glyph;
                var pick = CaptureDescendant<Button>(element, "PaneTabPick");
                Record(id, Rect.Intersect(BoundsIn(element, root), clip), true,
                    label is null ? null : Rect.Intersect(TextBounds(label, root), clip),
                    hitBounds: pick is null ? null : Rect.Intersect(BoundsIn(pick, root), clip));
            }
        }
        Pane(BrowserPane, terminal: false);
        if (panelTabs is not null) Pane(panelTabs, terminal: true);

        if (settingsOpen)
        {
            Region("settings", SettingsPane);
            var scroller = SettingsPane.Scroller;
            var viewport = scroller.Template?.FindName("PART_ScrollContentPresenter", scroller) as FrameworkElement;
            if (scroller.ScrollableHeight > 0.5 &&
                scroller.Template?.FindName("PART_VerticalScrollBar", scroller) is ScrollBar { Visibility: Visibility.Visible } scrollbar &&
                scrollbar.Template.FindName("PART_Track", scrollbar) is Track scrollTrack &&
                CaptureDescendant<Border>(scrollTrack.Thumb, "Grip") is { } grip)
                Record("settings.scroll", BoundsIn(grip, root), true, hitBounds: BoundsIn(scrollbar, root));
            foreach (var control in CaptureControls(SettingsPane))
            {
                var id = AutomationProperties.GetAutomationId(control);
                if (!IsIncludedInCapture(control, SettingsPane) ||
                    !id.StartsWith("settings.", StringComparison.Ordinal) &&
                    !id.StartsWith("menu.", StringComparison.Ordinal)) continue;
                var label = control is ListBox ? null : control as TextBlock ?? CaptureDescendant<TextBlock>(control, "SettingsMenuLabel")
                    ?? CaptureDescendant<TextBlock>(control, "CompactBackLabel")
                    ?? CaptureDescendant<TextBlock>(control, "WideBackLabel")
                    ?? CaptureDescendant<TextBlock>(control, "SettingName");
                if (control is Border && id.StartsWith("settings.flow.", StringComparison.Ordinal) && id.Count(ch => ch == '.') == 2)
                    label = null;
                var clip = new Rect(size);
                if (viewport is not null && viewport.IsAncestorOf(control))
                    clip = Rect.Intersect(clip, BoundsIn(viewport, root));
                if (id.StartsWith("menu.item.settings.", StringComparison.Ordinal) &&
                    Views.TranscriptView.FindAncestor<ListBox>(control) is { } owner &&
                    CaptureDescendant<ScrollViewer>(owner, "ScrollViewer") is { } menuScroll &&
                    menuScroll.Template.FindName("PART_ScrollContentPresenter", menuScroll) is FrameworkElement menuViewport)
                    clip.Intersect(BoundsIn(menuViewport, root));
                if (id.StartsWith("menu.surface.settings.", StringComparison.Ordinal) && control is ListBox choiceMenu &&
                    CaptureDescendant<ScrollViewer>(choiceMenu, "ScrollViewer") is { ScrollableHeight: > 0 } choiceScroll &&
                    choiceScroll.Template.FindName("PART_VerticalScrollBar", choiceScroll) is ScrollBar { Visibility: Visibility.Visible } choiceBar &&
                    choiceBar.Template.FindName("PART_Track", choiceBar) is Track choiceTrack &&
                    CaptureDescendant<Border>(choiceTrack.Thumb, "Grip") is { } choiceGrip)
                    Record("menu.scroll", BoundsIn(choiceGrip, root), true, hitBounds: BoundsIn(choiceBar, root));
                var controlBounds = BoundsIn(control, root);
                if (control.Tag is string tag && tag == "settings-label-column" && label?.Parent is FrameworkElement column)
                {
                    controlBounds.Width = BoundsIn(column, root).Width;
                    if (CaptureDescendant<TextBlock>(control, "SettingName") is { } name && name.Parent is Panel stack)
                        controlBounds.Height = Math.Min(controlBounds.Height, stack.Children.OfType<TextBlock>()
                            .Where(block => block.Visibility == Visibility.Visible).Sum(block => block.ActualHeight) + 2 * DesignResources.Number("row.padY"));
                }
                if (CaptureDescendant<Border>(control, "AppearanceSample") is { } appearanceSample)
                    controlBounds.Height = Math.Max(0, BoundsIn(appearanceSample, root).Top - controlBounds.Top);
                var bounds = Rect.Intersect(controlBounds, clip);
                var visual = control is CheckBox && CaptureDescendant<Border>(control, "Track") is { } track
                    ? Rect.Intersect(BoundsIn(track, root), clip) : bounds;
                var labelButton = CaptureDescendant<Button>(control, "SettingNameAction");
                var text = label is null ? (Rect?)null : TextBounds(label, root);
                if (control is TextBox { Name: "SettingsFactValue" } fact && FactTextBounds(fact, root) is { } factText)
                {
                    text = factText;
                    visual = Rect.Intersect(factText, clip);
                }
                if (text is Rect ink && label?.TextAlignment == TextAlignment.Right)
                    text = new Rect(BoundsIn(label, root).Right - ink.Width, ink.Y, ink.Width, ink.Height);
                Record(id, visual, control is ButtonBase or ListBoxItem or TextBox { IsReadOnly: false } or PasswordBox || labelButton is not null,
                    text is Rect measured ? Rect.Intersect(clip, measured) : null,
                    hitBounds: labelButton is null ? bounds : Rect.Intersect(BoundsIn(labelButton, root), clip));
            }
        }
        if (sidebarUsagePlate is null && dialogMenu is { } menu)
        {
            var id = AutomationProperties.GetAutomationId(menu);
            Surface(id, menu);
            foreach (var item in CaptureControls(menu).OfType<ListBoxItem>())
            {
                var itemId = AutomationProperties.GetAutomationId(item);
                var label = CaptureDescendant<TextBlock>(item, "DialogMenuLabel");
                if (id == "menu.surface.timeline.group" && !item.IsEnabled && item.Content is TextBlock section)
                    Surface("menu.header.timeline.group.prompts", item, false, section);
                else Surface(itemId, item, item.IsEnabled, label);
            }
        }
        if (TopModal is { } dialog)
        {
            var id = AutomationProperties.GetAutomationId(dialog);
            Record(id, BoundsIn(dialog, root));
            if (CaptureDescendant<TextBlock>(dialog, "Heading") is { } title)
                Record(id + ".title", BoundsIn(title, root), text: title.TextWrapping != TextWrapping.NoWrap
                    && title.ActualHeight > TextBounds(title, root).Height
                    ? BoundsIn(title, root) : TextBounds(title, root));
            foreach (var control in CaptureControls(dialog))
            {
                var anchor = AutomationProperties.GetAutomationId(control);
                if (!anchor.StartsWith(id + ".", StringComparison.Ordinal) || !IsIncludedInCapture(control, root))
                    continue;
                if ((anchor == "dialog.paste.field.dont_ask" || anchor == "dialog.fork.field.keep_children") && control is CheckBox &&
                    CaptureDescendant<Border>(control, "CheckBoxFace") is { } face)
                {
                    var label = CaptureDescendant<TextBlock>(control, "ActionLabel");
                    Record(anchor, BoundsIn(face, root), true, label is null ? null : TextBounds(label, root),
                        hitBounds: BoundsIn(control, root));
                }
                else if (ReferenceEquals(dialog, inboxSurface))
                {
                    var clip = new Rect(size);
                    if (Views.TranscriptView.FindAncestor<ScrollViewer>(control) is { } viewport)
                        clip.Intersect(BoundsIn(viewport, root));
                    var bounds = Rect.Intersect(BoundsIn(control, root), clip);
                    var hit = bounds;
                    var label = control as TextBlock ?? CaptureDescendant<TextBlock>(control, "ActionLabel")
                        ?? CaptureDescendant<TextBlock>(control, "InboxLabel");
                    Rect? ink = label is null ? null : TextBounds(label, root);
                    if (control is ScrollViewer actions && anchor == "dialog.inbox.actions.scroll")
                    {
                        if (actions.Template.FindName("PART_VerticalScrollBar", actions) is ScrollBar { Visibility: Visibility.Visible } scrollbar &&
                            CaptureDescendant<Border>(scrollbar, "Grip") is { } grip && IsIncludedInCapture(grip, root))
                            Record(anchor, BoundsIn(grip, root), true, hitBounds: BoundsIn(scrollbar, root));
                        continue;
                    }
                    if (control is TextBox or PasswordBox && CaptureDescendant<ScrollViewer>(control, "PART_ContentHost") is { } editor)
                    {
                        var content = editor.Template.FindName("PART_ScrollContentPresenter", editor) as FrameworkElement;
                        hit = BoundsIn(content ?? editor, root);
                        if (control is TextBox { Text.Length: > 0, AcceptsReturn: false } box)
                        {
                            var start = box.GetRectFromCharacterIndex(0);
                            var origin = start.IsEmpty ? hit.Left : box.TranslatePoint(start.TopLeft, root).X;
                            ink = MeasureCaptureText(box, box.Text,
                                new Rect(origin, hit.Top, Math.Max(0, hit.Right - origin), hit.Height));
                        }
                        else if (VisualTreeHelper.GetParent(control) is Grid plate &&
                            CaptureDescendant<TextBlock>(plate, "InboxHint") is { IsVisible: true, Text.Length: > 0 } hint)
                            ink = TextBounds(hint, root);
                    }
                    else if (control is Slider && VisualTreeHelper.GetParent(control) is Panel sliderRow
                        && CaptureDescendant<TextBox>(sliderRow, "InboxSliderReadout") is { } readout)
                    {
                        var readoutBounds = BoundsIn(readout, root);
                        bounds.Union(readoutBounds);
                        hit = bounds;
                        ink = MeasureCaptureText(readout, readout.Text, readoutBounds);
                    }
                    else if (control is RadioButton or CheckBox && control is ContentControl { Content: FrameworkElement content })
                    {
                        var text = content as TextBlock ?? CaptureControls(content).OfType<TextBlock>().FirstOrDefault();
                        if (text is not null) ink = TextBounds(text, root);
                    }
                    var measuredInk = ink is { } measured ? Rect.Intersect(measured, clip) : (Rect?)null;
                    Record(anchor, control is TextBlock && measuredInk is { } textBounds ? textBounds : Rect.Intersect(bounds, clip),
                        control is Control { IsEnabled: true }, measuredInk, Rect.Intersect(hit, clip));
                }
                else if (anchor.EndsWith(".reveal", StringComparison.Ordinal))
                {
                    var bounds = Rect.Intersect(BoundsIn(control, root), new Rect(size));
                    if (Views.TranscriptView.FindAncestor<ScrollViewer>(control) is { } scroller &&
                        scroller.Template.FindName("PART_ScrollContentPresenter", scroller) is FrameworkElement viewport)
                        bounds.Intersect(BoundsIn(viewport, root));
                    Record(anchor, bounds);
                }
                else Surface(anchor, control, true, CaptureDescendant<TextBlock>(control, "ActionLabel"));
            }
        }
        else if (CommanderOverlay.Visibility == Visibility.Visible)
        {
            Record("commander", BoundsIn(CommanderCard, root));
            var query = BoundsIn(CommanderQuery, root);
            var queryText = CommanderQuery.Text.Length > 0
                ? MeasureCaptureText(CommanderQuery, CommanderQuery.Text, query)
                : TextBounds(CommanderPlaceholder, root);
            Record("commander.query", query, true, queryText);
            if (CommanderBack.Visibility == Visibility.Visible)
            {
                var glyph = CaptureDescendant<TextBlock>(CommanderBack, "BackGlyph");
                var label = CaptureDescendant<TextBlock>(CommanderBack, "BackLabel");
                var text = label is null ? Rect.Empty : TextBounds(label, root);
                if (glyph is not null && !text.IsEmpty) text.Union(TextBounds(glyph, root));
                Record("commander.back", BoundsIn(CommanderBack, root), true, text);
            }

            var scroll = CommanderRows.Template.FindName("ResultsViewport", CommanderRows) as ScrollViewer;
            if (scroll?.Template.FindName("PART_ScrollContentPresenter", scroll) is ScrollContentPresenter viewport)
            {
                var clip = BoundsIn(viewport, root);
                foreach (var item in CommanderRows.Items.OfType<ListBoxItem>())
                {
                    var id = AutomationProperties.GetAutomationId(item);
                    var visible = Rect.Intersect(BoundsIn(item, root), clip);
                    if (visible.IsEmpty || visible.Height <= 0) continue;
                    var label = CaptureDescendant<TextBlock>(item, "Title");
                    var text = label is null ? Rect.Empty : Rect.Intersect(visible, TextBounds(label, root));
                    Record(id, id == "commander.empty" ? text : visible, item.Tag is string, text);
                    if (CaptureDescendant<TextBlock>(item, "Trailing") is { } trailing)
                    {
                        var ink = Rect.Intersect(visible, TextBounds(trailing, root));
                        Record(id + ".shortcut", ink, text: ink);
                    }
                }
                if (scroll.Template.FindName("PART_VerticalScrollBar", scroll) is ScrollBar { Visibility: Visibility.Visible } bar
                    && bar.Template.FindName("PART_Track", bar) is Track track
                    && CaptureDescendant<Border>(track.Thumb, "Grip") is { } grip)
                {
                    anchors["commander.scroll"] = new
                    {
                        visual = RectValues(BoundsIn(grip, root)),
                        hit = RectValues(BoundsIn(bar, root)),
                    };
                }
            }

        }

        if (anchors.Count == 0) return;
        File.WriteAllText(Path.ChangeExtension(file, ".anchors.json"), JsonSerializer.Serialize(new
        {
            viewport = new[] { size.Width, size.Height }, anchors, regions,
        }, new JsonSerializerOptions { WriteIndented = true }));
    }

    private static Rect BoundsIn(FrameworkElement control, Visual root) =>
        control.TransformToAncestor(root).TransformBounds(new Rect(control.RenderSize));

    private static bool IsIncludedInCapture(FrameworkElement control, Visual root)
    {
        for (DependencyObject? current = control; current != root; current = VisualTreeHelper.GetParent(current))
        {
            if (current is null || current is UIElement { Visibility: not Visibility.Visible }) return false;
        }
        return true;
    }

    private static Rect TextBounds(TextBlock text, Visual root) =>
        MeasureCaptureText(text, text.Text, BoundsIn(text, root));

    private static Rect? FactTextBounds(TextBox fact, Visual root)
    {
        var content = Rect.Empty;
        for (int line = 0; line < fact.LineCount; line++)
        {
            var start = fact.GetCharacterIndexFromLineIndex(line);
            var end = Math.Min(fact.Text.Length, start + fact.GetLineLength(line));
            if (start < 0 || end <= start) continue;
            var leading = fact.GetRectFromCharacterIndex(start);
            var trailing = fact.GetRectFromCharacterIndex(end - 1, trailingEdge: true);
            content.Union(leading);
            content.Union(trailing);
        }
        return content.IsEmpty ? null : fact.TransformToAncestor(root).TransformBounds(content);
    }

    private static Rect MeasureCaptureText(FrameworkElement owner, string text, Rect bounds)
    {
        var style = owner is TextBlock label
            ? new Typeface(label.FontFamily, label.FontStyle, label.FontWeight, label.FontStretch)
            : new Typeface(((Control)owner).FontFamily, FontStyles.Normal, FontWeights.Normal, FontStretches.Normal);
        double size = owner is TextBlock block ? block.FontSize : ((Control)owner).FontSize;
        var runs = owner is TextBlock { Name: "Trailing" } or TextBlock { Tag: "keyboard-shortcut" }
            ? ((TextBlock)owner).Inlines.OfType<System.Windows.Documents.Run>().Where(run => run.Text.Length > 0).ToArray() : [];
        if (runs.Length > 0) text = string.Concat(runs.Select(run => run.Text));
        var format = new FormattedText(text, CultureInfo.CurrentUICulture, owner.FlowDirection,
            style, size, Brushes.Black, VisualTreeHelper.GetDpi(owner).PixelsPerDip);
        int offset = 0;
        foreach (var run in runs)
        {
            format.SetFontFamily(run.FontFamily, offset, run.Text.Length);
            offset += run.Text.Length;
        }
        return new Rect(bounds.Left, bounds.Top + (bounds.Height - format.Height) / 2,
            Math.Min(format.Width, bounds.Width), format.Height);
    }

    private static double[] RectValues(Rect rect) => [rect.X, rect.Y, rect.Width, rect.Height];

    private static IEnumerable<FrameworkElement> CaptureControls(DependencyObject root)
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(root); ++i)
        {
            var child = VisualTreeHelper.GetChild(root, i);
            if (child is FrameworkElement element) yield return element;
            foreach (var descendant in CaptureControls(child)) yield return descendant;
        }
    }

    private static T? CaptureDescendant<T>(DependencyObject root, string name) where T : FrameworkElement
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(root); ++i)
        {
            var child = VisualTreeHelper.GetChild(root, i);
            if (child is T element && element.Name == name) return element;
            if (CaptureDescendant<T>(child, name) is { } match) return match;
        }
        return null;
    }
}
