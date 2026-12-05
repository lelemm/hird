using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Automation.Peers;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace Hird.WpfPreview.Views;

public sealed class TimelineRail : Canvas
{
    protected override AutomationPeer OnCreateAutomationPeer() => new RailPeer(this);

    private sealed class RailPeer(TimelineRail owner) : FrameworkElementAutomationPeer(owner)
    {
        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.List;
        protected override string GetClassNameCore() => nameof(TimelineRail);
    }
}

public partial class TranscriptView
{
    private sealed record RailCell(Button Hit, Border Ring, int First, int End, int DashFirst, int DashEnd, JsonElement Group);
    private sealed record RailDash(int First, int End, double Y, double BoundaryX, Border? Mark,
        int? Boundary, string Detail, string BoundaryDetail);

    private Prompt[] railEntries = [];
    private RailCell[] railCells = [];
    private RailDash[] railDashes = [];
    private Size? measuredRailViewport;
    private Size? projectedRailViewport;
    private string? railCursor;
    private int visibleRailPrompt = -1;
    private int? hotDash;
    private bool hotBoundary;
    private bool railKeyboard;
    private bool railGroupOpen;
    private int? captureRailCursor, captureRailGroup;
    private (int Index, string Detail)? captureRailHover;

    private void AttachTimelineViewport(ScrollContentPresenter? next)
    {
        if (ReferenceEquals(viewport, next)) return;
        if (viewport is not null) viewport.SizeChanged -= TimelineViewportChanged;
        viewport = next;
        if (viewport is not null) viewport.SizeChanged += TimelineViewportChanged;
    }

    private void TimelineViewportChanged(object sender, SizeChangedEventArgs args) => MeasureTimelineViewport();

    private void MeasureTimelineViewport()
    {
        if (Command is null || Timeline is null || viewport is null || string.IsNullOrEmpty(threadId)
            || railEntries.Length == 0 || !IsAncestorOf(viewport) || viewport.ActualHeight <= 0)
            return;
        var inset = DesignResources.Number("timeline.endInset");
        Canvas.SetTop(Timeline, viewport.TranslatePoint(new Point(), TimelineHost).Y + inset);
        var size = new Size((float)ActualWidth, (float)viewport.ActualHeight);
        if (size == measuredRailViewport) return;
        measuredRailViewport = size;
        Command("transcript.timelineViewport", new { width = size.Width, height = size.Height, threadId });
    }

    internal bool TimelineCaptureReady => railEntries.Length == 0 || measuredRailViewport is null
        || projectedRailViewport == measuredRailViewport;

    private static int RailIndex(JsonElement value) => value.TryGetInt32(out var number) ? number : 0;

