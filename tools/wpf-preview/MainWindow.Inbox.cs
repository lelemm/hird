using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using Hird.WpfPreview.Views;

namespace Hird.WpfPreview;

/// The target inbox list and its in-window dialog for requests without a thread (P418).
public partial class MainWindow
{
    private readonly HashSet<(string Target, string RequestId)> seenInboxDialogs = new();
    private readonly List<(string Target, string RequestId)> queuedInboxDialogs = new();
    private (string Target, string RequestId)? inboxOpening;
    private (string Target, string RequestId)? inboxKey;
    private DialogLayoutView? inboxLayout;
    private ModalSurface? inboxSurface;
    private StackPanel? inboxBody;
    private StackPanel? inboxFooter;
    private readonly Dictionary<string, Button> inboxButtons = new(StringComparer.Ordinal);
    private string? inboxBodySignature;
    private JsonElement inboxRequestLocation;
    private readonly Dictionary<(string Target, string RequestId), Dictionary<string, object?>> inboxDrafts = new();
    private string inboxRowsSignature = "";
    private string inboxActionsSignature = "";
    private (string Actions, string Hints, bool Enabled)? inboxActionState;
    private TextBlock? inboxActionReason;
    private readonly HashSet<string> inboxBlockedActions = new(StringComparer.Ordinal);
    private ulong inboxNextEdit;
    private ulong inboxPendingEdit;
    private ulong inboxAcknowledgedEdit;

    private void RenderInbox(JsonElement rows)
    {
        var signature = rows.ValueKind == JsonValueKind.Array ? rows.GetRawText() : "";
        if (signature == inboxRowsSignature)
            return;
        inboxRowsSignature = signature;
        var panel = SidebarPane.InboxRows;
        panel.Children.Clear();
        var listed = new HashSet<(string Target, string RequestId)>();
        var pending = new HashSet<(string Target, string RequestId)>();
        foreach (var row in rows.Elements())
        {
            var target = Text(row, "target");
            var key = (Target: target, RequestId: Text(row, "requestId"));
            listed.Add(key);
            if (!Flag(row, "unknown"))
            {
                pending.Add(key);
                if (seenInboxDialogs.Add(key))
                    queuedInboxDialogs.Add(key);
            }
            var lines = new StackPanel();
            var title = new TextBlock { Text = "!  " + Text(row, "title"), TextTrimming = TextTrimming.CharacterEllipsis };
            title.SetResourceReference(TextBlock.ForegroundProperty, "HirdText");
            var detail = new TextBlock { Text = $"{Text(row, "source")} · {Text(row, "targetName")}", FontSize = 12, TextTrimming = TextTrimming.CharacterEllipsis, Margin = new Thickness(17, 0, 0, 0) };
            detail.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
            lines.Children.Add(title);
            lines.Children.Add(detail);
            var button = new Button
            {
                Content = lines,
                Style = (Style)FindResource("HirdQuietButton"),
                HorizontalContentAlignment = HorizontalAlignment.Left,
                Padding = new Thickness(6, 4, 6, 4),
                ToolTip = Text(row, "detail"),
            };
            AutomationProperties.SetAutomationId(button, $"sidebar.inbox.{key.Target}.{key.RequestId}");
            System.Windows.Automation.AutomationProperties.SetName(button, $"{Text(row, "title")} · {Text(row, "detail")}");
            button.Click += (_, _) => OpenInbox(key);
            panel.Children.Add(button);
        }
        panel.Visibility = panel.Children.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
        queuedInboxDialogs.RemoveAll(key => !pending.Contains(key));
        foreach (var key in inboxDrafts.Keys.Where(key => !pending.Contains(key)).ToArray())
            inboxDrafts.Remove(key);
        if (inboxOpening is { } opening && !listed.Contains(opening))
            inboxOpening = null;
    }

    private void OpenInbox((string Target, string RequestId) key)
    {
        queuedInboxDialogs.Remove(key);
        inboxOpening = key;
        Send("inbox.open", new { target = key.Target, requestId = key.RequestId });
    }

    private void ShowNextInboxDialog()
    {
        if (!IsActive || !IsVisible || WindowState == WindowState.Minimized ||
            inboxKey is not null || inboxOpening is not null || queuedInboxDialogs.Count == 0 ||
            ImageOverlay.IsVisible || CommanderOverlay.IsVisible || TopModal is not null)
            return;
        OpenInbox(queuedInboxDialogs[0]);
    }

    private void SendInboxAction(string action, IReadOnlyDictionary<string, object?>? values = null)
    {
        if (inboxKey is { } key)
            Send("inbox.action", new { target = key.Target, requestId = key.RequestId, action, values });
    }

