using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace Yaac.WpfPreview.Views;

internal sealed class TranscriptActivity : StackPanel
{
    private readonly DockPanel line = new() { MinHeight = 22, ClipToBounds = true };
    private readonly DockPanel expandedArea = new() { Margin = new Thickness(0, 2, 8, 6) };
    private readonly StackPanel expanded = new();
    private readonly WrapPanel peers = new();
    private readonly TextBlock receipt = Label("");
    private readonly TextBlock resultLabel = Label("Result");
    private readonly TextBlock groupError = new()
    {
        Foreground = TranscriptColors.Error, TextWrapping = TextWrapping.Wrap,
        Margin = new Thickness(22, 1, 8, 6), FontSize = 12,
    };
    private readonly TranscriptText message;
    private readonly TranscriptText result;
    private readonly TranscriptRowState state;
    private readonly Action<JsonElement> open;
    private readonly Button disclosure;
    private readonly Button rest;
    private readonly ContentControl staticMark = new()
    {
        Width = 22,
        Focusable = false,
        IsHitTestVisible = false,
        HorizontalContentAlignment = HorizontalAlignment.Center,
        VerticalContentAlignment = VerticalAlignment.Center,
    };
    private readonly bool call;
    private readonly Action showDetails;
    private JsonElement current;
    private bool canExpand;
    private JsonElement groupToggle;
    private bool groupOpen;
    private string mark = "";

    public TranscriptActivity(TranscriptRowState state, Func<string?> copy, Action<JsonElement> open,
        FrameworkElement details, Action showDetails, bool call)
    {
        this.state = state;
        this.call = call;
        this.open = open;
        this.showDetails = showDetails;
        Children.Add(line);
        Children.Add(groupError);
        Children.Add(expandedArea);
        line.Background = Brushes.Transparent;
        line.MouseEnter += (_, _) => UpdateMark();
        line.MouseLeave += (_, _) => UpdateMark();
        line.MouseLeftButtonUp += (_, _) => Toggle();
        disclosure = new Button
        {
            Style = (Style)FindResource("YaacTranscriptChevron"),
            Width = 22,
        };
        disclosure.Click += (_, _) => Toggle();
        disclosure.IsKeyboardFocusWithinChanged += (_, _) => UpdateMark();
        var rule = new Border
        {
            Width = 1, Margin = new Thickness(0, 1, 0, 2),
            Background = TranscriptColors.Rule, HorizontalAlignment = HorizontalAlignment.Center,
        };
        var guide = new Border
        {
            Width = 18, Margin = new Thickness(0, 0, 4, 0), Background = Brushes.Transparent,
            Child = rule, Cursor = Cursors.Hand, ToolTip = "Collapse",
        };
        guide.MouseEnter += (_, _) => rule.Background = TranscriptColors.Muted;
        guide.MouseLeave += (_, _) => rule.Background = TranscriptColors.Rule;
        guide.MouseLeftButtonUp += (_, _) => Toggle();
        expandedArea.Children.Add(guide);
        expandedArea.Children.Add(expanded);
        expanded.Children.Add(peers);
        message = new TranscriptText("call-message", state, copy, open) { Foreground = TranscriptColors.Text };
        result = new TranscriptText("call-result", state, copy, open) { Foreground = TranscriptColors.Text };
        expanded.Children.Add(message);
        expanded.Children.Add(receipt);
        expanded.Children.Add(resultLabel);
        expanded.Children.Add(result);
        expanded.Children.Add(details);
        rest = new Button
        {
            Style = (Style)FindResource("YaacQuietButton"),
            HorizontalAlignment = HorizontalAlignment.Left,
            Foreground = TranscriptColors.Link,
            FontSize = 12,
            Visibility = Visibility.Collapsed,
        };
        rest.Click += (_, _) => open(current.Value("restAction"));
        expanded.Children.Add(rest);
        expandedArea.Visibility = Visibility.Collapsed;
    }

