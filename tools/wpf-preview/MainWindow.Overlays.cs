using System.Globalization;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using Hird.WpfPreview.Views;

namespace Hird.WpfPreview;

public partial class MainWindow
{
    private TextBlock? dialogBody;
    private TextBlock? dialogHint;
    private Button? dialogSubmit;
    private Button? dialogCancel;
    private Button? targetConfirmAlternate;
    private StackPanel? dialogFields;
    private StackPanel? dialogExtras;
    private PullRequestForm? pullRequestForm;
    private string? fieldSignature;
    private string? dialogFieldRevision;
    private string? dialogExtrasSignature;
    private readonly Dictionary<string, Func<object?>> fieldValues = new();

    private bool dialogDeciding;
    private TextBlock? dialogError;
    private bool dialogExplicit;
    private bool dialogKeyless;
    private bool dialogCtrlEnter;
    private bool captureCalendarOpen;
    private ulong sharedPullRequestEdit;
    private ModalSurface? TopModal => ModalLayer.Children.Count > 1 ? ModalLayer.Children[^1] as ModalSurface : null;

    internal ModalSurface Overlay(string title, string width = "confirm") => new(this, title, width);

    internal void AddModal(ModalSurface surface)
    {
        DismissDialogMenu();
        if (TopModal is { } previous) previous.Visibility = Visibility.Collapsed;
        ComposerPane.DismissPickers();
        AgentsPane.DismissFloatingCard();
        CloseRailHover();
        ModalLayer.Children.Add(surface);
        ModalLayer.Visibility = Visibility.Visible;
    }

    internal void RemoveModal(ModalSurface surface, IInputElement? opener)
    {
        var wasTop = TopModal == surface;
        if (wasTop) DismissDialogMenu();
        ModalLayer.Children.Remove(surface);
        if (!wasTop) return;
        if (TopModal is { } next) next.Visibility = Visibility.Visible;
        else
        {
            ModalLayer.Visibility = Visibility.Collapsed;
            ShowNextInboxDialog();
        }
        if (opener is UIElement { IsVisible: true, IsEnabled: true } element)
            Keyboard.Focus(element);
        else if (TopModal is { } modal) modal.Focus();
        else if (!SettingsPane.IsVisible) TranscriptPane.FocusBackground();
    }

    private void ShowDialogError(string message)
    {
        dialogDeciding = false;
        if (dialogError is null) return;
        dialogError.Text = message;
        dialogError.Visibility = Visibility.Visible;
    }

    private Button DialogAction(string label, string kind)
    {
        var button = new Button { Content = label, Style = (Style)FindResource(kind is "primary" or "danger"
            ? "HirdPrimaryButton" : "HirdQuietButton") };
        button.SetResourceReference(MinHeightProperty, "Design.control.height");
        button.SetResourceReference(PaddingProperty, "Design.control.padX.horizontal");
        button.SetResourceReference(MarginProperty, "Design.space.s.right");
        if (kind is "primary" or "danger") button.FontWeight = FontWeights.Bold;
        if (kind == "danger")
        {
            button.SetResourceReference(BackgroundProperty, "HirdFailure");
            button.SetResourceReference(ForegroundProperty, "HirdCanvas");
        }
        return button;
    }

