using System.Collections.ObjectModel;
using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;

namespace Yaac.WpfPreview.Views;

public partial class AgentsView : UserControl
{
    private readonly ObservableCollection<AgentsEntry> _pill = new();
    private readonly ObservableCollection<AgentsEntry> _card = new();
    private readonly ObservableCollection<AgentsEntry> _dock = new();
    private readonly Dictionary<string, AgentsEntry> _entries = new(StringComparer.Ordinal);
    private readonly Dictionary<string, AgentsRow> _rows = new(StringComparer.Ordinal);
    private readonly Dictionary<string, bool> _folds = new(StringComparer.Ordinal);
    private readonly DispatcherTimer _closeTimer;
    private string? _snapshot;
    private string _threadId = "";
    private string? _floatingDestination;
    private bool _panelMouseInside;
    internal string HoveredThread { get; private set; } = "";
    internal event Action? HoverPreviewEnded;
    private string _mode = "pill";
    private bool _dockFolded;
    private bool _canDock;
    private string _siblingsLabel = "";
    private string _showFewerLabel = "";
    private string _firstHidden = "";
    private string _budgetId = "";
    private AgentsAction? _continueBudget;
    private JsonElement _timeMenu;
    private ContextMenu? _menu;
    private bool _agentMenuOpen;
    private bool MenuOpen => _agentMenuOpen || _menu is not null;
    private bool _focusCard;
    private bool _scrollHidden;
    private bool _keyboardCard;
    private JsonElement _pills;
    private JsonElement _budgetPill;
    private List<AgentsGroup> _groups = [];
    private int _pillVariant = -1;
    private bool _openAtOverflow;
    private double _pillHeight;
    private Button? _compactTrigger;
    private Canvas? _cardOverlay;
    private bool CardOpen => Card.Visibility == Visibility.Visible;
    private event Action? CardVisibilityChanged;
    internal bool CompactCard => _compactTrigger is not null;
    private FrameworkElement? _returnFocus;
    private string? _focusAfterModeChange;
    internal double PillFitHeight { get; private set; }
    internal string CompactLabel { get; private set; } = "";
    internal int CompactCount { get; private set; }
    internal bool CompactAttention { get; private set; }
    private double _pillFraction = .5;
    private bool _draggingPill;
    private bool _waitForExit;
    private double _floatingViewport;
    private readonly TranslateTransform _pillPosition = new();

