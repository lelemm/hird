using System.Globalization;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace Hird.WpfPreview.Views;

/// <summary>
/// An external dialog (docs/16-external-dialogs.md): its controls are built at runtime from the
/// integrator's layout tree in the view frame — no per-dialog XAML. The values the user enters
/// stay in <see cref="Values"/> (in memory only; secret ones too) and go to the controller with
/// the button pressed, which validates them and sends the answer once. Problems of the last
/// press come back in the frame and are shown under their inputs.
/// </summary>
internal sealed partial class DialogLayoutView : StackPanel
{
    private readonly Dictionary<string, object?> values;
    private readonly MainWindow? owner;
    private bool hosted => owner is not null;
    private JsonElement shown;
    private string? hostedSignature;
    private readonly List<(TextBlock Label, string Id)> hostedProblems = [];
    private readonly List<(Control Control, string Id)> hostedEditors = [];
    private bool enabled;
    private JsonElement problems;
    private string newerHird = "This part of the dialog needs a newer HIRD";

    public DialogLayoutView(Dictionary<string, object?> values, MainWindow? owner = null)
    {
        this.values = values;
        this.owner = owner;
        if (hosted)
            Resources.MergedDictionaries.Add(new ResourceDictionary { Source = new Uri("Views/InboxFields.xaml", UriKind.Relative) });
        else Margin = new Thickness(0, 4, 0, 4);
    }

    public Control? FirstHostedInput { get; private set; }

    private void EditValue(string id, object? value)
    {
        values[id] = value;
        owner?.InboxDraftEdited(this, id, value);
    }

    private void HostInput(Control control, string id)
    {
        if (!hosted || id.Length == 0) return;
        AutomationProperties.SetAutomationId(control, "dialog.inbox.field." + id);
        if (control.IsEnabled) FirstHostedInput ??= control;
    }

    /// <summary>A button of the layout was pressed: its id, with <see cref="Values"/> to send.</summary>
    public event Action<string>? Pressed;
    public event Action<string>? FileAction;

    public IReadOnlyDictionary<string, object?> Values => values;

    /// <summary>Rebuilds the controls when the frame's dialog changed; values entered are kept.</summary>
    public void Render(JsonElement dialog)
    {
        if (hosted)
        {
            var signature = string.Join('', new[] { "layout", "fields", "enabled", "newerHird", "files" }
                .Select(key => dialog.Value(key) is { ValueKind: not JsonValueKind.Undefined } value ? value.GetRawText() : ""));
            if (signature == hostedSignature)
            {
                var currentProblems = dialog.Value("problems");
                if (!TranscriptJson.Same(problems, currentProblems))
                {
                    problems = currentProblems.Snapshot();
                    UpdateHostedProblems();
                }
                return;
            }
            hostedSignature = signature;
            hostedProblems.Clear();
            hostedEditors.Clear();
        }
        else if (shown.ValueKind != JsonValueKind.Undefined && TranscriptJson.Same(shown, dialog))
            return;
        shown = dialog.Snapshot();
        enabled = shown.Value("enabled").Flag();
        problems = shown.Value("problems");
        newerHird = dialog.Value("newerHird").OptionalText() ?? newerHird;
        Children.Clear();
        FirstHostedInput = null;
        if (hosted)
        {
            var whole = HostedLabel("", "caption", "HirdFailure");
            hostedProblems.Add((whole, ""));
            Children.Add(whole);
        }
        else if (problems.Value("").OptionalText() is { } whole)
            Children.Add(Label(whole, color: TranscriptColors.Error));
        Node(shown.Value("layout"), Children, 0);
        if (hosted) UpdateHostedProblems();
    }