    private static void SetDialogActionText(Button button, string label, string hint, double? available = null)
    {
        if (button.Content is not StackPanel { Children: { Count: 2 } } text)
        {
            text = new StackPanel { Orientation = Orientation.Horizontal };
            var main = DialogText(label);
            main.Name = "ActionLabel";
            text.Children.Add(main);
            var key = DialogText(hint, caption: true);
            key.SetResourceReference(MarginProperty, "Design.space.s.left");
            text.Children.Add(key);
            button.Content = text;
        }
        var mainLabel = (TextBlock)text.Children[0];
        mainLabel.Text = label;
        var shortcut = (TextBlock)text.Children[1];
        if (!Equals(shortcut.Tag, hint))
        {
            shortcut.Tag = hint;
            shortcut.Inlines.Clear();
            const string enter = "Enter";
            if (hint.EndsWith(enter, StringComparison.Ordinal) &&
                Application.Current.TryFindResource("Design.icons.return") is string glyph)
            {
                if (hint.Length > enter.Length)
                    shortcut.Inlines.Add(new System.Windows.Documents.Run(hint[..^enter.Length]));
                shortcut.Inlines.Add(new System.Windows.Documents.Run(glyph) { FontFamily = HirdFonts.Icons });
            }
            else shortcut.Text = hint;
            shortcut.Visibility = hint.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
            AutomationProperties.SetAcceleratorKey(button, hint);
        }
        if (available is { } width)
        {
            var inset = DesignResources.Number("control.padX");
            var vertical = DesignResources.Number("control.inputPadY");
            button.UseLayoutRounding = false;
            button.Padding = new Thickness(inset, vertical, inset, vertical);
            if (hint == "Enter")
                shortcut.SetResourceReference(MinWidthProperty, "Design.type.caption.size");
            shortcut.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
            var hintWidth = shortcut.Visibility == Visibility.Visible ? shortcut.DesiredSize.Width : 0;
            mainLabel.MaxWidth = Math.Max(0, width - 2 * inset - hintWidth);
        }
        AutomationProperties.SetName(button, label);
    }

