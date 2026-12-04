using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Input;
using Yaac.WpfPreview.Views;

namespace Yaac.WpfPreview;

public partial class MainWindow
{
    private string? presentationBodySignature;
    private FrameworkElement? firstPresentedControl;

    private void RenderDialogPresentation(JsonElement descriptor, string identifier, string instance)
    {
        var body = descriptor.Value("body");
        var signature = body.GetRawText();
        if (signature == presentationBodySignature) return;
        presentationBodySignature = signature;
        DismissDialogMenu();
        var scope = "dialog." + Text(descriptor, "id");
        var focusedId = Keyboard.FocusedElement is DependencyObject focused
            ? AutomationProperties.GetAutomationId(focused) : "";
        var previousIsField = Keyboard.FocusedElement is TextBox;
        var drafts = fieldValues.ToDictionary(field => field.Key, field => field.Value());
        fieldValues.Clear();
        firstPresentedControl = null;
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
                    mark.FontFamily = YaacFonts.Mono;
                    bool warn = Text(block, "tone") is "warning" or "error";
                    mark.SetResourceReference(TextBlock.TextProperty, warn ? "Design.icons.warning" : "Design.icons.info");
                    mark.SetResourceReference(TextBlock.ForegroundProperty, warn ? "YaacWarning" : "YaacMuted");
                    mark.SetResourceReference(MarginProperty, "Design.space.s.right");
                    status.Children.Add(mark);
                    status.Children.Add(DialogText(Text(block, "text")));
                    element = status;
                    break;
                case "check":
                    var name = Text(block, "name");
                    var check = new CheckBox { Content = Text(block, "label"), IsChecked = Flag(block, "checked"),
                        ToolTip = block.Value("tip").OptionalText(), VerticalContentAlignment = VerticalAlignment.Center,
                        HorizontalAlignment = HorizontalAlignment.Left, Style = (Style)FindResource("YaacDialogCheck") };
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
                    var selectorName = Text(block, "name");
                    var selectorText = new StackPanel { Orientation = Orientation.Horizontal };
                    var selectorLabel = DialogText(Text(block, "label"));
                    selectorLabel.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
                    selectorText.Children.Add(selectorLabel);
                    var selectorValue = DialogText(Text(block, "value"));
                    selectorValue.SetResourceReference(MarginProperty, "Design.space.s.left");
                    selectorText.Children.Add(selectorValue);
                    var choice = DialogAction("", "quiet");
                    choice.Content = selectorText;
                    choice.HorizontalAlignment = HorizontalAlignment.Left;
                    choice.IsEnabled = block.Value("menu").Elements().Any();
                    choice.ToolTip = block.Value("reason").OptionalText();
                    ToolTipService.SetShowOnDisabled(choice, true);
                    AutomationProperties.SetName(choice, Text(block, "label"));
                    choice.Click += (_, _) => OpenDialogMenu(choice, scope + "." + selectorName,
                        block.Value("menu"), item => Send("dialog.change", new
                        {
                            id = identifier, instance, values = new { choice = item },
                        }));
                    selector.Children.Add(choice);
                    if (block.Value("caption").OptionalText() is { } reason)
                        selector.Children.Add(DialogText(reason, caption: true));
                    AddControl(choice, selectorName);
                    element = selector;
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
                    foreach (var control in value.Value("controls").Elements())
                    {
                        if (Text(control, "kind") != "field") continue;
                        var field = Text(control, "name");
                        var input = new TextBox { Text = drafts.GetValueOrDefault(field) as string ?? Text(control, "value"),
                            VerticalContentAlignment = VerticalAlignment.Center, ToolTip = Text(control, "placeholder") };
                        input.SetResourceReference(MinHeightProperty, "Design.control.height");
                        input.SetResourceReference(MarginProperty, "Design.space.labelGap.top");
                        AutomationProperties.SetName(input, label);
                        fieldValues[field] = () => input.Text;
                        input.TextChanged += (_, _) =>
                        {
                            if (dialogSubmit is not null) dialogSubmit.IsEnabled = input.Text.Trim().Length > 0;
                        };
                        AddControl(input, field);
                        group.Children.Add(input);
                        var error = Text(control, "error");
                        if (error.Length > 0)
                        {
                            var errorText = DialogText(error, caption: true);
                            errorText.SetResourceReference(TextBlock.ForegroundProperty, "YaacFailure");
                            group.Children.Add(errorText);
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
                    var open = Flag(block, "isOpen");
                    var button = DialogAction(Text(block, open ? "open" : "closed"), "quiet");
                    button.HorizontalAlignment = HorizontalAlignment.Left;
                    button.SetResourceReference(MinHeightProperty, "Design.control.heightSmall");
                    var action = Text(block, "name");
                    button.Click += (_, _) => Send("dialog.action", new { id = identifier, instance, action });
                    AddControl(button, action);
                    disclosure.Children.Add(button);
                    if (open)
                    {
                        var text = DialogText(block.Value("body").OptionalText() ?? Text(block, "waiting"));
                        text.FontFamily = YaacFonts.Mono;
                        var scroll = new ScrollViewer { Content = text, VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
                        scroll.SetResourceReference(MaxHeightProperty, "Design.depth.dialogReveal");
                        disclosure.Children.Add(scroll);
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
        if (restore is not null) restore.Focus();
        else if (previousIsField && firstPresentedControl is not null) firstPresentedControl.Focus();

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
        if (caption) content.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
        return content;
    }
}