    private void RenderTimeline(JsonElement view, bool switched)
    {
        if (switched)
        {
            measuredRailViewport = null;
            railCursor = null;
        }
        if (railGroupOpen && Window.GetWindow(this) is MainWindow window) window.DismissDialogMenu();
        ClearTimelineHover();
        Timeline.Children.Clear();
        railCells = [];
        railDashes = [];
        var bounds = view.Value("bounds").Elements().ToArray();
        projectedRailViewport = bounds.Length == 2 ? new Size(bounds[0].GetSingle(), bounds[1].GetSingle()) : null;
        railEntries = view.Value("entries").Elements().Select(marker => new Prompt(marker.Value("id").Text(),
            marker.Value("title").Text(), marker.Value("stamp").OptionalText(), marker.Value("boundary").Flag())).ToArray();
        if (railEntries.Length == 0 || projectedRailViewport is not { } size)
        {
            Timeline.Focusable = false;
            MeasureTimelineViewport();
            return;
        }
        MeasureTimelineViewport();

        captureRailCursor = OptionalRailIndex(view.Value("cursor"));
        captureRailGroup = OptionalRailIndex(view.Value("group"));
        var hover = view.Value("hover");
        captureRailHover = OptionalRailIndex(hover.Value("index")) is { } hoverIndex
            ? (hoverIndex, hover.Value("detail").Text()) : null;
        AutomationProperties.SetName(Timeline, view.Value("label").Text());
        var column = DesignResources.Number("timeline.column");
        Timeline.Width = column;
        Timeline.Height = Math.Max(0, size.Height - 2 * DesignResources.Number("timeline.endInset"));
        var marks = new Canvas { IsHitTestVisible = false };
        if (view.Value("dashes").GetArrayLength() > 0) Timeline.Children.Add(marks);

        railDashes = view.Value("dashes").Elements().Select(dash =>
        {
            var y = dash.Value("y").GetDouble();
            Border? mark = null;
            if (dash.Value("prompt").Flag())
            {
                mark = new Border();
                Canvas.SetLeft(mark, DesignResources.Number("timeline.markLeft"));
                marks.Children.Add(mark);
            }
            var boundaryX = dash.Value("boundaryX").GetDouble();
            int? boundary = null;
            foreach (var index in dash.Value("boundaries").Elements().Select(RailIndex))
            {
                boundary ??= index;
                var hollow = new Border
                {
                    Width = DesignResources.Number("timeline.boundaryWidth"),
                    Height = DesignResources.Number("timeline.boundaryHeight"),
                    Opacity = DesignResources.Number("timeline.mutedBoundary"),
                };
                hollow.SetResourceReference(Border.BorderThicknessProperty, "Design.line.hairline.thickness");
                hollow.SetResourceReference(Border.BorderBrushProperty, "HirdMuted");
                AutomationProperties.SetAutomationId(hollow, "timeline.compaction." + railEntries[index].Id);
                Canvas.SetLeft(hollow, boundaryX);
                Canvas.SetTop(hollow, y - hollow.Height / 2);
                marks.Children.Add(hollow);
            }
            return new RailDash(RailIndex(dash.Value("first")), RailIndex(dash.Value("end")), y, boundaryX,
                mark, boundary, dash.Value("detail").Text(), dash.Value("boundaryDetail").Text());
        }).ToArray();

        railCells = view.Value("cells").Elements().Select(data =>
        {
            var first = RailIndex(data.Value("first"));
            var ring = new Border { IsHitTestVisible = false };
            ring.SetResourceReference(Border.CornerRadiusProperty, "Design.radius.control.corners");
            ring.SetResourceReference(Border.BorderThicknessProperty, "Design.line.focus.thickness");
            var hit = new Button { Style = (Style)FindResource("TimelineCell"), Width = column, Height = column,
                Focusable = false, IsTabStop = false, Cursor = Cursors.Hand, Content = ring };
            var end = RailIndex(data.Value("end"));
            var cell = new RailCell(hit, ring, first, end, RailIndex(data.Value("dashFirst")),
                RailIndex(data.Value("dashEnd")), data.Value("group").Clone());
            AutomationProperties.SetAutomationId(hit, "timeline.cell." + railEntries[first].Id);
            AutomationProperties.SetName(hit, railEntries[first].Title);
            hit.MouseMove += (_, args) => HoverTimeline(cell, args.GetPosition(Timeline));
            hit.Click += (_, _) =>
            {
                Timeline.Focus();
                railKeyboard = false;
                SetTimelineCursor(first);
                if (cell.End - cell.First == 1) ScrollToPrompt(railEntries[first]);
                else OpenTimelineGroup(cell);
            };
            Canvas.SetTop(hit, data.Value("top").GetDouble());
            Timeline.Children.Add(hit);
            return cell;
        }).ToArray();
        Timeline.Focusable = railDashes.Length > 0;
        UpdateTimeline();
    }

    private static int? OptionalRailIndex(JsonElement value) =>
        value.ValueKind == JsonValueKind.Number ? value.GetInt32() : null;

    private int TimelineCursor()
    {
        var cursor = Array.FindIndex(railEntries, marker => marker.Id == railCursor);
        return cursor >= 0 ? cursor : Math.Max(0, visibleRailPrompt);
    }

    private void SetTimelineCursor(int index)
    {
        railCursor = railEntries[index].Id;
        AutomationProperties.SetItemStatus(Timeline, railEntries[index].Title);
        PaintTimeline();
    }

    private void TimelineFocusChanged(object sender, KeyboardFocusChangedEventArgs args)
    {
        if (Timeline.IsKeyboardFocused)
        {
            railKeyboard = true;
            if (railEntries.Length > 0) SetTimelineCursor(TimelineCursor());
        }
        PaintTimeline();
    }

