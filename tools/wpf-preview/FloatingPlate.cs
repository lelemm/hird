using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;

namespace Hird.WpfPreview;

// egui feathers the edge of the offset rounded fill. Keep the shadow behind the
// card so its contents retain their native antialiasing.
public class FloatingPlate : Border
{
    public static readonly DependencyProperty ShadowInkProperty = DependencyProperty.Register(
        nameof(ShadowInk), typeof(SolidColorBrush), typeof(FloatingPlate),
        new FrameworkPropertyMetadata(null, FrameworkPropertyMetadataOptions.AffectsRender));
    public static readonly DependencyProperty ShadowOffsetProperty = DependencyProperty.Register(
        nameof(ShadowOffset), typeof(double), typeof(FloatingPlate),
        new FrameworkPropertyMetadata(0.0, FrameworkPropertyMetadataOptions.AffectsRender));
    public static readonly DependencyProperty ShadowFeatherProperty = DependencyProperty.Register(
        nameof(ShadowFeather), typeof(double), typeof(FloatingPlate),
        new FrameworkPropertyMetadata(0.0, FrameworkPropertyMetadataOptions.AffectsRender));

    public SolidColorBrush? ShadowInk { get => (SolidColorBrush?)GetValue(ShadowInkProperty); set => SetValue(ShadowInkProperty, value); }
    public double ShadowOffset { get => (double)GetValue(ShadowOffsetProperty); set => SetValue(ShadowOffsetProperty, value); }
    public double ShadowFeather { get => (double)GetValue(ShadowFeatherProperty); set => SetValue(ShadowFeatherProperty, value); }

    internal static FloatingPlate Menu(FrameworkElement content)
    {
        var plate = new FloatingPlate();
        plate.SetResourceReference(BackgroundProperty, "HirdRaised");
        plate.SetResourceReference(CornerRadiusProperty, "Design.radius.card.corners");
        plate.SetResourceReference(ShadowInkProperty, "HirdMenuShadow");
        plate.SetResourceReference(ShadowOffsetProperty, "Design.depth.menu.y");
        plate.SetResourceReference(ShadowFeatherProperty, "Design.depth.menu.blur");
        var edge = new Border { IsHitTestVisible = false };
        edge.SetResourceReference(CornerRadiusProperty, "Design.radius.card.corners");
        edge.SetResourceReference(BorderThicknessProperty, "Design.line.hairline.thickness");
        edge.SetResourceReference(BorderBrushProperty, "HirdRule");
        var layers = new Grid();
        layers.Children.Add(content);
        layers.Children.Add(edge);
        plate.Child = layers;
        return plate;
    }

    internal static Point MenuPosition(Rect window, Rect anchor, Size menu, bool rightAligned)
    {
        var inset = DesignResources.Number("space.s");
        var gap = anchor.Width > 0 || anchor.Height > 0 ? DesignResources.Number("space.xs") : 0;
        var x = rightAligned ? anchor.Right - menu.Width : anchor.Left;
        var y = anchor.Bottom + gap;
        if (y + menu.Height > window.Bottom - inset)
            y = anchor.Top - gap - menu.Height;
        return new Point(Math.Max(window.Left + inset, Math.Min(x, window.Right - inset - menu.Width)),
            Math.Max(window.Top + inset, Math.Min(y, window.Bottom - inset - menu.Height)));
    }

    protected override void OnRender(DrawingContext drawing)
    {
        if (ShadowInk is { Color.A: > 0 } ink && ShadowFeather > 0 && RenderSize.Width > 1 && RenderSize.Height > 1)
            DrawShadow(drawing, ink);
        base.OnRender(drawing);
    }

    private void DrawShadow(DrawingContext drawing, SolidColorBrush ink)
    {
        var rect = new Rect(new Point(0, ShadowOffset), RenderSize);
        var feather = Math.Min(ShadowFeather, Math.Min(rect.Width, rect.Height) - .1);
        var radius = Math.Min(CornerRadius.TopLeft + feather / 2, Math.Min(rect.Width, rect.Height) / 2);
        var outerRadius = radius + feather / 2;
        var innerStop = (radius - feather / 2) / outerRadius;
        var outer = Rect.Inflate(rect, feather / 2, feather / 2);
        var clear = Color.FromArgb(0, ink.Color.R, ink.Color.G, ink.Color.B);

        // The borders share a single penumbra with the corners. Paint each point once
        // so low-alpha layers cannot lose precision when composited over a dark scrim.
        var left = outer.Left + outerRadius;
        var right = outer.Right - outerRadius;
        var top = outer.Top + outerRadius;
        var bottom = outer.Bottom - outerRadius;
        if (right > left && bottom > top)
            drawing.DrawRectangle(ink, null, new Rect(new Point(left, top), new Point(right, bottom)));
        if (right > left)
        {
            PaintEdge(new Rect(new Point(left, outer.Top), new Point(right, top)),
                new Point(0, outer.Top + feather), new Point(0, outer.Top));
            PaintEdge(new Rect(new Point(left, bottom), new Point(right, outer.Bottom)),
                new Point(0, outer.Bottom - feather), new Point(0, outer.Bottom));
        }
        if (bottom > top)
        {
            PaintEdge(new Rect(new Point(outer.Left, top), new Point(left, bottom)),
                new Point(outer.Left + feather, 0), new Point(outer.Left, 0));
            PaintEdge(new Rect(new Point(right, top), new Point(outer.Right, bottom)),
                new Point(outer.Right - feather, 0), new Point(outer.Right, 0));
        }
        PaintCorner(new Point(outer.Left, outer.Top), new Point(left, top));
        PaintCorner(new Point(right, outer.Top), new Point(right, top));
        PaintCorner(new Point(outer.Left, bottom), new Point(left, bottom));
        PaintCorner(new Point(right, bottom), new Point(right, bottom));

        void PaintEdge(Rect edge, Point inside, Point outside)
        {
            var brush = new LinearGradientBrush(ink.Color, clear, inside, outside) { MappingMode = BrushMappingMode.Absolute };
            brush.Freeze();
            drawing.DrawRectangle(brush, null, edge);
        }

        void PaintCorner(Point location, Point center)
        {
            var brush = new RadialGradientBrush
            {
                MappingMode = BrushMappingMode.Absolute,
                Center = center, GradientOrigin = center,
                RadiusX = outerRadius, RadiusY = outerRadius,
            };
            brush.GradientStops.Add(new GradientStop(ink.Color, innerStop));
            brush.GradientStops.Add(new GradientStop(clear, 1));
            brush.Freeze();
            drawing.DrawRectangle(brush, null, new Rect(location, new Size(outerRadius, outerRadius)));
        }
    }
}