    private static TextBlock Label(string text, bool semiBold = false, Brush? color = null, double? size = null)
    {
        var label = new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap, FontWeight = semiBold ? FontWeights.SemiBold : FontWeights.Normal };
        if (color is not null) label.Foreground = color;
        if (size is { } s) label.FontSize = s;
        return label;
    }

    private static double Gap(JsonElement node, double fallback) =>
        double.TryParse(node.Value("gap").Scalar(), NumberStyles.Float, CultureInfo.InvariantCulture, out var g) ? Math.Clamp(g, 0, 64) : fallback;

    private bool On(JsonElement node) => enabled && !node.Value("disabled").Flag();

    private void Header(JsonElement node, UIElementCollection into)
    {
        if (!hosted)
        {
            if (node.Value("label").OptionalText() is { } label)
                into.Add(Label(label + (node.Value("required").Flag() ? " *" : ""), semiBold: true));
            return;
        }
        if (Field(node).Value("caption").OptionalText() is not { } text) return;
        var caption = Anchored(HostedLabel(text, "caption", "HirdMuted"), "label." + node.Value("id").Text());
        caption.SetResourceReference(MarginProperty, "Design.space.labelGap.bottom");
        into.Add(caption);
    }

    private void Footer(JsonElement node, UIElementCollection into)
    {
        var id = node.Value("id").Text();
        if (node.Value("help").OptionalText() is { } help)
            Add(help, "help", "HirdMuted", TranscriptColors.Muted);
        if (hosted)
        {
            var problem = Anchored(HostedLabel("", "caption", "HirdFailure"), "problem." + id);
            problem.SetResourceReference(MarginProperty, "Design.space.labelGap.top");
            hostedProblems.Add((problem, id));
            into.Add(problem);
        }
        else if (problems.Value(id).OptionalText() is { } problem)
            Add(problem, "problem", "HirdFailure", TranscriptColors.Error);

        void Add(string text, string kind, string ink, Brush brush)
        {
            var label = hosted ? Anchored(HostedLabel(text, "caption", ink), kind + "." + id)
                : Label(text, color: brush, size: 12);
            if (hosted) label.SetResourceReference(MarginProperty, "Design.space.labelGap.top");
            into.Add(label);
        }
    }

    private string Text(string id, string fallback)
    {
        if (!values.TryGetValue(id, out var v))
            values[id] = v = fallback;
        return v as string ?? fallback;
    }

    private void Node(JsonElement node, UIElementCollection into, int depth)
    {
        if (node.ValueKind != JsonValueKind.Object || depth > 16)
            return;
        var type = node.Value("type").Text();
        var id = node.Value("id").OptionalText() ?? "";
        switch (type)
        {
            case "column":
            {
                var gap = Gap(node, hosted ? DesignResources.Number("depth.dialogGroupGap") : 6);
                var column = new StackPanel();
                foreach (var child in node.Value("children").Elements())
                {
                    if (hosted)
                    {
                        var block = new StackPanel();
                        Node(child, block.Children, depth + 1);
                        if (block.Children.Count == 0) continue;
                        if (column.Children.Count > 0) block.Margin = new Thickness(0, gap, 0, 0);
                        column.Children.Add(block);
                        continue;
                    }
                    var before = column.Children.Count;
                    Node(child, column.Children, depth + 1);
                    for (var i = before; i < column.Children.Count; i++)
                        if (column.Children[i] is FrameworkElement e) e.Margin = new Thickness(0, 0, 0, gap);
                }
                into.Add(column);
                break;
            }
            case "row":
            {
                var gap = Gap(node, hosted ? Metric("space.s") : 8);
                var row = new WrapPanel();
                foreach (var child in node.Value("children").Elements())
                {
                    var holder = new StackPanel
                    {
                        Margin = new Thickness(0, 0, gap, hosted ? 0 : 4),
                        VerticalAlignment = hosted ? VerticalAlignment.Top : VerticalAlignment.Center,
                    };
                    Node(child, holder.Children, depth + 1);
                    row.Children.Add(holder);
                }
                into.Add(row);
                break;
            }
            case "group":
            {
                var inner = new StackPanel();
                if (node.Value("label").OptionalText() is { } label)
                    inner.Children.Add(hosted ? HostedLabel(label, "rowTitle") : Label(label, semiBold: true));
                if (hosted)
                {
                    var group = new StackPanel();
                    RegionGap(group, Metric("space.labelGap"), inner.Children.Count > 0);
                    foreach (var child in node.Value("children").Elements())
                    {
                        var block = new StackPanel();
                        Node(child, block.Children, depth + 1);
                        if (block.Children.Count == 0) continue;
                        RegionGap(block, Metric("depth.dialogGroupGap"), group.Children.Count > 0);
                        group.Children.Add(block);
                    }
                    inner.Children.Add(group);
                    into.Add(inner);
                }
                else
                {
                    foreach (var child in node.Value("children").Elements())
                        Node(child, inner.Children, depth + 1);
                    into.Add(new Border { BorderBrush = TranscriptColors.Rule, BorderThickness = new Thickness(1), CornerRadius = new CornerRadius(6), Padding = new Thickness(10), Child = inner });
                }
                break;
            }
            case "divider":
                into.Add(hosted ? new Border { Height = Metric("space.s") }
                    : new Border { Height = 1, Background = TranscriptColors.Rule, Margin = new Thickness(0, 4, 0, 4) });
                break;
            case "text":
            {
                var style = node.Value("style").Text();
                var text = node.Value("text").Text();
                var tone = node.Value("tone").Text();
                if (hosted)
                {
                    var role = style switch { "heading" => "section", "caption" => "caption", "code" => "mono", _ => "ui" };
                    var line = HostedLabel(text, role, style == "caption" || tone == "muted" ? "HirdMuted" : "HirdText");
                    if (style == "code")
                    {
                        line.SetResourceReference(TextBlock.FontFamilyProperty, HirdFonts.CodeResource);
                        var plate = new Border { Child = line };
                        plate.SetResourceReference(Border.PaddingProperty, "Design.space.m.thickness");
                        plate.SetResourceReference(Border.CornerRadiusProperty, "Design.radius.card.corners");
                        plate.SetResourceReference(Border.BackgroundProperty, "HirdCode");
                        into.Add(plate);
                    }
                    else if (style is not ("heading" or "caption") && tone is "warning" or "error" or "success")
                    {
                        var (icon, ink) = tone switch
                        {
                            "warning" => ("warning", "HirdWarning"),
                            "error" => ("error", "HirdFailure"),
                            _ => ("check", "HirdSuccess"),
                        };
                        into.Add(GlyphLine(icon, ink, line));
                    }
                    else into.Add(line);
                }
                else
                {
                    var label = Label(text, semiBold: style == "heading",
                        color: TranscriptColors.Tone(tone, TranscriptColors.Text),
                        size: style switch { "heading" => 16, "caption" => 12, _ => null });
                    if (style == "code") label.FontFamily = new FontFamily("Cascadia Mono, Consolas");
                    into.Add(label);
                }
                break;
            }
            case "markdown":
                into.Add(Label(node.Value("text").Text()));
                break;
            case "image":
                into.Add(hosted ? HostedPicture(node) : Picture(node));
                break;
            case "link":
            {
                var url = node.Value("url").Text();
                var link = new Hyperlink(new Run(node.Value("label").Text())) { Foreground = TranscriptColors.Link, ToolTip = url };
                link.Click += (_, _) =>
                {
                    if (Uri.TryCreate(url, UriKind.Absolute, out var uri) && (uri.Scheme == Uri.UriSchemeHttps || uri.Scheme == Uri.UriSchemeHttp))
                        System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(uri.AbsoluteUri) { UseShellExecute = true });
                };
                into.Add(new TextBlock(link));
                break;
            }
            case "list":
                foreach (var item in node.Value("items").Elements())
                    into.Add(Label("•  " + item.Text()));
                break;
            case "table":
                into.Add(hosted && node.Value("columnSizing").ValueKind == JsonValueKind.Object ? new HostedTable(node) : Table(node));
                break;
            case "progress":
            {
                if (hosted)
                {
                    into.Add(HostedProgress(node));
                    break;
                }
                var bar = new ProgressBar { Height = 6, Minimum = 0, Maximum = 1, MaxWidth = 480, HorizontalAlignment = HorizontalAlignment.Left, Width = 320 };
                if (double.TryParse(node.Value("value").Scalar(), NumberStyles.Float, CultureInfo.InvariantCulture, out var v)) bar.Value = Math.Clamp(v, 0, 1);
                else bar.IsIndeterminate = true;
                into.Add(bar);
                break;
            }
            case "fileInput":
            {
                Header(node, into);
                var file = shown.Value("files").Value(id);
                var name = file.Value("name").OptionalText();
                var pick = new Button { Content = name ?? "Choose file…", IsEnabled = On(node) };
                pick.Click += (_, _) => FileAction?.Invoke("dialogFilePick:" + id);
                HostInput(pick, id);
                into.Add(pick);
                if (name is not null)
                {
                    var status = file.Value("error").OptionalText() ?? (file.Value("ready").Flag() ? "Ready to send" : "Uploading file…");
                    into.Add(new TextBlock { Text = status });
                    var remove = new Button { Content = "Remove file", IsEnabled = On(node) };
                    remove.Click += (_, _) => FileAction?.Invoke("dialogFileRemove:" + id);
                    into.Add(remove);
                }
                Footer(node, into);
                break;
            }
            case "textInput":
            {
                Header(node, into);
                if (hosted)
                {
                    HostedField(node, id, into);
                    Footer(node, into);
                    break;
                }
                Control editor;
                if (node.Value("secret").Flag())
                {
                    // Masked while typed; kept only in memory until the answer is sent.
                    var password = new PasswordBox { Password = Text(id, ""), IsEnabled = On(node) };
                    password.PasswordChanged += (_, _) => values[id] = password.Password;
                    editor = password;
                }
                else
                {
                    var multiline = node.Value("multiline").Flag();
                    var box = new TextBox { Text = Text(id, node.Value("default").Text()), IsEnabled = On(node), AcceptsReturn = multiline, TextWrapping = multiline ? TextWrapping.Wrap : TextWrapping.NoWrap, MinHeight = multiline ? 60 : 0 };
                    if (int.TryParse(node.Value("maxLength").Scalar(), out var max)) box.MaxLength = max;
                    box.TextChanged += (_, _) => values[id] = box.Text;
                    editor = box;
                }
                editor.MaxWidth = 480;
                editor.HorizontalAlignment = HorizontalAlignment.Stretch;
                AutomationProperties.SetName(editor, node.Value("label").OptionalText() ?? id);
                HostInput(editor, id);
                into.Add(editor);
                Footer(node, into);
                break;
            }
            case "number":
            case "date":
            {
                Header(node, into);
                if (hosted) HostedField(node, id, into);
                else
                {
                    var box = new TextBox
                    {
                        Text = Text(id, node.Value("default").Scalar() ?? ""),
                        IsEnabled = On(node), Width = type == "date" ? 120 : 100,
                        HorizontalAlignment = HorizontalAlignment.Left,
                    };
                    if (type == "date") box.ToolTip = "YYYY-MM-DD";
                    box.TextChanged += (_, _) => values[id] = box.Text;
                    AutomationProperties.SetName(box, node.Value("label").OptionalText() ?? id);
                    into.Add(box);
                }
                Footer(node, into);
                break;
            }
            case "slider":
            {
                Header(node, into);
                double.TryParse(node.Value("min").Scalar(), NumberStyles.Float, CultureInfo.InvariantCulture, out var min);
                if (!double.TryParse(node.Value("max").Scalar(), NumberStyles.Float, CultureInfo.InvariantCulture, out var max)) max = min;
                var start = Text(id, node.Value("default").Scalar() ?? min.ToString(CultureInfo.InvariantCulture));
                if (!double.TryParse(start, NumberStyles.Float, CultureInfo.InvariantCulture, out var value) || !double.IsFinite(value)) value = min;
                var slider = new Slider { Minimum = min, Maximum = Math.Max(min, max), Value = value, IsEnabled = On(node) };
                var snaps = double.TryParse(node.Value("step").Scalar(), NumberStyles.Float, CultureInfo.InvariantCulture, out var step) && step > 0;
                if (snaps)
                {
                    slider.TickFrequency = step;
                    slider.IsSnapToTickEnabled = true;
                }
                if (hosted) into.Add(HostedSlider(node, id, slider, min, snaps ? step : null));
                else
                {
                    slider.Width = 260;
                    var shownValue = Label(start, color: TranscriptColors.Muted);
                    shownValue.Margin = new Thickness(8, 0, 0, 0);
                    slider.ValueChanged += (_, e) =>
                    {
                        var text = e.NewValue.ToString(CultureInfo.InvariantCulture);
                        values[id] = text;
                        shownValue.Text = text;
                    };
                    var line = new StackPanel { Orientation = Orientation.Horizontal };
                    line.Children.Add(slider);
                    line.Children.Add(shownValue);
                    into.Add(line);
                }
                Footer(node, into);
                break;
            }
            case "checkbox":
            case "toggle":
            {
                if (!values.ContainsKey(id)) values[id] = node.Value("default").Flag();
                var box = hosted ? HostedFlag(node.Value("label").Text(), values[id] is true, type == "toggle", On(node))
                    : new CheckBox { Content = Label(node.Value("label").Text()), IsChecked = values[id] is true, IsEnabled = On(node) };
                if (!hosted && type == "toggle")
                {
                    box.Style = (Style)FindResource("HirdSwitch");
                    box.HorizontalAlignment = HorizontalAlignment.Left;
                    box.MinHeight = box.Height = 24;
                }
                box.Checked += (_, _) => EditValue(id, true);
                box.Unchecked += (_, _) => EditValue(id, false);
                HostInput(box, id);
                into.Add(box);
                Footer(node, into);
                break;
            }
            case "select":
            {
                Header(node, into);
                var current = Text(id, node.Value("default").OptionalText() ?? "");
                if (hosted)
                {
                    into.Add(HostedSelect(node, id, current));
                    Footer(node, into);
                    break;
                }
                var combo = new ComboBox { IsEnabled = On(node), MinWidth = 200, MaxWidth = 480, HorizontalAlignment = HorizontalAlignment.Left };
                if (node.Value("placeholder").OptionalText() is { } placeholder) combo.ToolTip = placeholder;
                foreach (var option in node.Value("options").Elements())
                {
                    var value = option.Value("value").Text();
                    var item = new ComboBoxItem { Content = option.Value("label").Text(), Tag = value, ToolTip = option.Value("detail").OptionalText() };
                    combo.Items.Add(item);
                    if (value == current) combo.SelectedItem = item;
                }
                combo.SelectionChanged += (_, _) => values[id] = (combo.SelectedItem as ComboBoxItem)?.Tag as string;
                AutomationProperties.SetName(combo, node.Value("label").OptionalText() ?? id);
                HostInput(combo, id);
                into.Add(combo);
                Footer(node, into);
                break;
            }
            case "radio":
            {
                Header(node, into);
                var current = Text(id, node.Value("default").OptionalText() ?? "");
                var group = Guid.NewGuid().ToString("N");
                foreach (var option in node.Value("options").Elements())
                {
                    var value = option.Value("value").Text();
                    var content = new StackPanel();
                    var label = option.Value("label").Text();
                    content.Children.Add(hosted ? HostedLabel(label, ink: On(node) ? "HirdText" : "HirdUnavailable") : Label(label));
                    var detail = option.Value("detail").OptionalText();
                    if (detail is not null)
                        content.Children.Add(hosted ? HostedLabel(detail, "caption", "HirdMuted") : Label(detail, color: TranscriptColors.Muted, size: 12));
                    var radio = new RadioButton { GroupName = group, Content = content, IsChecked = value == current, IsEnabled = On(node) };
                    if (hosted)
                    {
                        radio.Style = (Style)FindResource("InboxRadio");
                        radio.Margin = new Thickness(-Metric("row.inset"), 0, 0, 0);
                        if (detail is not null) AutomationProperties.SetHelpText(radio, detail);
                        AutomationProperties.SetName(radio, label);
                    }
                    else radio.Margin = new Thickness(0, 0, 0, 3);
                    radio.Checked += (_, _) => EditValue(id, value);
                    HostInput(radio, id + "." + value);
                    into.Add(radio);
                }
                Footer(node, into);
                break;
            }
            case "multiSelect":
            {
                Header(node, into);
                if (!values.TryGetValue(id, out var existing) || existing is not List<string>)
                    values[id] = node.Value("default").Elements().Select(e => e.Text()).ToList();
                var chosen = (List<string>)values[id]!;
                foreach (var option in node.Value("options").Elements())
                {
                    var value = option.Value("value").Text();
                    var label = option.Value("label").Text();
                    var box = hosted ? HostedFlag(label, chosen.Contains(value), false, On(node))
                        : new CheckBox { Content = Label(label), IsChecked = chosen.Contains(value), IsEnabled = On(node), ToolTip = option.Value("detail").OptionalText() };
                    box.Checked += (_, _) =>
                    {
                        if (chosen.Contains(value)) return;
                        chosen.Add(value);
                        owner?.InboxDraftEdited(this, id, chosen);
                    };
                    box.Unchecked += (_, _) =>
                    {
                        if (chosen.Remove(value)) owner?.InboxDraftEdited(this, id, chosen);
                    };
                    HostInput(box, id + "." + value);
                    into.Add(box);
                }
                Footer(node, into);
                break;
            }
            case "button":
            {
                if (hosted) break;
                var kind = node.Value("kind").Text();
                var button = new Button
                {
                    Content = node.Value("label").Text(),
                    IsEnabled = enabled,
                    Padding = new Thickness(10, 4, 10, 4),
                    Margin = new Thickness(0, 3, 5, 2),
                    FontWeight = kind == "primary" ? FontWeights.SemiBold : FontWeights.Normal,
                };
                if (kind == "primary")
                    button.Style = (Style)FindResource("HirdPrimaryButton");
                else if (kind == "danger")
                    button.Foreground = TranscriptColors.Error;
                button.Click += (_, _) => Pressed?.Invoke(id);
                into.Add(button);
                break;
            }
            default:
                into.Add(new TextBlock { Text = newerHird, FontStyle = FontStyles.Italic, Foreground = TranscriptColors.Muted, TextWrapping = TextWrapping.Wrap });
                break;
        }
    }

    private static UIElement Picture(JsonElement node)
    {
        var src = node.Value("src").Text();
        var alt = node.Value("alt").Text();
        // An inline raster is shown; a remote image is not fetched by the window, only linked.
        if (src.StartsWith("data:image/", StringComparison.Ordinal) && src.IndexOf(";base64,", StringComparison.Ordinal) is var at and > 0)
        {
            try
            {
                var bitmap = new BitmapImage();
                bitmap.BeginInit();
                bitmap.CacheOption = BitmapCacheOption.OnLoad;
                bitmap.StreamSource = new System.IO.MemoryStream(Convert.FromBase64String(src[(at + 8)..]));
                bitmap.EndInit();
                var image = new Image { Source = bitmap, Stretch = Stretch.Uniform, HorizontalAlignment = HorizontalAlignment.Left, ToolTip = alt };
                image.MaxHeight = double.TryParse(node.Value("maxHeight").Scalar(), NumberStyles.Float, CultureInfo.InvariantCulture, out var h) ? Math.Clamp(h, 16, 800) : 240;
                AutomationProperties.SetName(image, alt);
                return image;
            }
            catch (Exception)
            {
                // Falls through to the alternative text.
            }
        }
        return new TextBlock { Text = "🖼 " + alt, Foreground = TranscriptColors.Muted, TextWrapping = TextWrapping.Wrap, ToolTip = src.StartsWith("https://", StringComparison.Ordinal) ? src : null };
    }

    private static UIElement Table(JsonElement node)
    {
        var grid = new Grid { HorizontalAlignment = HorizontalAlignment.Left };
        var columns = node.Value("columns").Elements().ToArray();
        for (var c = 0; c < columns.Length; c++) grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var r = 0;
        grid.RowDefinitions.Add(new RowDefinition());
        for (var c = 0; c < columns.Length; c++)
        {
            var head = Label(columns[c].Text(), semiBold: true);
            head.Margin = new Thickness(0, 0, 14, 4);
            Grid.SetColumn(head, c);
            grid.Children.Add(head);
        }
        foreach (var row in node.Value("rows").Elements())
        {
            r++;
            grid.RowDefinitions.Add(new RowDefinition());
            var c = 0;
            foreach (var cell in row.Elements())
            {
                if (c >= columns.Length) break;
                var text = Label(cell.Text());
                text.Margin = new Thickness(0, 0, 14, 2);
                Grid.SetRow(text, r);
                Grid.SetColumn(text, c++);
                grid.Children.Add(text);
            }
        }
        return grid;
    }
}
