using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Shapes;

namespace Yaac.WpfPreview.Views;

public sealed class UsageMeter : Button
{
    private JsonElement previous;
    public bool Compact { get; set; }

    public UsageMeter()
    {
        Padding = new Thickness(0);
        AutomationProperties.SetAutomationId(this, "sidebar.footer.status");
    }

    internal void Render(JsonElement footer)
    {
        if (TranscriptJson.Same(previous, footer)) return;
        previous = footer.Snapshot();
        AutomationProperties.SetName(this, footer.Text("label"));
        ToolTip = footer.Text(Compact ? "railHelp" : "label");
        var accounts = footer.Get("accounts").Elements().ToArray();
        if (Compact)
        {
            var cells = new StackPanel();
            foreach (var account in accounts)
            {
                var cell = new DockPanel { LastChildFill = false };
                cell.Height = Metric("usage.railAccount");
                var glyph = Provider(account, Metric("type.caption.size"));
                glyph.HorizontalAlignment = HorizontalAlignment.Center;
                glyph.Margin = new Thickness(0, Metric("space.xs"), 0, 0);
                DockPanel.SetDock(glyph, Dock.Top);
                cell.Children.Add(glyph);
                var bar = Bar(account, account.Get("tightest"), footer.Text("pressedColor"));
                bar.HorizontalAlignment = HorizontalAlignment.Center;
                bar.Margin = new Thickness(0, 0, 0, Metric("space.xs"));
                DockPanel.SetDock(bar, Dock.Bottom);
                cell.Children.Add(bar);
                cells.Children.Add(cell);
            }
            var hub = new Grid { Height = Metric("row.iconHit") };
            hub.Children.Add(Hub(footer, Metric("row.icon")));
            cells.Children.Add(hub);
            Content = cells;
        }
        else Content = new Cluster(footer, accounts);
    }

    private sealed class Cluster : Panel
    {
        private readonly (FrameworkElement Mark, FrameworkElement Value)[] accounts;
        private readonly FrameworkElement hub;
        private readonly StackPanel counts = new() { Orientation = Orientation.Horizontal };
        private readonly (string Kind, int Index)[] priority;
        private readonly List<FrameworkElement> visible = new();

        public Cluster(JsonElement model, JsonElement[] usage)
        {
            ClipToBounds = true;
            priority = model.Get("priority").Elements().Select(part => (
                part.Text("kind"), part.Get("index").ValueKind == JsonValueKind.Number ? part.Get("index").GetInt32() : -1
            )).ToArray();
            accounts = usage.Select(account =>
            {
                var mark = new StackPanel { Orientation = Orientation.Horizontal };
                var glyph = Provider(account, Metric("usage.glyph"));
                glyph.Margin = new Thickness(0, 0, Metric("usage.glyphGap"), 0);
                mark.Children.Add(glyph);
                mark.Children.Add(Bar(account, account.Get("tightest"), model.Text("pressedColor")));
                var value = Label(account.Get("tightest").Text("text"), caption: true, "YaacFailure");
                value.Margin = new Thickness(Metric("usage.textGap"), 0, 0, 0);
                Children.Add(mark);
                Children.Add(value);
                return ((FrameworkElement)mark, (FrameworkElement)value);
            }).ToArray();
            hub = Hub(model, Metric("usage.glyph"));
            Children.Add(hub);
            foreach (var count in model.Get("compactCounts").Elements())
            {
                var label = Counts(count.Text());
                label.Margin = new Thickness(Metric("usage.glyphGap"), 0, 0, 0);
                counts.Children.Add(label);
            }
            Children.Add(counts);
        }

        protected override Size MeasureOverride(Size available)
        {
            foreach (UIElement child in Children)
                child.Measure(new Size(double.PositiveInfinity, available.Height));
            var shown = new bool[accounts.Length];
            int text = -1;
            bool showCounts = false;
            double width = Metric("usage.pad") * 2 + hub.DesiredSize.Width;
            foreach (var (kind, index) in priority)
            {
                if (kind == "syncCounts")
                {
                    if (width + counts.DesiredSize.Width <= available.Width)
                    {
                        showCounts = true;
                        width += counts.DesiredSize.Width;
                    }
                    break;
                }
                bool isText = kind == "accountText";
                double extra = isText ? accounts[index].Value.DesiredSize.Width
                    : accounts[index].Mark.DesiredSize.Width + Metric("usage.itemGap");
                if (width + extra > available.Width) break;
                width += extra;
                if (isText) text = index;
                else shown[index] = true;
            }
            visible.Clear();
            for (int i = 0; i < accounts.Length; i++)
            {
                if (!shown[i]) continue;
                visible.Add(accounts[i].Mark);
                if (text == i) visible.Add(accounts[i].Value);
            }
            visible.Add(hub);
            if (showCounts) visible.Add(counts);
            return new Size(Math.Ceiling(width), Metric("row.one"));
        }

