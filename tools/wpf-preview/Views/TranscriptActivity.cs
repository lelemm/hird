using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace Hird.WpfPreview.Views;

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
    private readonly Action<bool> showRaw;
    private JsonElement current;
    private bool canExpand;
    private JsonElement groupToggle;
    private bool groupOpen;
    private string mark = "";
    private string? icon;

    public TranscriptActivity(TranscriptRowState state, Func<string?> copy, Action<JsonElement> open,
        FrameworkElement details, Action showDetails, Action<bool> showRaw, bool call)
    {
        this.state = state;
        this.call = call;
        this.open = open;
        this.showDetails = showDetails;
        this.showRaw = showRaw;
        Children.Add(line);
        Children.Add(groupError);
        Children.Add(expandedArea);
        line.Background = Brushes.Transparent;
        line.MouseEnter += (_, _) => UpdateMark();
        line.MouseLeave += (_, _) => UpdateMark();
        line.MouseLeftButtonUp += (_, _) => Toggle();
        line.PreviewMouseRightButtonUp += (_, args) =>
        {
            if (!HasRaw) return;
            showRaw(true);
            args.Handled = true;
        };
        disclosure = new Button
        {
            Style = (Style)FindResource("HirdTranscriptChevron"),
            Width = 22,
        };
        disclosure.Click += (_, _) => Toggle();
        disclosure.PreviewKeyDown += (_, args) =>
        {
            var key = args.Key == Key.System ? args.SystemKey : args.Key;
            if (!HasRaw || key is not (Key.F10 or Key.Apps)
                || (key == Key.F10 ? Keyboard.Modifiers != ModifierKeys.Shift : Keyboard.Modifiers != ModifierKeys.None)) return;
            showRaw(false);
            args.Handled = true;
        };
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
            Style = (Style)FindResource("HirdQuietButton"),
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
        icon = data.Value("icon").OptionalText();
        mark = data.Value("mark").OptionalText() ?? (icon switch
        {
            "failed" or "error" => "×",
            null => "•",
            _ => "",
        });
        var markerTone = TranscriptColors.Tone(data.Value("tone").Text(), TranscriptColors.Muted);
        var tone = mark == "×" ? TranscriptColors.Muted : markerTone;
        var pills = data.Value("pills").Elements().ToArray();
        groupToggle = data.Value("groupToggle");
        groupOpen = data.Value("groupOpen").Flag();
        groupError.Text = data.Value("groupError").Text();
        groupError.Visibility = groupError.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        var alwaysExpanded = data.Value("alwaysExpanded").Flag();
        canExpand = !alwaysExpanded && (groupToggle.Value("enabled").Flag() || data.Value("activityToggle").Value("enabled").Flag()
            || pills.Length > 0 || data.Value("parts").Elements().Any(part =>
                part.Value("kind").Text() == "image" || part.Value("text").OptionalText() is not null)
            || new[] { "detail", "message", "result", "receipt" }.Any(field => data.Value(field).OptionalText() is not null));
        disclosure.Foreground = markerTone;
        var anchor = "transcript.row." + data.Value("id").Text();
        AutomationProperties.SetAutomationId(line, anchor);
        AutomationProperties.SetAutomationId(disclosure, HasRaw ? anchor + ".raw-trigger" : "");
        if (!canExpand && !HasRaw)
            staticMark.Content = Marker(mark, markerTone, icon);
        line.Cursor = canExpand ? Cursors.Hand : null;
        var marker = canExpand || HasRaw ? (UIElement)disclosure : staticMark;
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
            line.Children.Add(AgentPill(pill, open, anchor: pill.Value("anchor").OptionalText()));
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
        ShowExpanded(alwaysExpanded || (canExpand && isOpen));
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
                peers.Children.Add(AgentPill(pill, open, anchor: pill.Value("detailAnchor").OptionalText()));
                if (pill.Value("suffix").OptionalText() is { } suffix) AddLabel(peers, suffix, tone);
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
    private bool HasRaw => current.Value("rawTool").ValueKind == JsonValueKind.Object;
    internal Button RowControl => disclosure;
    internal FrameworkElement RowPlate => line;

    private void Toggle()
    {
        if (!canExpand)
        {
            if (HasRaw) showRaw(false);
            return;
        }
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
        var name = !canExpand && HasRaw
            ? current.Value("rawTool").Value("menu").Elements().FirstOrDefault().Value("label").Text()
            : $"{verb} {subject}";
        AutomationProperties.SetName(disclosure, name);
        disclosure.ToolTip = name;
        UpdateMark();
    }

    private void UpdateMark()
    {
        var active = canExpand && (line.IsMouseOver || disclosure.IsKeyboardFocusWithin || IsExpanded);
        line.Background = current.Value("highlighted").Flag() ? Palette.Brush("HirdSelected")
            : active ? Palette.Brush("HirdHover") : Brushes.Transparent;
        var symbol = groupToggle.Value("enabled").Flag() && mark != "×"
            ? groupOpen ? "⌄" : "›"
            : !call && mark == "•" && active ? IsExpanded ? "⌄" : "›" : mark;
        if (canExpand || HasRaw)
            disclosure.Content = Marker(symbol, disclosure.Foreground, symbol == mark ? icon : null);
    }

    // Marker paths share a 12 DIP box. The chevrons use the egui proportions and stroke.
    private static FrameworkElement Marker(string symbol, Brush ink, string? icon)
    {
        if (icon is not null && Application.Current.TryFindResource("Design.icons." + icon) is string glyph)
        {
            var label = Label(glyph, ink);
            label.Margin = new Thickness(0);
            label.SetResourceReference(TextBlock.FontFamilyProperty, "HirdIconFont");
            label.SetResourceReference(TextBlock.FontSizeProperty, "Design.row.icon");
            return label;
        }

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

        var markPath = new System.Windows.Shapes.Path
        {
            Data = geometry, Stroke = ink, StrokeThickness = symbol == "×" ? 1.4 : 1.2,
            StrokeStartLineCap = PenLineCap.Round, StrokeEndLineCap = PenLineCap.Round,
            StrokeLineJoin = PenLineJoin.Round, IsHitTestVisible = false,
        };
        var box = new Canvas { Width = 12, Height = 12, IsHitTestVisible = false };
        box.Children.Add(markPath);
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

    internal static FrameworkElement AgentPill(JsonElement data, Action<JsonElement> open,
        bool caption = false, string? anchor = null)
    {
        var title = data.Value("inlineName").OptionalText() ?? data.Value("label").Text();
        var target = data.Value("machine").OptionalText();
        var clickable = data.Value("enabled").Flag();
        var text = Label(title, TranscriptColors.Text);
        text.Name = "AgentLabel";
        text.SetResourceReference(TextBlock.FontSizeProperty, caption ? "Design.type.caption.size" : "Design.type.ui.size");
        text.Margin = new Thickness(0);
        var face = new DockPanel { VerticalAlignment = VerticalAlignment.Center };
        var size = DesignResources.Number("type.ui.size");
        bool finished = data.Value("finished").Flag();
        var identity = new Grid { Width = size, Height = size, VerticalAlignment = VerticalAlignment.Center,
            Opacity = finished ? .45 : 1 };
        identity.SetResourceReference(FrameworkElement.MarginProperty, "Design.space.xs.right");
        if (anchor is not null)
            AutomationProperties.SetAutomationId(identity, anchor + ".logo");
        if (data.Value("starting").Flag())
        {
            var waiting = new TextBlock
            {
                FontFamily = HirdFonts.Icons, FontSize = size, Foreground = TranscriptColors.Muted,
                VerticalAlignment = VerticalAlignment.Center, HorizontalAlignment = HorizontalAlignment.Center,
            };
            waiting.SetResourceReference(TextBlock.TextProperty, "Design.icons.waiting");
            identity.Children.Add(waiting);
        }
        else if (AgentsRow.ReadLogo(data.Value("logo").Text()) is { } logo)
        {
            var ink = data.Value("logoColor").OptionalText();
            identity.Children.Add(new System.Windows.Shapes.Path
            {
                Data = logo, Fill = ink is null ? TranscriptColors.Text : new SolidColorBrush((Color)ColorConverter.ConvertFromString(ink)),
                Stretch = Stretch.Uniform, Width = size * .9, Height = size * .9,
            });
        }
        else
        {
            var provider = data.Value("provider").OptionalText() ?? title;
            var initial = provider.Length > 0 ? System.Globalization.StringInfo.GetNextTextElement(provider).ToUpperInvariant() : "?";
            identity.Children.Add(new System.Windows.Shapes.Ellipse
            {
                Width = size * .84, Height = size * .84, Stroke = TranscriptColors.Text, StrokeThickness = 1.4,
            });
            identity.Children.Add(new TextBlock
            {
                Text = initial, Foreground = TranscriptColors.Text, FontSize = size * .5, FontWeight = FontWeights.Bold,
                VerticalAlignment = VerticalAlignment.Center, HorizontalAlignment = HorizontalAlignment.Center,
            });
        }
        face.Children.Add(identity);
        face.Children.Add(text);
        if (!clickable)
        {
            if (anchor is not null)
                AutomationProperties.SetAutomationId(face, anchor);
            return face;
        }
        var button = new Button
        {
            Style = (Style)Application.Current.FindResource("HirdQuietButton"), Content = face, Padding = new Thickness(0),
            MinHeight = 0, ToolTip = target is null ? title : $"{title} · {target}", Cursor = Cursors.Hand,
        };
        void Underline() => text.TextDecorations = button.IsMouseOver || button.IsKeyboardFocused
            ? TextDecorations.Underline : null;
        button.MouseEnter += (_, _) => Underline();
        button.MouseLeave += (_, _) => Underline();
        button.IsKeyboardFocusedChanged += (_, _) => Underline();
        AutomationProperties.SetName(button, title);
        if (anchor is not null)
            AutomationProperties.SetAutomationId(button, anchor);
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
