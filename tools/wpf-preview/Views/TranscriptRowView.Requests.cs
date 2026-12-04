using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;

namespace Yaac.WpfPreview.Views;

public sealed partial class TranscriptRowView
{
    private readonly ApprovalActionPanel approvalActions = new() { Visibility = Visibility.Collapsed };
    private readonly StackPanel approvalContent = new() { Visibility = Visibility.Collapsed };
    private readonly Border approvalEdge = new() { Visibility = Visibility.Collapsed, IsHitTestVisible = false, HorizontalAlignment = HorizontalAlignment.Left };
    private readonly WrapPanel senderHeader = new() { Visibility = Visibility.Collapsed };
    private FrameworkElement? approvalOrigin;

    private void StyleSenderFrame()
    {
        var x = DesignResources.Number("transcript.taskPadX");
        var y = DesignResources.Number("transcript.taskPadY");
        plate.Padding = new Thickness(x, y, x, y);
        plate.BorderThickness = new Thickness();
        plate.SetResourceReference(Border.CornerRadiusProperty, "Design.transcript.taskRadius.corners");
        plate.SetResourceReference(Border.BackgroundProperty, "YaacInput");
        senderHeader.SetResourceReference(MarginProperty, "Design.space.xs.bottom");
    }

    private void UpdateSenderHeader(JsonElement peer)
    {
        senderHeader.Children.Clear();
        if (peer.ValueKind != JsonValueKind.Object) return;
        var prefix = RequestLabel(peer.Value("headingPrefix").Text(), "caption", TranscriptColors.Muted);
        prefix.SetResourceReference(MarginProperty, "Design.space.xs.right");
        senderHeader.Children.Add(prefix);
        var bound = row;
        var link = TranscriptActivity.AgentPill(peer, descriptor =>
        {
            if (ReferenceEquals(bound, row)) Submit(descriptor, false);
        }, anchor: peer.Value("anchor").OptionalText());
        link.SetResourceReference(MinHeightProperty, "Design.type.ui.line");
        link.SetResourceReference(MarginProperty, "Design.space.xs.right");
        senderHeader.Children.Add(link);
        senderHeader.Children.Add(RequestLabel(peer.Value("suffix").Text(), "caption", TranscriptColors.Muted));
        senderHeader.Visibility = Visibility.Visible;
    }

    private void StyleApprovalFrame(JsonElement data)
    {
        plate.SetResourceReference(Border.BackgroundProperty, "YaacRaised");
        plate.SetResourceReference(Border.CornerRadiusProperty, "Design.radius.card.corners");
        plate.SetResourceReference(Border.PaddingProperty, "Design.space.l.thickness");
        plate.BorderThickness = new Thickness();
        approvalEdge.Background = TranscriptColors.Tone(data.Value("edge").Text(), TranscriptColors.Muted);
        approvalEdge.SetResourceReference(WidthProperty, "Design.line.accent");
        var radius = DesignResources.Number("radius.card");
        approvalEdge.CornerRadius = new CornerRadius(radius, 0, 0, radius);
        approvalEdge.Visibility = Visibility.Visible;
        approvalActions.SetResourceReference(MarginProperty, "Design.space.m.top");
    }

