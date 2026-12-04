using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;

namespace Yaac.WpfPreview;

public partial class MainWindow
{
    // The controller uses the same limits in yaac_core::strip and yaac_core::prefs.
    private const double SidebarStripWidth = 48;
    private const double SidebarMinWidth = 220;
    private const double SidebarMaxWidth = 480;
    private const double SidebarCollapseBelow = 160;
    private const double DockMinWidth = 240;
    private const double DockMaxWidth = 520;

    private bool paneSizingReady;
    private bool sidebarCollapsed;
    private bool sidebarPreference;
    private bool narrowSidebarOpen;
    private double sidebarWidth = 280;
    private double dockWidth = 300;
    private bool floatingChatGutter;
    private sealed record CompactAgentsContent(int Count, Visibility Attention);
    private PaneDrag? paneDrag;
    private sealed record PaneDrag(bool Sidebar, double Origin, double Width);

    private bool NarrowWorkspace => paneSizingReady && Workspace.ActualWidth > 0
        && Workspace.ActualWidth < DesignResources.Number("shell.sidebarInlineFrom");
    private IInputElement? drawerOpener;

    private void RenderPaneSizing(JsonElement panes)
    {
        sidebarPreference = Flag(panes, "sidebarCollapsed");
        sidebarWidth = panes.GetProperty("sidebarWidth").GetDouble();
        dockWidth = panes.GetProperty("dockWidth").GetDouble();
        if (panes.TryGetProperty("chatWidth", out var chatWidth))
            preferredChatWidth = chatWidth.ValueKind == JsonValueKind.Number ? chatWidth.GetDouble() : null;
        paneSizingReady = true;
        UpdatePaneLayout();
        ApplyChatWidth(BrowserChat.ActualWidth);
    }

    private void UpdatePaneLayout()
    {
        if (!NarrowWorkspace) narrowSidebarOpen = false;
        var requested = paneDrag is { Sidebar: true } drag ? DraggedWidth(drag) : null;
        bool collapsed = NarrowWorkspace || (requested is double width ? width < SidebarCollapseBelow : sidebarPreference);
        SidebarColumn.Width = new GridLength(collapsed
            ? SidebarStripWidth
            : Math.Clamp(requested ?? sidebarWidth, SidebarMinWidth, SidebarMaxWidth));
        SidebarSplitter.IsHitTestVisible = paneSizingReady && !NarrowWorkspace;
        if (narrowSidebarOpen && SidebarDrawerCard.Child is null)
        {
            Workspace.Children.Remove(SidebarPane);
            SidebarDrawerCard.Child = SidebarPane;
        }
        else if (!narrowSidebarOpen && SidebarDrawerCard.Child is not null)
        {
            SidebarDrawerCard.Child = null;
            Workspace.Children.Insert(0, SidebarPane);
        }
        SidebarDrawer.Visibility = narrowSidebarOpen ? Visibility.Visible : Visibility.Collapsed;
        SidebarPane.Visibility = !collapsed || narrowSidebarOpen ? Visibility.Visible : Visibility.Collapsed;
        SidebarRail.Visibility = collapsed ? Visibility.Visible : Visibility.Collapsed;
        UpdateRailSearch();
        if (collapsed != sidebarCollapsed)
        {
            sidebarCollapsed = collapsed;
            if (collapsed) RenderRail();
            else CloseRailHover();
        }
        PositionFirstRun();
        UpdateDockLayout();
    }

    private void OpenNarrowSidebar()
    {
        if (narrowSidebarOpen) return;
        drawerOpener = Keyboard.FocusedElement;
        narrowSidebarOpen = true;
        CloseRailHover();
        UpdatePaneLayout();
    }

    private void CloseNarrowSidebar()
    {
        if (!narrowSidebarOpen) return;
        narrowSidebarOpen = false;
        UpdatePaneLayout();
        if (drawerOpener is UIElement { IsVisible: true, IsEnabled: true } opener) Keyboard.Focus(opener);
        else RailExpand.Focus();
        drawerOpener = null;
    }

    private void DismissSidebarDrawer(object sender, MouseButtonEventArgs args)
    {
        CloseNarrowSidebar();
        args.Handled = true;
    }

    private void ToggleNarrowSidebar()
    {
        if (narrowSidebarOpen)
        {
            CloseNarrowSidebar();
            return;
        }
        bool focused = RailExpand.IsKeyboardFocused;
        OpenNarrowSidebar();
        if (focused) SidebarPane.CollapseButton.Focus();
    }

