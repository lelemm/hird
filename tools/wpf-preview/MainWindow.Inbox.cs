using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using Yaac.WpfPreview.Views;

namespace Yaac.WpfPreview;

/// The target inbox list and its in-window dialog for requests without a thread (P418).
public partial class MainWindow
{
    private readonly HashSet<(string Target, string RequestId)> seenInboxDialogs = new();
    private readonly List<(string Target, string RequestId)> queuedInboxDialogs = new();
    private (string Target, string RequestId)? inboxOpening;
    private (string Target, string RequestId)? inboxKey;
    private DialogLayoutView? inboxLayout;
    private IInputElement? inboxPreviousFocus;
    private JsonElement inboxRequestLocation;
    private readonly Dictionary<string, object?> inboxValues = new();
    private string inboxRowsSignature = "";
    private string inboxActionsSignature = "";
    private bool inboxPending;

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
            title.SetResourceReference(TextBlock.ForegroundProperty, "YaacText");
            var detail = new TextBlock { Text = $"{Text(row, "source")} · {Text(row, "targetName")}", FontSize = 12, TextTrimming = TextTrimming.CharacterEllipsis, Margin = new Thickness(17, 0, 0, 0) };
            detail.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
            lines.Children.Add(title);
            lines.Children.Add(detail);
            var button = new Button
            {
                Content = lines,
                Style = (Style)FindResource("YaacQuietButton"),
                HorizontalContentAlignment = HorizontalAlignment.Left,
                Padding = new Thickness(6, 4, 6, 4),
                ToolTip = Text(row, "detail"),
            };
            System.Windows.Automation.AutomationProperties.SetName(button, $"{Text(row, "title")} · {Text(row, "detail")}");
            button.Click += (_, _) => OpenInbox(key);
            panel.Children.Add(button);
        }
        panel.Visibility = panel.Children.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
        queuedInboxDialogs.RemoveAll(key => !pending.Contains(key));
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
            ImageOverlay.IsVisible || CommanderOverlay.IsVisible || dialog is { IsVisible: true })
            return;
        OpenInbox(queuedInboxDialogs[0]);
    }

    private void InboxOverlaySizeChanged(object sender, SizeChangedEventArgs e)
    {
        InboxCard.Width = Math.Clamp(e.NewSize.Width - 40, 0, 560);
        InboxCard.MaxHeight = Math.Min(560, e.NewSize.Height * 0.8);
    }

    private void InboxLaterClicked(object sender, RoutedEventArgs e) => SendInboxAction("later");

    private void InboxCloseClicked(object sender, RoutedEventArgs e) => CloseInboxDialog();

    private void CloseInboxDialog() => SendInboxAction(inboxPending ? "dialogDismiss" : "later");

    private void SendInboxAction(string action, IReadOnlyDictionary<string, object?>? values = null)
    {
        if (inboxKey is { } key)
            Send("inbox.action", new { target = key.Target, requestId = key.RequestId, action, values });
    }

    private void RenderInboxDialog(JsonElement data)
    {
        (string Target, string RequestId)? key = data.ValueKind == JsonValueKind.Object
            ? (Text(data, "target"), Text(data, "requestId")) : null;
        bool changed = key != inboxKey;
        if (changed)
        {
            InboxContent.Content = null;
            inboxLayout = null;
            inboxValues.Clear();
            inboxKey = key;
        }
        inboxRequestLocation = data.Value("requestLocation").Snapshot();
        if (key is not { } current)
        {
            if (changed)
            {
                InboxOverlay.Visibility = Visibility.Collapsed;
                if (inboxPreviousFocus is UIElement { IsVisible: true, IsEnabled: true } previous)
                    Keyboard.Focus(previous);
                inboxPreviousFocus = null;
            }
            ShowNextInboxDialog();
            return;
        }

        if (inboxOpening == current)
            inboxOpening = null;
        seenInboxDialogs.Add(current);
        queuedInboxDialogs.Remove(current);
        inboxPending = Flag(data, "pending");
        InboxTitle.Text = Text(data, "title");
        InboxSource.Text = Text(data, "source");
        InboxGone.Text = Text(data, "gone");
        InboxGone.Visibility = InboxGone.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        InboxStatus.Text = Text(data, "status");
        InboxStatus.Visibility = InboxStatus.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        InboxStatus.SetResourceReference(TextBlock.ForegroundProperty, Text(data, "tone") == "warning" ? "YaacWarning" : "YaacMuted");
        if (inboxLayout is null)
        {
            var layout = new DialogLayoutView(inboxValues);
            layout.Pressed += button => SendInboxAction($"dialog:{button}", layout.Values);
            inboxLayout = layout;
            InboxContent.Content = layout;
        }
        inboxLayout.Visibility = inboxPending ? Visibility.Visible : Visibility.Collapsed;
        if (inboxPending)
            inboxLayout.Render(data);

        var actions = data.Value("actions");
        bool hasButtons = Flag(data, "hasButtons");
        var signature = $"{hasButtons}:{actions.GetRawText()}";
        if (signature != inboxActionsSignature)
        {
            inboxActionsSignature = signature;
            InboxActions.Children.Clear();
            foreach (var action in actions.Elements())
            {
                var id = Text(action, "id");
                if (id == "later" || (hasButtons && id == "dialogDismiss"))
                    continue;
                var button = new Button { Content = Text(action, "label"), IsEnabled = Flag(action, "enabled"), Margin = new Thickness(0, 0, 8, 0) };
                button.Click += (_, _) => SendInboxAction(id);
                InboxActions.Children.Add(button);
            }
            InboxActions.Visibility = InboxActions.Children.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
        }
        if (changed)
        {
            if (!InboxOverlay.IsVisible)
                inboxPreviousFocus = Keyboard.FocusedElement;
            InboxOverlay.Visibility = Visibility.Visible;
            InboxScroll.ScrollToTop();
            InboxCard.Focus();
        }
    }
}
