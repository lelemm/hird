using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;

namespace Yaac.WpfPreview.Views;

public partial class BrowserView
{
    private readonly Dictionary<ulong, long> terminalBells = new();
    private readonly List<Button> tabFocus = [];
    private readonly DispatcherTimer tabScrollLinger = new();
    private bool updatingTabScrollbar;
    private bool forceTabScrollbar;

    private void TabStripKeyDown(object sender, KeyEventArgs args)
    {
        if (Keyboard.Modifiers != ModifierKeys.None || tabFocus.Count == 0 || IsRenamingTerminal) return;
        var focused = Keyboard.FocusedElement is DependencyObject element
            ? TranscriptView.FindAncestor<Border>(element) : null;
        var at = tabFocus.FindIndex(button => button.IsKeyboardFocused ||
            focused is not null && ReferenceEquals(TranscriptView.FindAncestor<Border>(button), focused));
        var index = args.Key switch
        {
            Key.Left => at <= 0 ? tabFocus.Count - 1 : at - 1,
            Key.Right => (at + 1) % tabFocus.Count,
            Key.Home => 0,
            Key.End => tabFocus.Count - 1,
            _ => -1,
        };
        if (index < 0) return;
        var tab = tabFocus[index];
        tab.Focus();
        tab.BringIntoView();
        args.Handled = true;
    }