    internal void InboxDraftEdited(DialogLayoutView editor, string id, object? value)
    {
        if (inboxKey is not { } key || !ReferenceEquals(inboxLayout, editor)) return;
        inboxPendingEdit = ++inboxNextEdit;
        Send("inbox.edit", new { target = key.Target, requestId = key.RequestId, revision = inboxPendingEdit, id, value });
    }

    private void RenderInboxDialog(JsonElement data)
    {
        (string Target, string RequestId)? key = data.ValueKind == JsonValueKind.Object
            ? (Text(data, "target"), Text(data, "requestId")) : null;
        bool opening = key != inboxKey;
        if (opening)
        {
            inboxKey = key;
            var previous = inboxSurface;
            inboxSurface = null;
            previous?.Close();
            inboxLayout = null;
            inboxBodySignature = null;
            inboxActionsSignature = "";
            inboxActionState = null;
            inboxPendingEdit = inboxAcknowledgedEdit = 0;
        }
        inboxRequestLocation = data.Value("requestLocation").Snapshot();
        if (key is not { } current)
        {
            ShowNextInboxDialog();
            return;
        }

        if (inboxOpening == current) inboxOpening = null;
        seenInboxDialogs.Add(current);
        queuedInboxDialogs.Remove(current);
        var presentation = data.Value("presentation");
        if (presentation.ValueKind != JsonValueKind.Object) return;

        if (opening)
        {
            var surface = Overlay(Text(presentation, "title"), Text(presentation, "width"));
            inboxSurface = surface;
            AutomationProperties.SetAutomationId(surface, "dialog.inbox");
            surface.Closing += (_, e) =>
            {
                if (!ReferenceEquals(inboxSurface, surface) || inboxKey is null || closed) return;
                e.Cancel = true;
                SendInboxAction("later");
            };

            var inset = DesignResources.Number("row.inset");
            // Leave room for the embedded selector and choice row plates outside the text column.
            inboxBody = new StackPanel { Margin = new Thickness(inset, 0, 0, 0) };
            var scroll = new ScrollViewer
            {
                Content = inboxBody, Focusable = false, Margin = new Thickness(-inset, 0, 0, 0),
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                Template = (ControlTemplate)FindResource("HirdVerticalViewport"),
            };
            inboxFooter = new StackPanel();
            inboxFooter.SetResourceReference(MarginProperty, "Design.depth.dialogActionsGap.top");
            var content = new DockPanel();
            DockPanel.SetDock(inboxFooter, Dock.Bottom);
            content.Children.Add(inboxFooter);
            content.Children.Add(scroll);
            surface.Content = content;
        }
        if (inboxSurface is not { } modal) return;

        modal.KeepOnEscape = Flag(presentation, "keepsOnEsc");
        if (!modal.KeepOnEscape)
        {
            inboxDrafts.Remove(current);
            inboxLayout = null;
        }
        RenderInboxBody(current, presentation.Value("body"), data);
        var revision = data.Value("editRevision");
        inboxAcknowledgedEdit = revision.ValueKind == JsonValueKind.Number && revision.TryGetUInt64(out var acknowledged)
            ? acknowledged : 0;
        RenderInboxActions(presentation.Value("actions"), data);
        if (opening)
        {
            modal.Show();
            var focus = Text(data, "initialFocus");
            var preferred = inboxButtons.GetValueOrDefault(focus);
            var first = Flag(data, "explicit") ? preferred : inboxLayout?.FirstHostedInput ?? preferred;
            if (first is not null)
            {
                void FocusOnActivation(object? sender, EventArgs e) => FocusDialogWhenArranged(modal, first);
                Activated += FocusOnActivation;
                modal.Closed += (_, _) => Activated -= FocusOnActivation;
                FocusDialogWhenArranged(modal, first);
            }
        }
    }

