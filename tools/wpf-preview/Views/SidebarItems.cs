using System.ComponentModel;
using System.Globalization;
using System.Text.Json;
using System.Windows.Media;

namespace Hird.WpfPreview.Views;

internal static class SidebarJson
{
    internal static JsonElement Get(this JsonElement value, string name) =>
        value.ValueKind == JsonValueKind.Object && value.TryGetProperty(name, out var property)
            ? property : default;

    internal static string Text(this JsonElement value, string name) =>
        value.Get(name) is { ValueKind: JsonValueKind.String } text ? text.GetString() ?? "" : "";

    internal static bool Flag(this JsonElement value, string name) =>
        value.Get(name).ValueKind == JsonValueKind.True;

    internal static IEnumerable<JsonElement> Items(this JsonElement value) =>
        value.ValueKind == JsonValueKind.Array ? value.EnumerateArray() : [];

    internal static object? Tip(this string value) => value.Length == 0 ? null : value;
}

internal sealed record SidebarAction(string Id, string Label, bool Enabled, bool? Checked,
    string Detail, IReadOnlyList<SidebarAction> Children, bool Danger = false, string Trailing = "")
{
    public bool IsSeparator => Id.Length == 0 && Label.Length == 0;
    public object? ToolTip => Detail.Tip();

    public static SidebarAction? Read(JsonElement value)
    {
        if (value.ValueKind != JsonValueKind.Object)
            return null;
        bool? @checked = value.Get("checked").ValueKind switch
        {
            JsonValueKind.True => true,
            JsonValueKind.False => false,
            _ => null,
        };
        return new(value.Text("id"), value.Text("label"), value.Flag("enabled"), @checked,
            value.Text("detail"), ReadList(value.Get("children")), value.Flag("danger"), value.Text("trailing"));
    }

    public static IReadOnlyList<SidebarAction> ReadList(JsonElement value) =>
        value.Items().Select(Read).OfType<SidebarAction>().ToArray();
}

internal sealed class SidebarActions
{
    private string? signature;
    public IReadOnlyList<SidebarAction> Items { get; private set; } = [];

    public bool Update(JsonElement value)
    {
        string? next = value.ValueKind == JsonValueKind.Array ? value.GetRawText() : null;
        if (next == signature)
            return false;
        signature = next;
        Items = SidebarAction.ReadList(value);
        return true;
    }
}

internal enum SidebarItemKind { Row, Header, Status, Caption, More }

internal sealed class SidebarItem(SidebarItemKind kind, string id) : INotifyPropertyChanged
{
    private string? signature;
    private bool collapsed;
    private bool multi;
    private bool menuOpen;
    private bool dropTarget;

    public event PropertyChangedEventHandler? PropertyChanged;
    public string Id { get; } = id;
    public SidebarItemKind Kind { get; } = kind;
    public string SectionId { get; private set; } = "";
    public bool GappedHeader { get; private set; }
    public string AutomationId => Kind switch
    {
        SidebarItemKind.Header => "sidebar.group." + Id,
        SidebarItemKind.Row => "sidebar.row." + Id,
        SidebarItemKind.Caption => "sidebar.group." + SectionId + ".discovered.header",
        _ => "",
    };
    public double Height => Kind switch
    {
        SidebarItemKind.Header => DesignResources.Number("row.one") + (GappedHeader ? DesignResources.Number("space.s") : 0),
        SidebarItemKind.Caption => DesignResources.Number("menu.header"),
        _ => DesignResources.Number(State.HasLine2 ? "row.two" : "row.one"),
    };
    public SidebarItemState State { get; private set; } = new();
    public bool IsMulti => multi;
    public bool IsMenuOpen => menuOpen;
    public bool IsDropTarget => dropTarget;

    public void Update(JsonElement value, string sectionId, bool isCollapsed = false, bool gapped = false)
    {
        string next = value.GetRawText();
        SectionId = sectionId;
        if (signature == next && collapsed == isCollapsed && GappedHeader == gapped)
            return;
        bool gapChanged = GappedHeader != gapped;
        double oldHeight = Height;
        signature = next;
        collapsed = isCollapsed;
        GappedHeader = gapped;
        State = new(Kind, value, collapsed);
        Changed(nameof(State));
        if (Height != oldHeight)
            Changed(nameof(Height));
        if (gapChanged)
            Changed(nameof(GappedHeader));
    }