        protected override Size ArrangeOverride(Size finalSize)
        {
            var left = Metric("usage.pad");
            foreach (var child in visible)
            {
                var size = child.DesiredSize;
                child.Arrange(new Rect(left, 0, size.Width, finalSize.Height));
                left += size.Width;
                if (accounts.Any(account => account.Mark == child && !visible.Contains(account.Value) || account.Value == child))
                    left += Metric("usage.itemGap");
            }
            foreach (UIElement child in Children)
                if (!visible.Contains(child))
                    child.Arrange(new Rect(-child.DesiredSize.Width, 0, child.DesiredSize.Width, 0));
            return finalSize;
        }
    }

    internal static double Metric(string key) => DesignResources.Number(key);

    internal static TextBlock Label(string text, bool caption = false, string? color = null)
    {
        var label = new TextBlock { Text = text, VerticalAlignment = VerticalAlignment.Center };
        label.SetResourceReference(FontFamilyProperty, "YaacUiFont");
        label.SetResourceReference(FontSizeProperty, caption ? "Design.type.caption.size" : "Design.type.ui.size");
        label.SetResourceReference(ForegroundProperty, color ?? (caption ? "YaacMuted" : "YaacText"));
        return label;
    }

    internal static FrameworkElement Counts(string text)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal };
        int start = 0;
        for (int i = 0; i < text.Length; i++)
        {
            if (Application.Current.TryFindResource("Design.symbols." + text[i]) is not string glyph) continue;
            if (start < i) row.Children.Add(Label(text[start..i], caption: true));
            var icon = Label(glyph, caption: true);
            icon.FontFamily = YaacFonts.Icons;
            icon.Width = Metric("type.caption.size");
            icon.TextAlignment = TextAlignment.Center;
            if (i + 1 < text.Length && text[i + 1] != ' ')
                icon.Margin = new Thickness(0, 0, Metric("space.hair"), 0);
            row.Children.Add(icon);
            start = i + 1;
        }
        if (start < text.Length) row.Children.Add(Label(text[start..], caption: true));
        return row;
    }

    internal static FrameworkElement Hub(JsonElement footer, double size)
    {
        bool reachable = footer.Get("reachable").Flag();
        var label = Label("", color: reachable ? "YaacMuted" : "YaacFailure");
        label.SetResourceReference(FontFamilyProperty, "YaacIconFont");
        label.SetResourceReference(TextBlock.TextProperty, reachable ? "Design.icons.connected" : "Design.icons.disconnected");
        label.FontSize = label.Width = size;
        label.TextAlignment = TextAlignment.Center;
        label.HorizontalAlignment = HorizontalAlignment.Center;
        return label;
    }

    internal static FrameworkElement Provider(JsonElement account, double size)
    {
        var geometry = AgentsRow.ReadLogo(account.Text("logo"));
        FrameworkElement mark;
        if (geometry is not null)
        {
            var logo = new Path { Data = geometry, Stretch = Stretch.Uniform, Height = size };
            if (ColorOf(account.Text("logoColor")) is Color ink) logo.Fill = new SolidColorBrush(ink);
            else logo.SetResourceReference(Shape.FillProperty, "YaacText");
            mark = logo;
        }
        else
        {
            var name = account.Text("label");
            var fallback = Label(name.Length == 0 ? "" : name[..1], caption: true);
            fallback.FontSize = size;
            fallback.TextAlignment = TextAlignment.Center;
            mark = fallback;
        }
        mark.Width = size;
        mark.VerticalAlignment = VerticalAlignment.Center;
        return mark;
    }

    internal static FrameworkElement Bar(JsonElement account, JsonElement bar, string emptyColor = "")
    {
        var track = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        var ink = ColorOf(account.Text("color"));
        var opacity = account.Get("opacity");
        var size = Metric("usage.segment");
        foreach (var segment in bar.Get("segments").Elements())
        {
            var fill = segment.GetDouble();
            var block = new Border { Width = size, Height = size, CornerRadius = new CornerRadius(Metric("usage.segmentRadius")) };
            if (track.Children.Count > 0)
                block.Margin = new Thickness(Metric("usage.segmentGap"), 0, 0, 0);
            if (fill == 0 && ColorOf(emptyColor) is Color empty) block.Background = new SolidColorBrush(empty);
            else if (fill == 0) block.SetResourceReference(BackgroundProperty, "YaacSelected");
            else
            {
                if (ink is Color color) block.Background = new SolidColorBrush(color);
                else block.SetResourceReference(BackgroundProperty, "YaacMuted");
                block.Opacity = fill * (opacity.ValueKind == JsonValueKind.Number ? opacity.GetDouble() : 1);
            }
            track.Children.Add(block);
        }
        return track;
    }

    internal static Color? ColorOf(string value) => value.Length == 7 ? (Color)ColorConverter.ConvertFromString(value) : null;
}
