using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Automation;
using System.Windows.Controls.Primitives;
using System.Windows.Threading;
using Yaac.WpfPreview.Views;

namespace Yaac.WpfPreview;

public partial class MainWindow
{
    private BrowserView? panelTabs;
    private bool panelOpen, panelMaximised;
    private double? panelHeight;
    private const string ToggleTerminal = "toggle-terminal-panel";
    private string panelThread = "";
    private bool TerminalFocused => BrowserPane.TerminalFocused || panelTabs?.TerminalFocused == true;
    internal bool TerminalUnderDialog => TopModal is not null;

    private ModalSurface? terminalPasteDialog;
    private void ConfirmTerminalPaste(JsonElement prompt)
    {
        terminalPasteDialog?.Close();
        var view = prompt.Value("presentation");
        var dialog = Overlay(Text(view, "title"), Text(view, "width"));
        AutomationProperties.SetAutomationId(dialog, "dialog.paste");
        terminalPasteDialog = dialog;
        var box = new StackPanel();
        var warning = view.Value("body").Elements().First(row => Text(row, "kind") == "status");
        box.Children.Add(DialogText(Text(warning, "text")));
        var check = view.Value("body").Elements().First(row => Text(row, "kind") == "check");
        var remember = new CheckBox { Content = new TextBlock { Name = "ActionLabel", Text = Text(check, "label") },
            ToolTip = Text(check, "tip"), IsChecked = Flag(check, "checked"),
            HorizontalAlignment = HorizontalAlignment.Left, VerticalContentAlignment = VerticalAlignment.Center,
            Style = (Style)FindResource("YaacDialogCheck") };
        var checkMargin = (Thickness)FindResource("Design.depth.dialogGroupGap.top");
        remember.Margin = new Thickness(checkMargin.Left - 4, checkMargin.Top, checkMargin.Right, checkMargin.Bottom);
        remember.Padding = new Thickness(4, 0, 1.5, 0);
        AutomationProperties.SetAutomationId(remember, "dialog.paste.field.dont_ask");
        box.Children.Add(remember);
        var buttons = new WrapPanel();
        buttons.SetResourceReference(MarginProperty, "Design.depth.dialogActionsGap.top");
        var cancelDescriptor = view.Value("actions").Elements().First(row => Text(row, "kind") == "cancel");
        var cancel = DialogAction("", "quiet");
        var cancelLabel = new StackPanel { Orientation = Orientation.Horizontal };
        cancelLabel.Children.Add(DialogText(Text(cancelDescriptor, "label")));
        var esc = DialogText("Esc", caption: true);
        esc.SetResourceReference(MarginProperty, "Design.space.s.left");
        cancelLabel.Children.Add(esc);
        cancel.Content = cancelLabel;
        AutomationProperties.SetName(cancel, Text(cancelDescriptor, "label"));
        AutomationProperties.SetAutomationId(cancel, "dialog.paste.action.cancel");
        var pasteDescriptor = view.Value("actions").Elements().First(row => Text(row, "name") == "paste");
        var paste = DialogAction(Text(pasteDescriptor, "label"), Text(pasteDescriptor, "kind"));
        paste.MinWidth = 62;
        AutomationProperties.SetAutomationId(paste, "dialog.paste.action.paste");
        dialog.PreviewKeyDown += (_, args) =>
        {
            if (paste.IsKeyboardFocused && args.Key == System.Windows.Input.Key.Enter)
                args.Handled = true;
        };
        buttons.Children.Add(paste);
        buttons.Children.Add(cancel);
        box.Children.Add(buttons);
        dialog.Content = box;
        bool allow = false;
        string thread = prompt.GetProperty("thread").GetString()!;
        ulong tab = prompt.GetProperty("tab").GetUInt64(), token = prompt.GetProperty("token").GetUInt64();
        bool panel = prompt.Flag("panel");
        void FocusOnActivation(object? sender, EventArgs e) => FocusDialogWhenArranged(dialog, cancel);
        Activated += FocusOnActivation;
        dialog.Closed += (_, _) =>
        {
            Activated -= FocusOnActivation;
            terminalPasteDialog = null;
            Send("terminal.pasteDecision", new { thread, tab, panel, data = new { token, allow, remember = remember.IsChecked == true } });
        };
        paste.Click += (_, _) => { allow = true; dialog.Close(); };
        cancel.Click += (_, _) => dialog.Close();
        dialog.Show();
        FocusDialogWhenArranged(dialog, cancel);
    }