    private void RenderDialog(JsonElement data)
    {
        var id = Text(data, "id");
        var instance = Text(data, "instance");
        var key = id + "/" + instance;
        if (activeDialog != key)
        {
            var previous = dialog;
            dialog = null;
            pullRequestForm = null;
            sharedPullRequestEdit = 0;
            fieldValues.Clear();
            previous?.Close();
        }
        activeDialog = key;
        captureCalendarOpen = captureFile is not null && Flag(data, "calendarOpen");
        if (id.Length == 0) return;
        var opening = dialog is null;
        var descriptor = data.Value("presentation");
        dialogDeciding = false;
        if (opening)
        {
            fieldSignature = null;
            dialogFieldRevision = null;
            dialogExtrasSignature = null;
            presentationBodySignature = null;
            var actions = descriptor.Value("actions").Elements().ToArray();
            var primaryAction = actions.FirstOrDefault(action => Text(action, "kind") is "primary" or "danger");
            var secondary = actions.FirstOrDefault(action => Text(action, "kind") == "cancel");
            dialogExplicit = Flag(data, "explicit") || Flag(primaryAction, "explicit") || descriptor.ValueKind != JsonValueKind.Object
                && id is "mode" or "ultrafast" or "delete" or "update";
            dialogKeyless = dialogExplicit || Flag(primaryAction, "keyless");
            dialogCtrlEnter = Flag(data, "ctrlEnter");
            var width = Text(descriptor, "width");
            if (width.Length == 0) width = data.Value("fields").Elements().Any() || id == "pullRequest" ? "form" : "confirm";
            dialog = Overlay(Text(data, "title"), width);
            var scope = "dialog." + (Text(descriptor, "id") is { Length: > 0 } dialogId ? dialogId : id);
            AutomationProperties.SetAutomationId(dialog, scope);
            var content = new Grid();
            content.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
            content.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            var buttons = new WrapPanel();
            buttons.SetResourceReference(MarginProperty, "Design.depth.dialogActionsGap.top");
            Grid.SetRow(buttons, 1);
            dialogSubmit = DialogAction(Text(data, "submit"), Text(primaryAction, "kind"));
            if (Text(primaryAction, "kind").Length == 0)
                dialogSubmit = DialogAction(Text(data, "submit"), id is "mode" or "delete" or "familyDelete" ? "danger" : "primary");
            AutomationProperties.SetAutomationId(dialogSubmit, scope + ".action." + Text(primaryAction, "name"));
            dialogSubmit.IsDefault = !dialogKeyless && !dialogCtrlEnter;
            dialogSubmit.Click += (_, _) =>
            {
                if (dialogDeciding) return;
                dialogDeciding = true;
                Send("dialog.submit", new
                {
                    id, instance,
                    values = pullRequestForm is { } pullRequest
                        ? new Dictionary<string, object?> { ["draft"] = pullRequest.Draft }
                        : fieldValues.ToDictionary(field => field.Key, field => field.Value()),
                });
            };
            var cancel = DialogAction("", "quiet");
            AutomationProperties.SetAutomationId(cancel, scope + ".action." + Text(secondary, "name"));
            cancel.Visibility = id == "updateNotice" ? Visibility.Collapsed : Visibility.Visible;
            dialogCancel = cancel;
            cancel.Click += (_, _) => dialog?.Close();
            buttons.Children.Add(dialogSubmit);
            if (id == "mode" && data.TryGetProperty("workers", out _))
            {
                var allRow = actions.FirstOrDefault(action => Text(action, "name") == "all");
                var all = DialogAction(Text(allRow, "label"), Text(allRow, "kind"));
                AutomationProperties.SetAutomationId(all, scope + ".action.all");
                all.Click += (_, _) =>
                {
                    if (dialogDeciding) return;
                    dialogDeciding = true;
                    Send("dialog.action", new { id, instance, action = "all" });
                };
                buttons.Children.Add(all);
            }
            targetConfirmAlternate = null;
            if (id is ("settingsTarget" or "familyArchiveBlocked") && actions.FirstOrDefault(action => Text(action, "kind") == "quiet") is
                { ValueKind: JsonValueKind.Object } alternate)
            {
                var alternateName = Text(alternate, "name");
                var button = DialogAction(Text(alternate, "label"), "quiet");
                targetConfirmAlternate = button;
                AutomationProperties.SetAutomationId(button, scope + ".action." + alternateName);
                button.Click += (_, _) =>
                {
                    if (dialogDeciding) return;
                    dialogDeciding = true;
                    Send("dialog.action", new { id, instance, action = alternateName });
                };
                buttons.Children.Add(button);
            }
            buttons.Children.Add(cancel);
            dialogBody = new TextBlock { TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 8) };
            dialogHint = new TextBlock { TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 6, 0, 0), Visibility = Visibility.Collapsed };
            dialogFields = new StackPanel();
            dialogExtras = new StackPanel();
            var form = new StackPanel();
            form.Children.Add(dialogBody);
            dialogError = new TextBlock { TextWrapping = TextWrapping.Wrap, Visibility = Visibility.Collapsed };
            dialogError.SetResourceReference(MarginProperty, "Design.space.l.top");
            if (id == "pullRequest" && descriptor.ValueKind != JsonValueKind.Object)
            {
                pullRequestForm = new PullRequestForm(this, instance);
                form.Children.Add(pullRequestForm);
            }
            else
            {
                form.Children.Add(dialogFields);
                form.Children.Add(dialogExtras);
                form.Children.Add(dialogHint);
            }
            form.Children.Add(dialogError);
            content.Children.Add(new ScrollViewer { Content = form, VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled, Focusable = false,
                Template = (ControlTemplate)FindResource("HirdVerticalViewport") });
            content.Children.Add(buttons);
            dialog.Content = content;
            var surface = dialog;
            if (descriptor.ValueKind == JsonValueKind.Object && width == "confirm")
            {
                var actionOrder = actions.Select(action => scope + ".action." + Text(action, "name")).ToArray();
                surface.MoveActionFocus = backward =>
                {
                    if (firstPresentedControl is not null) return false;
                    var stops = actionOrder.Select(actionId => buttons.Children.OfType<Button>().FirstOrDefault(button =>
                        AutomationProperties.GetAutomationId(button) == actionId && button.IsEnabled && button.IsVisible))
                        .OfType<Button>().ToArray();
                    if (stops.Length == 0) return false;
                    int at = Array.FindIndex(stops, button => button.IsKeyboardFocusWithin);
                    int next = at < 0 ? (backward ? stops.Length - 1 : 0)
                        : (at + (backward ? -1 : 1) + stops.Length) % stops.Length;
                    return Keyboard.Focus(stops[next]) == stops[next];
                };
            }
            surface.PreviewKeyDown += (_, e) =>
            {
                var key = e.Key == Key.System ? e.SystemKey : e.Key;
                if (key != Key.Enter) return;
                if (dialogCtrlEnter && Keyboard.Modifiers == ModifierKeys.Control)
                {
                    if (!dialogKeyless && !e.IsRepeat && dialogSubmit is { IsEnabled: true, IsVisible: true } submitButton)
                        submitButton.RaiseEvent(new RoutedEventArgs(ButtonBase.ClickEvent, submitButton));
                    e.Handled = true;
                }
                else if ((dialogKeyless || dialogCtrlEnter) && !cancel.IsKeyboardFocusWithin
                    && Keyboard.FocusedElement is not TextBox { AcceptsReturn: true })
                    e.Handled = true;
            };
            surface.Closing += (_, e) =>
            {
                if (!ReferenceEquals(dialog, surface) || closed) return;
                e.Cancel = true;
                if (!cancel.IsEnabled || dialogDeciding) return;
                dialogDeciding = true;
                Send("dialog.cancel", new { id, instance });
            };
            surface.Show();
            if (dialogExplicit) FocusDialogWhenArranged(surface, cancel);
        }
        if (id is ("settingsTarget" or "familyArchiveBlocked") && targetConfirmAlternate is { } alternateButton)
        {
            var item = descriptor.Value("actions").Elements().FirstOrDefault(action => Text(action, "kind") == "quiet");
            alternateButton.ToolTip = item.Value("disabled").OptionalText();
            alternateButton.IsEnabled = alternateButton.ToolTip is null;
            ToolTipService.SetShowOnDisabled(alternateButton, true);
        }
        dialog!.Title = Text(data, "title");
        dialogBody!.Text = Text(data, "body");
        dialogBody.Visibility = dialogBody.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        var submit = Text(data, "submit");
        var blocked = Text(data, "submitBlocked");
        var hints = data.Value("actionHints");
        var describedActions = descriptor.Value("actions").Elements().ToArray();
        var submitDescriptor = describedActions.FirstOrDefault(action => Text(action, "kind") is "primary" or "danger");
        var cancelDescriptor = describedActions.FirstOrDefault(action => Text(action, "kind") == "cancel");
        var cancelLabel = Text(cancelDescriptor, "label");
        SetDialogActionText(dialogCancel!, cancelLabel.Length == 0 ? "Cancel" : cancelLabel,
            descriptor.ValueKind == JsonValueKind.Object ? Text(hints, Text(cancelDescriptor, "name")) : "Esc");
        SetDialogActionText(dialogSubmit!, submit, Text(hints, Text(submitDescriptor, "name")));
        dialogSubmit!.Visibility = submit.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        dialogSubmit.IsEnabled = data.Value("submitBlocked").ValueKind != JsonValueKind.String;
        dialogSubmit.ToolTip = blocked.Length == 0 ? null : blocked;
        ToolTipService.SetShowOnDisabled(dialogSubmit, true);
        if (descriptor.ValueKind == JsonValueKind.Object)
        {
            dialogKeyless = Flag(submitDescriptor, "explicit") || Flag(submitDescriptor, "keyless");
            dialogCtrlEnter = Flag(data, "ctrlEnter");
            dialogSubmit.IsDefault = !dialogKeyless && !dialogCtrlEnter;
            dialogCancel!.IsEnabled = cancelDescriptor.Value("disabled").ValueKind != JsonValueKind.String;
            dialog!.KeepOnEscape = Flag(descriptor, "keepsOnEsc");
            var fieldRevision = data.Value("fieldRevision");
            var editRevision = data.Value("editRevision");
            bool editedSinceFrame = id == "pullRequest" && editRevision.ValueKind == JsonValueKind.Number
                && editRevision.GetUInt64() < sharedPullRequestEdit;
            RenderDialogPresentation(descriptor, id, instance, Text(data, "calendarStart"),
                fieldRevision.ValueKind == JsonValueKind.Number ? fieldRevision.GetRawText() : "",
                keepDraftsFromNewerEdits: editedSinceFrame, lockFields: Flag(data, "creating") || Flag(data, "writing"),
                lockChecks: Flag(data, "creating"));
            if (opening && !dialogExplicit)
                FocusDialogWhenArranged(dialog!, firstPresentedControl ??
                    (dialogSubmit.Visibility == Visibility.Visible ? dialogSubmit : dialogCancel!));
            return;
        }
        if (pullRequestForm is { } pr)
        {
            var canCancel = !Flag(data, "creating");
            dialogCancel!.IsEnabled = canCancel;
            dialog!.KeepOnEscape = !canCancel;
            pr.Render(data);
            if (opening) dialog!.MoveFocus(new TraversalRequest(FocusNavigationDirection.First));
            return;
        }
        var hint = Text(data, "hint");
        dialogHint!.Text = hint.Length == 0 ? blocked : blocked.Length == 0 ? hint : $"{hint}\n{blocked}";
        dialogHint.Visibility = dialogHint.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        dialogHint.SetResourceReference(TextBlock.ForegroundProperty, blocked.Length == 0 ? "HirdMuted" : "HirdFailure");
        RenderDialogExtras(data, id, instance);
        if (!data.TryGetProperty("fields", out var fields)) return;
        var signature = string.Join("\n", fields.EnumerateArray().Select(field => Flag(field, "live")
            ? $"{Text(field, "id")} · {Text(field, "type")} · {Text(field, "minDate")}"
            : field.GetRawText()));
        var revision = data.TryGetProperty("fieldRevision", out var revisionValue) ? revisionValue.GetRawText() : "";
        var replace = dialogFieldRevision != revision;
        if (!replace && fieldSignature == signature) return;
        fieldSignature = signature;
        dialogFieldRevision = revision;
        var drafts = replace ? new Dictionary<string, object?>() : fieldValues.ToDictionary(field => field.Key, field => field.Value());
        fieldValues.Clear();
        dialogFields!.Children.Clear();
        foreach (var field in fields.EnumerateArray())
        {
            var fieldId = Text(field, "id");
            var label = Text(field, "label");
            var type = Text(field, "type");
            if (type == "check")
            {
                var check = new CheckBox { Content = label, Margin = new Thickness(0, 4, 0, 7), IsChecked = drafts.TryGetValue(fieldId, out var lastCheck) ? lastCheck is true : Flag(field, "value") };
                dialogFields.Children.Add(check);
                fieldValues[fieldId] = () => check.IsChecked;
                continue;
            }
            dialogFields.Children.Add(new TextBlock { Text = label });
            if (type == "choice" && field.TryGetProperty("options", out var options))
            {
                var choice = new ComboBox { Margin = new Thickness(0, 2, 0, 7) };
                var selected = Text(field, "value");
                foreach (var option in options.EnumerateArray())
                {
                    var reason = Text(option, "detail");
                    var item = new ComboBoxItem { Content = Text(option, "label"), Tag = Text(option, "id"),
                        IsEnabled = !Flag(option, "disabled"), ToolTip = reason.Length == 0 ? null : reason };
                    ToolTipService.SetShowOnDisabled(item, true);
                    choice.Items.Add(item);
                    if (Equals(item.Tag, selected)) choice.SelectedItem = item;
                }
                fieldValues[fieldId] = () => (choice.SelectedItem as ComboBoxItem)?.Tag;
                choice.SelectionChanged += (_, _) => Send("dialog.change", new
                {
                    id, instance,
                    values = new Dictionary<string, object?> { [fieldId] = fieldValues[fieldId]() },
                });
                dialogFields.Children.Add(choice);
            }
            else
            {
                var box = new TextBox
                {
                    Text = drafts.TryGetValue(fieldId, out var prior) && prior is string text ? text : Text(field, "value"),
                    Margin = new Thickness(0, 2, 0, 7),
                    TextWrapping = TextWrapping.Wrap,
                    AcceptsReturn = type == "multiline",
                    MinHeight = type == "multiline" ? 65 : 25,
                };
                AutomationProperties.SetName(box, label);
                fieldValues[fieldId] = () => box.Text;
                if (Flag(field, "live"))
                    box.TextChanged += (_, _) => Send("dialog.change", new
                    {
                        id, instance, values = new Dictionary<string, object?> { [fieldId] = box.Text },
                    });
                dialogFields.Children.Add(type == "date" ? DialogDateField(box, Text(field, "minDate")) : box);
            }
        }
        if (opening && dialog!.IsKeyboardFocused)
            dialog.MoveFocus(new TraversalRequest(FocusNavigationDirection.First));
    }

    private void FocusDialogWhenArranged(ModalSurface surface, FrameworkElement control)
    {
        Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Input, () =>
        {
            if (TopModal != surface || !control.IsVisible || !control.IsEnabled) return;
            if (Keyboard.FocusedElement == surface || !surface.IsKeyboardFocusWithin)
                control.Focus();
        });
    }

    private void RenderDialogExtras(JsonElement data, string id, string instance)
    {
        bool hasActions = data.TryGetProperty("auxiliaryActions", out var actions);
        bool hasFolders = data.TryGetProperty("folders", out var folders);
        bool hasWorkers = data.TryGetProperty("workers", out var workers);
        var signature = (hasWorkers ? workers.GetRawText() : "") + (hasActions ? actions.GetRawText() : "") + (hasFolders ? folders.GetRawText() : "");
        if (signature == dialogExtrasSignature) return;
        dialogExtrasSignature = signature;
        dialogExtras!.Children.Clear();

        if (hasWorkers)
        {
            var labels = new TextBlock { Text = string.Join("\n", workers.EnumerateArray().Select(w => w.GetString())), TextWrapping = TextWrapping.Wrap };
            dialogExtras.Children.Add(new Expander { Header = "Show workers", Content = labels });
        }

        void AddActions(Panel host, JsonElement descriptors)
        {
            foreach (var item in descriptors.EnumerateArray())
            {
                var action = Text(item, "id");
                var path = Text(item, "path");
                var button = new Button
                {
                    Content = Text(item, "label"), IsEnabled = Flag(item, "enabled"),
                    HorizontalAlignment = HorizontalAlignment.Left, Margin = new Thickness(0, 3, 6, 0),
                };
                button.Click += (_, _) => Send("dialog.action", new
                {
                    id, instance, action, path, values = fieldValues.ToDictionary(field => field.Key, field => field.Value()),
                });
                host.Children.Add(button);
            }
        }

        if (hasActions)
        {
            var links = new WrapPanel();
            AddActions(links, actions);
            dialogExtras.Children.Add(links);
        }
        if (hasFolders)
        {
            var list = new StackPanel { Margin = new Thickness(0, 6, 0, 0) };
            list.Children.Add(new TextBlock { Text = Text(folders, "text"), TextWrapping = TextWrapping.Wrap });
            if (folders.TryGetProperty("entries", out var entries))
            {
                var rows = new StackPanel();
                AddActions(rows, entries);
                list.Children.Add(new ScrollViewer { Content = rows, MaxHeight = 148,
                    VerticalScrollBarVisibility = ScrollBarVisibility.Auto });
            }
            var hint = Text(folders, "hint");
            if (hint.Length > 0)
                list.Children.Add(new TextBlock { Text = hint, TextWrapping = TextWrapping.Wrap });
            dialogExtras.Children.Add(list);
        }
    }

    private static DockPanel DialogDateField(TextBox text, string earliest)
    {
        var row = new DockPanel();
        var pick = new Button { Content = "Choose date", Margin = new Thickness(6, 2, 0, 7) };
        var calendar = new System.Windows.Controls.Calendar { SelectionMode = CalendarSelectionMode.SingleDate };
        if (DateTime.TryParseExact(earliest, "yyyy-MM-dd", CultureInfo.InvariantCulture, DateTimeStyles.None, out var start))
            calendar.DisplayDateStart = start;
        var frame = new Border { Child = calendar, Padding = new Thickness(5), CornerRadius = new CornerRadius(5) };
        frame.SetResourceReference(Border.BackgroundProperty, "HirdRaised");
        var popup = new Popup { Child = frame, PlacementTarget = pick, Placement = PlacementMode.Custom,
            CustomPopupPlacementCallback = DropdownPlacement.Below, AllowsTransparency = true, StaysOpen = false };
        bool showing = false;
        pick.Click += (_, _) =>
        {
            showing = true;
            if (DateTime.TryParseExact(text.Text, "yyyy-MM-dd", CultureInfo.InvariantCulture, DateTimeStyles.None, out var date)
                && (calendar.DisplayDateStart is null || date >= calendar.DisplayDateStart))
            {
                calendar.DisplayDate = date;
                calendar.SelectedDate = date;
            }
            showing = false;
            popup.IsOpen = true;
        };
        calendar.SelectedDatesChanged += (_, _) =>
        {
            if (showing || calendar.SelectedDate is not { } selected)
                return;
            text.Text = selected.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
            popup.IsOpen = false;
            text.Focus();
        };
        row.Unloaded += (_, _) => popup.IsOpen = false;
        DockPanel.SetDock(pick, Dock.Right);
        row.Children.Add(pick);
        row.Children.Add(text);
        return row;
    }
}
