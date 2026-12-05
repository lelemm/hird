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
    public static readonly DependencyProperty CommanderKeyboardCursorProperty =
        DependencyProperty.RegisterAttached("CommanderKeyboardCursor", typeof(bool), typeof(MainWindow));
    public static bool GetCommanderKeyboardCursor(DependencyObject element) =>
        (bool)element.GetValue(CommanderKeyboardCursorProperty);

    public static readonly DependencyProperty CommanderForcedHoverProperty =
        DependencyProperty.RegisterAttached("CommanderForcedHover", typeof(bool), typeof(MainWindow));
    public static bool GetCommanderForcedHover(DependencyObject element) =>
        (bool)element.GetValue(CommanderForcedHoverProperty);

    private Point? commanderLastPointer;
    private double? captureCommanderScroll;
    private bool commanderScrollHover;
    private string? commanderColors;

    private IInputElement? commanderPreviousFocus;
    private bool renderingCommander;
    private string? commanderStep;
    private string commanderRenderedQuery = "";
    private string? commanderPendingQuery;
    private string? commanderSignature;
    private ListBoxItem? commanderPressedRow;
    private ulong commanderSerial;
    private (ulong Serial, string? Id, string Query, string Thread, IInputElement? Opener)? commanderPick;
    private string commanderSourceThread = "";

    private void OpenCommander(bool keyed)
    {
        if (CommanderOverlay.Visibility == Visibility.Visible)
        {
            Send("commander.close");
            return;
        }
        commanderPreviousFocus = Keyboard.FocusedElement;
        commanderSourceThread = headerKey;
        var approval = TranscriptPane.FocusedApproval;
        Send("commander.open", new { card = approval?.ActionId, threadId = approval?.ThreadId, keyed });
    }

    private void RenderCommander(JsonElement data, JsonElement reply)
    {
        if (data.ValueKind != JsonValueKind.Object || data.Value("view").ValueKind != JsonValueKind.Object)
        {
            if (CommanderOverlay.Visibility != Visibility.Visible) return;
            CommanderOverlay.Visibility = Visibility.Collapsed;
            if (commanderPreviousFocus is UIElement { IsVisible: true, IsEnabled: true } opener)
                Keyboard.Focus(opener);
            commanderPreviousFocus = null;
            commanderPendingQuery = null;
            commanderPressedRow = null;
            return;
        }

        var opening = CommanderOverlay.Visibility != Visibility.Visible;
        var step = Text(data, "step");
        var query = Text(data, "query");
        var view = data.Value("view");
        var pageChanged = opening || commanderStep != step;
        var queryChanged = query != commanderRenderedQuery;
        var signature = view.GetRawText();
        var colors = data.Value("colors");
        if (colors.ValueKind == JsonValueKind.Object && commanderColors != colors.GetRawText())
        {
            commanderColors = colors.GetRawText();
            foreach (var (role, resource) in new[] { ("hover", "Hover"), ("focus", "Focus"), ("disabled", "Disabled") })
                CommanderOverlay.Resources["Commander" + resource] =
                    new SolidColorBrush((Color)ColorConverter.ConvertFromString(Text(colors, role)));
        }
        renderingCommander = true;
        try
        {
            if (opening)
            {
                commanderPreviousFocus ??= Keyboard.FocusedElement;
                commanderLastPointer = null;
                AgentsPane.DismissFloatingCard();
                CommanderOverlay.Visibility = Visibility.Visible;
                CommanderOverlay.SizeChanged -= ResizeCommander;
                CommanderOverlay.SizeChanged += ResizeCommander;
            }
            if (pageChanged)
            {
                commanderStep = step;
                var chip = Text(view, "chip");
                var back = new StackPanel { Orientation = Orientation.Horizontal };
                var arrow = CommanderText("", caption: true);
                arrow.FontFamily = HirdFonts.Icons;
                arrow.SetResourceReference(FrameworkElement.WidthProperty, "Design.type.caption.size");
                arrow.SetResourceReference(FrameworkElement.MarginProperty, "Design.space.xs.right");
                arrow.Name = "BackGlyph";
                arrow.SetResourceReference(TextBlock.TextProperty, "Design.icons.back");
                back.Children.Add(arrow);
                var label = CommanderText(chip, caption: true);
                label.Name = "BackLabel";
                label.SetResourceReference(TextBlock.ForegroundProperty, "HirdText");
                back.Children.Add(label);
                CommanderBack.Content = back;
                if (Flag(data, "backHover")) CommanderBack.SetResourceReference(Control.BackgroundProperty, "CommanderHover");
                else CommanderBack.ClearValue(Control.BackgroundProperty);
                CommanderBack.Visibility = chip.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
            }
            var pickedQuery = commanderPick is { } pick && IsCommanderReply(reply, pick.Serial)
                ? pick.Query : null;
            var resetCursor = pageChanged || pickedQuery is not null && pickedQuery != query;
            if (pageChanged || pickedQuery is not null && pickedQuery == commanderPendingQuery
                || commanderPendingQuery == query)
                commanderPendingQuery = null;
            if (commanderPendingQuery is null && CommanderQuery.Text != query)
            {
                CommanderQuery.Text = query;
                CommanderQuery.CaretIndex = query.Length;
            }
            if (pageChanged) CommanderQuery.Focus();
            CommanderPlaceholder.Text = Text(view, "placeholder");
            CommanderPlaceholder.Visibility = CommanderQuery.Text.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
            if (!resetCursor && !queryChanged && signature == commanderSignature) return;

            commanderRenderedQuery = query;
            commanderSignature = signature;
            var selected = CommanderRows.SelectedItem as ListBoxItem;
            var keyed = selected is not null && GetCommanderKeyboardCursor(selected);
            var previous = !resetCursor && !queryChanged ? selected?.Tag as string : null;
            CommanderRows.Items.Clear();
            var leading = Flag(view, "leadingCheck");
            foreach (var row in view.GetProperty("entries").EnumerateArray())
            {
                if (Text(row, "kind") == "section")
                {
                    AddCommanderCaption(Text(row, "label"), "menu.header.commander." + Text(row, "id"),
                        "menu.header", caption: true);
                    continue;
                }
                var item = CommanderRow(row, leading);
                item.SetValue(CommanderForcedHoverProperty, Text(row, "id") == Text(data, "hovered"));
                CommanderRows.Items.Add(item);
            }
            if (CommanderRows.Items.Count == 0)
                AddCommanderCaption(Text(view, "empty"), "commander.empty", "row.one", caption: false);
            var choices = CommanderChoices();
            commanderScrollHover = Flag(data, "scrollHover");
            var cursor = choices.Find(row => Equals(row.Tag, previous ?? Text(data, "cursor")));
            if (cursor is null && step.Length > 0 && query.Length == 0)
                cursor = choices.Find(row => AutomationProperties.GetItemStatus(row) == "Current");
            SelectCommand(cursor ?? choices.FirstOrDefault(),
                resetCursor ? Flag(data, "keyed") : keyed || queryChanged);
        }
        finally
        {
            renderingCommander = false;
        }
    }

    private void ResizeCommander(object sender, SizeChangedEventArgs args)
    {
        var top = DesignResources.Number("commander.top");
        var bottom = DesignResources.Number("commander.bottom");
        var sides = DesignResources.Number("space.l");
        CommanderCard.Margin = new Thickness(sides, top, sides, bottom);
        CommanderCard.Width = Math.Max(0, Math.Min(DesignResources.Number("commander.width"), args.NewSize.Width - 2 * sides));
        CommanderCard.MaxHeight = Math.Max(0, args.NewSize.Height - top - bottom);
    }

    private void AddCommanderCaption(string text, string id, string height, bool caption)
    {
        var label = CommanderText(text, caption);
        label.Name = "Title";
        label.SetResourceReference(FrameworkElement.MarginProperty, "Design.row.padX.horizontal");
        label.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
        var item = new ListBoxItem { Content = label, IsEnabled = false };
        item.SetResourceReference(FrameworkElement.HeightProperty, "Design." + height);
        AutomationProperties.SetAutomationId(item, id);
        CommanderRows.Items.Add(item);
    }

    private static ListBoxItem CommanderRow(JsonElement row, bool leading)
    {
        var name = Text(row, "label");
        var detail = Text(row, "detail");
        var trailing = Text(row, "trailing");
        var reason = Text(row, "reason");
        var disabled = reason.Length > 0;
        var current = Flag(row, "checked");
        var title = CommanderText(name);
        title.Name = "Title";
        var face = new DockPanel();
        face.SetResourceReference(FrameworkElement.MarginProperty, "Design.row.padX.horizontal");
        if (leading)
        {
            var check = CommanderText("");
            check.VerticalAlignment = VerticalAlignment.Top;
            DockPanel.SetDock(check, Dock.Left);
            check.SetResourceReference(FrameworkElement.WidthProperty, "Design.row.slot");
            if (current)
            {
                check.FontFamily = HirdFonts.Icons;
                check.SetResourceReference(TextBlock.TextProperty, "Design.icons.check");
            }
            var slot = new Border { Child = check, VerticalAlignment = VerticalAlignment.Top };
            slot.SetResourceReference(FrameworkElement.MarginProperty, "Design.row.padY.top");
            check.SetResourceReference(FrameworkElement.MarginProperty, "Design.row.gap.right");
            face.Children.Add(slot);
        }
        var headline = new DockPanel();
        if (trailing.Length > 0)
        {
            var suffix = CommanderText("", caption: true, disabled: disabled);
            suffix.UseLayoutRounding = false;
            int start = 0;
            for (int i = 0; i < trailing.Length; ++i)
            {
                if (Application.Current.TryFindResource("Design.commander.symbols." + trailing[i]) is not string glyph) continue;
                if (i > start) suffix.Inlines.Add(new System.Windows.Documents.Run(trailing[start..i]));
                suffix.Inlines.Add(new System.Windows.Documents.Run(glyph) { FontFamily = HirdFonts.Icons });
                start = i + 1;
            }
            if (start < trailing.Length) suffix.Inlines.Add(new System.Windows.Documents.Run(trailing[start..]));
            suffix.Name = "Trailing";
            DockPanel.SetDock(suffix, Dock.Right);
            headline.Children.Add(suffix);
        }
        headline.Children.Add(title);
        var text = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        text.Children.Add(headline);
        if (detail.Length > 0)
            text.Children.Add(CommanderText(detail, caption: true, disabled: disabled));
        face.Children.Add(text);
        var item = new ListBoxItem { Content = face, Tag = Text(row, "id"), IsEnabled = !disabled };
        item.SetResourceReference(FrameworkElement.HeightProperty, "Design.row.two");
        AutomationProperties.SetAutomationId(item, "menu.item." + item.Tag);
        AutomationProperties.SetName(item, name);
        AutomationProperties.SetHelpText(item, detail);
        if (current) AutomationProperties.SetItemStatus(item, "Current");
        if (disabled)
        {
            item.ToolTip = reason;
            ToolTipService.SetShowOnDisabled(item, true);
        }
        return item;
    }

    private static TextBlock CommanderText(string text, bool caption = false, bool disabled = false)
    {
        var label = new TextBlock { Text = text, VerticalAlignment = VerticalAlignment.Center,
            TextTrimming = TextTrimming.CharacterEllipsis };
        var style = caption ? "caption" : "ui";
        label.SetResourceReference(TextBlock.FontSizeProperty, $"Design.type.{style}.size");
        label.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
        label.SetResourceReference(TextBlock.LineHeightProperty, $"Design.type.{style}.line");
        if (disabled)
            label.SetResourceReference(TextBlock.ForegroundProperty, "CommanderDisabled");
        else if (caption)
            label.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
        return label;
    }

    private List<ListBoxItem> CommanderChoices() =>
        CommanderRows.Items.OfType<ListBoxItem>().Where(item => item.IsEnabled).ToList();

    private void SelectCommand(ListBoxItem? row, bool keyed, bool reveal = true)
    {
        if (CommanderRows.SelectedItem is ListBoxItem previous)
            SetCommanderKeyboardCursor(previous, false);
        CommanderRows.SelectedItem = row;
        if (row is null) return;
        SetCommanderKeyboardCursor(row, keyed);
        if (reveal) CommanderRows.ScrollIntoView(row);
    }

    private static void SetCommanderKeyboardCursor(ListBoxItem row, bool keyed)
    {
        row.SetValue(CommanderKeyboardCursorProperty, keyed);
        if (keyed)
        {
            row.SetResourceReference(Control.BorderThicknessProperty, "Design.line.focus.thickness");
            row.SetResourceReference(Control.BorderBrushProperty, "CommanderFocus");
        }
        else
        {
            row.ClearValue(Control.BorderThicknessProperty);
            row.ClearValue(Control.BorderBrushProperty);
        }
    }

    private void CommanderQueryChanged(object sender, TextChangedEventArgs args)
    {
        CommanderPlaceholder.Visibility = CommanderQuery.Text.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        if (!renderingCommander && CommanderOverlay.Visibility == Visibility.Visible)
        {
            commanderPendingQuery = CommanderQuery.Text;
            Send("commander.query", new { text = commanderPendingQuery });
        }
    }

    private void CommanderOutsideClicked(object sender, MouseButtonEventArgs args)
    {
        Send("commander.close");
        args.Handled = true;
    }

    private void CommanderBackClicked(object sender, RoutedEventArgs args) => Send("commander.back");

    private void CommanderKeyDown(object sender, KeyEventArgs args)
    {
        if (args.IsRepeat && args.Key is Key.Escape or Key.Enter)
        {
            args.Handled = true;
            return;
        }
        switch (args.Key)
        {
            case Key.Tab when Keyboard.Modifiers is ModifierKeys.None or ModifierKeys.Shift:
                if (Keyboard.Modifiers == ModifierKeys.Shift && CommanderBack.IsVisible && !CommanderBack.IsKeyboardFocused)
                    CommanderBack.Focus();
                else CommanderQuery.Focus();
                break;
            case Key.Escape when Keyboard.Modifiers == ModifierKeys.None:
                Send(string.IsNullOrEmpty(commanderStep) ? "commander.close" : "commander.back");
                break;
            case Key.Enter when !CommanderBack.IsKeyboardFocused && Keyboard.Modifiers == ModifierKeys.None:
                PickCommand(keyed: true);
                break;
            case Key.Back when CommanderQuery.Text.Length == 0 && !string.IsNullOrEmpty(commanderStep):
                Send("commander.back");
                break;
            case Key.Down:
            case Key.Up:
            case Key.Home:
            case Key.End:
                if (Keyboard.Modifiers != ModifierKeys.None) return;
                var choices = CommanderChoices();
                if (choices.Count == 0) break;
                var current = CommanderRows.SelectedItem is ListBoxItem selected ? choices.IndexOf(selected) : -1;
                var index = args.Key switch
                {
                    Key.Home => 0,
                    Key.End => choices.Count - 1,
                    Key.Up => current <= 0 ? choices.Count - 1 : current - 1,
                    _ => (current + 1) % choices.Count,
                };
                SelectCommand(choices[index], keyed: true);
                break;
            default:
                return;
        }
        args.Handled = true;
    }

    private ListBoxItem? CommanderRowAt(object source) => source is DependencyObject element
        ? ItemsControl.ContainerFromElement(CommanderRows, element) as ListBoxItem : null;

    private void CommanderPointerMoved(object sender, MouseEventArgs args)
    {
        var point = args.GetPosition(CommanderRows);
        if (point == commanderLastPointer) return;
        commanderLastPointer = point;
        if (CommanderRowAt(args.OriginalSource) is { IsEnabled: true } row)
            SelectCommand(row, keyed: false, reveal: false);
    }

    private void ApplyCommanderCapturePose()
    {
        if (CommanderOverlay.Visibility != Visibility.Visible
            || CommanderRows.Template.FindName("ResultsViewport", CommanderRows) is not ScrollViewer scroll) return;
        if (captureCommanderScroll is double offset) scroll.ScrollToVerticalOffset(offset);
        scroll.UpdateLayout();
        if (scroll.Template.FindName("PART_VerticalScrollBar", scroll) is ScrollBar bar
            && bar.Template.FindName("PART_Track", bar) is Track track
            && commanderScrollHover && CaptureDescendant<Border>(track.Thumb, "Grip") is { } grip)
        {
            grip.SetResourceReference(FrameworkElement.WidthProperty, "Design.scroll.thumbHover");
            grip.Opacity = 1;
        }
    }

    private void CommanderRowPressed(object sender, MouseButtonEventArgs args)
    {
        commanderPressedRow = CommanderRowAt(args.OriginalSource);
        if (commanderPressedRow is { IsEnabled: true } row)
        {
            SelectCommand(row, keyed: false);
            args.Handled = true;
        }
    }

    private void CommanderRowClicked(object sender, MouseButtonEventArgs args)
    {
        var row = CommanderRowAt(args.OriginalSource);
        var pick = row is { IsEnabled: true } && ReferenceEquals(row, commanderPressedRow);
        commanderPressedRow = null;
        if (!pick) return;
        PickCommand(keyed: false);
        args.Handled = true;
    }

    private void PickCommand(bool keyed)
    {
        if (commanderPick is not null) return;
        var query = CommanderQuery.Text;
        string? id = null;
        var cursorKeyed = keyed;
        if (query == commanderRenderedQuery)
        {
            if (CommanderRows.SelectedItem is not ListBoxItem { IsEnabled: true, Tag: string selected } row) return;
            id = selected;
            cursorKeyed = GetCommanderKeyboardCursor(row);
        }
        else if (!keyed) return;
        // TextChanged already sent the query on this pipe. With fresh text the controller
        // chooses from the new results, so an old selected row cannot be activated.
        commanderPick = (++commanderSerial, id, query, commanderSourceThread, commanderPreviousFocus);
        Send("commander.pick", new { id, request = commanderSerial, query, threadId = commanderSourceThread, keyed, cursorKeyed });
    }

    private static bool IsCommanderReply(JsonElement reply, ulong serial) =>
        reply.Value("request") is { ValueKind: JsonValueKind.Number } request
        && request.TryGetUInt64(out var reported) && reported == serial;

    private void ApplyCommanderReply(JsonElement reply)
    {
        if (commanderPick is not { } pending || !IsCommanderReply(reply, pending.Serial)) return;
        commanderPick = null;
        var action = Text(reply, "action");
        if (CommanderOverlay.Visibility == Visibility.Visible || headerKey != pending.Thread
            || (pending.Id is not null && action != pending.Id)) return;
        switch (action)
        {
            case "prev-message":
                TranscriptPane.NavigatePrompt(-1);
                break;
            case "next-message":
                TranscriptPane.NavigatePrompt(1);
                break;
            case "jump-to-bottom":
                TranscriptPane.JumpToBottom();
                break;
            case "copy-selection" when pending.Opener is UIElement { IsVisible: true, IsEnabled: true } opener:
                if (ApplicationCommands.Copy.CanExecute(null, opener))
                    ApplicationCommands.Copy.Execute(null, opener);
                break;
        }
    }
}
