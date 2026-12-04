using System.Text.Json;
using System.Windows;
using System.Windows.Media;

namespace Yaac.WpfPreview;

internal static class DesignResources
{
    private static bool applied;
    internal static void Apply(JsonElement metrics)
    {
        if (applied || metrics.ValueKind != JsonValueKind.Object) return;
        applied = true;
        Install(metrics, "Design.");
    }

    internal static double Number(string name) => (double)Application.Current.Resources["Design." + name];

    private static void Install(JsonElement obj, string prefix)
    {
        var resources = Application.Current.Resources;
        foreach (var property in obj.EnumerateObject())
        {
            var key = prefix + property.Name;
            if (property.Value.ValueKind == JsonValueKind.Object)
            {
                Install(property.Value, key + ".");
                continue;
            }
            if (property.Value.ValueKind is JsonValueKind.True or JsonValueKind.False)
            {
                resources[key] = property.Value.GetBoolean() ? FontWeights.Bold : FontWeights.Normal;
                continue;
            }
            if (key == "Design.drawn.bolt.points" && property.Value.ValueKind == JsonValueKind.Array)
            {
                var points = new PointCollection();
                foreach (var xy in property.Value.EnumerateArray())
                    points.Add(new Point(xy[0].GetDouble(), xy[1].GetDouble()));
                points.Freeze();
                resources[key] = points;
                continue;
            }
            if (prefix is "Design.icons." or "Design.symbols." or "Design.commander.symbols.")
            {
                resources[key] = char.ConvertFromUtf32(property.Value.GetInt32());
                continue;
            }
            if (property.Value.ValueKind != JsonValueKind.Number || !property.Value.TryGetDouble(out var value)) continue;
            resources[key] = value;
            resources[key + ".thickness"] = new Thickness(value);
            resources[key + ".corners"] = new CornerRadius(value);
            resources[key + ".grid"] = new GridLength(value);
            resources[key + ".vertical"] = new Thickness(0, value, 0, value);
            resources[key + ".horizontal"] = new Thickness(value, 0, value, 0);
            resources[key + ".top"] = new Thickness(0, value, 0, 0);
            resources[key + ".left"] = new Thickness(value, 0, 0, 0);
            resources[key + ".right"] = new Thickness(0, 0, value, 0);
            resources[key + ".bottom"] = new Thickness(0, 0, 0, value);
            if (key == "Design.row.inset")
                resources["SidebarListGutter"] = new Thickness(0, 0, -value, 0);
        }
    }
}