    private void TimelineKey(object sender, KeyEventArgs args)
    {
        if (Keyboard.Modifiers != ModifierKeys.None || railEntries.Length == 0) return;
        var cursor = TimelineCursor();
        railKeyboard = true;
        switch (args.Key)
        {
            case Key.Up: SetTimelineCursor(Math.Max(0, cursor - 1)); break;
            case Key.Down: SetTimelineCursor(Math.Min(railEntries.Length - 1, cursor + 1)); break;
            case Key.Home: SetTimelineCursor(0); break;
            case Key.End: SetTimelineCursor(railEntries.Length - 1); break;
            case Key.Enter: ScrollToPrompt(railEntries[cursor]); break;
            case Key.Space:
                if (railCells.FirstOrDefault(cell => cell.First <= cursor && cursor < cell.End) is { } group)
                    OpenTimelineGroup(group);
                break;
            default: return;
        }
        args.Handled = true;
    }

    private void OpenTimelineGroup(RailCell cell, MainWindow? host = null)
    {
        if ((host ?? Window.GetWindow(this) as MainWindow) is not { Content: FrameworkElement root } window) return;
        ClearTimelineHover();
        var choices = cell.Group.Elements().Skip(1).Select((entry, index) =>
            (entry.Value("id").Text(), Index: cell.First + index)).ToDictionary(choice => choice.Item1, choice => choice.Index);
        var origin = cell.Hit.TranslatePoint(new Point(cell.Hit.Width, -cell.Hit.Height), root);
        var anchor = new Rect(origin, new Size(cell.Hit.Width, cell.Hit.Height));
        railGroupOpen = true;
        window.OpenDialogMenu(Timeline, "timeline.group", cell.Group, id =>
        {
            if (!choices.TryGetValue(id, out var index)) return;
            SetTimelineCursor(index);
            ScrollToPrompt(railEntries[index]);
        }, leadingCheck: false, onClose: () => railGroupOpen = false, fixedWidth: true, anchor: anchor,
            itemStyle: (Style)FindResource("HirdSettingsMenuItem"));
    }

    private void UpdateTimeline()
    {
        if (railDashes.Length == 0) return;
        var firstVisible = -1;
        var lastVisible = -1;
        foreach (var (row, top, bottom) in RealizedRows())
        {
            if (bottom <= 0 || top >= (panel?.ViewportHeight ?? 0)) continue;
            if (firstVisible < 0) firstVisible = row.Index;
            lastVisible = row.Index;
        }
        var firstPrompt = -1;
        var lastPrompt = -1;
        foreach (var (number, row) in loadedPrompts)
        {
            if (row <= firstVisible || firstPrompt < 0 && row <= lastVisible) firstPrompt = number;
            if (row <= lastVisible) lastPrompt = number;
        }
        visibleRailPrompt = Array.FindIndex(railEntries, marker => !marker.Boundary &&
            promptNumbers.TryGetValue(marker.Id, out var index) && index == firstPrompt);
        foreach (var dash in railDashes)
        {
            if (dash.Mark is not { } mark) continue;
            mark.Tag = firstPrompt >= 0 && railEntries[dash.First..dash.End].Any(marker => !marker.Boundary &&
                promptNumbers.TryGetValue(marker.Id, out var index) && index >= firstPrompt && index <= lastPrompt);
        }
        PaintTimeline();
    }

    private void PaintTimeline()
    {
        if (railDashes.Length == 0) return;
        int? cursor = captureRailCursor ?? (Timeline.IsKeyboardFocused && railKeyboard ? TimelineCursor() : null);
        foreach (var cell in railCells)
        {
            if (cursor >= cell.First && cursor < cell.End)
                cell.Ring.SetResourceReference(Border.BorderBrushProperty, "HirdFocus");
            else cell.Ring.ClearValue(Border.BorderBrushProperty);
        }
        for (var i = 0; i < railDashes.Length; i++)
        {
            var dash = railDashes[i];
            if (dash.Mark is not { } mark) continue;
            var active = cursor >= dash.First && cursor < dash.End;
            var lit = active || hotDash == i || mark.Tag is true;
            mark.Width = DesignResources.Number(lit ? "timeline.dashLit" : "timeline.dash");
            mark.Height = DesignResources.Number(active ? "line.focus" : "timeline.markStroke");
            mark.Opacity = lit ? 1 : DesignResources.Number("timeline.mutedDash");
            mark.SetResourceReference(Border.BackgroundProperty, active ? "HirdFocus" : lit ? "HirdText" : "HirdMuted");
            Canvas.SetTop(mark, dash.Y - mark.Height / 2);
        }
    }