    private void RenderTabs(JsonElement tabs, string reason)
    {
        var signature = JsonSerializer.Serialize(new { thread, active, full, chat, chatTitle, chatLogo, chatLogoColor, chatMarked, chatTone,
            reason, filesReason, terminalReason, tabs = tabs.EnumerateArray().Select(t => new[] { Text(t, "title"), Text(t, "kind"),
                Text(t, "url"), Text(t, "agentLogo"), Text(t, "agentLogoColor"), Text(t, "path"), Text(t, "mark"), t.Value("bell").ToString(), Flag(t, "unread").ToString(),
                t.GetProperty("id").ToString(), Flag(t, "loading").ToString(), Flag(t, "artifact").ToString() }) });
        if (signature == tabSignature) return;
        tabSignature = signature;
        object? focused = TabStrip.IsKeyboardFocusWithin && Keyboard.FocusedElement is Button old ? old.Tag : null;
        var ids = tabs.EnumerateArray().Select(t => t.GetProperty("id").GetUInt64()).ToHashSet();
        if (rename is { } edit && (edit.Thread != thread || !ids.Contains(edit.Title.Tab)
            || edit.Title.Selected != (!chat && edit.Title.Tab == active))) EndRename(false, false);
        renameTabs.Clear();
        tabFocus.Clear();
        // Keep the live TextBox parented. Recreating it would interrupt IME composition
        // and reset its selection whenever an OSC title or an unread marker changed.
        if (rename == null) TabStrip.Children.Clear();
        else
            for (int i = TabStrip.Children.Count - 1; i >= 0; i--)
                if (TabStrip.Children[i] != rename.Title.Row) TabStrip.Children.RemoveAt(i);
        int position = 0;
        selectedTab = null;
        foreach (var id in terminalBells.Keys.Where(id => !ids.Contains(id)).ToArray()) terminalBells.Remove(id);
        foreach (var id in icons.Keys.Where(id => !ids.Contains(id)).ToArray()) icons.Remove(id);
        if (full) AddTab(null, chatTitle.Length == 0 ? "Chat" : chatTitle, default, chat);
        foreach (var tab in tabs.EnumerateArray())
        {
            var id = tab.GetProperty("id").GetUInt64();
            var title = Text(tab, "title");
            if (title.Length == 0) title = Text(tab, "url");
            AddTab(id, title.Length == 0 ? "New tab" : title, tab, !chat && active == id);
        }
        AddTabButton.IsEnabled = reason.Length == 0 || filesReason.Length == 0 || terminalReason.Length == 0;
        AddTabButton.ToolTip = AddTabButton.IsEnabled ? (IsTerminalPanel ? "New terminal" : "New tab") : reason;
        SizeTabs();

        void AddTab(ulong? id, string title, JsonElement tab, bool selected)
        {
            if (rename?.Title is { } existing && existing.Tab == id)
            {
                existing.Label.Text = title;
                existing.Pick.ToolTip = TerminalTitleTip(tab, title);
                renameTabs[existing.Tab] = existing;
                tabFocus.Add(existing.Pick);
                if (selected) selectedTab = existing.Row;
                position++;
                return;
            }
            var hit = DesignResources.Number("row.iconHit");
            var row = new Border { ClipToBounds = true, Height = DesignResources.Number("row.one"),
                VerticalAlignment = VerticalAlignment.Center };
            var anchor = (IsTerminalPanel ? "terminal.panel" : "pane") + ".tab." + (id?.ToString() ?? "chat");
            AutomationProperties.SetAutomationId(row, anchor);
            row.SetResourceReference(Border.CornerRadiusProperty, "Design.radius.control.corners");
            var body = new Grid();
            row.Child = body;
            var close = new Button { VerticalAlignment = VerticalAlignment.Center, HorizontalAlignment = HorizontalAlignment.Right };
            Panel.SetZIndex(close, 1);
            close.Tag = (id, true);
            PaneIcon.Set(close, "Close", strip: true);
            AutomationProperties.SetName(close, $"Close {title}");
            AutomationProperties.SetAutomationId(close, anchor + ".close");
            close.ToolTip = $"Close {title} (middle-click tab)";
            if (id is ulong value)
            {
                close.Click += (_, _) => SendFor(value, "close");
                row.PreviewMouseDown += (_, e) =>
                {
                    if (e.ChangedButton != MouseButton.Middle) return;
                    SendFor(value, "close");
                    e.Handled = true;
                };
                body.Children.Add(close);
            }
            var label = new DockPanel();
            var slotWidth = DesignResources.Number("row.slot");
            var icon = new Grid { Width = slotWidth, Height = slotWidth,
                Margin = new Thickness(0, 0, DesignResources.Number("row.gap"), 0) };
            FrameworkElement glyph = id is null && chatLogo.Length > 0 ? Logo(chatLogo, chatLogoColor) :
                id is null ? PaneIcon.Draw("Chat") : Text(tab, "kind") switch
                {
                    "terminal" => PaneIcon.Draw("Terminal"),
                    "files" => PaneIcon.Draw("Files"), "file" => PaneIcon.Draw("File"),
                    "diff" => GitMark(Text(tab, "mark")),
                    _ when Flag(tab, "loading") => new RunningSpinner(),
                    _ when Flag(tab, "artifact") => PaneIcon.Draw("File"),
                    _ when icons.TryGetValue(id.Value, out var image) => new Image { Source = image },
                    _ => PaneIcon.Draw("Browser"),
                };
            icon.Children.Add(glyph);
            if (id is ulong termId && Text(tab, "kind") == "terminal")
            {
                var counter = tab.Value("bell");
                long bells = counter.ValueKind == JsonValueKind.Number ? counter.GetInt64() : 0;
                terminalBells.TryGetValue(termId, out long previous);
                terminalBells[termId] = bells;
                if (bells > previous)
                {
                    var flash = new Border { Background = Palette.Brush("YaacWarning"), CornerRadius = new CornerRadius(4) };
                    icon.Children.Add(flash);
                    flash.BeginAnimation(OpacityProperty, new System.Windows.Media.Animation.DoubleAnimation(
                        .85, 0, TimeSpan.FromMilliseconds(280)));
                }
                if (!selected && Flag(tab, "unread"))
                    icon.Children.Add(new Border { Width = 6, Height = 6, CornerRadius = new CornerRadius(3),
                        HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Bottom,
                        Background = Palette.Brush("YaacUnread") });
            }
            if (id is null && chatMarked)
                icon.Children.Add(new Border { Width = 9, Height = 9, CornerRadius = new CornerRadius(5),
                    Child = chatTone == "running" ? new RunningSpinner() : null,
                    HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Bottom,
                    Background = Palette.Brush(chatTone == "needsYou" ? "YaacFailure" : chatTone == "running" ? "YaacPanel" : "YaacUnread") });
            if (Text(tab, "agentLogo") is { Length: > 0 } path)
            {
                var mark = Logo(path, Text(tab, "agentLogoColor"));
                icon.Children.Add(new Border { Child = mark, Width = 10, Height = 10,
                    Background = Palette.Brush("YaacPanel"), HorizontalAlignment = HorizontalAlignment.Right,
                    VerticalAlignment = VerticalAlignment.Bottom });
            }
            label.Children.Add(icon);
            var caption = new TextBlock { Name = "PaneTabLabel", Text = title, TextTrimming = TextTrimming.CharacterEllipsis,
                Foreground = Palette.Brush(selected ? "YaacText" : "YaacMuted"), VerticalAlignment = VerticalAlignment.Center,
                FontWeight = selected ? FontWeights.Bold : FontWeights.Normal };
            label.Children.Add(caption);
            var pick = QuietButton(label, title);
            pick.Name = "PaneTabPick";
            var pad = DesignResources.Number("row.padX");
            var tail = selected && id.HasValue ? DesignResources.Number("space.s") : pad;
            pick.Padding = new Thickness(pad, 0, tail, 0);
            pick.Tag = (id, false);
            pick.HorizontalContentAlignment = HorizontalAlignment.Stretch;
            pick.SetResourceReference(FontSizeProperty, "Design.type.ui.size");
            tabFocus.Add(pick);
            var closeSpace = selected && id.HasValue ? hit : 0;
            pick.Margin = new Thickness(0, 0, closeSpace, 0);
            if (Text(tab, "path") is { Length: > 0 } filePath) pick.ToolTip = filePath;
            if (Text(tab, "kind") == "terminal")
                pick.ToolTip = TerminalTitleTip(tab, title);
            if (Text(tab, "agentLogo").Length > 0)
            {
                pick.ToolTip = $"{title} · Agent is using this tab";
                AutomationProperties.SetItemStatus(pick, "Agent is using this tab");
            }
            pick.Click += (_, _) =>
            {
                if (id is ulong page) SendFor(page, "select");
                else Command?.Invoke("browser.chat", new { thread });
            };
            if (id is ulong terminalId && Text(tab, "kind") == "terminal")
            {
                var slot = new Grid();
                pick.Margin = new Thickness();
                slot.Margin = new Thickness(0, 0, closeSpace, 0);
                slot.Children.Add(pick);
                body.Children.Add(slot);
                var terminalTitle = new TerminalTitle(terminalId, selected, row, slot, pick, caption);
                renameTabs[terminalId] = terminalTitle;
                pick.PreviewMouseDoubleClick += (_, e) =>
                {
                    if (e.ChangedButton != MouseButton.Left) return;
                    e.Handled = true;
                    BeginRename(terminalTitle);
                };
            }
            else body.Children.Add(pick);
            if (id is ulong openedId)
            {
                var menu = tab.Value("tabMenu");
                var scope = thread;
                if (menu.ValueKind == JsonValueKind.Array)
                {
                    bool OpenMenu(Point? at)
                    {
                        if (Window.GetWindow(this) is not MainWindow owner || owner.Content is not FrameworkElement root)
                            return false;
                        owner.OpenDialogMenu(pick, "terminal.tab", menu, choice =>
                        {
                            if (scope != thread || !renameTabs.TryGetValue(openedId, out var current)) return;
                            if (choice == "terminal.tab.rename") BeginRename(current);
                            else if (choice == "terminal.tab.close") SendFor(openedId, "close");
                            else if (menu.Elements().FirstOrDefault(item => Text(item, "id") == choice)
                                .Value("shell").OptionalText() is { } shell)
                                Command?.Invoke("terminal.panelNew", new { thread, shell });
                        }, at is Point position ? row.TranslatePoint(position, root) : null, leadingCheck: false);
                        return true;
                    }
                    row.PreviewMouseRightButtonUp += (_, e) => e.Handled = OpenMenu(e.GetPosition(row));
                    pick.PreviewKeyDown += (_, e) =>
                    {
                        var key = e.Key == Key.System ? e.SystemKey : e.Key;
                        if ((key == Key.Apps && Keyboard.Modifiers == ModifierKeys.None) ||
                            (key == Key.F10 && Keyboard.Modifiers == ModifierKeys.Shift))
                            e.Handled = OpenMenu(null);
                    };
                }
            }
            TabStrip.Children.Insert(position++, row);
            if (selected)
            {
                selectedTab = row;
                var measure = new TextBlock { Text = title, FontFamily = FontFamily, FontSize = DesignResources.Number("type.ui.size"),
                    FontWeight = FontWeights.Bold };
                measure.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
                row.Tag = Math.Ceiling(measure.DesiredSize.Width) + closeSpace
                    + slotWidth + DesignResources.Number("row.gap") + pad + tail;
            }
            void Update()
            {
                close.Visibility = selected ? Visibility.Visible : Visibility.Collapsed;
                close.Background = Palette.Brush(selected ? "YaacCanvas" : "YaacHover");
                row.Background = selected ? Palette.Brush("YaacCanvas") : row.IsMouseOver ? Palette.Brush("YaacHover") : Brushes.Transparent;
            }
            row.MouseEnter += (_, _) => Update();
            row.MouseLeave += (_, _) => Update();
            row.IsKeyboardFocusWithinChanged += (_, _) => Update();
            row.SizeChanged += (_, _) => Update();
            Update();
            if (Equals(focused, pick.Tag)) pick.Focus();
            else if (id.HasValue && Equals(focused, close.Tag)) close.Focus();
        }
    }

