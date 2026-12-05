using System.Globalization;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Documents;
using System.Windows.Input;
using System.Windows.Media;

namespace Hird.WpfPreview.Views;

internal sealed partial class DialogLayoutView
{
    private const string AnchorPrefix = "dialog.inbox.";

    private JsonElement Field(JsonElement node) => shown.Value("fields").Value(node.Value("id").Text());

    private static TextBlock HostedLabel(string text, string role = "ui", string ink = "HirdText")
    {
        var label = Label(text);
        label.SetResourceReference(TextBlock.FontSizeProperty, $"Design.type.{role}.size");
        label.SetResourceReference(TextBlock.LineHeightProperty, $"Design.type.{role}.line");
        label.SetResourceReference(TextBlock.FontWeightProperty, $"Design.type.{role}.bold");
        label.SetResourceReference(TextBlock.ForegroundProperty, ink);
        label.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
        return label;
    }

    private static double Metric(string name) => DesignResources.Number(name);

    private static T Anchored<T>(T control, string name) where T : FrameworkElement
    {
        AutomationProperties.SetAutomationId(control, AnchorPrefix + name);
        return control;
    }

    private static void RegionGap(FrameworkElement child, double gap, bool before)
    {
        if (before) child.Margin = new Thickness(0, gap, 0, 0);
    }

    private void UpdateHostedProblems()
    {
        foreach (var (label, id) in hostedProblems)
        {
            label.Text = problems.Value(id).Text();
            label.Visibility = label.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        }
        foreach (var (control, id) in hostedEditors)
            control.Tag = problems.Value(id).OptionalText() is null ? null : "invalid";
    }

    private void HostedField(JsonElement node, string id, UIElementCollection into)
    {
        var field = Field(node);
        var lines = field.Number("lines", 1);
        var hint = HostedLabel(field.Value("hint").Text(), ink: "HirdMuted");
        hint.Name = "InboxHint";
        hint.IsHitTestVisible = false;
        hint.VerticalAlignment = lines > 1 ? VerticalAlignment.Top : VerticalAlignment.Center;
        var padX = Metric("control.inputPadX");
        var padY = lines > 1 ? Metric("space.m") : Metric("control.inputPadY");
        hint.Margin = new Thickness(padX, padY, padX, padY);
        var secret = node.Value("secret").Flag();
        var initial = Text(id, secret ? "" : node.Value("default").Scalar() ?? "");
        hint.Visibility = initial.Length == 0 ? Visibility.Visible : Visibility.Collapsed;

        void Changed(string value)
        {
            EditValue(id, value);
            hint.Visibility = value.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        }

        Control editor;
        if (secret)
        {
            var password = new PasswordBox { Password = initial };
            password.PasswordChanged += (_, _) => Changed(password.Password);
            editor = password;
        }
        else
        {
            var text = new TextBox
            {
                Text = initial, AcceptsReturn = lines > 1, ClipToBounds = true,
                TextWrapping = lines > 1 ? TextWrapping.Wrap : TextWrapping.NoWrap,
                VerticalScrollBarVisibility = lines > 1 ? ScrollBarVisibility.Auto : ScrollBarVisibility.Hidden,
            };
            text.TextChanged += (_, _) => Changed(text.Text);
            editor = text;
        }
        editor.IsEnabled = On(node);
        hostedEditors.Add((editor, id));
        editor.MinHeight = 0;
        editor.Template = (ControlTemplate)FindResource("InboxEditor");
        editor.FocusVisualStyle = null;
        editor.VerticalContentAlignment = VerticalAlignment.Stretch;
        editor.ApplyTemplate();
        // WPF places its own caret allowance on the content element's margin.
        // The shared field inset includes that allowance.
        var host = editor.Template.FindName("PART_ContentHost", editor) as ScrollViewer;
        var nativeMargin = (host?.Content as FrameworkElement)?.Margin ?? default;
        editor.Padding = new Thickness(Math.Max(0, padX - nativeMargin.Left), padY,
            Math.Max(0, padX - nativeMargin.Right), lines > 1 ? padY : 0);
        editor.SetResourceReference(Control.FontSizeProperty, "Design.type.ui.size");
        editor.SetResourceReference(Control.ForegroundProperty, editor.IsEnabled ? "HirdText" : "HirdUnavailable");
        FieldName(editor, node, id);
        var height = field.Value("height");
        var plate = new Grid { Height = height.ValueKind == JsonValueKind.Number ? height.GetDouble() : Metric("control.height"), ClipToBounds = true };
        plate.ColumnDefinitions.Add(new ColumnDefinition { MaxWidth = Metric("inbox.fieldMax") });
        plate.Children.Add(editor);
        plate.Children.Add(hint);
        into.Add(plate);
    }