    public void UpdateStatus(string title, string tone = "")
    {
        if (State.Title == title && State.Tone == tone)
            return;
        State = new SidebarItemState { Title = title, Tone = tone };
        Changed(nameof(State));
    }

    public void SetMulti(bool value) => SetFlag(ref multi, value, nameof(IsMulti));
    public void SetMenuOpen(bool value) => SetFlag(ref menuOpen, value, nameof(IsMenuOpen));
    public void SetDropTarget(bool value) => SetFlag(ref dropTarget, value, nameof(IsDropTarget));

    private void SetFlag(ref bool field, bool value, string property)
    {
        if (field == value)
            return;
        field = value;
        Changed(property);
    }

    private void Changed(string property) => PropertyChanged?.Invoke(this, new(property));
}

internal sealed class SidebarItemState
{
    private static readonly IReadOnlyDictionary<string, SidebarAction> NoDrops =
        new Dictionary<string, SidebarAction>();

    public SidebarItemState() { }

    public SidebarItemState(SidebarItemKind kind, JsonElement value, bool collapsed)
    {
        if (kind == SidebarItemKind.More)
        {
            Primary = SidebarAction.Read(value);
            Secondary = SidebarAction.Read(value.Get("secondary"));
            Title = Primary?.Label ?? "";
            Detail = Primary?.Detail ?? "";
            return;
        }

        Actions = SidebarAction.ReadList(value.Get("actions"));
        if (kind == SidebarItemKind.Header)
        {
            Title = value.Text("label");
            MachineHeading = value.Flag("machineHeading");
            MachineChild = value.Flag("machineChild");
            Machine = value.Text("machine");
            Connection = value.Text("connection");
            Tone = value.Text("tone");
            Detail = value.Text("detail");
            Temporary = value.Flag("temporary");
            OlderDaemon = value.Flag("olderDaemon");
            Toggle = SidebarAction.Read(value.Get("toggle"));
            Primary = SidebarAction.Read(value.Get("primary"));
            TargetLabel = value.Text("targetLabel");
            var sessions = value.Get("sessionToggle");
            SessionAction = SidebarAction.Read(sessions.Get("action"));
            SessionCount = sessions.Get("count").ValueKind == JsonValueKind.Number ? sessions.Get("count").GetInt32().ToString() : "";
            SessionsRevealed = sessions.Flag("revealed");
            HeaderGlyph = value.Flag("inlineHeader") || value.Flag("plainHeading") ? ""
                : Toggle is not null ? (collapsed ? "▸" : "▾") : Temporary ? "◌" : "";
            TemporaryGlyph = Toggle is not null && Temporary ? "◌" : "";
            return;
        }

        Title = value.Text("title");
        Right = value.Text("right");
        Status = value.Text("status");
        CopyId = value.Text("copyId");
        Tone = value.Text("tone");
        Glyph = value.Text("glyph");
        Fast = value.Flag("fast");
        Ultrafast = value.Flag("ultrafast");
        Detail = value.Text("detail");
        Selected = value.Flag("selected");
        Unseen = value.Flag("unseen");
        Muted = value.Flag("muted");
        ReadOnly = value.Flag("readOnly");
        Forked = value.Flag("forked");
        Draggable = value.Flag("draggable");
        Badge = PullRequestBadgeState.Read(value.Get("badge"));
        HarnessName = value.Text("providerName");
        HarnessLogo = AgentsRow.ReadLogo(value.Text("logo"));
        HarnessColor = value.Text("logoColor") is { Length: > 0 } harnessColor
            ? AgentsRow.ReadColor(harnessColor) : Palette.Brush("HirdText");

        if (value.Get("drops") is { ValueKind: JsonValueKind.Object } drops)
        {
            var actions = new Dictionary<string, SidebarAction>(StringComparer.Ordinal);
            foreach (var destination in drops.EnumerateObject())
            {
                if (SidebarAction.Read(destination.Value) is { } action)
                    actions[destination.Name] = action;
            }
            Drops = actions;
        }

        if (value.Get("line2") is not { ValueKind: JsonValueKind.Object } line)
            return;
        HasLine2 = true;
        Provider = line.Text("provider");
        ProviderLogo = AgentsRow.ReadLogo(line.Text("logo"));
        ProviderLogoColor = line.Text("logoColor") is { Length: > 0 } color
            ? AgentsRow.ReadColor(color) : Palette.Brush("HirdMuted");
        if (HarnessLogo is null && ProviderLogo is not null)
        {
            HarnessLogo = ProviderLogo;
            HarnessColor = line.Text("logoColor") is { Length: > 0 } ? ProviderLogoColor : Palette.Brush("HirdText");
        }
        Branch = line.Text("branch");
        Location = line.Text("location");
        Added = Count(line, "added", "+");
        Modified = Count(line, "modified", "~");
        Deleted = Count(line, "deleted", "−");
        Ahead = Count(line, "ahead", "↑");
        Behind = Count(line, "behind", "↓");
        Workers = Count(line, "workers", "♟ ");
    }