    private void UpdateApproval(JsonElement data, JsonElement peer, string id)
    {
        var focus = Keyboard.FocusedElement is FrameworkElement focused && approvalContent.IsKeyboardFocusWithin
            ? AutomationProperties.GetAutomationId(focused) : null;
        approvalOrigin = null;
        approvalContent.Children.Clear();
        var anchor = "transcript.card." + id;
        if (peer.ValueKind == JsonValueKind.Object)
        {
            var origin = new WrapPanel();
            var caption = new WrapPanel { VerticalAlignment = VerticalAlignment.Center };
            var prefix = RequestLabel(peer.Value("headingPrefix").Text(), "caption", TranscriptColors.Muted);
            prefix.Name = "ApprovalOriginPrefix";
            caption.Children.Add(prefix);
            var bound = row;
            void Activate(JsonElement descriptor)
            {
                if (ReferenceEquals(bound, row)) Submit(descriptor, false);
            }
            approvalOrigin = TranscriptActivity.AgentPill(peer, Activate, caption: true, anchor: anchor + ".originLink");
            approvalOrigin.SetResourceReference(MinHeightProperty, "Design.type.caption.line");
            approvalOrigin.ToolTip = peer.Value("detail").OptionalText();
            caption.Children.Add(approvalOrigin);
            var suffix = RequestLabel(peer.Value("suffix").Text(), "caption", TranscriptColors.Muted);
            suffix.Name = "ApprovalOriginSuffix";
            caption.Children.Add(suffix);
            AutomationProperties.SetAutomationId(caption, anchor + ".origin");
            caption.SetResourceReference(MarginProperty, "Design.space.s.right");
            origin.Children.Add(caption);
            var open = RequestButton(peer.Value("label").Text(), anchor + ".openWorker", true);
            open.ToolTip = peer.Value("detail").OptionalText();
            open.Click += (_, _) => Activate(peer);
            origin.Children.Add(open);
            approvalContent.Children.Add(origin);
        }
        if (data.Value("place").OptionalText() is { } place)
            AddApprovalLine(RequestLabel(place, "caption", TranscriptColors.Muted), "xs");

        var title = RequestLabel(data.Value("title").Text(), "rowTitle", TranscriptColors.Text);
        AutomationProperties.SetAutomationId(title, anchor + ".title");
        AutomationProperties.SetItemStatus(title, title.Text);
        AddApprovalLine(RequestGlyphLine(title, data.Value("icon").OptionalText(), "row.icon", "row.slot", "row.gap"), "xs");

        foreach (var line in data.Value("lines").Elements())
        {
            var label = line.Value("text").Text();
            switch (line.Value("kind").Text())
            {
                case "command":
                    AddApprovalLine(ApprovalCommand(line, anchor), "s");
                    break;
                case "explanation":
                    var explanation = new StackPanel();
                    explanation.Children.Add(RequestLabel(line.Value("label").Text(), "caption", TranscriptColors.Muted));
                    explanation.Children.Add(RequestLabel(label, "ui", TranscriptColors.Text));
                    AddApprovalLine(explanation, "xs");
                    break;
                case "metadata":
                    var metadata = new WrapPanel();
                    if (line.Value("folder").OptionalText() is { } folder)
                        metadata.Children.Add(RequestGlyphLine(RequestLabel(folder, "caption", TranscriptColors.Muted),
                            "folder", "type.caption.size", "type.caption.line", "space.xs"));
                    if (line.Value("actor").OptionalText() is { } actor)
                    {
                        var actorLabel = RequestLabel(actor, "caption", TranscriptColors.Muted);
                        if (metadata.Children.Count > 0) actorLabel.SetResourceReference(MarginProperty, "Design.space.xs.left");
                        metadata.Children.Add(actorLabel);
                    }
                    AutomationProperties.SetAutomationId(metadata, anchor + ".metadata");
                    AddApprovalLine(metadata, "s");
                    break;
                case "warning":
                    AddApprovalLine(RequestGlyphLine(RequestLabel(label, "caption", TranscriptColors.Text),
                        "warning", "type.caption.size", "row.slot", "space.xs", TranscriptColors.Warning), "xs");
                    break;
                case "change":
                    AddApprovalLine(RequestLabel(label, "mono", TranscriptColors.Muted), "xs");
                    break;
                default:
                    if (label.Length > 0) AddApprovalLine(RequestLabel(label, "caption", TranscriptColors.Muted), "xs");
                    break;
            }
        }
        approvalContent.Visibility = Visibility.Visible;
        AutomationProperties.SetItemStatus(this, data.Value("title").Text());
        if (focus is { Length: > 0 }) RestoreApprovalControl(approvalContent, focus);
    }

    private static bool RestoreApprovalControl(DependencyObject scope, string id)
    {
        if (scope is FrameworkElement element && AutomationProperties.GetAutomationId(element) == id && element.Focus())
            return true;
        for (int index = 0; index < VisualTreeHelper.GetChildrenCount(scope); index++)
            if (RestoreApprovalControl(VisualTreeHelper.GetChild(scope, index), id)) return true;
        return false;
    }