    private void FieldName(Control control, JsonElement node, string id)
    {
        AutomationProperties.SetName(control, node.Value("label").OptionalText() ?? id);
        if (node.Value("help").OptionalText() is { } help)
            AutomationProperties.SetHelpText(control, help);
        HostInput(control, id);
    }

    private Button HostedSelect(JsonElement node, string id, string current)
    {
        var field = Field(node);
        var hint = field.Value("hint").Text();
        var options = field.Value("menu").Elements().Select(entry => new
        {
            Id = entry.Value("id").Text(),
            Value = entry.Value("value").Text(),
            Label = entry.Value("label").Text(),
            Detail = entry.Value("detail").OptionalText(),
        }).ToArray();
        var active = On(node);
        var label = HostedLabel(options.FirstOrDefault(option => option.Value == current)?.Label ?? hint,
            ink: active ? "HirdText" : "HirdUnavailable");
        label.Name = "InboxLabel";
        label.TextTrimming = TextTrimming.CharacterEllipsis;
        label.TextWrapping = TextWrapping.NoWrap;
        var button = new Button
        {
            Style = (Style)FindResource("InboxSelect"), IsEnabled = active,
            HorizontalAlignment = HorizontalAlignment.Left,
            Margin = new Thickness(-Metric("space.s"), 0, 0, 0),
            MaxWidth = Metric("inbox.fieldMax"), Content = label,
        };
        FieldName(button, node, id);
        AutomationProperties.SetItemStatus(button, label.Text);

        void Open()
        {
            if (owner is null || !button.IsEnabled || options.Length == 0) return;
            var entries = JsonSerializer.SerializeToElement(options.Select(option => new
            {
                id = option.Id, label = option.Label, detail = option.Detail, @checked = option.Value == current,
            }));
            button.Tag = "open";
            owner.OpenDialogMenu(button, AnchorPrefix + "field." + id, entries, selected =>
            {
                var option = options.FirstOrDefault(option => option.Id == selected);
                if (option is null) return;
                EditValue(id, current = option.Value);
                label.Text = option.Label;
                AutomationProperties.SetItemStatus(button, label.Text);
            }, onClose: () => button.Tag = null);
        }
        button.Click += (_, _) => Open();
        button.Unloaded += (_, _) =>
        {
            if (button.Tag is "open") owner?.DismissDialogMenu();
        };
        button.PreviewKeyDown += (_, e) =>
        {
            if (e.Key != Key.Enter || Keyboard.Modifiers != ModifierKeys.None) return;
            if (!e.IsRepeat) Open();
            e.Handled = true;
        };
        return button;
    }

    private CheckBox HostedFlag(string label, bool on, bool toggle, bool active)
    {
        var box = new CheckBox
        {
            Style = (Style)FindResource("InboxFlag"), Tag = toggle ? "toggle" : "checkbox",
            Content = HostedLabel(label, ink: active ? "HirdText" : "HirdUnavailable"),
            IsChecked = on, IsEnabled = active,
            Padding = new Thickness(0, Metric("line.focus"), Metric("space.xs"), Metric("line.focus")),
        };
        AutomationProperties.SetName(box, label);
        return box;
    }

    private FrameworkElement HostedSlider(JsonElement node, string id, Slider slider, double min, double? step)
    {
        slider.Style = (Style)FindResource("InboxSlider");
        slider.MinHeight = 0;
        if (step is not null) slider.SmallChange = step.Value;
        slider.Tag = "hostedSlider";
        FieldName(slider, node, id);
        var wholeSteps = (step is null || double.IsInteger(step.Value)) && double.IsInteger(min);
        string Format(double value) => value.ToString(wholeSteps ? "0" : "G", CultureInfo.InvariantCulture);
        var readout = new TextBox
        {
            Name = "InboxSliderReadout", Text = Format(slider.Value), MinHeight = 0, IsEnabled = slider.IsEnabled, FocusVisualStyle = null,
            Template = (ControlTemplate)FindResource("InboxEditor"),
            VerticalContentAlignment = VerticalAlignment.Center,
            Padding = new Thickness(Metric("space.xs"), 0, Metric("space.xs"), 0),
        };
        readout.SetResourceReference(Control.FontSizeProperty, "Design.type.ui.size");
        readout.SetResourceReference(Control.ForegroundProperty, readout.IsEnabled ? "HirdText" : "HirdUnavailable");
        AutomationProperties.SetName(readout, (node.Value("label").OptionalText() ?? id) + " value");
        slider.ValueChanged += (_, e) =>
        {
            EditValue(id, e.NewValue.ToString(CultureInfo.InvariantCulture));
            readout.Text = Format(e.NewValue);
        };
        void Commit()
        {
            if (double.TryParse(readout.Text, NumberStyles.Float, CultureInfo.InvariantCulture, out var value) && double.IsFinite(value))
            {
                value = Math.Clamp(value, slider.Minimum, slider.Maximum);
                if (step is { } size)
                    value = Math.Clamp(min + Math.Round((value - min) / size, MidpointRounding.AwayFromZero) * size, min, slider.Maximum);
                slider.Value = value;
            }
            readout.Text = Format(slider.Value);
        }
        readout.LostKeyboardFocus += (_, _) => Commit();
        readout.PreviewKeyDown += (_, e) =>
        {
            if (e.Key == Key.Enter)
            {
                Commit();
                e.Handled = true;
            }
        };
        var row = new HostedSliderRow(slider, readout) { ClipToBounds = true };
        row.Height = Metric("inbox.interactiveHeight");
        return row;
    }