    public void Render(JsonElement data)
    {
        current = data;
        mark = data.Value("mark").Text();
        var markerTone = TranscriptColors.Tone(data.Value("tone").Text(), TranscriptColors.Muted);
        var tone = mark == "×" ? TranscriptColors.Muted : markerTone;
        var pills = data.Value("pills").Elements().ToArray();
        groupToggle = data.Value("groupToggle");
        groupOpen = data.Value("groupOpen").Flag();
        groupError.Text = data.Value("groupError").Text();
        groupError.Visibility = groupError.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        canExpand = groupToggle.Value("enabled").Flag() || data.Value("activityToggle").Value("enabled").Flag()
            || pills.Length > 0 || data.Value("parts").Elements().Any(part =>
                part.Value("kind").Text() == "image" || part.Value("text").OptionalText() is not null)
            || new[] { "detail", "message", "result", "receipt" }.Any(field => data.Value(field).OptionalText() is not null);
        disclosure.Foreground = markerTone;
        if (!canExpand)
            staticMark.Content = Marker(mark, markerTone);
        line.Cursor = canExpand ? Cursors.Hand : null;
        var marker = canExpand ? (UIElement)disclosure : staticMark;
        if (line.Children.Count > 0 && line.Children[0] == marker)
        {
            if (line.Children.Count > 1)
                line.Children.RemoveRange(1, line.Children.Count - 1);
        }
        else
        {
            line.Children.Clear();
            line.Children.Add(marker);
        }
        var tail = data.Value("tail").OptionalText();
        if (tail is not null)
        {
            var status = Label($"· {tail}", tone);
            status.MaxWidth = 210;
            status.ToolTip = tail;
            DockPanel.SetDock(status, Dock.Right);
            line.Children.Add(status);
        }
        AddLabel(line, data.Value("lead").Text(), tone);
        foreach (var pill in pills.Take(3))
            line.Children.Add(Pill(pill));
        if (pills.Length > 3)
            AddLabel(line, $"+{pills.Length - 3}", tone);
        AddLabel(line, data.Value("after").Text(), tone);
        var preview = data.Value("preview").OptionalText();
        if (call)
            line.Children.Add(Label(preview is null ? "" : $"“{preview}”", tone));
        else
        {
            // The last child gets the remaining width, so long titles elide before the counts.
            var counts = new StackPanel { Orientation = Orientation.Horizontal };
            AddLabel(counts, data.Value("added").Text(), TranscriptColors.Success);
            AddLabel(counts, data.Value("removed").Text(), TranscriptColors.Error);
            DockPanel.SetDock(counts, Dock.Right);
            line.Children.Insert(1, counts);
        }

        if (groupToggle.Value("enabled").Flag())
        {
            expandedArea.Visibility = Visibility.Collapsed;
            UpdateDisclosure(groupOpen);
            return;
        }
        var isOpen = data.Value("activityOpen").Flag(state.Expanded.GetValueOrDefault("activity", data.Value("defaultExpanded").Flag()));
        ShowExpanded(canExpand && isOpen);
        if (IsExpanded)
            RenderDetails(data);
    }

    private void RenderDetails(JsonElement data)
    {
        var tone = TranscriptColors.Tone(data.Value("tone").Text(), TranscriptColors.Muted);
        var pills = data.Value("pills").Elements().ToArray();
        peers.Children.Clear();
        if (pills.Length > 0)
        {
            AddLabel(peers, data.Value("heading").Text(), tone);
            foreach (var pill in pills)
            {
                peers.Children.Add(Pill(pill));
                if (pill.Value("detail").OptionalText() is { } detail)
                    AddLabel(peers, detail, tone);
            }
        }
        message.Show(data.Value("message").Text(), "markdown", data.Value("messageBlocks"));
        receipt.Text = data.Value("receipt").Text();
        receipt.Foreground = tone;
        receipt.Visibility = receipt.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        var resultText = data.Value("result").Text();
        resultLabel.Visibility = resultText.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        result.Show(resultText, "markdown", data.Value("resultBlocks"));
        var action = data.Value("restAction");
        var reveal = action.Value("enabled").Flag();
        if (!reveal && rest.IsKeyboardFocusWithin)
            disclosure.Focus();
        rest.Content = action.Value("label").Text();
        rest.Visibility = reveal ? Visibility.Visible : Visibility.Collapsed;
    }

    public void DetachDetails(FrameworkElement details) => expanded.Children.Remove(details);

    public bool IsExpanded => expandedArea.Visibility == Visibility.Visible;

    private void Toggle()
    {
        if (!canExpand) return;
        if (groupToggle.Value("enabled").Flag())
        {
            open(groupToggle);
            return;
        }
        var action = current.Value("activityToggle");
        if (action.Value("enabled").Flag())
        {
            open(action);
            return;
        }
        var nextOpen = !IsExpanded;
        state.Expanded["activity"] = nextOpen;
        ShowExpanded(nextOpen);
        if (IsExpanded)
        {
            RenderDetails(current);
            showDetails();
        }
    }

    private void ShowExpanded(bool value)
    {
        expandedArea.Visibility = value ? Visibility.Visible : Visibility.Collapsed;
        UpdateDisclosure(value);
    }

    private void UpdateDisclosure(bool value)
    {
        var verb = value ? "Collapse" : "Expand";
        var subject = current.Value("disclosureName").OptionalText() ?? (call ? "agent call" : "tool details");
        var name = $"{verb} {subject}";
        AutomationProperties.SetName(disclosure, name);
        disclosure.ToolTip = name;
        UpdateMark();
    }