    private void SizeTabs()
    {
        int count = TabStrip.Children.Count;
        if (count < 1) return;
        var add = DesignResources.Number("row.iconHit") + DesignResources.Number("space.xs");
        var min = DesignResources.Number("pane.tabMin");
        var max = DesignResources.Number("pane.tabMax");
        var room = Math.Max(0, TabAvailable.ActualWidth - add);
        var activeWidth = selectedTab?.Tag is double natural ? Math.Clamp(natural, min, max) : 0;
        var rest = count - (selectedTab is null ? 0 : 1);
        var shared = Math.Clamp((room - activeWidth) / Math.Max(1, rest), min, max);
        TabGroup.Width = Math.Min(TabAvailable.ActualWidth, activeWidth + rest * shared + add);
        foreach (var row in TabStrip.Children.OfType<Border>())
            row.Width = row == selectedTab ? activeWidth : shared;
        Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(RevealSelectedTab));
    }

    internal void RevealSelectedTab() => (rename?.Title.Row ?? selectedTab)?.BringIntoView();

    private void UpdateTabScrollbar()
    {
        updatingTabScrollbar = true;
        TabScrollbar.Maximum = TabScroll.ScrollableWidth;
        TabScrollbar.ViewportSize = TabScroll.ViewportWidth;
        TabScrollbar.Value = TabScroll.HorizontalOffset;
        updatingTabScrollbar = false;
        bool shown = forceTabScrollbar || TabViewport.IsMouseOver || TabScrollbar.IsMouseCaptureWithin || tabScrollLinger.IsEnabled;
        TabScrollbar.Visibility = shown && TabScroll.ScrollableWidth > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    internal void ShowCaptureTabScrollbar(string state)
    {
        forceTabScrollbar = state.Length > 0;
        UpdateTabScrollbar();
        if (state != "hover" || TabScrollbar.Visibility != Visibility.Visible) return;
        TabScrollbar.ApplyTemplate();
        if (TabScrollbar.Template.FindName("PART_Track", TabScrollbar) is not Track track) return;
        track.Thumb.ApplyTemplate();
        if (track.Thumb.Template.FindName("Grip", track.Thumb) is Border grip)
        {
            grip.SetResourceReference(HeightProperty, "Design.scroll.thumbHover");
            grip.Opacity = 1;
        }
    }

    private static FrameworkElement Logo(string data, string color) => new System.Windows.Shapes.Path
    {
        Data = Geometry.Parse(data), Stretch = Stretch.Uniform,
        Fill = color.Length > 0 ? new SolidColorBrush((Color)ColorConverter.ConvertFromString(color)) : Palette.Brush("YaacText"),
    };

    private static FrameworkElement GitMark(string mark)
    {
        if (mark.Length == 0) mark = "M";
        var ink = Palette.Brush(mark switch { "A" or "U" => "YaacSuccess", "D" or "!" => "YaacFailure",
            "R" => "YaacUnread", _ => "YaacWarning" });
        return new Border { CornerRadius = new CornerRadius(3), BorderBrush = ink, BorderThickness = new Thickness(1),
            Child = new TextBlock { Text = mark, Foreground = ink, FontSize = 10, FontWeight = FontWeights.Bold,
                HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center } };
    }

}
