using System.ComponentModel;
using System.Text.Json;
using System.Windows;
using System.Windows.Data;
using System.Windows.Media;

namespace Hird.WpfPreview;

internal static class Palette
{
    private static readonly (string Name, uint Dark, uint Light)[] Colors =
    [
        ("HirdCanvas",      0x16181D, 0xFFFFFF),
        ("HirdPanel",       0x1B1E24, 0xF5F6F8),
        ("HirdCard",        0x22262E, 0xF7F8FA),
        ("HirdRaised",      0x22262E, 0xF7F8FA),
        ("HirdInput",       0x1E2128, 0xF3F4F7),
        ("HirdRule",        0x2E333D, 0xDADDE3),
        ("HirdText",        0xD8DADE, 0x1A1D23),
        ("HirdMuted",       0x9AA2AF, 0x5B6472),
        ("HirdAccent",      0xE6E8EC, 0x1A1D23),
        ("HirdOnAccent",    0x16181D, 0xFFFFFF),
        ("HirdLink",        0xE6E8EC, 0x1A1D23),
        ("HirdSelected",    0x2A2E37, 0xE6E8EC),
        ("HirdHover",       0x1E2128, 0xF3F4F7),
        ("HirdUnread",      0x6495ED, 0x4A7FE0),
        ("HirdWarning",     0xF2B24C, 0x8F5600),
        ("HirdFailure",     0xFF7C87, 0xBF2636),
        ("HirdSuccess",     0x4CC38A, 0x17754D),
        ("HirdUser",        0x2D333E, 0xE3E7EE),
        ("HirdCodeKeyword", 0xC68CFF, 0x8A2BC2),
        ("HirdCodeString",  0x9ECE6A, 0x2E7D32),
        ("HirdCodeComment", 0x7E9C6E, 0x4E7A3A),
        ("HirdCodeNumber",  0xF09A5C, 0xB35000),
        ("HirdCodeType",    0x6CC4FF, 0x1A5FB4),
        ("HirdDiffAdded",   0x1B322C, 0xE7F5EB),
        ("HirdDiffRemoved", 0x39252D, 0xFBEAEC),
        ("HirdDiffAddWord", 0x285943, 0xB9E7C8),
        ("HirdDiffDelWord", 0x663947, 0xF6BEC5),
        ("HirdFast",        0xF5C518, 0x9A7000),
        ("HirdUltrafast",   0x5BA8FF, 0x1764BA),
        // `!command` mode and command blocks (P346); the same values as egui's Palette.shell.
        ("HirdShell",       0x9DBF7A, 0x4A6E2C),
    ];

    private static readonly Dictionary<string, (SolidColorBrush Brush, Swatch Swatch)> Brushes = new(StringComparer.Ordinal);
    private static string requested = "dark";

    internal static Brush Brush(string name) => Brushes[name].Brush;
    internal static bool IsDark { get; private set; }
    internal static bool FollowsSystem => requested == "system";

    private static JsonElement custom;
    private static JsonElement design;

    internal static void SetDesignColors(JsonElement palettes)
    {
        if (palettes.ValueKind != JsonValueKind.Array || palettes.GetArrayLength() != 2) return;
        design = palettes.Clone();
        Refresh();
    }

    internal static void SetTheme(string theme, JsonElement palette = default)
    {
        custom = theme == "custom" && palette.ValueKind == JsonValueKind.Object ? palette.Clone() : default;
        requested = custom.ValueKind == JsonValueKind.Object ? (custom.GetProperty("dark").GetBoolean() ? "dark" : "light") : theme;
        var app = Application.Current;
#pragma warning disable WPF0001 // Preview uses WPF's Fluent control resources.
        var mode = requested switch { "light" => ThemeMode.Light, "system" => ThemeMode.System, _ => ThemeMode.Dark };
        if (app.ThemeMode != mode)
            app.ThemeMode = mode;
#pragma warning restore WPF0001
        Refresh();
    }

    internal static void Refresh()
    {
        var app = Application.Current;
        var light = requested == "light" || requested == "system"
            && app.TryFindResource("ApplicationBackgroundBrush") is SolidColorBrush background
            && background.Color.R + background.Color.G + background.Color.B > 381;
        IsDark = !light;
        var currentPalette = custom.ValueKind == JsonValueKind.Object ? custom
            : design.ValueKind == JsonValueKind.Array ? design[light ? 1 : 0] : default;
        if (currentPalette.ValueKind == JsonValueKind.Object && currentPalette.TryGetProperty("HirdScrim", out var scrim)
            && scrim.TryGetUInt32(out var argb))
            SetColor("HirdScrim", argb, (byte)(argb >> 24));
        else
        {
            var token = light ? "Design.depth.scrimLight" : "Design.depth.scrimDark";
            var fallback = app.TryFindResource(token) is double alpha ? (byte)Math.Round(alpha * 255) : (byte)0;
            SetColor("HirdScrim", 0, fallback);
        }
        var tone = light ? "light" : "dark";
        if (app.TryFindResource("Design.depth.dialog." + tone) is double dialogShadow)
            SetColor("HirdDialogShadow", 0, (byte)(dialogShadow * 255));
        if (app.TryFindResource("Design.depth.menu." + tone) is double menuShadow)
            SetColor("HirdMenuShadow", 0, (byte)(menuShadow * 255));
        foreach (var (name, darkValue, lightValue) in Colors)
        {
            var value = light ? lightValue : darkValue;
            if (currentPalette.ValueKind == JsonValueKind.Object && currentPalette.TryGetProperty(name, out var projected)
                && projected.ValueKind == JsonValueKind.Number && projected.TryGetUInt32(out var rgb))
                value = rgb;
            SetColor(name, value);
        }
        if (currentPalette.ValueKind == JsonValueKind.Object)
        {
            foreach (var swatch in currentPalette.EnumerateObject())
                if (swatch.Name != "HirdScrim" && swatch.Value.ValueKind == JsonValueKind.Number && swatch.Value.TryGetUInt32(out var value))
                    SetColor(swatch.Name, value);
        }

        void SetColor(string name, uint value, byte alpha = 255)
        {
            var color = Color.FromArgb(alpha, (byte)(value >> 16), (byte)(value >> 8), (byte)value);
            if (Brushes.TryGetValue(name, out var current))
            {
                current.Swatch.Set(color);
                return;
            }
            var source = new Swatch(color);
            var brush = new SolidColorBrush();
            // A binding keeps brushes mutable even when a template shares them by reference.
            BindingOperations.SetBinding(brush, SolidColorBrush.ColorProperty, new Binding(nameof(Swatch.Color)) { Source = source });
            Brushes[name] = (brush, source);
            app.Resources[name] = brush;
            // Fluent inputs share this focus brush. Use the same outline as HIRD controls.
            if (name == "HirdAccent")
                app.Resources["TextControlBorderBrushFocused"] = brush;
        }
    }

    private sealed class Swatch(Color color) : INotifyPropertyChanged
    {
        public Color Color { get; private set; } = color;
        public event PropertyChangedEventHandler? PropertyChanged;

        public void Set(Color value)
        {
            if (Color == value) return;
            Color = value;
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(Color)));
        }
    }
}