    private void UpdateMark()
    {
        var active = canExpand && (line.IsMouseOver || disclosure.IsKeyboardFocusWithin || IsExpanded);
        line.Background = current.Value("highlighted").Flag() ? Palette.Brush("YaacSelected")
            : active ? Palette.Brush("YaacHover") : Brushes.Transparent;
        var symbol = groupToggle.Value("enabled").Flag() && mark != "×"
            ? groupOpen ? "⌄" : "›"
            : !call && mark == "•" && active ? IsExpanded ? "⌄" : "›" : mark;
        if (canExpand)
            disclosure.Content = Marker(symbol, disclosure.Foreground);
    }

    // Marker paths share a 12 DIP box. The chevrons use the egui proportions and stroke.
    private static FrameworkElement Marker(string symbol, Brush ink)
    {
        if (symbol == "•")
            return new System.Windows.Shapes.Ellipse { Width = 4, Height = 4, Fill = ink };

        var geometry = symbol switch
        {
            "›" => ClosedChevron,
            "⌄" => OpenChevron,
            "×" => FailedMark,
            _ => null,
        };
        if (geometry is null)
        {
            var label = Label(symbol, ink);
            label.Margin = new Thickness(0);
            return label;
        }

        var icon = new System.Windows.Shapes.Path
        {
            Data = geometry, Stroke = ink, StrokeThickness = symbol == "×" ? 1.4 : 1.2,
            StrokeStartLineCap = PenLineCap.Round, StrokeEndLineCap = PenLineCap.Round,
            StrokeLineJoin = PenLineJoin.Round, IsHitTestVisible = false,
        };
        var box = new Canvas { Width = 12, Height = 12, IsHitTestVisible = false };
        box.Children.Add(icon);
        return box;
    }

    private static Geometry IconPath(string data)
    {
        var geometry = Geometry.Parse(data);
        geometry.Freeze();
        return geometry;
    }

    private static readonly Geometry ClosedChevron = IconPath("M 4.55,2.6 L 7.94,6 4.55,9.4");
    private static readonly Geometry OpenChevron = IconPath("M 2.6,4.55 L 6,7.94 9.4,4.55");
    private static readonly Geometry FailedMark = IconPath("M 2.6,2.6 L 9.4,9.4 M 9.4,2.6 L 2.6,9.4");

    private FrameworkElement Pill(JsonElement data) => AgentPill(data, open);

    internal static FrameworkElement AgentPill(JsonElement data, Action<JsonElement> open)
    {
        var title = data.Value("label").Text();
        var target = data.Value("machine").OptionalText();
        var clickable = data.Value("enabled").Flag();
        var text = Label(target is null ? title : $"{title} · {target}",
            clickable ? TranscriptColors.Text : TranscriptColors.Muted);
        text.Margin = new Thickness(0);
        text.MaxWidth = 185;
        var face = new DockPanel();
        if (AgentsRow.ReadLogo(data.Value("logo").Text()) is { } logo)
        {
            face.Children.Add(new System.Windows.Shapes.Path
            {
                Data = logo, Fill = TranscriptColors.Muted, Stretch = Stretch.Uniform,
                Width = 12, Height = 12, Margin = new Thickness(0, 0, 5, 0),
                VerticalAlignment = VerticalAlignment.Center,
            });
        }
        face.Children.Add(text);
        var plate = new Border
        {
            Child = face, Background = Palette.Brush("YaacInput"), CornerRadius = new CornerRadius(10),
            Padding = new Thickness(7, 1, 7, 1), VerticalAlignment = VerticalAlignment.Center,
        };
        if (!clickable)
        {
            plate.Margin = new Thickness(0, 0, 5, 0);
            return plate;
        }
        var button = new Button
        {
            Style = (Style)Application.Current.FindResource("YaacQuietButton"), Content = plate, Padding = new Thickness(0),
            MinHeight = 0, Margin = new Thickness(0, 0, 5, 0), ToolTip = text.Text,
        };
        AutomationProperties.SetName(button, title);
        button.Click += (_, _) => open(data);
        return button;
    }

    private static void AddLabel(Panel panel, string text, Brush tone)
    {
        if (text.Length > 0) panel.Children.Add(Label(text, tone));
    }

    private static TextBlock Label(string text, Brush? tone = null) => new()
    {
        Text = text, Foreground = tone ?? TranscriptColors.Muted, TextTrimming = TextTrimming.CharacterEllipsis,
        Margin = new Thickness(0, 0, 6, 0), VerticalAlignment = VerticalAlignment.Center, FontSize = 12,
    };
}