    private void RenderInboxBody((string Target, string RequestId) key, JsonElement blocks, JsonElement data)
    {
        var signature = blocks.GetRawText();
        if (signature != inboxBodySignature)
        {
            inboxBodySignature = signature;
            inboxBody!.Children.Clear();
            foreach (var block in blocks.Elements())
            {
                FrameworkElement element;
                switch (Text(block, "kind"))
                {
                    case "embedded":
                        if (!inboxDrafts.TryGetValue(key, out var values))
                            inboxDrafts[key] = values = new(StringComparer.Ordinal);
                        if (inboxLayout is null)
                        {
                            inboxLayout = new DialogLayoutView(values, this);
                            inboxLayout.FileAction += action => SendInboxAction(action);
                        }
                        element = inboxLayout;
                        break;
                    case "prose":
                        element = DialogText(string.Concat(block.Value("spans").Elements().Select(span => Text(span, "text"))));
                        break;
                    case "status":
                        var status = new DockPanel();
                        var glyph = DialogText("");
                        glyph.FontFamily = HirdFonts.Icons;
                        glyph.SetResourceReference(WidthProperty, "Design.row.slot");
                        glyph.SetResourceReference(MarginProperty, "Design.row.gap.right");
                        var warning = Text(block, "tone") == "warning";
                        glyph.SetResourceReference(TextBlock.TextProperty, warning ? "Design.icons.warning" : "Design.icons.info");
                        glyph.SetResourceReference(TextBlock.ForegroundProperty, warning ? "HirdWarning" : "HirdMuted");
                        DockPanel.SetDock(glyph, Dock.Left);
                        status.Children.Add(glyph);
                        status.Children.Add(DialogText(Text(block, "text")));
                        element = status;
                        break;
                    case "button":
                        var panel = new StackPanel();
                        var check = DialogAction(Text(block, "label"), "quiet");
                        check.HorizontalAlignment = HorizontalAlignment.Left;
                        check.Click += (_, _) => SendInboxAction("checkLatest");
                        AutomationProperties.SetAutomationId(check, "dialog.inbox.field." + Text(block, "name"));
                        panel.Children.Add(check);
                        panel.Children.Add(DialogText(Text(block, "caption"), caption: true));
                        element = panel;
                        break;
                    default:
                        continue;
                }
                if (inboxBody.Children.Count > 0)
                    element.SetResourceReference(MarginProperty, "Design.depth.dialogGroupGap.top");
                inboxBody.Children.Add(element);
            }
        }
        inboxLayout?.Render(data);
    }

    private void RenderInboxActions(JsonElement actions, JsonElement data)
    {
        var enabled = Flag(data, "enabled");
        var hints = data.Value("actionHints");
        var state = (actions.GetRawText(), hints.ValueKind == JsonValueKind.Object ? hints.GetRawText() : "", enabled);
        if (inboxActionState == state) return;
        inboxActionState = state;
        var signature = JsonSerializer.Serialize(actions.Elements().Select(action => new
        {
            name = Text(action, "name"), label = Text(action, "label"), kind = Text(action, "kind"),
            keyless = Flag(action, "keyless") || Flag(action, "explicit"), pinned = Flag(action, "pinned"),
        }));
        if (signature != inboxActionsSignature)
        {
            inboxActionsSignature = signature;
            BuildInboxActions(actions, hints);
        }
        UpdateInboxActions(actions, hints, enabled);
    }

    private double InboxActionWidth()
    {
        var margin = DesignResources.Number("depth.dialogMargin");
        var padding = DesignResources.Number("depth.dialogPad");
        var form = DesignResources.Number("depth.dialogForm");
        return Math.Max(0, (ActualWidth > 0 ? Math.Min(form, ActualWidth - margin * 2) : form) - padding * 2);
    }

    private void BuildInboxActions(JsonElement actions, JsonElement hints)
    {
        inboxFooter!.Children.Clear();
        inboxButtons.Clear();

        var height = DesignResources.Number("control.height");
        var gap = DesignResources.Number("space.s");
        var group = new InboxActionRows(gap);
        var pinned = new InboxActionRows(gap);
        var available = InboxActionWidth();
        var buttons = new List<(Button Button, bool Pinned)>();
        foreach (var action in actions.Elements())
        {
            var name = Text(action, "name");
            var label = Text(action, "label");
            var kind = Text(action, "kind");
            var keyless = Flag(action, "keyless") || Flag(action, "explicit");
            var integrator = name.StartsWith("b:", StringComparison.Ordinal);
            var button = DialogAction("", kind);
            SetDialogActionText(button, label, Text(hints, name), available);
            button.Margin = new Thickness(0);
            if (keyless)
            {
                button.PreviewKeyDown += (_, e) =>
                {
                    if (e.Key == Key.Enter) e.Handled = true;
                };
            }
            AutomationProperties.SetAutomationId(button, "dialog.inbox.action." + name);
            button.Click += (_, _) =>
            {
                if (integrator)
                {
                    if (inboxAcknowledgedEdit < inboxPendingEdit || inboxBlockedActions.Contains(name)) return;
                    SendInboxAction("dialog:" + name[2..], inboxLayout?.Values);
                }
                else SendInboxAction(name == "dismiss" ? "dialogDismiss" : "later");
            };
            inboxButtons["action." + name] = button;
            buttons.Add((button, Flag(action, "pinned")));
            group.Children.Add(button);
        }

        group.Measure(new Size(available, double.PositiveInfinity));
        var footerLimit = height * 3 + gap * 2;
        var scroll = group.DesiredSize.Height > footerLimit && buttons.Any(entry => !entry.Pinned);
        if (scroll)
        {
            foreach (var (button, pin) in buttons)
            {
                if (!pin) continue;
                group.Children.Remove(button);
                pinned.Children.Add(button);
            }
            pinned.Measure(new Size(available, double.PositiveInfinity));
            var pinnedHeight = pinned.Children.Count > 0 ? pinned.DesiredSize.Height + gap : 0;
            var padding = DesignResources.Number("depth.dialogPad");
            // Keep the action wrapping width and place the scrollbar in the card padding.
            group.SetResourceReference(MarginProperty, "Design.depth.dialogPad.right");
            var viewport = new ScrollViewer
            {
                Content = group, MaxHeight = Math.Max(height, footerLimit - pinnedHeight),
                Margin = new Thickness(0, 0, -padding, 0),
                Tag = "sidebar", Focusable = false, VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                Template = (ControlTemplate)FindResource("HirdVerticalViewport"),
            };
            // WPF Track takes half its button-height resource as the minimum thumb length.
            viewport.Resources[SystemParameters.VerticalScrollBarButtonHeightKey] =
                2 * DesignResources.Number("scroll.thumbMin");
            AutomationProperties.SetAutomationId(viewport, "dialog.inbox.actions.scroll");
            inboxFooter.Children.Add(viewport);
            if (pinned.Children.Count > 0)
            {
                pinned.SetResourceReference(MarginProperty, "Design.space.s.top");
                inboxFooter.Children.Add(pinned);
            }
        }
        else inboxFooter.Children.Add(group);

        inboxActionReason = DialogText("", caption: true);
        inboxActionReason.VerticalAlignment = VerticalAlignment.Center;
        inboxActionReason.Visibility = Visibility.Collapsed;
        inboxActionReason.SetResourceReference(MarginProperty, "Design.space.xs.left");
        AutomationProperties.SetAutomationId(inboxActionReason, "dialog.inbox.reason");
        (scroll && pinned.Children.Count > 0 ? pinned : group).Children.Add(inboxActionReason);
    }

