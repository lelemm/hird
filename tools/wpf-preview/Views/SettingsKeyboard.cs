using System.Globalization;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Input;
using System.Windows.Media;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private sealed record KeyboardColumns(double Shortcut, double Clear, double Reset, double Terminal,
        bool StackActions, bool StackShortcut)
    {
        public double ShortcutRightInset => StackActions ? 0 : Terminal + Clear + Reset + 2 * Metric("space.l");
    }

    private static double Metric(string name) => DesignResources.Number(name);

    private double SettingsTextWidth(string value, string role, bool bold = false, bool shortcutSymbols = false)
    {
        var font = new Typeface(YaacFonts.Ui, FontStyles.Normal, bold ? FontWeights.Bold : FontWeights.Normal, FontStretches.Normal);
        var runs = shortcutSymbols ? KeyboardShortcutRuns(value).ToArray() : [];
        if (shortcutSymbols) value = string.Concat(runs.Select(run => run.Text));
        var line = new FormattedText(value, CultureInfo.CurrentUICulture, FlowDirection.LeftToRight, font,
            Metric("type." + role + ".size"), Brushes.Black, VisualTreeHelper.GetDpi(this).PixelsPerDip);
        int offset = 0;
        foreach (var run in runs)
        {
            if (run.Font is not null) line.SetFontFamily(run.Font, offset, run.Text.Length);
            offset += run.Text.Length;
        }
        return line.WidthIncludingTrailingWhitespace;
    }

    private static IEnumerable<(string Text, FontFamily? Font)> KeyboardShortcutRuns(string label)
    {
        int start = 0;
        for (int index = 0; index < label.Length; index++)
        {
            if (Application.Current.TryFindResource("Design.symbols." + label[index]) is not string glyph) continue;
            if (index > start) yield return (label[start..index], null);
            yield return (glyph, YaacFonts.Icons);
            start = index + 1;
        }
        if (start < label.Length) yield return (label[start..], null);
    }

    private sealed class KeyboardPage
    {
        private readonly SettingsView owner;
        private readonly TextBlock heading = PreferenceText("", "title");
        private readonly TextBlock help = PreferenceText("", "caption");
        private readonly Button reset;
        private readonly StackPanel sections = new();
        private readonly Dictionary<string, KeyboardSection> groups = new(StringComparer.Ordinal);
        private JsonElement view;
        private KeyboardColumns? columns;

        public StackPanel Root { get; } = new();

        public KeyboardPage(SettingsView owner)
        {
            this.owner = owner;
            reset = owner.KeyboardButton("settings.action.resetAllShortcuts");
            heading.FontWeight = FontWeights.Bold;
            heading.Padding = new Thickness(0, (Metric("row.one") - Metric("type.title.line")) / 2, 0, 0);
            heading.Height = Metric("row.one");
            AutomationProperties.SetAutomationId(heading, "settings.title");
            var title = new Grid { Height = Metric("row.one") };
            reset.HorizontalAlignment = HorizontalAlignment.Right;
            reset.Click += (_, _) =>
            {
                if (Flag(view, "resetAll"))
                    owner.SendAction("keys.resetAll");
            };
            title.Children.Add(heading);
            title.Children.Add(reset);
            Root.Children.Add(title);
            help.Margin = new Thickness(0, Metric("space.xs"), 0, 0);
            help.TextWrapping = TextWrapping.Wrap;
            help.TextTrimming = TextTrimming.None;
            help.LineHeight = Metric("type.caption.line") - 2;
            Root.Children.Add(help);
            Root.Children.Add(sections);
        }

        public void Apply(string title, JsonElement next)
        {
            if (view.ValueKind == JsonValueKind.Object && view.GetRawText() == next.GetRawText())
                return;

            view = next.Clone();
            columns = null;
            heading.Text = title;
            help.Text = Str(view, "recordHelp");
            var resetLabel = Str(view, "resetAllLabel");
            KeyboardButtonLabel(reset, resetLabel, Flag(view, "resetAll"), Str(view, "resetAllDisabled"));
            reset.Width = Math.Ceiling(owner.SettingsTextWidth(resetLabel, "ui") + 2 * Metric("control.padX"));
            heading.Margin = new Thickness(0, 0, reset.Width + Metric("space.l"), 0);
            Arrange(sections, groups, Items(view, "sections"), item => Str(item, "id"),
                item => new KeyboardSection(owner, Str(item, "id")),
                (section, item) => section.Apply(view, item), section => section.Root);
        }

        public void Resize(double width)
        {
            if (view.ValueKind != JsonValueKind.Object) return;
            var gap = Metric("space.l");
            var name = Metric("settings.nameColumnMin");
            var shortcut = groups.Values.SelectMany(section => section.Rows)
                .Select(row => owner.SettingsTextWidth(row.Shortcut, "ui", shortcutSymbols: true))
                .Append(owner.SettingsTextWidth(Str(view, "recordLabel"), "ui")).Max();
            shortcut = Math.Min(shortcut, Metric("settings.choiceMax"));
            double ButtonWidth(string property) =>
                owner.SettingsTextWidth(Str(view, property), "ui") + 2 * Metric("control.padX");
            var terminal = Math.Max(owner.SettingsTextWidth(Str(view, "terminalLabel"), "caption"), Metric("control.toggleW"));
            var clear = ButtonWidth("clearLabel");
            var resetSize = ButtonWidth("resetLabel");
            var next = new KeyboardColumns(shortcut, clear, resetSize, terminal,
                width - shortcut - clear - resetSize - terminal - 3 * gap < name,
                width - shortcut - gap < name);
            if (columns == next) return;
            columns = next;
            foreach (var section in groups.Values) section.Resize(next);
        }
    }

    private sealed class KeyboardSection
    {
        private readonly SettingsView owner;
        private readonly TextBlock title = PreferenceText("", "section");
        private readonly TextBlock shortcuts = PreferenceText("", "caption");
        private readonly TextBlock terminal = PreferenceText("", "caption");
        private readonly StackPanel rowHost = new();
        private readonly Dictionary<string, KeyboardRow> rows = new(StringComparer.Ordinal);

        public StackPanel Root { get; } = new();
        public IEnumerable<KeyboardRow> Rows => rows.Values;

        public KeyboardSection(SettingsView owner, string id)
        {
            this.owner = owner;
            var anchor = "settings.section.keys." + id;
            title.FontWeight = FontWeights.Bold;
            title.Height = Metric("type.section.line");
            AutomationProperties.SetAutomationId(title, anchor);
            AutomationProperties.SetAutomationId(shortcuts, anchor + ".shortcut");
            AutomationProperties.SetAutomationId(terminal, anchor + ".inTerminal");
            var labels = new Grid { Height = Metric("type.caption.line") };
            foreach (var label in new[] { shortcuts, terminal })
            {
                label.HorizontalAlignment = HorizontalAlignment.Right;
                label.TextAlignment = TextAlignment.Right;
                labels.Children.Add(label);
            }
            Root.SetResourceReference(MarginProperty, "Design.space.xl.top");
            rowHost.SetResourceReference(MarginProperty, "Design.space.s.top");
            Root.Children.Add(title);
            Root.Children.Add(labels);
            Root.Children.Add(rowHost);
        }

        public void Apply(JsonElement model, JsonElement section)
        {
            title.Text = Str(section, "title");
            shortcuts.Text = Str(model, "shortcutLabel");
            terminal.Text = Str(model, "terminalLabel");
            Arrange(rowHost, rows, Items(section, "rows"), item => Str(item, "id"),
                item => new KeyboardRow(owner, Str(item, "id")),
                (row, item) => row.Apply(model, item), row => row.Root);
        }

        public void Resize(KeyboardColumns columns)
        {
            shortcuts.Width = columns.Shortcut;
            shortcuts.Margin = new Thickness(0, 0, columns.ShortcutRightInset, 0);
            terminal.Width = columns.Terminal;
            terminal.Visibility = columns.StackActions ? Visibility.Collapsed : Visibility.Visible;
            foreach (var row in Rows) row.Resize(columns);
        }
    }

    private sealed class KeyboardRow
    {
        private readonly SettingsView owner;
        private readonly TextBlock name = PreferenceText("", "ui");
        private readonly TextBlock caption = PreferenceText("", "caption");
        private readonly TextBlock terminalLabel = PreferenceText("", "caption");
        private readonly StackPanel details = new() { VerticalAlignment = VerticalAlignment.Top };
        private readonly Button shortcut;
        private readonly Button clear;
        private readonly Button reset;
        private readonly CheckBox terminal;
        private string recordLabel = "";
        private string? fixedScope;
        private bool unbound;
        private bool recording;
        private bool modelRecording;
        private bool canClear;
        private bool canReset;

        public string Id { get; }
        public string Shortcut { get; private set; } = "";
        public Grid Root { get; } = new();

        public KeyboardRow(SettingsView owner, string id)
        {
            this.owner = owner;
            Id = id;
            var anchor = "settings.row.key." + id;
            AutomationProperties.SetAutomationId(Root, anchor);
            name.Name = "SettingName";
            details.Children.Add(name);
            details.Children.Add(caption);
            AutomationProperties.SetAutomationId(caption, anchor + ".caption");
            Root.Children.Add(details);

            shortcut = owner.KeyboardButton(anchor + ".shortcut");
            shortcut.HorizontalContentAlignment = HorizontalAlignment.Right;
            shortcut.Padding = new Thickness(Metric("space.s"), 0, Metric("space.s"), 0);
            shortcut.Click += (_, _) =>
            {
                if (fixedScope is null) owner.StartCapture(this);
            };
            shortcut.PreviewKeyDown += (_, args) =>
            {
                if (args.Key != Key.Enter || Keyboard.Modifiers != ModifierKeys.None || owner.capturing is not null) return;
                args.Handled = true;
                if (!args.IsRepeat && fixedScope is null) owner.StartCapture(this);
            };
            shortcut.LostKeyboardFocus += (_, _) =>
            {
                if (owner.capturing == this) owner.StopCapture();
            };
            clear = owner.KeyboardButton(anchor + ".action.clear");
            clear.Click += (_, _) =>
            {
                if (canClear) owner.SendAction("keys.clear", new() { ["command"] = Id });
            };
            reset = owner.KeyboardButton(anchor + ".action.reset");
            reset.Click += (_, _) =>
            {
                if (canReset) owner.SendAction("keys.reset", new() { ["command"] = Id });
            };
            terminalLabel.TextAlignment = TextAlignment.Right;
            terminalLabel.HorizontalAlignment = HorizontalAlignment.Right;
            terminalLabel.VerticalAlignment = VerticalAlignment.Top;
            terminal = new CheckBox { Style = (Style)owner.FindResource("YaacSwitch"),
                HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Top };
            var inset = Metric("space.xs");
            terminal.Width = Metric("control.toggleW") + 2 * inset;
            terminal.Height = terminal.MinHeight = Metric("control.toggleH") + 2 * inset;
            AutomationProperties.SetAutomationId(terminal, anchor + ".toggle");
            terminal.Click += (_, _) => owner.SendAction("keys.inTerminal",
                new() { ["command"] = Id, ["checked"] = terminal.IsChecked == true });

            foreach (var control in new FrameworkElement[] { shortcut, clear, reset, terminalLabel, terminal })
                Root.Children.Add(control);
        }

        public void Apply(JsonElement model, JsonElement row)
        {
            name.Text = Str(row, "name");
            caption.Text = Str(row, "caption");
            caption.ToolTip = caption.Text;
            Shortcut = Str(row, "shortcut");
            recordLabel = Str(model, "recordLabel");
            fixedScope = row.Value("fixed").OptionalText();
            unbound = Flag(row, "unbound");
            modelRecording = Flag(row, "recording");
            PaintRecorder();
            clear.Visibility = reset.Visibility = fixedScope is null ? Visibility.Visible : Visibility.Hidden;
            canClear = Flag(row, "clear");
            canReset = Flag(row, "reset");
            KeyboardButtonLabel(clear, Str(model, "clearLabel"), canClear, Str(model, "clearDisabled"));
            KeyboardButtonLabel(reset, Str(model, "resetLabel"), canReset, Str(model, "resetDisabled"));
            var route = row.Value("inTerminal");
            terminal.Visibility = route.ValueKind is JsonValueKind.True or JsonValueKind.False
                ? Visibility.Visible : Visibility.Hidden;
            terminal.IsChecked = route.ValueKind == JsonValueKind.True;
            terminalLabel.Text = Str(model, "terminalLabel");
            AutomationProperties.SetName(terminal, name.Text + " in the terminal");
        }

        public void Resize(KeyboardColumns columns)
        {
            var one = Metric("row.one");
            var two = Metric("row.two");
            var gap = Metric("space.l");
            var small = Metric("space.s");
            var inset = Metric("space.xs");
            var control = Metric("control.height");
            var toggleWidth = Metric("control.toggleW");
            var height = two + (columns.StackActions ? one : 0) + (columns.StackShortcut ? one : 0);
            Root.Height = height;
            var nameRight = columns.StackShortcut ? 0 : columns.ShortcutRightInset + columns.Shortcut + gap;
            details.Margin = new Thickness(0, Metric("row.padY"), nameRight, 0);

            var shortcutY = columns.StackShortcut ? two + one / 2 : two / 2;
            Place(shortcut, columns.Shortcut + 2 * small, columns.ShortcutRightInset - small, shortcutY);
            var actionY = columns.StackActions ? height - one / 2 : two / 2;
            var terminalWidth = columns.Terminal + (columns.StackActions ? toggleWidth + small : 0);
            Place(reset, columns.Reset, terminalWidth + gap, actionY);
            Place(clear, columns.Clear, terminalWidth + gap + columns.Reset, actionY);
            terminal.Margin = new Thickness(0, actionY - terminal.Height / 2, -inset, 0);
            terminalLabel.Visibility = columns.StackActions && terminal.Visibility == Visibility.Visible
                ? Visibility.Visible : Visibility.Collapsed;
            var labelHeight = Metric("type.caption.line");
            terminalLabel.Width = columns.Terminal;
            terminalLabel.Margin = new Thickness(0, actionY - labelHeight / 2, toggleWidth + small, 0);

            void Place(Button button, double width, double right, double center)
            {
                button.Width = width;
                button.Margin = new Thickness(0, center - control / 2, right, 0);
            }
        }

        public bool IsRecorderVisible(ScrollViewer viewport)
        {
            if (!shortcut.IsVisible || !viewport.IsAncestorOf(shortcut)) return false;
            var rect = shortcut.TransformToAncestor(viewport).TransformBounds(new Rect(shortcut.RenderSize));
            return rect.IntersectsWith(new Rect(0, 0, viewport.ViewportWidth, viewport.ViewportHeight));
        }

        public void SetRecording(bool active)
        {
            recording = active;
            PaintRecorder();
            if (active) Keyboard.Focus(shortcut);
        }

        private void PaintRecorder()
        {
            var armed = recording || modelRecording;
            var label = armed ? recordLabel : Shortcut;
            KeyboardButtonLabel(shortcut, label, !armed && !unbound && fixedScope is null,
                fixedScope is { } scope ? $"This shortcut is fixed {scope}." : "", shortcutSymbols: true);
            AutomationProperties.SetName(shortcut, $"Shortcut for {name.Text}: {label}");
            if (armed)
            {
                shortcut.SetResourceReference(BackgroundProperty, "YaacHover");
                shortcut.SetResourceReference(BorderBrushProperty, "YaacAccent");
            }
            else
            {
                shortcut.ClearValue(BackgroundProperty);
                shortcut.ClearValue(BorderBrushProperty);
            }
            shortcut.BorderThickness = armed ? new Thickness(Metric("line.focus")) : new Thickness();
        }
    }

    private Button KeyboardButton(string anchor)
    {
        var button = new Button
        {
            Style = (Style)FindResource("YaacQuietButton"),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Top,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Padding = new Thickness(Metric("control.padX"), 0, 0, 0),
        };
        button.SetResourceReference(HeightProperty, "Design.control.height");
        AutomationProperties.SetAutomationId(button, anchor);
        return button;
    }

    private static void KeyboardButtonLabel(Button button, string label, bool normal, string disabled, bool shortcutSymbols = false)
    {
        if (button.Content is TextBlock text)
            text.Text = label;
        else
        {
            text = PreferenceText(label, "ui");
            text.Name = "SettingName";
            button.Content = text;
        }
        if (shortcutSymbols)
        {
            text.Tag = "keyboard-shortcut";
            text.Inlines.Clear();
            foreach (var (part, font) in KeyboardShortcutRuns(label))
            {
                var run = new Run(part);
                if (font is not null) run.FontFamily = font;
                text.Inlines.Add(run);
            }
        }
        text.SetResourceReference(TextBlock.ForegroundProperty, normal ? "YaacText" : "YaacMuted");
        AutomationProperties.SetName(button, label);
        Describe(button, normal ? "" : disabled);
    }
}