    private void AddApprovalLine(FrameworkElement element, string gap)
    {
        if (approvalContent.Children.Count > 0)
            element.SetResourceReference(MarginProperty, "Design.space." + gap + ".top");
        approvalContent.Children.Add(element);
    }

    private FrameworkElement ApprovalCommand(JsonElement data, string anchor)
    {
        var full = data.Value("text").Text();
        var fold = data.Value("fold");
        var folded = fold.Value("preview").OptionalText();
        var saved = state!;
        bool expanded = saved.Expanded.GetValueOrDefault(anchor);
        var body = RequestLabel(expanded ? full : folded ?? full, "mono", TranscriptColors.Text);
        var copyText = data.Value("copy").Text();
        var copied = data.Value("copied").Text();
        var copy = RequestButton(copyText, anchor + ".command.copy", true);
        var feedback = new DispatcherTimer { Interval = TimeSpan.FromSeconds(data.GetProperty("copiedSeconds").GetDouble()) };
        var reservation = RequestButton(copied, "", true);
        reservation.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
        var copyColumn = new Canvas { Width = reservation.DesiredSize.Width };
        copy.Width = reservation.DesiredSize.Width;
        copyColumn.Children.Add(copy);
        var copyMargin = DesignResources.Number("space.s");
        copyColumn.Margin = new Thickness(copyMargin, 0, 0, 0);
        var command = new Border { Child = new DockPanel { LastChildFill = true } };
        KeyboardNavigation.SetTabNavigation(command, KeyboardNavigationMode.Local);
        KeyboardNavigation.SetTabIndex(copy, 1);
        command.SetResourceReference(Border.CornerRadiusProperty, "Design.radius.control.corners");
        command.SetResourceReference(Border.BackgroundProperty, "YaacCode");
        var x = DesignResources.Number("space.m");
        command.Padding = new Thickness(x, copyMargin, copyMargin, copyMargin);
        AutomationProperties.SetAutomationId(command, anchor + ".command");
        var copyLabel = (TextBlock)copy.Content;
        void ShowCopy() => copy.Opacity = command.IsMouseOver || copy.IsKeyboardFocused || feedback.IsEnabled
            || Application.Current.MainWindow is MainWindow { IsPreparingCapture: true } ? 1 : 0;
        feedback.Tick += (_, _) =>
        {
            feedback.Stop();
            copyLabel.Text = copyText;
            AutomationProperties.SetName(copy, copyText);
            ShowCopy();
        };
        command.Unloaded += (_, _) => feedback.Stop();
        command.MouseEnter += (_, _) => ShowCopy();
        command.MouseLeave += (_, _) => ShowCopy();
        copy.IsKeyboardFocusedChanged += (_, _) => ShowCopy();
        copy.Click += (_, _) =>
        {
            TranscriptText.Copy(full);
            copyLabel.Text = copied;
            AutomationProperties.SetName(copy, copied);
            feedback.Stop();
            feedback.Start();
            ShowCopy();
        };
        ShowCopy();

        var layout = (DockPanel)command.Child;
        DockPanel.SetDock(copyColumn, Dock.Right);
        layout.Children.Add(copyColumn);
        var prose = new StackPanel();
        prose.Children.Add(body);
        if (folded is not null)
        {
            var toggle = RequestButton(fold.Value(expanded ? "fewer" : "all").Text(), anchor + ".command.fold", true);
            toggle.HorizontalAlignment = HorizontalAlignment.Right;
            KeyboardNavigation.SetTabIndex(toggle, 0);
            toggle.Click += (_, _) =>
            {
                expanded = !expanded;
                saved.Expanded[anchor] = expanded;
                body.Text = expanded ? full : folded;
                var caption = fold.Value(expanded ? "fewer" : "all").Text();
                ((TextBlock)toggle.Content).Text = caption;
                AutomationProperties.SetName(toggle, caption);
            };
            prose.Children.Add(toggle);
        }
        layout.Children.Add(prose);
        return command;
    }