    private void HoverTimeline(RailCell cell, Point point)
    {
        if (railGroupOpen || cell.DashFirst == cell.DashEnd) return;
        var index = Enumerable.Range(cell.DashFirst, cell.DashEnd - cell.DashFirst)
            .MinBy(i => Math.Abs(point.Y - railDashes[i].Y));
        var dash = railDashes[index];
        var boundary = dash.Boundary.HasValue && point.X >= dash.BoundaryX;
        if (hotDash == index && hotBoundary == boundary) return;
        ShowTimelineCard(index, boundary);
    }

    private void TimelineMouseLeave(object sender, MouseEventArgs args) => ClearTimelineHover();

    private void ClearTimelineHover()
    {
        if (hotDash is null) return;
        hotDash = null;
        TimelineCards.Children.Clear();
        PaintTimeline();
    }

    private void ShowTimelineCard(int index, bool boundary, MainWindow? host = null, string? forcedDetail = null)
    {
        if (index >= railDashes.Length || (host ?? Window.GetWindow(this) as MainWindow)?.Content is not FrameworkElement root) return;
        hotDash = index;
        hotBoundary = boundary;
        PaintTimeline();
        var dash = railDashes[index];
        var label = railEntries[boundary ? dash.Boundary ?? dash.First : dash.First].Title;
        var detail = forcedDetail ?? (boundary ? dash.BoundaryDetail : dash.Detail);
        var body = new StackPanel();
        body.Children.Add(TimelineCardLine(label, "ui", "HirdText"));
        if (detail.Length > 0) body.Children.Add(TimelineCardLine(detail, "caption", "HirdMuted"));
        var plate = new FloatingPlate { Child = body };
        plate.SetResourceReference(Border.PaddingProperty, "Design.space.m.thickness");
        plate.SetResourceReference(Border.BackgroundProperty, "HirdRaised");
        plate.SetResourceReference(Border.CornerRadiusProperty, "Design.radius.card.corners");
        plate.SetResourceReference(FloatingPlate.ShadowInkProperty, "HirdMenuShadow");
        plate.SetResourceReference(FloatingPlate.ShadowOffsetProperty, "Design.depth.menu.y");
        plate.SetResourceReference(FloatingPlate.ShadowFeatherProperty, "Design.depth.menu.blur");
        AutomationProperties.SetAutomationId(plate, "timeline.tooltip");

        var inset = DesignResources.Number("space.s");
        plate.Width = Math.Max(0, Math.Min(DesignResources.Number("menu.width"), root.ActualWidth - 2 * inset));
        plate.Measure(new Size(plate.Width, double.PositiveInfinity));
        var at = Timeline.TranslatePoint(new Point(Timeline.Width + inset, dash.Y), root);
        var x = Math.Clamp(at.X, inset, Math.Max(inset, root.ActualWidth - inset - plate.Width));
        var y = Math.Clamp(at.Y - plate.DesiredSize.Height / 2, inset,
            Math.Max(inset, root.ActualHeight - inset - plate.DesiredSize.Height));
        var origin = root.TranslatePoint(new Point(x, y), TimelineCards);
        TimelineCards.Children.Clear();
        TimelineCards.Children.Add(plate);
        Canvas.SetLeft(plate, origin.X);
        Canvas.SetTop(plate, origin.Y);
    }

    private static TextBlock TimelineCardLine(string label, string type, string ink)
    {
        var text = new TextBlock { Text = label, TextTrimming = TextTrimming.CharacterEllipsis,
            LineStackingStrategy = LineStackingStrategy.BlockLineHeight };
        text.SetResourceReference(TextBlock.FontSizeProperty, "Design.type." + type + ".size");
        text.SetResourceReference(TextBlock.LineHeightProperty, "Design.type." + type + ".line");
        text.SetResourceReference(TextBlock.ForegroundProperty, ink);
        return text;
    }

    internal void ApplyTimelineCapturePose(MainWindow window)
    {
        if (captureRailGroup is { } cursor &&
            railCells.FirstOrDefault(cell => cell.First <= cursor && cursor < cell.End) is { } cell)
            OpenTimelineGroup(cell, window);
        else if (captureRailHover is { } hover) ShowTimelineCard(hover.Index, false, window, hover.Detail);
    }
}
