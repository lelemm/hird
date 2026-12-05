using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;

namespace Hird.WpfPreview.Views;

public partial class SettingsView
{
    private sealed record PreferenceRow(Grid Frame, FrameworkElement Name, FrameworkElement Control, double ColumnWidth);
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
        var column = Math.Clamp(width - 2 * Metric("space.xl"), 0, Metric("shell.columnMax"));
        var gap = Metric("space.l");
        foreach (var section in preferenceRows.GroupBy(row => row.Frame.Parent))
        {
            var nameWidth = column - section.Max(row => row.ColumnWidth) - gap;
            var stacked = nameWidth < Metric("settings.nameColumnMin");
            foreach (var row in section)
            {
                var moveControl = stacked && row.Control is not TextBlock;
                var valueOnly = row.Control is TextBlock;
                var widthForName = stacked ? column - row.ColumnWidth - gap : nameWidth;
                row.Frame.ColumnDefinitions[0].Width = new GridLength(Math.Max(0, widthForName));
                row.Frame.RowDefinitions[1].Height = new GridLength(moveControl ? Metric("row.one") : 0);
                Grid.SetRow(row.Control, moveControl ? 1 : 0);
                Grid.SetColumn(row.Control, valueOnly ? 1 : 0);
                Grid.SetColumnSpan(row.Control, valueOnly ? 1 : 2);
                Grid.SetColumnSpan(row.Name, moveControl ? 2 : 1);
            }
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
                frame.ColumnDefinitions.Add(new ColumnDefinition());
                var nameHeight = Metric(caption.Length == 0 ? "row.one" : "row.two");
                frame.RowDefinitions[0].MinHeight = nameHeight;
                frame.Children.Add(details);
                if (model is not null)
                {
                    if (model is TextBlock value)
                    {
                        value.VerticalAlignment = VerticalAlignment.Top;
                        value.TextAlignment = TextAlignment.Right;
                        var textHeight = Metric("type.ui.line") + (caption.Length == 0 ? 0 : Metric("type.caption.line"));
                        value.Margin = new Thickness(Metric("space.l"), (nameHeight - textHeight) / 2, 0, 0);
                        value.SetResourceReference(ForegroundProperty, "HirdMuted");
                    }
                    else
                    {
                        model.VerticalAlignment = VerticalAlignment.Center;
                        model.HorizontalAlignment = HorizontalAlignment.Right;
                    }
                    Grid.SetColumn(model, 1);
                    frame.Children.Add(model);
                    var columnWidth = Str(control, "kind") switch
                    {
                        "toggle" => Metric("control.toggleW"),
                        "choice" => Math.Min(Metric("settings.choiceMax"), SettingsTextWidth(Str(control, "label"), "ui")),
                        "action" => SettingsTextWidth(Str(control, "label"), "ui") + 2 * Metric("control.padX"),
                        _ => Math.Min(Metric("settings.choiceMax"), SettingsTextWidth(Str(control, "value"), "ui")),
                    };
                    preferenceRows.Add(new PreferenceRow(frame, details, model, columnWidth));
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
        {
            if (kind != "readOnly") return null;
            var value = PreferenceText(Str(control, "value"), "ui");
            AutomationProperties.SetAutomationId(value, "settings.row." + id + ".status");
            return value;
        }
        FrameworkElement widget;
        switch (kind)
        {
            case "toggle":
                var toggle = new CheckBox { Style = (Style)FindResource("HirdSwitch"),
                    IsChecked = Flag(control, "on"), IsEnabled = control.Value("disabled").OptionalText() is null,
                    ToolTip = control.Value("disabled").OptionalText() };
                var inset = 2 * DesignResources.Number("space.xs");
                toggle.Width = DesignResources.Number("control.toggleW") + inset;
                toggle.MinHeight = DesignResources.Number("control.toggleH") + inset;
                toggle.Margin = new Thickness(0, 0, -Metric("space.xs"), 0);
                toggle.Click += (_, _) => SendAction(command.Action, new() { [command.Field] = toggle.IsChecked == true });
                widget = toggle;
                break;
            case "choice":
            {
                var pad = Metric("settings.choiceHitPad");
                var label = PreferenceText(Str(control, "label"), "ui");
                label.Name = "SettingName";
                var choice = new Button { Content = label, Style = (Style)FindResource("HirdQuietButton"),
                    HorizontalContentAlignment = HorizontalAlignment.Right, Padding = new Thickness(pad, 0, pad, 0),
                    Margin = new Thickness(0, 0, -pad, 0), MaxWidth = Metric("settings.choiceMax") + 2 * pad };
                choice.SetResourceReference(HeightProperty, "Design.control.height");
                var options = control.Value("options").Elements().Select(option =>
                    (Str(option, "id"), Str(option, "label"), Str(option, "id") == Str(control, "selected"),
                        option.Value("disabled").OptionalText())).ToArray();
                var menuWidth = options.Select(option => SettingsTextWidth(option.Item2, "ui")).DefaultIfEmpty().Max()
                    + Metric("menu.checkItemFrame");
                var aliases = control.Value("options").Elements().Where(option => Str(option, "nativeLabel").Length > 0)
                    .ToDictionary(option => Str(option, "id"), option => Str(option, "nativeLabel"));
                choice.Click += (_, _) => OpenSettingsMenu(choice, options,
                    value => SendAction(command.Action, new() { [command.Field] = value }), id,
                    preferredWidth: menuWidth, aliases: aliases);
                widget = choice;
                break;
            }
            case "action":
            {
                var pad = Metric("control.padX");
                var label = PreferenceText(Str(control, "label"), "ui");
                label.Name = "SettingName";
                var action = new Button { Content = label,
                    Style = (Style)FindResource("HirdQuietButton"), Padding = new Thickness(pad, 0, pad, 0),
                    Margin = new Thickness(0, 0, -pad, 0) };
                action.SetResourceReference(HeightProperty, "Design.control.height");
                action.Click += (_, _) => SendAction(command.Action);
                widget = action;
                break;
            }
            default:
                return null;
        }
        AutomationProperties.SetName(widget, name);
        AutomationProperties.SetAutomationId(widget, "settings.row." + id + "." + kind + (kind == "action" ? "." + id : ""));
        return widget;
    }

    private static TextBlock PreferenceText(string value, string role)
    {
        var text = new TextBlock { Text = value, TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center, LineStackingStrategy = LineStackingStrategy.BlockLineHeight };
        text.SetResourceReference(TextBlock.FontSizeProperty, "Design.type." + role + ".size");
        text.SetResourceReference(TextBlock.LineHeightProperty, "Design.type." + role + ".line");
        text.SetResourceReference(TextBlock.ForegroundProperty, role == "caption" ? "HirdMuted" : "HirdText");
        return text;
    }
}