    private Button ApprovalAction(JsonElement descriptor)
    {
        var id = descriptor.Value("id").Text();
        var anchor = "transcript.card." + row!.Data.Value("requestId").Text() + "." + id;
        bool helper = descriptor.Value("helper").Flag();
        bool primary = descriptor.Value("primary").Flag();
        var button = RequestButton(descriptor.Value("label").Text(), anchor, helper, primary);
        button.Tag = id;
        button.IsEnabled = descriptor.Value("enabled").Flag();
        button.ToolTip = descriptor.Value("detail").OptionalText();
        var hint = descriptor.Value("key").OptionalText();
        if (hint is not null)
        {
            var caption = (TextBlock)button.Content;
            button.Content = null;
            caption.TextWrapping = TextWrapping.NoWrap;
            var key = hint == "Enter" ? RequestGlyph("return", "type.caption.size",
                primary ? caption.Foreground : TranscriptColors.Muted)
                : RequestLabel(hint, "caption", TranscriptColors.Muted);
            if (hint == "Enter") key.SetResourceReference(WidthProperty, "Design.type.caption.size");
            key.SetResourceReference(MarginProperty, "Design.row.gap.left");
            var face = new DockPanel();
            DockPanel.SetDock(key, Dock.Right);
            face.Children.Add(key);
            face.Children.Add(caption);
            button.Content = face;
        }
        var bound = row;
        button.Click += (_, _) => { if (ReferenceEquals(bound, row)) Submit(descriptor, true); };
        return button;
    }

    private static Button RequestButton(string label, string anchor, bool small, bool primary = false)
    {
        var button = new Button
        {
            Style = (Style)Application.Current.FindResource(primary ? "YaacPrimaryButton" : "YaacQuietButton"),
            Content = RequestLabel(label, small ? "caption" : "ui",
                small ? TranscriptColors.Muted : TranscriptColors.Text),
            VerticalAlignment = VerticalAlignment.Center,
        };
        var text = (TextBlock)button.Content;
        text.Name = "ApprovalButtonLabel";
        if (primary)
        {
            text.SetResourceReference(TextBlock.ForegroundProperty, "YaacOnAccent");
            text.FontWeight = button.FontWeight;
        }
        button.SetResourceReference(Control.FontSizeProperty, small ? "Design.type.caption.size" : "Design.type.ui.size");
        button.SetResourceReference(MinHeightProperty, small ? "Design.control.heightSmall" : "Design.control.height");
        button.SetResourceReference(Control.PaddingProperty, small ? "Design.control.padXSmall.horizontal" : "Design.control.padX.horizontal");
        AutomationProperties.SetName(button, label);
        AutomationProperties.SetAutomationId(button, anchor);
        return button;
    }

    private static TextBlock RequestLabel(string text, string role, Brush color)
    {
        var label = Label(text, color: color);
        label.VerticalAlignment = VerticalAlignment.Center;
        label.SetResourceReference(TextBlock.FontSizeProperty, "Design.type." + role + ".size");
        label.SetResourceReference(TextBlock.LineHeightProperty, "Design.type." + role + ".line");
        label.SetResourceReference(TextBlock.FontWeightProperty, "Design.type." + role + ".bold");
        label.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
        if (role == "mono") label.SetResourceReference(TextBlock.FontFamilyProperty, YaacFonts.CodeResource);
        return label;
    }

    private static TextBlock RequestGlyph(string icon, string size, Brush color)
    {
        var glyph = new TextBlock { FontFamily = YaacFonts.Icons, Foreground = color,
            HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
        glyph.SetResourceReference(TextBlock.TextProperty, "Design.icons." + icon);
        glyph.SetResourceReference(TextBlock.FontSizeProperty, "Design." + size);
        return glyph;
    }

    private static FrameworkElement RequestGlyphLine(TextBlock label, string? icon, string size, string slot, string gap, Brush? ink = null)
    {
        if (icon is null) return label;
        var line = new DockPanel();
        var box = new Grid();
        box.SetResourceReference(WidthProperty, "Design." + slot);
        box.SetResourceReference(MarginProperty, "Design." + gap + ".right");
        box.Children.Add(RequestGlyph(icon, size, ink ?? TranscriptColors.Muted));
        DockPanel.SetDock(box, Dock.Left);
        line.Children.Add(box);
        line.Children.Add(label);
        return line;
    }
}

/// Measures native controls using the breakpoints and row order calculated by the shared
/// action layout. Reflow changes tab order while keeping each button instance and its focus.
internal sealed class ApprovalActionPanel : Panel
{
    private sealed record Plan(double Width, int[][] Rows, bool Trailing);
    private double[] widths = [];
    private Plan[] plans = [];
    private double? helperWidth;
    private readonly List<(UIElement Child, Rect Bounds)> positions = [];

