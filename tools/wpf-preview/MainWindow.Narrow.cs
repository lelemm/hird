using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Shell;
using Yaac.WpfPreview.Views;

namespace Yaac.WpfPreview;

public partial class MainWindow
{
    private Size reportedViewport;
    private (string Thread, string Surface) reportedFocus;

    private void ReportViewport()
    {
        var size = new Size(Workspace.ActualWidth, Workspace.ActualHeight);
        if (captureFile is not null || controller is null || size.Width <= 0 || size.Height <= 0 || size == reportedViewport)
            return;
        reportedViewport = size;
        ReportPaneFocus();
        Send("shell.viewport", new { width = size.Width, height = size.Height });
    }

    private void ReportPaneFocus()
    {
        if (headerKey.Length == 0 || !ThreadContent.IsKeyboardFocusWithin) return;
        var surface = BrowserPane.IsKeyboardFocusWithin && !ChatRegion.IsKeyboardFocusWithin ? "pane"
            : TerminalPanelHost.IsKeyboardFocusWithin ? "terminal"
            : ChatRegion.IsKeyboardFocusWithin ? "conversation" : "";
        var focus = (headerKey, surface);
        if (surface.Length == 0 || reportedFocus == focus) return;
        reportedFocus = focus;
        Send("shell.paneFocus", new { surface });
    }

    private void RenderCaptionLayout(JsonElement layout)
    {
        if (layout.ValueKind != JsonValueKind.Object) return;
        var height = layout.GetProperty("height").GetDouble();
        CaptionActions.Height = height;
        ThreadCaptionRow.Height = new GridLength(height);
        if (WindowChrome.GetWindowChrome(this) is { } chrome) chrome.CaptionHeight = height * fontScale;
        SidebarDrawerCard.Margin = new Thickness(SidebarStripWidth, height, 0, 0);
        var right = layout.GetProperty("titleRight").GetDouble();
        var total = captureFile is not null ? captureSize.Width : reportedViewport.Width;
        var margin = CaptionThreadHeader.Margin;
        CaptionThreadHeader.Margin = new Thickness(margin.Left, 0, Math.Max(0, total - right), 0);
        ApplyChatWidth(BrowserChat.ActualWidth);
        foreach (var slot in layout.Value("slots").Elements())
        {
            FrameworkElement? control = Text(slot, "control") switch
            {
                "close" => CloseButton,
                "maximize" => MaximizeButton,
                "minimize" => MinimizeButton,
                "update" => CaptionUpdate,
                "addPane" => CaptionAddPane,
                _ => null,
            };
            if (control is null) continue;
            Canvas.SetLeft(control, slot.GetProperty("left").GetDouble());
            Canvas.SetTop(control, slot.GetProperty("top").GetDouble());
        }
    }
}