    private sealed class HostedSliderRow : Panel
    {
        internal HostedSliderRow(Slider slider, TextBox readout)
        {
            Children.Add(slider);
            Children.Add(readout);
        }

        private static double TrackWidth(double available) => Math.Min(
            Math.Max(0, available - Metric("space.s") - Metric("inbox.sliderReadout")),
            Math.Clamp(available - Metric("inbox.sliderReserve"), Metric("inbox.sliderMin"), Metric("inbox.sliderMax")));

        protected override Size MeasureOverride(Size available)
        {
            var height = Metric("inbox.interactiveHeight");
            var track = TrackWidth(available.Width);
            var readout = Math.Min(available.Width, Metric("inbox.sliderReadout"));
            Children[0].Measure(new Size(track, height));
            Children[1].Measure(new Size(readout, height));
            return new Size(track + Metric("space.s") + readout, height);
        }

        protected override Size ArrangeOverride(Size size)
        {
            var width = size.Width;
            var track = TrackWidth(width);
            var x = track + Metric("space.s");
            Children[0].Arrange(new Rect(0, 0, track, size.Height));
            Children[1].Arrange(new Rect(x, 0, Math.Max(0, Math.Min(width - x, Metric("inbox.sliderReadout"))), size.Height));
            return size;
        }
    }

    private static TextBlock Glyph(string icon, string ink)
    {
        var glyph = HostedLabel("", ink: ink);
        glyph.FontFamily = HirdFonts.Icons;
        glyph.SetResourceReference(TextBlock.TextProperty, "Design.icons." + icon);
        glyph.SetResourceReference(TextBlock.FontSizeProperty, "Design.row.icon");
        glyph.SetResourceReference(WidthProperty, "Design.row.slot");
        glyph.SetResourceReference(MarginProperty, "Design.row.gap.right");
        return glyph;
    }

    private static DockPanel GlyphLine(string icon, string ink, FrameworkElement text)
    {
        var row = new DockPanel();
        var glyph = Glyph(icon, ink);
        DockPanel.SetDock(glyph, Dock.Left);
        row.Children.Add(glyph);
        row.Children.Add(text);
        return row;
    }

    private static UIElement HostedPicture(JsonElement node)
    {
        var url = node.Value("src").Text();
        var alt = node.Value("alt").Text();
        var text = HostedLabel(alt, ink: "HirdMuted");
        if (Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme == Uri.UriSchemeHttps)
        {
            text.Inlines.Clear();
            var link = new Hyperlink(new Run(alt)) { ToolTip = url, TextDecorations = null };
            link.SetResourceReference(TextElement.ForegroundProperty, "HirdLink");
            link.Click += async (_, _) =>
            {
                try
                {
                    await Task.Run(() => System.Diagnostics.Process.Start(
                        new System.Diagnostics.ProcessStartInfo(uri.AbsoluteUri) { UseShellExecute = true })?.Dispose());
                }
                catch (System.ComponentModel.Win32Exception)
                {
                    // Windows could not open the link.
                }
            };
            text.Inlines.Add(link);
        }
        var row = GlyphLine("image", "HirdMuted", text);
        row.SetResourceReference(MinHeightProperty, "Design.inbox.interactiveHeight");
        return row;
    }