    public AgentsView()
    {
        InitializeComponent();
        PillItems.ItemsSource = _pill;
        CardRows.ItemsSource = _card;
        DockRows.ItemsSource = _dock;
        Docked.IsVisibleChanged += (_, _) =>
        {
            if (!Docked.IsVisible)
                CancelHoverPreview();
        };
        foreach (var rows in new[] { CardRows, DockRows })
            rows.AddHandler(ScrollViewer.ScrollChangedEvent, new ScrollChangedEventHandler((_, _) => TrackHover()));
        Pill.RenderTransform = _pillPosition;
        FloatingAnchor.MouseMove += (_, _) => { if (_draggingPill) UpdatePillDrag(); };
        FloatingAnchor.MouseLeftButtonUp += (_, _) =>
        {
            if (!_draggingPill) return;
            UpdatePillDrag();
            FloatingAnchor.ReleaseMouseCapture();
        };
        FloatingAnchor.LostMouseCapture += (_, _) =>
        {
            if (!_draggingPill || FloatingAnchor.IsMouseCaptured) return;
            _draggingPill = false;
            // Mouse capture was on the anchor. Its child may receive MouseEnter as capture ends.
            _waitForExit = new Rect(Pill.RenderSize).Contains(Mouse.GetPosition(Pill));
            Command?.Invoke("agents.movePill", new { fraction = _pillFraction });
        };
        Pill.SizeChanged += (_, _) => PositionFloating();
        Card.SizeChanged += (_, _) => PositionFloating();
        _closeTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(250) };
        _closeTimer.Tick += (_, _) =>
        {
            _closeTimer.Stop();
            if (_compactTrigger is null && !Pill.IsMouseOver && !Card.IsMouseOver && !FloatingGrip.IsDragging && !_keyboardCard &&
                !MenuOpen && FindChild<PullRequestBadge>(Card, badge => badge.IsFlyoutOpen) is null)
                CloseCard();
        };
        Loaded += (_, _) => ApplyMode();
        IsVisibleChanged += (_, _) =>
        {
            if (!IsVisible)
                CloseCard(force: true);
            else
                ApplyMode();
        };
    }

    public event Action<string, object?>? Command;

    internal void ObservePrRows(Action changed)
    {
        VisibleListRows.Observe(DockRows, changed);
        VisibleListRows.Observe(CardRows, changed);
        CardVisibilityChanged += changed;
    }

    internal IEnumerable<string> VisiblePrRows()
    {
        if (!AreRowsVisible)
            return [];
        var visible = IsDocked
            ? VisibleListRows.Read(DockRows)
            : VisibleListRows.Read(CardRows);
        return visible.OfType<AgentsEntry>()
            .Where(entry => entry.Kind is "dockRow" or "cardRow" && entry.Data.CanOpen)
            .Select(entry => entry.CommandId);
    }

    internal bool AreRowsVisible => IsVisible && IsDocked || CardOpen;

    internal bool IsDocked => _mode == "docked" && !_dockFolded;

    internal void SetDockFolded(bool folded)
    {
        if (_dockFolded == folded)
            return;

        _dockFolded = folded;
        ApplyMode();
    }

    internal void SetFloatingViewport(double height)
    {
        _floatingViewport = height;
        UpdatePill();
        if (CardOpen)
            UpdateFloatingHeight();
        PositionFloating();
    }

    internal void AttachCard(Canvas overlay)
    {
        _cardOverlay = overlay;
        CardSource.Children.Remove(Card);
        overlay.Children.Add(Card);
        overlay.SizeChanged += (_, _) =>
        {
            if (CardOpen) UpdateFloatingHeight();
            PositionCard();
        };
    }

    internal void DismissCardOutside(DependencyObject? source)
    {
        if (!CardOpen || MenuOpen || source is null || source == Card || Card.IsAncestorOf(source))
            return;
        if (_compactTrigger is { } trigger && (source == trigger || trigger.IsAncestorOf(source)))
            return;
        CloseCard(force: true);
    }

    private void UpdateFloatingHeight()
    {
        var margin = DesignResources.Number("agentsPill.cardMargin");
        var inset = DesignResources.Number("space.s");
        var width = DesignResources.Number("agentsPill.cardWidth");
        if (_cardOverlay is { ActualWidth: > 0 } overlay)
            width = Math.Min(width, Math.Max(1, overlay.ActualWidth - 2 * inset));
        Card.Width = width;
        Card.MaxHeight = Math.Max(1, _floatingViewport - 2 * margin);
    }

    internal void PrepareCapture()
    {
        if (_mode == "card") OpenCard(hidden: _openAtOverflow, capturing: true);
    }

    private void PositionCard()
    {
        if (!CardOpen || _cardOverlay is not { ActualWidth: > 0 } overlay) return;
        var inset = DesignResources.Number("space.s");
        var origin = _floatingViewport > 0 && FloatingAnchor.ActualHeight > 0
            ? FloatingAnchor.TranslatePoint(new Point(), overlay) : new Point();
        var width = Card.Width;
        var height = Card.ActualHeight;
        if (_compactTrigger is { Visibility: Visibility.Visible } trigger)
        {
            var button = trigger.TranslatePoint(new Point(trigger.ActualWidth, trigger.ActualHeight), overlay);
            var left = Math.Clamp(button.X - width, inset, Math.Max(inset, overlay.ActualWidth - inset - width));
            var top = Math.Max(origin.Y, button.Y) + inset;
            Canvas.SetLeft(Card, left);
            Canvas.SetTop(Card, top);
        }
        else
        {
            Canvas.SetLeft(Card, Math.Max(inset, origin.X + FloatingAnchor.ActualWidth - width));
            Canvas.SetTop(Card, origin.Y + (FloatingAnchor.ActualHeight - height) / 2 + CardOffset(height));
        }
    }

    private double FloatingTravel => Math.Max(0, (_floatingViewport - _pillHeight) / 2
        - DesignResources.Number("agentsPill.edge"));

    private double CardOffset(double height)
    {
        double travel = Math.Max(0, (_floatingViewport - height) / 2
            - DesignResources.Number("agentsPill.cardMargin"));
        return Math.Clamp(_pillPosition.Y, -travel, travel);
    }

    internal void SetCompactTrigger(Button? trigger)
    {
        if (_compactTrigger == trigger) return;
        bool restoreFocus = _compactTrigger?.IsKeyboardFocused == true || Pill.IsKeyboardFocusWithin;
        _compactTrigger = trigger;
        FloatingGrip.Visibility = Show(trigger is null);
        if (CardOpen) UpdateFloatingHeight();
        PositionCard();
        ApplyMode();
        if (restoreFocus)
            Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(FocusTrigger));
    }

    internal void OpenCompact(Button trigger)
    {
        if (CardOpen) CloseCard(force: true, focusPill: true);
        else
        {
            _returnFocus = trigger;
            OpenCard(focus: true);
        }
    }

    private void FocusTrigger()
    {
        if (_compactTrigger is { IsVisible: true } trigger) trigger.Focus();
        else if (_returnFocus is { IsVisible: true, Focusable: true } previous) previous.Focus();
        else if (Pill.IsVisible)
            (FindChild<Button>(Pill, button => button.IsEnabled && button.Focusable) as FrameworkElement ?? Pill).Focus();
    }

    private void PositionFloating()
    {
        if (_pills.ValueKind != JsonValueKind.Array) return;
        var travel = FloatingTravel;
        var offset = (2 * _pillFraction - 1) * travel;
        _pillPosition.Y = offset;
        PositionCard();
    }

    private void OnFloatingDrag(object sender, DragDeltaEventArgs e)
    {
        if (_compactTrigger is not null) return;
        _draggingPill = true;
        CloseCard(force: true);
        if (FloatingAnchor.CaptureMouse())
            UpdatePillDrag();
        else
            _draggingPill = false;
    }

    private void UpdatePillDrag()
    {
        double travel = FloatingTravel;
        if (travel <= 0) return;
        double top = Mouse.GetPosition(FloatingAnchor).Y - FloatingAnchor.ActualHeight / 2 - DesignResources.Number("agentsPill.dragGrip");
        _pillFraction = Math.Clamp(.5 + (top + _pillHeight / 2) / (2 * travel), 0, 1);
        PositionFloating();
    }

    public void Render(JsonElement view)
    {
        string snapshot = view.ValueKind == JsonValueKind.Undefined ? "" : view.GetRawText();
        if (snapshot == _snapshot)
            return;

        _snapshot = snapshot;
        if (!_draggingPill && view.Field("pillPosition") is { ValueKind: JsonValueKind.Number } position)
        {
            _pillFraction = Math.Clamp(position.GetDouble(), 0, 1);
            PositionFloating();
        }
        string threadId = view.StringField("threadId");
        if (threadId != _threadId)
        {
            _threadId = threadId;
            CancelHoverPreview();
            if (threadId != _floatingDestination)
            {
                _returnFocus = null;
                _focusAfterModeChange = null;
                CloseCard(force: true);
                ScrollToTop(CardRows);
            }
            _floatingDestination = null;
            ScrollToTop(DockRows);
        }

        _openAtOverflow = view.BoolField("openAtOverflow");
        _mode = view.StringField("mode");
        if (_mode == "")
            _mode = "pill";

        _pills = view.Field("pills").Snapshot();
        _budgetPill = view.Field("budgetPill").Snapshot();
        _pillVariant = -1;
        var compact = view.Field("compact");
        CompactCount = compact.Number("count");
        CompactLabel = compact.StringField("label");
        CompactAttention = compact.BoolField("attention");
        var title = view.StringField("title");
        CardTitle.Text = DockTitle.Text = title;
        Pill.ToolTip = title;
        var labels = view.Field("labels");
        DockButton.Content = labels.StringField("dock");
        UndockButton.Content = labels.StringField("undock");
        UndockButton.ToolTip = labels.StringField("undockTip");
        FloatingGrip.ToolTip = labels.StringField("move");
        System.Windows.Automation.AutomationProperties.SetName(FloatingGrip, labels.StringField("move"));
        MarkCard.Content = MarkDock.Content = labels.StringField("markRead");
        _siblingsLabel = labels.StringField("siblings");
        _showFewerLabel = labels.StringField("showFewer");
        System.Windows.Automation.AutomationProperties.SetName(Pill, title);

        JsonElement budget = view.Field("budget");
        _budgetId = budget.StringField("id");
        _continueBudget = AgentsAction.Read(budget.Field("action"));
        _timeMenu = budget.Field("timeMenu").Snapshot();
        bool exhausted = budget.BoolField("exhausted");

        List<AgentsGroup> groups = _groups = ReadGroups(view);
        Dictionary<string, AgentsRow> rows = groups.SelectMany(group => group.Rows)
            .ToDictionary(row => row.Id, StringComparer.Ordinal);
        foreach (JsonElement sibling in view.Array("siblings"))
        {
            string id = sibling.StringField("id");
            if (id.Length > 0 && !rows.ContainsKey(id))
                rows.Add(id, ReadRow(sibling, id, id));
        }
        foreach (string id in _rows.Keys.Except(rows.Keys).ToArray())
            _rows.Remove(id);

        _canDock = view.BoolField("canDock", true);
        UndockButton.IsEnabled = view.BoolField("canUndock", true);
        bool canMark = view.BoolField("canMarkRead");
        MarkCard.Visibility = Show(view.BoolField("canMarkReadCard", canMark));
        MarkDock.Visibility = Show(canMark);
        // Both limits, and which one ran out (P352).
        bool hasBudget = budget.StringField("turns").Length > 0;
        string reached = budget.StringField("reached");
        // The limit that ran out in the failure colour, the other one quiet.
        string ranOut = budget.StringField("ranOut");
        Brush Ink(string limit) => (Brush)FindResource(ranOut == limit || ranOut == "unknown" ? "YaacFailure" : "YaacMuted");
        string timeTip = $"Right-click: {_timeMenu.StringField("title").TrimEnd('…')}";
        foreach (var (turns, time) in new[] { (CardBudgetTurns, CardBudgetTime), (DockBudgetTurns, DockBudgetTime) })
        {
            turns.Text = budget.StringField("turns");
            time.Text = budget.StringField("time");
            turns.Foreground = Ink("turns");
            time.Foreground = Ink("time");
            time.ToolTip = timeTip;
        }
        CardBudgetReachedText.Text = DockBudgetReachedText.Text = reached.Length > 0 ? $"{reached} ·" : "";
        CardBudget.Visibility = DockBudget.Visibility = Show(hasBudget);
        CardBudgetReached.Visibility = DockBudgetReached.Visibility = Show(exhausted);
        foreach (Button button in new[] { ContinueCard, ContinueDock })
        {
            button.Content = _continueBudget?.Label ?? "Continue";
            button.IsEnabled = _continueBudget is { Enabled: true } && _budgetId.Length > 0;
            button.ToolTip = _continueBudget?.Detail;
        }

        HashSet<string> used = new(StringComparer.Ordinal);
        var card = BuildCard(view.Field("cardGroups"), groups, rows, used);
        var dock = BuildDock(view.Field("spawnedBy"), view.Array("siblings").Select(s => s.StringField("id")), groups, rows, used);
        UpdatePill();
        Synchronize(_card, card, CardRows);
        Synchronize(_dock, dock, DockRows);
        foreach (string id in _entries.Keys.Where(id => !id.StartsWith("pill/", StringComparison.Ordinal)).Except(used).ToArray())
            _entries.Remove(id);

        Visibility = Show(view.BoolField("visible", rows.Count > 0));
        ApplyMode();
        if (_openAtOverflow && CardOpen) OpenCard(hidden: true);
        TrackHover();
    }

    private List<AgentsGroup> ReadGroups(JsonElement view)
    {
        List<AgentsGroup> groups = new();
        HashSet<string> seenGroups = new(StringComparer.Ordinal);
        HashSet<string> seenRows = new(StringComparer.Ordinal);
        foreach (JsonElement group in view.Array("groups"))
        {
            string id = group.StringField("id");
            if (id.Length == 0)
                id = groups.Count.ToString();
            if (!seenGroups.Add(id))
                continue;

            (string heading, string glyph) = id switch
            {
                "spawnedBy" => ("Spawned by", "↑"),
                "workers" => ("Workers", "⑂"),
                "contacts" => ("In contact with", "⇄"),
                _ => ("", "")
            };
            List<AgentsRow> rows = new();
            foreach (JsonElement json in group.Array("rows"))
            {
                string rowId = json.StringField("id");
                string identity = rowId.Length == 0 ? $"@{id}/{rows.Count}" : rowId;
                if (!seenRows.Add(identity))
                    continue;
                rows.Add(ReadRow(json, identity, rowId));
            }
            groups.Add(new(id, group.StringField("label", heading), group.StringField("glyph", glyph), group.OptionalNumber("count"),
                rows, group.Field("docked")));
        }
        return groups;
    }

    private AgentsRow ReadRow(JsonElement json, string identity, string rowId)
    {
        string raw = json.GetRawText();
        if (!_rows.TryGetValue(identity, out AgentsRow? row) || row.Raw != raw)
        {
            row = AgentsRow.Read(identity, rowId, raw, json);
            _rows[identity] = row;
        }
        return row;
    }

    private void UpdatePill()
    {
        if (_pills.ValueKind != JsonValueKind.Array || _pills.GetArrayLength() == 0) return;
        int index = 0;
        while (index + 1 < _pills.GetArrayLength()
            && _pills[index + 1].GetProperty("fromHeight").GetDouble() <= _floatingViewport)
            index++;
        if (index == _pillVariant) return;
        _pillVariant = index;
        var layout = _pills[index];
        _pillHeight = layout.GetProperty("height").GetDouble();
        Pill.Height = _pillHeight;
        PillFitHeight = layout.GetProperty("fitHeight").GetDouble();
        _firstHidden = layout.StringField("firstHiddenId");

        HashSet<string> used = new(StringComparer.Ordinal);
        List<AgentsEntry> result = [];
        if (_budgetPill.ValueKind == JsonValueKind.Object)
            result.Add(Entry("pill", "pillLabel", "budget", new() {
                Title = _budgetPill.StringField("glyph"), Tooltip = _budgetPill.StringField("tip"),
                Height = DesignResources.Number("agentsPill.budget"), MarkColor = Palette.Brush("YaacFailure"),
            }, used));

        var displayed = layout.Ids("rowIds").Select((id, index) => (id, index))
            .ToDictionary(row => row.id, row => row.index, StringComparer.Ordinal);
        bool hasGroup = false;
        foreach (AgentsGroup group in _groups)
        {
            var visible = group.Rows.Where(row => displayed.ContainsKey(row.Id)).OrderBy(row => displayed[row.Id]).ToArray();
            if (visible.Length == 0) continue;
            if (hasGroup) result.Add(Entry("pill", "rule", group.Id, new(), used));
            hasGroup = true;
            result.Add(Entry("pill", "pillLabel", group.Id, new() {
                Title = group.Glyph, Tooltip = group.Label, Height = DesignResources.Number("agentsPill.label"),
            }, used));
            foreach (AgentsRow row in visible)
                result.Add(RowEntry("pill", "pillRow", row, used));
        }

        if (layout.Field("more") is { ValueKind: JsonValueKind.Object } more)
        {
            if (hasGroup) result.Add(Entry("pill", "rule", "more", new(), used));
            var entry = Entry("pill", "more", "", new() {
                Title = more.StringField("title"), Count = more.StringField("count"),
                Activity = more.StringField("activity"), Tooltip = more.StringField("label"),
                Attention = more.BoolField("attention"), Height = more.GetProperty("height").GetDouble(),
            }, used);
            entry.AutomationId = "agents.more";
            result.Add(entry);
        }
        Synchronize(_pill, result);
        foreach (string id in _entries.Keys.Where(id => id.StartsWith("pill/", StringComparison.Ordinal)).Except(used).ToArray())
            _entries.Remove(id);
        PositionFloating();
    }

    private List<AgentsEntry> BuildCard(JsonElement view, List<AgentsGroup> groups,
        Dictionary<string, AgentsRow> rows, HashSet<string> used)
    {
        List<AgentsEntry> result = new();
        if (view.ValueKind == JsonValueKind.Array)
        {
            foreach (JsonElement group in view.EnumerateArray())
            {
                string label = group.StringField("label");
                AddGroup(label, label, group.Ids("rowIds").Where(rows.ContainsKey).Select(id => rows[id]));
            }
        }
        else
        {
            foreach (AgentsGroup group in groups)
                AddGroup(group.Id, group.Label, group.Rows);
        }
        return result;

        void AddGroup(string id, string label, IEnumerable<AgentsRow> entries)
        {
            var visible = entries.ToArray();
            if (visible.Length == 0)
                return;
            result.Add(Entry("card", "heading", id, new() { Title = label }, used));
            foreach (AgentsRow row in visible)
                result.Add(RowEntry("card", "cardRow", row, used));
        }
    }

    private static Thickness SectionGap => new(0, DesignResources.Number("space.s"), 0, 0);

    private List<AgentsEntry> BuildDock(JsonElement spawnedBy, IEnumerable<string> siblingIds, List<AgentsGroup> groups, Dictionary<string, AgentsRow> rows,
        HashSet<string> used)
    {
        List<AgentsEntry> result = [];
        if (spawnedBy.ValueKind == JsonValueKind.Object)
        {
            var id = spawnedBy.StringField("id");
            var data = new AgentsData { Title = spawnedBy.StringField("text"), Detail = spawnedBy.StringField("link"), CanOpen = id != "" };
            var entry = Entry("dock", "spawnedBy", "", data, used);
            entry.CommandId = id;
            result.Add(entry);
            if (spawnedBy.StringField("root") is { Length: > 0 } root)
                result.Add(Entry("dock", "info", "root", new() { Title = root }, used));
        }
        var siblings = siblingIds.Where(rows.ContainsKey).Select(id => rows[id]).ToArray();
        if (siblings.Length > 0)
        {
            result.Add(Entry("dock", "heading", "siblings", new() { Title = _siblingsLabel, Anchor = "agents.section.siblings", SectionMargin = SectionGap }, used));
            foreach (var sibling in siblings)
                result.Add(RowEntry("dock", "dockRow", sibling, used));
        }
        foreach (AgentsGroup group in groups)
        {
            if (group.Id == "spawnedBy" || group.Rows.Count == 0 || group.Docked.Field("rowIds").ValueKind == JsonValueKind.Array
                && !group.Docked.Ids("rowIds").Any() && !group.Docked.Ids("foldIds").Any())
                continue;

            string heading = group.Docked.StringField("heading");
            result.Add(Entry("dock", "heading", group.Id, new() { Title = heading, Anchor = "agents.section." + (group.Id == "contacts" ? "in-contact" : group.Id), SectionMargin = SectionGap }, used));

            var groupRows = group.Rows.Select(row => row.Id).ToHashSet(StringComparer.Ordinal);
            var foldedIds = group.Docked.Ids("foldIds").Where(groupRows.Contains).Distinct(StringComparer.Ordinal).ToArray();
            IEnumerable<string> rowIds = group.Docked.Field("rowIds").ValueKind == JsonValueKind.Array
                ? group.Docked.Ids("rowIds")
                : group.Rows.Select(row => row.Id);
            foreach (string id in rowIds.Where(groupRows.Contains).Except(foldedIds, StringComparer.Ordinal))
                result.Add(RowEntry("dock", "dockRow", rows[id], used));

            List<AgentsEntry> folded = new();
            foreach (string id in foldedIds)
                folded.Add(RowEntry("dock", "dockRow", rows[id], used));
            if (folded.Count == 0)
                continue;
            bool expanded = _folds.GetValueOrDefault(group.Id);
            var fold = Entry("dock", "fold", group.Id, new() { Title = group.Docked.StringField("foldLabel") }, used);
            fold.GroupId = group.Id;
            fold.ClosedLabel = fold.Data.Title;
            if (expanded) fold.Data = fold.Data with { Title = _showFewerLabel };
            fold.FoldRows = folded;
            fold.Expanded = expanded;
            if (expanded)
                result.AddRange(folded);
            result.Add(fold);
        }
        return result;
    }

    private AgentsEntry RowEntry(string surface, string kind, AgentsRow row, HashSet<string> used)
    {
        var data = kind == "pillRow" ? row.Data with { Unseen = row.Data.PillUnseen } : row.Data;
        var entry = Entry(surface, kind, row.Id, data, used);
        entry.AutomationId = $"agents.{surface}.row.{row.Id.Replace('/', ':')}";
        entry.CommandId = row.CommandId;
        entry.RowId = row.Id;
        entry.Actions = row.Actions;
        return entry;
    }

    private AgentsEntry Entry(string surface, string kind, string id, AgentsData data, HashSet<string> used)
    {
        string key = $"{surface}/{kind}/{id}";
        used.Add(key);
        if (!_entries.TryGetValue(key, out AgentsEntry? entry))
        {
            entry = new AgentsEntry(kind);
            _entries.Add(key, entry);
        }
        entry.Data = data;
        return entry;
    }

    private static void Synchronize(ObservableCollection<AgentsEntry> collection, List<AgentsEntry> desired,
        ListBox? list = null)
    {
        if (collection.SequenceEqual(desired))
            return;

        var desiredSet = desired.ToHashSet();
        var focused = Keyboard.FocusedElement as FrameworkElement;
        var focusedEntry = list is not null && focused is not null && list.IsAncestorOf(focused)
            ? EntryOf(focused)
            : null;
        for (int i = collection.Count - 1; i >= 0; i--)
        {
            if (!desiredSet.Contains(collection[i]))
                collection.RemoveAt(i);
        }

        for (int i = 0; i < desired.Count; i++)
        {
            var next = desired[i];
            if (i < collection.Count && collection[i] == next)
                continue;
            int existing = collection.IndexOf(next);
            if (existing < 0)
                collection.Insert(i, next);
            else
                collection.Move(existing, i);
        }

        if (list is not null && focused is not null && focusedEntry is not null && desiredSet.Contains(focusedEntry))
        {
            list.Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(() =>
            {
                if (focused.IsKeyboardFocused || Keyboard.FocusedElement is not (null or ListBoxItem))
                    return;
                if (list.ItemContainerGenerator.ContainerFromItem(focusedEntry) is ListBoxItem container)
                    FindChild<FrameworkElement>(container, element => element.Name == focused.Name && element.Focusable)?.Focus();
            }));
        }
    }

    private void ApplyMode()
    {
        bool docked = IsDocked;
        Pill.Visibility = docked || _compactTrigger is not null ? Visibility.Collapsed : CardOpen ? Visibility.Hidden : Visibility.Visible;
        Docked.Visibility = Show(docked);
        DockButton.Visibility = Show(_canDock);
        DockButton.IsEnabled = DockButton.Visibility == Visibility.Visible;
        if (Visibility != Visibility.Visible || docked && CardOpen)
            CloseCard(force: true);
        else if (_mode == "card" && IsLoaded)
            OpenCard();
        if (_focusAfterModeChange == _mode)
        {
            _focusAfterModeChange = null;
            if (!docked && CardOpen) CloseCard(force: true);
            Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(() =>
            {
                if (IsDocked) UndockButton.Focus();
                else FocusTrigger();
            }));
        }
    }

    private void OpenCard(bool focus = false, bool hidden = false, bool capturing = false)
    {
        if (Visibility != Visibility.Visible || IsDocked || _draggingPill || _waitForExit)
            return;
        if (!capturing && (!IsLoaded || _compactTrigger is null && !IsVisible))
            return;

        _closeTimer.Stop();
        _focusCard |= focus;
        _scrollHidden |= hidden;
        _keyboardCard |= focus;
        UpdateFloatingHeight();
        if (!CardOpen)
        {
            Card.Visibility = Visibility.Visible;
            if (_compactTrigger is null) Pill.Visibility = Visibility.Hidden;
            PositionCard();
            CardVisibilityChanged?.Invoke();
        }
        if (_focusCard || _scrollHidden) ScheduleCardPosition();
    }

    private void CloseCard(bool force = false, bool focusPill = false)
    {
        _closeTimer.Stop();
        if (!force && _mode == "card")
            return;
        _floatingDestination = null;
        _focusCard = false;
        _scrollHidden = false;
        _keyboardCard = false;
        if (_agentMenuOpen && Window.GetWindow(this) is MainWindow window) window.DismissDialogMenu();
        if (_menu is not null)
            _menu.IsOpen = false;
        if (CardOpen)
        {
            Card.Visibility = Visibility.Collapsed;
            CancelHoverPreview();
            CardVisibilityChanged?.Invoke();
        }
        Pill.Visibility = Show(!IsDocked && _compactTrigger is null);
        if (focusPill)
        {
            FocusTrigger();
        }
    }

    private void ScheduleCardPosition()
    {
        Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(() =>
        {
            if (!CardOpen)
                return;

            bool focus = _focusCard;
            bool hidden = _scrollHidden;
            _focusCard = _scrollHidden = false;
            if (hidden && _card.FirstOrDefault(item => item.RowId == _firstHidden && item.RowId != "") is { } row)
                ScrollToRow(CardRows, row, focus && row.Data.CanOpen);
            else if (focus)
            {
                if (DockButton.IsEnabled) DockButton.Focus();
                else Card.MoveFocus(new TraversalRequest(FocusNavigationDirection.First));
            }
        }));
    }

    private static void ScrollToRow(ListBox list, AgentsEntry row, bool focus)
    {
        list.ScrollIntoView(row);
        list.Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(() =>
        {
            if (list.ItemContainerGenerator.ContainerFromItem(row) is not ListBoxItem container || !container.IsVisible)
                return;
            if (FindChild<ScrollViewer>(list) is { } scroll
                && FindChild<ScrollContentPresenter>(scroll) is { } viewport
                && viewport.IsAncestorOf(container))
            {
                var offset = container.TransformToAncestor(viewport).Transform(new Point()).Y;
                scroll.ScrollToVerticalOffset(scroll.VerticalOffset + offset);
            }
            if (focus)
                FindChild<Button>(container)?.Focus();
        }));
    }

    private static void ScrollToTop(ListBox list) => FindChild<ScrollViewer>(list)?.ScrollToTop();

    private static T? FindChild<T>(DependencyObject parent, Predicate<T>? match = null) where T : DependencyObject
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(parent); i++)
        {
            var child = VisualTreeHelper.GetChild(parent, i);
            if (child is T value && (match is null || match(value)))
                return value;
            if (FindChild(child, match) is { } descendant)
                return descendant;
        }
        return null;
    }

    internal void DismissFloatingCard() => CloseCard(force: true);

    private void OnUnloaded(object sender, RoutedEventArgs e) => DismissFloatingCard();
    private void OnPillEnter(object sender, MouseEventArgs e) => OpenCard();
    private void OnCardEnter(object sender, MouseEventArgs e)
    {
        _closeTimer.Stop();
        TrackHover();
    }

    private void OnCardLeave(object sender, MouseEventArgs e)
    {
        CancelHoverPreview();
        _closeTimer.Start();
    }
    private void OnPillLeave(object sender, MouseEventArgs e)
    {
        _waitForExit = false;
        _closeTimer.Start();
    }

    private void OnPillFocusLost(object sender, KeyboardFocusChangedEventArgs e)
    {
        Dispatcher.BeginInvoke(DispatcherPriority.Input, new Action(() =>
        {
            if (!Card.IsKeyboardFocusWithin && !Pill.IsKeyboardFocusWithin && !MenuOpen)
            {
                _keyboardCard = false;
                _closeTimer.Start();
            }
        }));
    }

    private void OnMoreEnter(object sender, MouseEventArgs e) => OpenCard(hidden: true);
    private void OnMoreClick(object sender, RoutedEventArgs e)
    {
        _returnFocus = sender as FrameworkElement;
        OpenCard(focus: true, hidden: true);
    }

    private void OnFloatingKeyDown(object sender, KeyEventArgs e)
    {
        if (e.Key == Key.Escape && CardOpen)
        {
            if (FindChild<PullRequestBadge>(Card, badge => badge.IsFlyoutFocused) is not null)
                return;
            CloseCard(force: true, focusPill: true);
            e.Handled = true;
        }
        else if (sender == Pill && (e.Key is Key.Left or Key.Down || e.OriginalSource == Pill && e.Key is Key.Enter or Key.Space))
        {
            _returnFocus = e.OriginalSource as FrameworkElement;
            OpenCard(focus: true, hidden: e.OriginalSource is FrameworkElement { DataContext: AgentsEntry { Kind: "more" } });
            e.Handled = true;
        }
    }

    private void OnDock(object sender, RoutedEventArgs e)
    {
        _focusAfterModeChange = Card.IsKeyboardFocusWithin ? "docked" : null;
        Command?.Invoke("agents.dock", null);
    }
    private void OnAgentHover(object sender, MouseEventArgs e) => TrackHover();
    private void OnDockLeave(object sender, MouseEventArgs e) => CancelHoverPreview();
    internal void CancelHoverPreview() => SetHover(false, "");

    private void TrackHover()
    {
        if (Window.GetWindow(this)?.IsActive != true)
            return;
        ListBox list;
        if (Docked.IsVisible && Docked.IsMouseOver)
            list = DockRows;
        else if (CardOpen && Card.IsMouseOver)
            list = CardRows;
        else
            return;
        var source = list.IsMouseOver ? list.InputHitTest(Mouse.GetPosition(list)) as DependencyObject : null;
        while (source is not null && source != list)
        {
            if (source is ListBoxItem { Content: AgentsEntry { Kind: "dockRow" or "cardRow" or "spawnedBy", Data.CanOpen: true } row })
            {
                SetHover(true, row.CommandId);
                return;
            }
            source = source is Visual ? VisualTreeHelper.GetParent(source) : LogicalTreeHelper.GetParent(source);
        }
        SetHover(true, "");
    }

    private void SetHover(bool inside, string id)
    {
        if (_panelMouseInside == inside && HoveredThread == id)
            return;
        _panelMouseInside = inside;
        HoveredThread = id;
        if (id.Length == 0)
            HoverPreviewEnded?.Invoke();
        Command?.Invoke("agents.hover", new { owner = _threadId, inside, id });
    }

    private void OnUndock(object sender, RoutedEventArgs e)
    {
        _focusAfterModeChange = Docked.IsKeyboardFocusWithin ? "pill" : null;
        Command?.Invoke("agents.undock", null);
    }
    private void OnMarkRead(object sender, RoutedEventArgs e) =>
        Command?.Invoke("agents.markRead", new { floating = ReferenceEquals(sender, MarkCard) });
    private void OnContinue(object sender, RoutedEventArgs e) => InvokeAction(_budgetId, _continueBudget);

    /// <summary>The budget duration's menu (P352): add hours, any number of them, or remove the limit.</summary>
    private void OnBudgetTimeMenu(object sender, ContextMenuEventArgs e)
    {
        e.Handled = true;
        if (sender is FrameworkElement anchor)
            OpenBudgetTimeMenu(anchor);
    }

    private void OpenBudgetTimeMenu(FrameworkElement anchor)
    {
        if (_budgetId.Length == 0 || _timeMenu.ValueKind != JsonValueKind.Object)
            return;
        if (_menu is not null)
            _menu.IsOpen = false;
        var menu = new ContextMenu { PlacementTarget = anchor, Placement = PlacementMode.Bottom };
        menu.Items.Add(new MenuItem { Header = _timeMenu.StringField("title"), IsEnabled = false, FontWeight = FontWeights.SemiBold });
        string unavailable = _timeMenu.StringField("unavailable");
        if (unavailable.Length > 0)
        {
            menu.Items.Add(new MenuItem { Header = new TextBlock { Text = unavailable, TextWrapping = TextWrapping.Wrap, MaxWidth = 260 }, IsEnabled = false });
        }
        else
        {
            string root = _budgetId;
            JsonElement? remove = null;
            foreach (JsonElement choice in _timeMenu.Array("choices"))
            {
                if (choice.BoolField("remove"))
                {
                    remove = choice.Clone();
                    continue;
                }
                int index = choice.Number("index");
                var item = new MenuItem { Header = choice.StringField("label"), InputGestureText = choice.StringField("detail") };
                item.Click += (_, _) => Command?.Invoke("agents.timeLimit", new { id = root, choice = index });
                menu.Items.Add(item);
            }
            // Any number of hours.
            var hours = new TextBox { Text = _timeMenu.Number("customDefault", 2).ToString(System.Globalization.CultureInfo.InvariantCulture), Width = 44, VerticalContentAlignment = VerticalAlignment.Center };
            System.Windows.Automation.AutomationProperties.SetName(hours, "Hours to add");
            var add = new Button { Content = "Add", Padding = new Thickness(8, 1, 8, 1), Margin = new Thickness(6, 0, 0, 0), IsDefault = true };
            void Submit()
            {
                if (int.TryParse(hours.Text.Trim(), System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out int n) && n is >= 1 and <= 10_000)
                {
                    Command?.Invoke("agents.timeLimit", new { id = root, hours = n });
                    menu.IsOpen = false;
                }
            }
            add.Click += (_, _) => Submit();
            hours.KeyDown += (_, k) =>
            {
                if (k.Key == Key.Enter)
                {
                    k.Handled = true;
                    Submit();
                }
            };
            var row = new StackPanel { Orientation = Orientation.Horizontal };
            row.Children.Add(new TextBlock { Text = "+", VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 4, 0) });
            row.Children.Add(hours);
            row.Children.Add(new TextBlock { Text = "h", VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(4, 0, 0, 0) });
            row.Children.Add(add);
            menu.Items.Add(new MenuItem { Header = row, StaysOpenOnClick = true, Focusable = false });
            if (remove is JsonElement r)
            {
                int index = r.Number("index");
                menu.Items.Add(new Separator());
                var item = new MenuItem { Header = r.StringField("label") };
                item.Click += (_, _) => Command?.Invoke("agents.timeLimit", new { id = root, choice = index });
                menu.Items.Add(item);
            }
        }
        menu.Closed += (_, _) =>
        {
            if (_menu == menu)
                _menu = null;
            _closeTimer.Start();
        };
        _menu = menu;
        menu.IsOpen = true;
    }

    private void OpenAgent(object sender, RoutedEventArgs e)
    {
        if (EntryOf(sender) is { Data.CanOpen: true, CommandId.Length: > 0 } entry)
        {
            if (CardOpen && entry.Kind == "cardRow" && entry.CommandId != _threadId)
                _floatingDestination = entry.CommandId;
            Command?.Invoke("agents.open", new { id = entry.CommandId });
        }
    }

    private void ToggleFold(object sender, RoutedEventArgs e)
    {
        if (EntryOf(sender) is not { } fold)
            return;
        int index = _dock.IndexOf(fold);
        if (index < 0)
            return;

        fold.Expanded = !fold.Expanded;
        fold.Data = fold.Data with { Title = fold.Expanded ? _showFewerLabel : fold.ClosedLabel };
        _folds[fold.GroupId] = fold.Expanded;
        foreach (AgentsEntry row in fold.FoldRows)
        {
            if (fold.Expanded)
                _dock.Insert(index++, row);
            else
                _dock.Remove(row);
        }
    }

    private void OnOptions(object sender, RoutedEventArgs e)
    {
        if (sender is FrameworkElement anchor && EntryOf(anchor) is { } entry)
            OpenMenu(anchor, entry, PlacementMode.Bottom);
    }

    private void OnRowRightClick(object sender, MouseButtonEventArgs e)
    {
        if (!PullRequestBadge.IsSource(e.OriginalSource) &&
            sender is FrameworkElement row && EntryOf(row) is { Actions.Count: > 0 } entry)
        {
            OpenMenu(row, entry, PlacementMode.MousePoint);
            e.Handled = true;
        }
    }

    private void OnRowKeyDown(object sender, KeyEventArgs e)
    {
        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        if ((key == Key.Apps || key == Key.F10 && Keyboard.Modifiers == ModifierKeys.Shift)
            && !PullRequestBadge.IsSource(e.OriginalSource)
            && sender is FrameworkElement row && EntryOf(row) is { Actions.Count: > 0 } entry)
        {
            OpenMenu(e.OriginalSource as FrameworkElement ?? row, entry, PlacementMode.Bottom);
            e.Handled = true;
        }
    }

    private void OnPrAction(object? sender, PullRequestBadgeEventArgs e)
    {
        if (sender is PullRequestBadge badge)
            Command?.Invoke("pr.action", new { id = badge.ThreadId, action = e.Action, number = e.Number });
    }

    private void OnPrFlyoutChanged(object? sender, EventArgs e)
    {
        if (CardOpen && sender is PullRequestBadge { IsFlyoutOpen: false })
            _closeTimer.Start();
    }

    private void OpenMenu(FrameworkElement anchor, AgentsEntry entry, PlacementMode placement)
    {
        if (_menu is not null)
            _menu.IsOpen = false;
        if (entry.Actions.All(action => action.Children.Count == 0) && Window.GetWindow(this) is MainWindow window)
        {
            window.DismissDialogMenu();
            entry.MenuOpen = _agentMenuOpen = true;
            var items = JsonSerializer.SerializeToElement(entry.Actions.Select(action => new
            {
                type = action.IsSeparator ? "gap" : "item",
                id = action.Id,
                label = action.Label,
                @checked = action.Checked,
                disabled = action.Enabled && action.Id != "" ? null : action.Detail,
                danger = action.Danger,
            }));
            window.OpenDialogMenu(anchor, "agents", items,
                id =>
                {
                    if (_rows.TryGetValue(entry.RowId, out var current))
                        InvokeAction(current.CommandId, AgentsAction.Find(current.Actions, id));
                },
                placement == PlacementMode.MousePoint ? Mouse.GetPosition((IInputElement)window.Content) : null,
                leadingCheck: entry.Actions.Any(action => action.Checked.HasValue),
                onClose: () =>
                {
                    entry.MenuOpen = _agentMenuOpen = false;
                    _closeTimer.Start();
                });
            return;
        }
        var menu = new ContextMenu { PlacementTarget = anchor, Placement = placement };
        System.Windows.Automation.AutomationProperties.SetAutomationId(menu, "agents.menu");
        foreach (AgentsAction action in entry.Actions)
            menu.Items.Add(action.IsSeparator ? new Separator() : MenuOption(entry, action));
        entry.MenuOpen = true;
        menu.Closed += (_, _) =>
        {
            entry.MenuOpen = false;
            if (_menu == menu)
                _menu = null;
            if (placement == PlacementMode.Bottom && anchor.IsVisible && anchor.Focusable)
                anchor.Focus();
            if (!Card.IsKeyboardFocusWithin && !Pill.IsKeyboardFocusWithin)
                _keyboardCard = false;
            _closeTimer.Start();
        };
        _menu = menu;
        menu.IsOpen = true;
    }

    private MenuItem MenuOption(AgentsEntry entry, AgentsAction action)
    {
        var option = new MenuItem
        {
            Header = action.Label,
            IsEnabled = action.Enabled && (action.Id != "" || action.Children.Count > 0),
            IsCheckable = action.Checked.HasValue,
            IsChecked = action.Checked ?? false,
            ToolTip = action.Detail != "" ? action.Detail : null
        };
        ToolTipService.SetShowOnDisabled(option, true);
        System.Windows.Automation.AutomationProperties.SetAutomationId(option, $"agents.menu.{action.Id}");
        foreach (AgentsAction child in action.Children)
            option.Items.Add(child.IsSeparator ? new Separator() : MenuOption(entry, child));
        if (action.Children.Count == 0)
        {
            option.Click += (_, _) =>
            {
                if (_rows.TryGetValue(entry.RowId, out AgentsRow? row))
                    InvokeAction(row.CommandId, AgentsAction.Find(row.Actions, action.Id));
            };
        }
        return option;
    }

    private void InvokeAction(string id, AgentsAction? action)
    {
        if (id != "" && action is { Enabled: true, Id.Length: > 0 })
            Command?.Invoke("agents.action", new { id, action = action.Id });
    }

    private static AgentsEntry? EntryOf(object sender) => (sender as FrameworkElement)?.DataContext as AgentsEntry;
    private static Visibility Show(bool show) => show ? Visibility.Visible : Visibility.Collapsed;
}