    private void UpdateInboxActions(JsonElement actions, JsonElement hints, bool enabled)
    {
        if (inboxActionReason is not { } reason) return;
        var available = InboxActionWidth();
        inboxBlockedActions.Clear();
        string? firstReason = null;
        foreach (var action in actions.Elements())
        {
            var name = Text(action, "name");
            var button = inboxButtons["action." + name];
            var kind = Text(action, "kind");
            var keyless = Flag(action, "keyless") || Flag(action, "explicit");
            var integrator = name.StartsWith("b:", StringComparison.Ordinal);
            var blocked = action.Value("disabled").OptionalText();
            SetDialogActionText(button, Text(action, "label"), Text(hints, name), available);
            button.ToolTip = blocked;
            AutomationProperties.SetHelpText(button, blocked ?? "");
            AutomationProperties.SetItemStatus(button, blocked ?? "");
            button.IsEnabled = !integrator || enabled;
            button.IsDefault = kind == "primary" && integrator && enabled && !keyless && blocked is null;
            if (blocked is not null)
            {
                inboxBlockedActions.Add(name);
                firstReason ??= blocked;
                button.SetResourceReference(ForegroundProperty, "HirdUnavailable");
                if (kind is "primary" or "danger") button.SetResourceReference(BackgroundProperty, "HirdPressed");
            }
            else if (kind == "danger")
            {
                button.SetResourceReference(BackgroundProperty, "HirdFailure");
                button.SetResourceReference(ForegroundProperty, "HirdCanvas");
            }
            else
            {
                button.ClearValue(BackgroundProperty);
                button.ClearValue(ForegroundProperty);
            }
        }
        reason.Text = firstReason ?? "";
        reason.Visibility = firstReason is null ? Visibility.Collapsed : Visibility.Visible;
    }

    private sealed class InboxActionRows(double gap) : Panel
    {
        protected override Size MeasureOverride(Size available)
        {
            foreach (UIElement child in InternalChildren)
                child.Measure(new Size(available.Width, double.PositiveInfinity));
            return FlowRows(available.Width, arrange: false);
        }

        protected override Size ArrangeOverride(Size size)
        {
            FlowRows(size.Width, arrange: true);
            return size;
        }

        private Size FlowRows(double available, bool arrange)
        {
            double x = 0, y = 0, rowHeight = 0, width = 0;
            foreach (UIElement child in InternalChildren)
            {
                if (child.Visibility == Visibility.Collapsed) continue;
                var childWidth = Math.Min(available, Math.Ceiling(child.DesiredSize.Width));
                var childHeight = child.DesiredSize.Height;
                if (x > 0 && x + gap + childWidth > available)
                {
                    y += rowHeight + gap;
                    x = 0;
                    rowHeight = 0;
                }
                if (x > 0) x += gap;
                if (arrange)
                    child.Arrange(new Rect(x, y, childWidth, child is TextBlock ? Math.Max(childHeight, rowHeight) : childHeight));
                x += childWidth;
                rowHeight = Math.Max(rowHeight, childHeight);
                width = Math.Max(width, x);
            }
            return new Size(width, y + rowHeight);
        }
    }
}
