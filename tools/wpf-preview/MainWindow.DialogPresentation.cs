using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Input;
using Hird.WpfPreview.Views;

namespace Hird.WpfPreview;

public partial class MainWindow
{
    private string? presentationBodySignature;
    private FrameworkElement? firstPresentedControl;
    private Action? captureCalendar;
    private (bool Fields, bool Checks) presentationLocks;

    private void RenderDialogPresentation(JsonElement descriptor, string identifier, string instance, string calendarStart,
        string revision, bool keepDraftsFromNewerEdits, bool lockFields, bool lockChecks)
    {
        var body = descriptor.Value("body");
        var signature = body.GetRawText();
        var replaceDrafts = dialogFieldRevision != revision;
        if (signature == presentationBodySignature && !replaceDrafts && presentationLocks == (lockFields, lockChecks)) return;
        dialogFieldRevision = revision;
        presentationLocks = (lockFields, lockChecks);
        presentationBodySignature = signature;
        DismissDialogMenu();
        var scope = "dialog." + Text(descriptor, "id");
        var focusedId = Keyboard.FocusedElement is DependencyObject focused
            ? AutomationProperties.GetAutomationId(focused) : "";
        var previousField = Keyboard.FocusedElement as TextBox;
        var drafts = replaceDrafts || identifier == "pullRequest" && !keepDraftsFromNewerEdits ? new Dictionary<string, object?>()
            : fieldValues.ToDictionary(field => field.Key, field => field.Value());
        fieldValues.Clear();
        firstPresentedControl = null;
        captureCalendar = null;
        dialogFields!.Children.Clear();
        FrameworkElement? restore = null;
        FrameworkElement? priorBlock = null;
        foreach (var block in body.Elements())
        {
            FrameworkElement? element = null;
            var kind = Text(block, "kind");
            switch (kind)
            {
                case "prose":
                    var paragraph = DialogText("");
                    foreach (var span in block.Value("spans").Elements())
                        paragraph.Inlines.Add(new Run(Text(span, "text")) { FontWeight = Flag(span, "bold") ? FontWeights.Bold : FontWeights.Normal });
                    element = paragraph;
                    break;
                case "status":
                    var status = new DockPanel();
                    var mark = DialogText("");
                    mark.Width = DesignResources.Number("row.slot");
                    mark.FontFamily = HirdFonts.Mono;
                    bool warn = Text(block, "tone") is "warning" or "error";
                    mark.SetResourceReference(TextBlock.TextProperty, warn ? "Design.icons.warning" : "Design.icons.info");
                    mark.SetResourceReference(TextBlock.ForegroundProperty, warn ? "HirdWarning" : "HirdMuted");
                    mark.SetResourceReference(MarginProperty, "Design.space.s.right");
                    status.Children.Add(mark);
                    status.Children.Add(DialogText(Text(block, "text")));
                    element = status;
                    break;
                case "check":
                    var name = Text(block, "name");
                    var check = new CheckBox { Content = name == "keep_children" ? new TextBlock { Name = "ActionLabel", Text = Text(block, "label") } : Text(block, "label"), IsChecked = Flag(block, "checked"),
                        IsEnabled = !lockChecks,
                        ToolTip = block.Value("tip").OptionalText(), VerticalContentAlignment = VerticalAlignment.Center,
                        HorizontalAlignment = HorizontalAlignment.Left, Style = (Style)FindResource("HirdDialogCheck") };
                    fieldValues[name] = () => check.IsChecked == true;
                    check.Click += (_, _) => Send("dialog.change", new
                    {
                        id = identifier, instance, values = new Dictionary<string, object?> { [name] = check.IsChecked == true },
                    });
                    AddControl(check, name);
                    element = check;
                    break;
                case "selector":
                    var selector = new StackPanel();
                    var selectorButton = Selector(block);
                    selectorButton.Margin = new Thickness(-DesignResources.Number("space.s"), 0, 0, 0);
                    selector.Children.Add(selectorButton);
                    if (block.Value("caption").OptionalText() is { } reason)
                        selector.Children.Add(DialogText(reason, caption: true));
                    element = selector;
                    break;
                case "button":
                    var actionLine = new WrapPanel();
                    actionLine.Children.Add(Press(Text(block, "name"), Text(block, "label")));
                    if (block.Value("caption").OptionalText() is { } hint)
                        actionLine.Children.Add(DialogText(hint, caption: true));
                    element = actionLine;
                    break;
                case "list":
                    var folders = new StackPanel();
                    var folderHeader = new DockPanel();
                    if (block.Value("action").Elements().ToArray() is [var actionName, var actionLabel])
                    {
                        var select = Press(actionName.GetString() ?? "", actionLabel.GetString() ?? "");
                        DockPanel.SetDock(select, Dock.Right);
                        folderHeader.Children.Add(select);
                    }
                    var location = DialogText(Text(block, "header"));
                    location.FontFamily = HirdFonts.Mono;
                    folderHeader.Children.Add(location);
                    folders.Children.Add(folderHeader);
                    var folderRows = new StackPanel();
                    foreach (var item in block.Value("items").Elements())
                    {
                        if (item.Elements().ToArray() is not [var itemId, var itemLabel]) continue;
                        var folderButton = Press("folder", itemLabel.GetString() ?? "", itemId.GetString() ?? "");
                        folderButton.HorizontalContentAlignment = HorizontalAlignment.Left;
                        folderButton.HorizontalAlignment = HorizontalAlignment.Stretch;
                        folderRows.Children.Add(folderButton);
                    }
                    if (folderRows.Children.Count > 0)
                    {
                        var viewport = new ScrollViewer { Content = folderRows, VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled, Focusable = false };
                        viewport.SetResourceReference(MaxHeightProperty, "Design.depth.dialogReveal");
                        viewport.SetResourceReference(BackgroundProperty, "HirdCode");
                        folders.Children.Add(viewport);
                    }
                    if (block.Value("note").OptionalText() is { } note)
                        folders.Children.Add(DialogText(note, caption: true));
                    element = folders;
                    break;
                case "group":
                    var group = new StackPanel();
                    var label = Text(block, "label");
                    group.Children.Add(DialogText(label, caption: true));
                    var value = block.Value("value");
                    if (Text(value, "kind") == "text")
                    {
                        var content = DialogText(Text(value, "text"));
                        content.SetResourceReference(MarginProperty, "Design.space.labelGap.top");
                        group.Children.Add(content);
                    }
                    var controls = value.Value("controls").Elements().ToArray();
                    if (controls.Length > 0)
                    {
                        var line = new Grid();
                        line.SetResourceReference(MarginProperty, "Design.space.labelGap.top");
                        var errors = new List<TextBlock>();
                        TextBox? date = null;
                        foreach (var control in controls)
                        {
                            var field = Text(control, "name");
                            switch (Text(control, "kind"))
                            {
                                case "field":
                                    var input = new TextBox
                                    {
                                        Text = drafts.GetValueOrDefault(field) as string ?? Text(control, "value"),
                                        IsEnabled = !lockFields,
                                        VerticalContentAlignment = VerticalAlignment.Center,
                                        ToolTip = Text(control, "placeholder"),
                                    };
                                    input.SetResourceReference(MinHeightProperty, "Design.control.height");
                                    if (control.Value("lines").ValueKind == JsonValueKind.Number &&
                                        control.Value("lines").GetInt32() is int lines && lines > 1)
                                    {
                                        input.AcceptsReturn = true;
                                        input.TextWrapping = TextWrapping.Wrap;
                                        input.VerticalContentAlignment = VerticalAlignment.Top;
                                        input.MinHeight = lines * DesignResources.Number("type.ui.line")
                                            + 2 * DesignResources.Number("space.m");
                                    }
                                    if (control.Value("width").ValueKind == JsonValueKind.Number)
                                    {
                                        input.Width = control.Value("width").GetDouble();
                                        input.SetResourceReference(MarginProperty, "Design.space.xs.right");
                                    }
                                    AutomationProperties.SetName(input, label);
                                    fieldValues[field] = () => input.Text;
                                    input.TextChanged += (_, _) =>
                                    {
                                        if (identifier == "pullRequest")
                                            Send("dialog.change", new { id = identifier, instance,
                                                editRevision = ++sharedPullRequestEdit,
                                                values = fieldValues.ToDictionary(field => field.Key, field => field.Value()) });
                                        else if (identifier is "mute" or "fork" or "project" or "folderPicker")
                                            Send("dialog.change", new { id = identifier, instance,
                                                values = new Dictionary<string, string> { [field] = input.Text } });
                                        else if (dialogSubmit is not null)
                                            dialogSubmit.IsEnabled = input.Text.Trim().Length > 0;
                                    };
                                    AddControl(input, field);
                                    if (field == "date") date = input;
                                    Place(input, double.IsNaN(input.Width));
                                    var error = Text(control, "error");
                                    if (error.Length > 0)
                                    {
                                        var errorText = DialogText(error, caption: true);
                                        errorText.SetResourceReference(TextBlock.ForegroundProperty, "HirdFailure");
                                        errors.Add(errorText);
                                    }
                                    break;
                                case "selector":
                                    Place(Selector(control));
                                    break;
                                case "icon" when field == "calendar" && date is { } text:
                                    var icon = DialogText(Text(control, "icon"));
                                    icon.FontFamily = HirdFonts.Icons;
                                    var openCalendar = DialogAction("", "quiet");
                                    openCalendar.Content = icon;
                                    openCalendar.SetResourceReference(WidthProperty, "Design.row.iconHit");
                                    openCalendar.Padding = new Thickness(0);
                                    openCalendar.ToolTip = Text(control, "tip");
                                    AutomationProperties.SetName(openCalendar, Text(control, "tip"));
                                    AddControl(openCalendar, field);
                                    openCalendar.Click += (_, _) => OpenDialogCalendar(openCalendar, text, calendarStart);
                                    captureCalendar = () => OpenDialogCalendar(openCalendar, text, calendarStart);
                                    Place(openCalendar);
                                    break;
                                case "button":
                                    Place(Press(field, Text(control, "label")));
                                    break;
                            }
                        }
                        if (line.Children.Count > 0) group.Children.Add(line);
                        foreach (var error in errors) group.Children.Add(error);

                        void Place(FrameworkElement control, bool stretch = false)
                        {
                            Grid.SetColumn(control, line.ColumnDefinitions.Count);
                            line.ColumnDefinitions.Add(new ColumnDefinition
                            {
                                Width = stretch ? new GridLength(1, GridUnitType.Star) : GridLength.Auto,
                            });
                            line.Children.Add(control);
                        }
                    }
                    if (block.Value("caption").OptionalText() is { Length: > 0 } caption)
                    {
                        var detail = DialogText(caption, caption: true);
                        detail.SetResourceReference(MarginProperty, "Design.space.labelGap.top");
                        group.Children.Add(detail);
                    }
                    element = group;
                    break;
                case "disclosure":
                    var disclosure = new StackPanel();
                    var open = Flag(block, "is_open");
                    var button = DialogAction("", "quiet");
                    var verb = DialogText(Text(block, open ? "open" : "closed"), caption: true);
                    verb.Name = "ActionLabel";
                    verb.TextWrapping = TextWrapping.NoWrap;
                    button.Content = verb;
                    AutomationProperties.SetName(button, verb.Text);
                    button.HorizontalAlignment = HorizontalAlignment.Left;
                    button.SetResourceReference(MinHeightProperty, "Design.control.heightSmall");
                    button.SetResourceReference(PaddingProperty, "Design.control.padXSmall.horizontal");
                    button.Margin = new Thickness(-DesignResources.Number("control.padXSmall"), 0, 0, 0);
                    var action = Text(block, "name");
                    button.Click += (_, _) => Send("dialog.action", new { id = identifier, instance, action });
                    AddControl(button, action);
                    disclosure.Children.Add(button);
                    if (open)
                    {
                        var preview = block.Value("body").OptionalText();
                        var text = DialogText(preview ?? Text(block, "waiting"));
                        text.SetResourceReference(TextBlock.LineHeightProperty, "Design.type.mono.line");
                        if (preview is null) text.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
                        else
                        {
                            text.FontFamily = HirdFonts.Mono;
                            text.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.mono.size");
                        }
                        var scroll = new ScrollViewer { Content = text, Focusable = false,
                            VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
                        scroll.SetResourceReference(TemplateProperty, "HirdVerticalViewport");
                        var reveal = new Border { Child = scroll };
                        reveal.SetResourceReference(MaxHeightProperty, "Design.depth.dialogReveal");
                        reveal.SetResourceReference(MarginProperty, "Design.space.s.top");
                        reveal.SetResourceReference(Border.PaddingProperty, "Design.space.m.thickness");
                        reveal.SetResourceReference(Border.BackgroundProperty, "HirdCode");
                        reveal.SetResourceReference(Border.CornerRadiusProperty, "Design.radius.card.corners");
                        AutomationProperties.SetAutomationId(reveal, scope + ".field." + action + ".reveal");
                        disclosure.Children.Add(reveal);
                    }
                    element = disclosure;
                    break;
            }
            if (element is null) continue;
            if (priorBlock is not null)
                element.SetResourceReference(MarginProperty, kind == "prose" && priorBlock is TextBlock
                    ? "Design.depth.dialogProseGap.top" : "Design.depth.dialogGroupGap.top");
            dialogFields.Children.Add(element);
            priorBlock = element;
        }
        if (restore is not null)
        {
            restore.Focus();
            if (previousField is not null && restore is TextBox input)
                input.Select(Math.Min(previousField.SelectionStart, input.Text.Length), previousField.SelectionLength);
        }
        else if (previousField is not null && firstPresentedControl is not null) firstPresentedControl.Focus();

        Button Press(string name, string label, string? item = null)
        {
            var button = DialogAction(label, "quiet");
            AddControl(button, item ?? name);
            button.Click += (_, _) => Send("dialog.action", new
            {
                id = identifier, instance, action = name, item,
                values = fieldValues.ToDictionary(field => field.Key, field => field.Value()),
            });
            return button;
        }

        Button Selector(JsonElement selector)
        {
            var name = Text(selector, "name");
            var label = Text(selector, "label");
            var content = new StackPanel { Orientation = Orientation.Horizontal };
            if (label.Length > 0)
            {
                var secondary = DialogText(label);
                secondary.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
                secondary.SetResourceReference(MarginProperty, "Design.space.xs.right");
                content.Children.Add(secondary);
            }
            var value = Text(selector, "value");
            var entries = selector.Value("menu").Clone();
            content.Children.Add(DialogText(value));
            var button = DialogAction("", "quiet");
            button.SetResourceReference(PaddingProperty, "Design.space.s.horizontal");
            button.Content = content;
            button.HorizontalAlignment = HorizontalAlignment.Left;
            button.IsEnabled = entries.Elements().Any();
            button.ToolTip = selector.Value("reason").OptionalText();
            ToolTipService.SetShowOnDisabled(button, true);
            AutomationProperties.SetName(button, label.Length == 0 ? value : label);
            AddControl(button, name);
            button.Click += (_, _) => OpenDialogMenu(button, scope + "." + name,
                entries, item => Send("dialog.change", new
                {
                    id = identifier, instance, values = new { selector = name, choice = item },
                }));
            return button;
        }

        void AddControl(FrameworkElement control, string name)
        {
            var id = scope + ".field." + name;
            AutomationProperties.SetAutomationId(control, id);
            firstPresentedControl ??= control;
            if (id == focusedId) restore = control;
        }
    }

    private static TextBlock DialogText(string text, bool caption = false)
    {
        var content = new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap,
            LineStackingStrategy = LineStackingStrategy.BlockLineHeight };
        var type = caption ? "caption" : "ui";
        content.SetResourceReference(TextBlock.FontSizeProperty, "Design.type." + type + ".size");
        content.SetResourceReference(TextBlock.LineHeightProperty, "Design.type." + type + ".line");
        if (caption) content.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
        return content;
    }
}