    private void SidebarClicked(object sender, RoutedEventArgs args)
    {
        if (NarrowWorkspace) ToggleNarrowSidebar();
        else Send("shell.sidebar");
    }

    private void UpdateDockLayout()
    {
        double room = Math.Max(0, ThreadColumns.ActualWidth - 5);
        bool split = BrowserPane.Visibility == Visibility.Visible && BrowserDivider.Visibility == Visibility.Visible;
        const double minimumPane = 280, minimumChat = 360;
        BrowserColumn.MinWidth = split ? Math.Min(minimumPane, Math.Max(0, room - minimumChat)) : 0;
        BrowserChatColumn.MinWidth = split ? Math.Min(minimumChat, room) : 0;

        // Fold the dock before shrinking the conversation, and preserve the saved dock preference.
        var available = ChatRegion.ActualWidth;
        // The shared split measurement includes the divider, which WPF lays out in its own column.
        var divider = split ? BrowserDividerColumn.ActualWidth : 0;
        var paneTop = split ? Math.Max(0, BrowserPane.TranslatePoint(new Point(), ChatWork).Y) : 0;
        // The shared conversation span ends at the terminal panel. WPF allocates the grip
        // as a separate row before the panel, so include that measured row in the span.
        var terminalGrip = TerminalDividerRow.ActualHeight;
        var floatingHeight = ChatRegion.Visibility == Visibility.Visible
            ? Math.Max(0, ChatWork.ActualHeight + terminalGrip - paneTop) : ThreadColumns.ActualHeight;
        AgentsPane.SetFloatingViewport(floatingHeight);
        AgentsPane.SetDockFolded(NarrowWorkspace || ChatRegion.Visibility != Visibility.Visible
            || split && available < minimumChat + DockMinWidth);
        var related = AgentsPane.Visibility == Visibility.Visible;
        bool docked = AgentsPane.IsDocked && related;
        var compact = paneSizingReady && related && !docked && available > 0
            && (available + divider < DesignResources.Number("agentsPill.floatingMin")
                || floatingHeight < AgentsPane.PillFitHeight);
        compact |= paneSizingReady && related && ChatRegion.Visibility != Visibility.Visible;
        var floating = related && !docked && !compact;
        UpdateCompactAgents(compact, split, divider);
        var requested = paneDrag is { Sidebar: false } drag ? DraggedWidth(drag) : null;
        var width = Math.Clamp(requested ?? dockWidth, DockMinWidth, DockMaxWidth);
        DockColumn.Width = new GridLength(docked
            ? Math.Min(width, Math.Min(Workspace.ActualWidth * .4, Math.Max(DockMinWidth, available - minimumChat)))
            : 0);
        Grid.SetColumn(AgentsPane, docked ? 1 : 0);
        ChatWork.Visibility = panelMaximised && docked ? Visibility.Collapsed : Visibility.Visible;
        var pillGutter = paneSizingReady ? DesignResources.Number("shell.pillGutter") : 0;
        var panelInset = panelMaximised ? TerminalPanelCaptionInset : 0;
        TerminalPanelHost.Margin = new Thickness(0, panelInset, panelMaximised && floating ? pillGutter : 0, 0);
        if (floatingChatGutter != floating)
        {
            floatingChatGutter = floating;
            ApplyChatWidth(BrowserChat.ActualWidth);
        }
        DockSplitter.Visibility = docked ? Visibility.Visible : Visibility.Collapsed;
        DockSplitter.IsHitTestVisible = paneSizingReady;
        AgentsPane.HorizontalAlignment = docked ? HorizontalAlignment.Stretch : HorizontalAlignment.Right;
        AgentsPane.VerticalAlignment = docked ? VerticalAlignment.Stretch : VerticalAlignment.Center;
        AgentsPane.Margin = floating && paneSizingReady
            ? new Thickness(0, paneTop + terminalGrip, DesignResources.Number("agentsPill.right") - divider, 0)
            : new Thickness();
        PaneCaptionRule.Visibility = split ? Visibility.Visible : Visibility.Collapsed;
        if (split && CaptureDescendant<Border>(BrowserDivider, "DividerRule") is { } dividerRule)
            Canvas.SetLeft(PaneCaptionRule, dividerRule.TranslatePoint(new Point(), ThreadContent).X);
        AgentsCaptionRule.Visibility = docked ? Visibility.Visible : Visibility.Collapsed;
        AgentsCaptionFill.Visibility = docked && !split ? Visibility.Visible : Visibility.Collapsed;
        if (docked)
        {
            var left = AgentsPane.TranslatePoint(new Point(), ThreadContent).X;
            Canvas.SetLeft(AgentsCaptionRule, left);
            Canvas.SetLeft(AgentsCaptionFill, left);
            AgentsCaptionFill.Width = DockColumn.Width.Value;
        }
    }