    private void RenderTerminalPanel(JsonElement browser)
    {
        var panel = browser.Value("terminalPanel");
        bool open = panel.Flag("open"), maximised = panel.Flag("maximised");
        string thread = browser.Value("thread").Text();
        bool opening = open && (!panelOpen || thread != panelThread);
        bool closing = !open && panelOpen && thread == panelThread;
        panelOpen = open;
        panelMaximised = open && maximised;
        panelThread = thread;
        panelHeight = panel.Value("share").ValueKind == JsonValueKind.Number ? panel.GetProperty("share").GetDouble() : null;
        bool available = browser.TryGetProperty("terminalReason", out var reason) && string.IsNullOrEmpty(reason.OptionalText());
        ComposerPane.TerminalToggle.Visibility = available ? Visibility.Visible : Visibility.Collapsed;
        if (available) ComposerPane.ControlActions.Visibility = Visibility.Visible;
        ComposerPane.TerminalToggle.Background = panelOpen ? Palette.Brush("YaacSelected") : System.Windows.Media.Brushes.Transparent;
        UpdateTerminalTip();
        TerminalPanelHost.Visibility = open ? Visibility.Visible : Visibility.Collapsed;
        Grid.SetRowSpan(ChatWork, panelMaximised ? 2 : 1);
        BrowserChat.Visibility = panelMaximised ? Visibility.Collapsed : Visibility.Visible;
        UpdateDockLayout();
        TerminalDivider.Visibility = open && !maximised ? Visibility.Visible : Visibility.Collapsed;
        SizeTerminalPanel();
        if (open)
        {
            if (panelTabs is null)
            {
                panelTabs = new BrowserView { IsTerminalPanel = true, Capturing = captureFile is not null };
                panelTabs.Command += Send;
                panelTabs.ComposerCaret = () => ComposerPane.CaretIndex;
                TerminalPanelHost.Content = panelTabs;
            }
            panelTabs.Render(panel);
            if (opening) Dispatcher.BeginInvoke(DispatcherPriority.Input, () =>
            {
                if (panelOpen && TopModal is null) panelTabs.FocusTerminal();
            });
        }
        else if (closing) ComposerPane.Editor.Focus();
    }

    private void SizeTerminalPanel()
    {
        if (TerminalDivider.IsDragging) return;
        double room = ChatRegion.ActualHeight;
        bool split = panelOpen && !panelMaximised;
        double minChat = split ? Math.Min(room, DesignResources.Number("pane.terminalTranscriptMin")
            + ComposerColumn.ActualHeight + HeaderDetails.ActualHeight) : 0;
        double maxPanel = Math.Max(0, room - minChat);
        ConversationRow.MinHeight = minChat;
        ConversationRow.Height = panelMaximised ? new GridLength(0) : new GridLength(1, GridUnitType.Star);
        TerminalPanelRow.MinHeight = split ? Math.Min(DesignResources.Number("pane.terminalPanelMin"), maxPanel) : 0;
        TerminalPanelRow.Height = panelMaximised ? new GridLength(1,GridUnitType.Star)
            : new GridLength(split ? Math.Clamp(TerminalPanelBodyHeight * (panelHeight ?? 1.0 / 3), TerminalPanelRow.MinHeight, maxPanel) : 0);
    }

    private double TerminalPanelCaptionInset => BrowserPane.ChatHost.Content == ChatRegion
        ? 0 : DesignResources.Number("type.caption.line");

    private double TerminalPanelBodyHeight => Math.Max(0, ChatRegion.ActualHeight - TerminalPanelCaptionInset);

    private void TerminalHeightChanged(object sender, DragCompletedEventArgs e)
    {
        if (!e.Canceled && panelOpen && !panelMaximised)
            Send("terminal.panelHeight", new { thread = panelThread, share = TerminalPanelRow.ActualHeight / Math.Max(1, TerminalPanelBodyHeight) });
    }

    private void UpdateTerminalTip()
    {
        var binding = shortcuts.FirstOrDefault(p => p.Value.Id == ToggleTerminal);
        var tip = "Terminal";
        if (binding.Value != null)
        {
            var m = binding.Key.Modifiers;
            var key = binding.Key.Key == "Backtick" ? "`" : binding.Key.Key;
            var chord = (m.HasFlag(System.Windows.Input.ModifierKeys.Control) ? "Ctrl+" : "")
                + (m.HasFlag(System.Windows.Input.ModifierKeys.Alt) ? "Alt+" : "")
                + (m.HasFlag(System.Windows.Input.ModifierKeys.Shift) ? "Shift+" : "") + key;
            tip += $" ({chord})";
        }
        ComposerPane.TerminalToggle.ToolTip = tip;
    }
}
