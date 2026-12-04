using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;

namespace Yaac.WpfPreview;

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

    protected override void OnRender(DrawingContext drawing)
    {
        if (ShadowInk is { Color.A: > 0 } ink && ShadowFeather > 0 && RenderSize.Width > 1 && RenderSize.Height > 1)
        {
            var rect = new Rect(new Point(0, ShadowOffset), RenderSize);
            var feather = Math.Min(ShadowFeather, Math.Min(rect.Width, rect.Height) - .1);
            var steps = (int)Math.Ceiling(feather);
            var radius = CornerRadius.TopLeft + feather / 2;
            var previous = 0.0;
            for (var step = 0; step < steps; step++)
            {
                var outward = feather * (.5 - (step + .5) / steps);
                var layer = Rect.Inflate(rect, outward, outward);
                var rounded = Math.Clamp(radius + outward, 0, Math.Min(layer.Width, layer.Height) / 2);
                var target = ink.Color.A / 255.0 * (step + 1) / steps;
                drawing.PushOpacity((target - previous) / (1 - previous));
                drawing.DrawRoundedRectangle(Brushes.Black, null, layer, rounded, rounded);
                drawing.Pop();
                previous = target;
            }
        }
        base.OnRender(drawing);
    }
}