    public bool MachineHeading { get; }
    public bool MachineChild { get; }
    public string Title { get; init; } = "";
    public string Detail { get; } = "";
    public string Right { get; } = "";
    public string Status { get; } = "";
    public string CopyId { get; } = "";
    public string Tone { get; init; } = "";
    public string Glyph { get; } = "";
    public bool Selected { get; }
    public bool Unseen { get; }
    public bool Muted { get; }
    public bool ReadOnly { get; }
    public bool Forked { get; }
    public bool Draggable { get; }
    public string Machine { get; } = "";
    public string TargetLabel { get; } = "";
    public string Connection { get; } = "";
    public SidebarAction? SessionAction { get; }
    public string SessionLabel => SessionAction?.Label ?? "";
    public string SessionCount { get; } = "";
    public bool HasSessions => SessionLabel.Length > 0;
    public bool SessionsRevealed { get; }
    public bool Temporary { get; }
    public bool OlderDaemon { get; }
    public string HeaderGlyph { get; } = "";
    public string TemporaryGlyph { get; } = "";
    public bool HasToggle => Toggle is not null;
    public bool HasHeaderKeyboardMenu => !HasToggle && Actions.Any(action => action.Enabled && !action.IsSeparator);
    public SidebarAction? Toggle { get; }
    public SidebarAction? Primary { get; }
    public SidebarAction? Secondary { get; }
    public bool HasSecondary => Secondary is not null;
    public PullRequestBadgeState? Badge { get; }
    public string HarnessName { get; } = "";
    public Geometry? HarnessLogo { get; }
    public Brush? HarnessColor { get; }
    public string HarnessInitial => HarnessName.Length > 0 ? StringInfo.GetNextTextElement(HarnessName) : "·";
    public IReadOnlyList<SidebarAction> Actions { get; } = [];
    public IReadOnlyDictionary<string, SidebarAction> Drops { get; } = NoDrops;
    public bool HasLine2 { get; }
    public string Provider { get; } = "";
    public Geometry? ProviderLogo { get; }
    public Brush? ProviderLogoColor { get; }
    public string Branch { get; } = "";
    public string Location { get; } = "";
    public string BranchLabel => Location.Length > 0 ? Location : Branch.Length == 0 ? "" : $"⑂ {Branch}";
    public string Added { get; } = "";
    public string Modified { get; } = "";
    public string Deleted { get; } = "";
    public string Ahead { get; } = "";
    public string Behind { get; } = "";
    public string Workers { get; } = "";

    public string Mark => Glyph.Length > 0 ? Glyph : Tone switch
    {
        "waiting" => "⌛",
        "background" => ">_",
        "needs" or "needsYou" or "needs you" => "!",
        "paused" => "Ⅱ",
        "failed" => "×",
        "done" => "✓",
        _ => "",
    };

    public bool Fast { get; }
    public bool Ultrafast { get; }

    public bool MarkDanger => Tone is "needs" or "needsYou" or "needs you" or "failed";
    public bool Dimmed => Muted || Tone is "offline" or "off";
    public string AccessibilityStatus => string.Join(" · ", new[]
    {
        Status, Unseen ? "Unread" : "", ReadOnly ? "Read-only" : "", Muted ? "Muted" : "",
        Selected ? "Open thread" : "", Right,
    }.Where(part => part.Length > 0));
    public object? ToolTip => (Detail.Length > 0 ? Detail : AccessibilityStatus).Tip();

    private static string Count(JsonElement value, string name, string prefix) =>
        value.Get(name) is { ValueKind: JsonValueKind.Number } count
        && count.TryGetUInt32(out uint number) && number > 0
            ? prefix + number.ToString(CultureInfo.CurrentCulture) : "";

}