    private void UpdateCompactAgents(bool compact, bool split, double divider)
    {
        Button? trigger = null;
        double titleRight = captionTitleRight;
        if (compact && captionTitleRight > 0)
        {
            var side = ThreadContent.TranslatePoint(new Point(), Workspace).X;
            var reservation = DesignResources.Number("agentsPill.compactReservation");
            if (captionTitleRight >= side + reservation)
            {
                var chatRight = split ? ChatRegion.TranslatePoint(new Point(ChatRegion.ActualWidth + divider, 0), Workspace).X
                    : captionTitleRight;
                var left = Math.Min(captionTitleRight, chatRight) - reservation;
                Canvas.SetLeft(CaptionAgents, left);
                Canvas.SetTop(CaptionAgents, (DesignResources.Number("shell.titlebar") - DesignResources.Number("row.iconHit")) / 2);
                titleRight = left - DesignResources.Number("space.s");
                trigger = CaptionAgents;
            }
            else trigger = RailAgents;
        }

        if (trigger is not null)
        {
            var content = new CompactAgentsContent(AgentsPane.CompactCount,
                AgentsPane.CompactAttention ? Visibility.Visible : Visibility.Collapsed);
            if (!Equals(trigger.Content, content)) trigger.Content = content;
            trigger.ToolTip = AgentsPane.CompactLabel;
            System.Windows.Automation.AutomationProperties.SetName(trigger, AgentsPane.CompactLabel);
        }
        AgentsPane.SetCompactTrigger(trigger);
        CaptionAgents.Visibility = trigger == CaptionAgents ? Visibility.Visible : Visibility.Collapsed;
        RailAgents.Visibility = trigger == RailAgents ? Visibility.Visible : Visibility.Collapsed;
        ReserveAgentsCaption(titleRight);
    }

    private void ReserveAgentsCaption(double right)
    {
        if (right <= 0) return;
        var total = captureFile is not null ? captureSize.Width : reportedViewport.Width;
        var margin = CaptionThreadHeader.Margin;
        CaptionThreadHeader.Margin = new Thickness(margin.Left, margin.Top, Math.Max(0, total - right), margin.Bottom);
    }

    private void CompactAgentsClicked(object sender, RoutedEventArgs args) => AgentsPane.OpenCompact((Button)sender);

    private void CompactAgentsKeyDown(object sender, KeyEventArgs args)
    {
        if (args.Key != Key.Down) return;
        CompactAgentsClicked(sender, args);
        args.Handled = true;
    }

    private double? DraggedWidth(PaneDrag drag)
    {
        // Relative to the workspace so moving the thumb during a drag does not move its origin.
        var delta = Mouse.GetPosition(Workspace).X - drag.Origin;
        return delta == 0 ? null : drag.Width + (drag.Sidebar ? delta : -delta);
    }

    private void PaneDragStarted(object sender, DragStartedEventArgs e)
    {
        bool sidebar = sender == SidebarSplitter;
        var width = sidebar ? SidebarColumn.Width.Value : DockColumn.Width.Value;
        paneDrag = new PaneDrag(sidebar, Mouse.GetPosition(Workspace).X, width);
    }

    private void PaneDragDelta(object sender, DragDeltaEventArgs e) => UpdatePaneLayout();

    private void PaneDragCompleted(object sender, DragCompletedEventArgs e)
    {
        var drag = paneDrag;
        paneDrag = null;
        if (!e.Canceled && !NarrowWorkspace && drag is not null && DraggedWidth(drag) is double width)
        {
            if (drag.Sidebar)
            {
                sidebarPreference = width < SidebarCollapseBelow;
                if (!sidebarPreference) sidebarWidth = Math.Clamp(width, SidebarMinWidth, SidebarMaxWidth);
                Send("shell.resizeSidebar", new { width });
            }
            else
            {
                dockWidth = Math.Clamp(width, DockMinWidth, DockMaxWidth);
                Send("agents.resizeDock", new { width });
            }
        }
        UpdatePaneLayout();
    }
}