    private static FrameworkElement HostedProgress(JsonElement node)
    {
        var value = node.Value("value").Scalar();
        var determinate = double.TryParse(value, NumberStyles.Float, CultureInfo.InvariantCulture, out var fraction);
        var grid = new Grid { MaxWidth = Metric("inbox.fieldMax"), HorizontalAlignment = HorizontalAlignment.Stretch };
        grid.SetResourceReference(HeightProperty, "Design.type.ui.line");
        grid.ColumnDefinitions.Add(new ColumnDefinition());
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var label = HostedLabel(node.Value("caption").Text(), "caption", "HirdMuted");
        label.VerticalAlignment = VerticalAlignment.Center;
        label.SetResourceReference(MarginProperty, "Design.space.s.left");
        Grid.SetColumn(label, 1);
        var track = new Grid { VerticalAlignment = VerticalAlignment.Center, ClipToBounds = true };
        track.SetResourceReference(HeightProperty, "Design.control.meterH");
        track.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(Math.Clamp(fraction, 0, 1), GridUnitType.Star) });
        track.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1 - Math.Clamp(fraction, 0, 1), GridUnitType.Star) });
        var rest = new Border();
        rest.SetResourceReference(Border.BackgroundProperty, "HirdPressed");
        rest.SetResourceReference(Border.CornerRadiusProperty, "Design.space.hair.corners");
        Grid.SetColumnSpan(rest, 2);
        track.Children.Add(rest);
        if (determinate)
        {
            var fill = new Border();
            fill.SetResourceReference(Border.BackgroundProperty, "HirdText");
            fill.SetResourceReference(Border.CornerRadiusProperty, "Design.space.hair.corners");
            track.Children.Add(fill);
        }
        grid.Children.Add(track);
        grid.Children.Add(label);
        var field = new Grid();
        field.ColumnDefinitions.Add(new ColumnDefinition { MaxWidth = Metric("inbox.fieldMax") });
        field.Children.Add(grid);
        return field;
    }

    private sealed class HostedTable : Panel
    {
        private readonly TextBlock[][] rows;
        private readonly bool header;
        private readonly int contentColumns;
        private readonly int equalShares;
        private double[] widths = [];
        private double[] heights = [];

        internal HostedTable(JsonElement node)
        {
            var headings = node.Value("columns").Elements().Select(c => HostedLabel(c.Text(), "rowTitle")).ToArray();
            header = headings.Length > 0;
            var projected = node.Value("nativeRows").Elements().ToArray();
            var data = node.Value("rows").Elements().Select((row, index) =>
            {
                var native = index < projected.Length ? projected[index].Elements().ToArray() : [];
                return row.Elements().Select((cell, column) =>
                {
                    var text = cell.Text();
                    var label = HostedLabel(column < native.Length ? native[column].Text() : text);
                    AutomationProperties.SetName(label, text);
                    return label;
                }).ToArray();
            });
            rows = header ? data.Prepend(headings).ToArray() : data.ToArray();
            var sizing = node.Value("columnSizing");
            contentColumns = sizing.Number("contentColumns");
            equalShares = sizing.Number("equalShares", 1);
            ClipToBounds = true;
            foreach (var row in rows)
                foreach (var cell in row)
                    Children.Add(cell);
        }

        protected override Size MeasureOverride(Size available)
        {
            if (rows.Length == 0) return default;
            var gap = Metric("inbox.tableColumnGap");
            var minimum = Metric("inbox.tableColumnMin");
            var pad = Metric("inbox.tableRowPad");
            var natural = new double[equalShares];
            foreach (var row in rows)
            {
                for (var c = 0; c < row.Length; c++)
                {
                    row[c].Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
                    natural[c] = Math.Max(natural[c], Math.Ceiling(row[c].DesiredSize.Width));
                }
            }
            var gaps = gap * contentColumns;
            var width = double.IsInfinity(available.Width) ? natural.Sum() + gaps : available.Width;
            var share = Math.Max(minimum, (width - gaps) / equalShares);
            widths = natural.Select(value => Math.Min(value, share)).ToArray();
            widths[^1] = Math.Max(minimum, width - gaps - widths.Take(contentColumns).Sum());

            heights = new double[rows.Length];
            for (var r = 0; r < rows.Length; r++)
            {
                heights[r] = Metric("type.ui.line");
                for (var c = 0; c < rows[r].Length; c++)
                {
                    var cell = rows[r][c];
                    cell.Measure(new Size(widths[c], double.PositiveInfinity));
                    heights[r] = Math.Max(heights[r], cell.DesiredSize.Height);
                }
            }
            return new Size(width, heights.Sum() + pad * 2 * Math.Max(0, rows.Length - 1));
        }

        protected override Size ArrangeOverride(Size size)
        {
            var gap = Metric("inbox.tableColumnGap");
            var rowGap = Metric("inbox.tableRowPad") * 2;
            double y = 0;
            for (var r = 0; r < heights.Length; r++)
            {
                double x = 0;
                for (var c = 0; c < rows[r].Length; c++)
                {
                    rows[r][c].Arrange(new Rect(x, y, widths[c], heights[r]));
                    x += widths[c] + gap;
                }
                y += heights[r] + rowGap;
            }
            return size;
        }

        protected override void OnRender(DrawingContext drawing)
        {
            base.OnRender(drawing);
            if (!header || heights.Length == 0) return;
            var y = heights[0] + Metric("inbox.tableRowPad");
            drawing.DrawLine(new Pen(TranscriptColors.Rule, Metric("line.hairline")), new Point(0, y), new Point(ActualWidth, y));
        }
    }
}
