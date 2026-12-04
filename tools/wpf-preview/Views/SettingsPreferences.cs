using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private sealed record PreferenceRow(Grid Frame, FrameworkElement Name, FrameworkElement Control);
    private readonly List<PreferenceRow> preferenceRows = [];

    private static readonly Dictionary<string, (string Action, string Field)> PreferenceActions = new()
    {
        ["desktopRequests"] = ("notifications.enabled", "checked"),
        ["includeQuestions"] = ("notifications.questions", "checked"),
        ["playSound"] = ("notifications.sound", "checked"),
        ["notificationSound"] = ("notifications.choice", "soundChoice"),
        ["tray"] = ("window.tray", "checked"),
        ["voiceLanguage"] = ("window.voiceLanguage", "voiceLanguage"),
        ["renderer"] = ("window.renderer", "renderer"),
        ["retryRenderer"] = ("window.retryRenderer", ""),
        ["copyOnSelect"] = ("terminal.copyOnSelect", "checked"),
        ["ctrlVToShell"] = ("terminal.ctrlVToShell", "checked"),
        ["confirmMultilinePaste"] = ("terminal.confirmPaste", "checked"),
        ["approvalMain"] = ("approvals.main", "main"),
        ["approvalFallback"] = ("approvals.fallback", "fallback"),
    };

    private void ResizePreferences(double width)
    {
        if (preferenceRows.Count == 0) return;
        var column = Math.Min(DesignResources.Number("shell.columnMax"), width - 2 * DesignResources.Number("space.xl"));
        var stack = column < DesignResources.Number("settings.nameColumnMin") + DesignResources.Number("settings.choiceMax")
            + DesignResources.Number("space.l");
        foreach (var row in preferenceRows)
        {
            var stacked = stack && row.Control is Button;
            Grid.SetRow(row.Control, stacked ? 1 : 0);
            Grid.SetColumn(row.Control, stacked ? 0 : 1);
            Grid.SetColumnSpan(row.Control, stacked ? 2 : 1);
            Grid.SetColumnSpan(row.Name, stacked ? 2 : 1);
        }
    }

    internal void ShowCaptureChoice(string setting)
    {
        var descriptor = "settings.row." + setting + ".choice";
        var selector = preferenceRows.Select(row => row.Control).OfType<Button>()
            .FirstOrDefault(button => AutomationProperties.GetAutomationId(button) == descriptor);
        if (selector?.IsEnabled == true) selector.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
        else current?.ShowCaptureChoice(setting);
    }

    private void RenderPreferences(JsonElement page, Panel panel)
    {
        var focusedId = Keyboard.FocusedElement is DependencyObject focused
            ? AutomationProperties.GetAutomationId(focused) : "";
        FrameworkElement? restore = null;
        preferenceRows.Clear();
        panel.Children.Clear();
        foreach (var section in page.Value("sections").Elements())
        {
            var header = PreferenceText(Str(section, "title"), "section");
            header.FontWeight = FontWeights.Bold;
            AutomationProperties.SetAutomationId(header, "settings.section." + Str(section, "id"));
            header.SetResourceReference(MarginProperty, "Design.space.xl.top");
            var rows = new StackPanel();
            rows.SetResourceReference(MarginProperty, "Design.space.s.top");
            panel.Children.Add(header);
            panel.Children.Add(rows);
            foreach (var row in section.Value("rows").Elements())
            {
                var id = Str(row, "id");
                var name = Str(row, "name");
                var caption = Str(row, "caption");
                var inert = Str(row, "inert");
                var details = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                var title = PreferenceText(name, "ui");
                title.Name = "SettingName";
                details.Children.Add(title);
                if (caption.Length > 0)
                {
                    var help = PreferenceText(caption, "caption");
                    AutomationProperties.SetAutomationId(help, "settings.row." + id + ".caption");
                    details.Children.Add(help);
                }
                var control = row.Value("control");
                var model = PreferenceControl(id, name, control);
                var frame = new Grid { ToolTip = inert.Length == 0 ? null : inert };
                AutomationProperties.SetAutomationId(frame, "settings.row." + id);
                frame.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
                frame.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
                frame.ColumnDefinitions.Add(new ColumnDefinition());
                frame.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                frame.SetResourceReference(MinHeightProperty, caption.Length == 0 ? "Design.row.one" : "Design.row.two");
                frame.Children.Add(details);
                if (model is not null)
                {
                    model.VerticalAlignment = VerticalAlignment.Center;
                    model.HorizontalAlignment = HorizontalAlignment.Right;
                    Grid.SetColumn(model, 1);
                    frame.Children.Add(model);
                    preferenceRows.Add(new PreferenceRow(frame, details, model));
                    if (AutomationProperties.GetAutomationId(model) == focusedId) restore = model;
                }
                AutomationProperties.SetHelpText(frame, inert);
                rows.Children.Add(frame);
            }
        }
        ResizePreferences(ActualWidth - NavigationColumn.Width.Value);
        if (restore is not null) restore.Focus();
    }

    private FrameworkElement? PreferenceControl(string id, string name, JsonElement control)
    {
        var kind = Str(control, "kind");
        if (!PreferenceActions.TryGetValue(id, out var command))
            return kind == "readOnly" ? PreferenceText(Str(control, "value"), "ui") : null;
        FrameworkElement widget;
        switch (kind)
        {
            case "toggle":
                var toggle = new CheckBox { Style = (Style)FindResource("YaacSwitch"),
                    IsChecked = Flag(control, "on"), IsEnabled = control.Value("disabled").OptionalText() is null,
                    ToolTip = control.Value("disabled").OptionalText() };
                var inset = 2 * DesignResources.Number("space.xs");
                toggle.Width = DesignResources.Number("control.toggleW") + inset;
                toggle.MinHeight = DesignResources.Number("control.toggleH") + inset;
                toggle.Click += (_, _) => SendAction(command.Action, new() { [command.Field] = toggle.IsChecked == true });
                widget = toggle;
                break;
            case "choice":
                var choice = new Button { Content = Str(control, "label"), Style = (Style)FindResource("YaacQuietButton") };
                choice.SetResourceReference(HeightProperty, "Design.control.height");
                choice.SetResourceReference(MaxWidthProperty, "Design.settings.choiceMax");
                var options = control.Value("options").Elements().Select(option =>
                    (Str(option, "id"), Str(option, "label"), Str(option, "id") == Str(control, "selected"),
                        option.Value("disabled").OptionalText())).ToArray();
                choice.Click += (_, _) => OpenSettingsMenu(choice, options,
                    value => SendAction(command.Action, new() { [command.Field] = value }), id);
                widget = choice;
                break;
            case "action":
                var action = new Button { Content = Str(control, "label"), Style = (Style)FindResource("YaacQuietButton") };
                action.SetResourceReference(HeightProperty, "Design.control.height");
                action.Click += (_, _) => SendAction(command.Action);
                widget = action;
                break;
            default:
                return null;
        }
        AutomationProperties.SetName(widget, name);
        AutomationProperties.SetAutomationId(widget, "settings.row." + id + "." + kind);
        return widget;
    }

    private static TextBlock PreferenceText(string value, string role)
    {
        var text = new TextBlock { Text = value, TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center, LineStackingStrategy = LineStackingStrategy.BlockLineHeight };
        text.SetResourceReference(TextBlock.FontSizeProperty, "Design.type." + role + ".size");
        text.SetResourceReference(TextBlock.LineHeightProperty, "Design.type." + role + ".line");
        text.SetResourceReference(TextBlock.ForegroundProperty, role == "caption" ? "YaacMuted" : "YaacText");
        return text;
    }
}