    public ApprovalActionPanel()
    {
        KeyboardNavigation.SetTabNavigation(this, KeyboardNavigationMode.Local);
    }

    public void SetLayout(JsonElement data)
    {
        widths = data.Value("widths").Elements().Select(x => x.GetDouble()).ToArray();
        plans = data.Value("plans").Elements().Select(plan => new Plan(
            plan.GetProperty("width").GetDouble(),
            plan.GetProperty("rows").EnumerateArray().Select(line => line.EnumerateArray().Select(x => x.GetInt32()).ToArray()).ToArray(),
            plan.Value("helperTrailing").Flag())).ToArray();
        helperWidth = data.Value("helperWidth").ValueKind == JsonValueKind.Number ? data.GetProperty("helperWidth").GetDouble() : null;
        InvalidateMeasure();
    }

    protected override Size MeasureOverride(Size available)
    {
        positions.Clear();
        var plan = plans.LastOrDefault(option => option.Width <= available.Width);
        if (plan is null || widths.Length + (helperWidth.HasValue ? 1 : 0) != InternalChildren.Count)
        {
            var offset = 0.0;
            foreach (UIElement child in InternalChildren)
            {
                child.Measure(available);
                positions.Add((child, new Rect(new Point(0, offset), child.DesiredSize)));
                offset += child.DesiredSize.Height;
            }
            return new Size(positions.Select(x => x.Bounds.Width).DefaultIfEmpty().Max(), offset);
        }
        var gap = DesignResources.Number("space.xs");
        var rowGap = DesignResources.Number("space.s");
        var room = double.IsInfinity(available.Width)
            ? plan.Width : available.Width;
        var top = 0.0;
        var tab = 0;
        for (int index = 0; index < plan.Rows.Length; index++)
        {
            var elements = plan.Rows[index];
            var left = 0.0;
            var height = 0.0;
            foreach (var item in elements)
            {
                var child = InternalChildren[item];
                var width = Math.Min(widths[item], room);
                if (child is Button { Content: DockPanel face } && face.Children[^1] is TextBlock caption)
                    caption.TextWrapping = width < widths[item] ? TextWrapping.Wrap : TextWrapping.NoWrap;
                child.Measure(new Size(width, available.Height));
                height = Math.Max(height, child.DesiredSize.Height);
                positions.Add((child, new Rect(left, top, width, child.DesiredSize.Height)));
                KeyboardNavigation.SetTabIndex(child, tab++);
                left += width + gap;
            }
            if (index == 0 && plan.Trailing && helperWidth is { } trailingWidth)
            {
                var helper = InternalChildren[widths.Length];
                helper.Measure(new Size(trailingWidth, available.Height));
                positions.Add((helper, new Rect(room - trailingWidth,
                    top + Math.Max(0, (height - helper.DesiredSize.Height) / 2), trailingWidth, helper.DesiredSize.Height)));
                height = Math.Max(height, helper.DesiredSize.Height);
                KeyboardNavigation.SetTabIndex(helper, tab++);
            }
            top += height + rowGap;
        }
        if (!plan.Trailing && helperWidth is { } widthBelow)
        {
            var helper = InternalChildren[widths.Length];
            var width = Math.Min(widthBelow, room);
            helper.Measure(new Size(width, available.Height));
            positions.Add((helper, new Rect(0, top, width, helper.DesiredSize.Height)));
            KeyboardNavigation.SetTabIndex(helper, tab);
            top += helper.DesiredSize.Height;
        }
        else if (plan.Rows.Length > 0)
            top -= rowGap;
        return new Size(room, top);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        foreach (var (child, bounds) in positions) child.Arrange(bounds);
        return finalSize;
    }
}
