using System.ComponentModel;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;

namespace Hird.WpfPreview;

/// <summary>A dialog in the window's visual tree. The controller retains pending decisions.</summary>
internal sealed class ModalSurface : FloatingPlate
{
    private readonly MainWindow owner;
    private readonly ContentControl body = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly TextBlock heading;
    private IInputElement? previousFocus;
    private bool open;
    internal event CancelEventHandler? Closing;
    internal event EventHandler? Closed;
    internal bool KeepOnEscape { get; set; }
    internal Func<bool, bool>? MoveActionFocus { get; set; }

    internal ModalSurface(MainWindow owner, string title, string width)
    {
        this.owner = owner;
        SetResourceReference(MaxWidthProperty, width == "confirm" ? "Design.depth.dialogConfirm" : "Design.depth.dialogForm");
        SetResourceReference(MarginProperty, "Design.depth.dialogMargin.thickness");
        SetResourceReference(PaddingProperty, "Design.depth.dialogPad.thickness");
        SetResourceReference(CornerRadiusProperty, "Design.radius.modal.corners");
        SetResourceReference(BackgroundProperty, "HirdRaised");
        SetResourceReference(ShadowInkProperty, "HirdDialogShadow");
        SetResourceReference(ShadowOffsetProperty, "Design.depth.dialog.y");
        SetResourceReference(ShadowFeatherProperty, "Design.depth.dialog.blur");
        HorizontalAlignment = HorizontalAlignment.Stretch;
        VerticalAlignment = VerticalAlignment.Center;
        heading = new TextBlock { Name = "Heading", FontWeight = FontWeights.Bold,
            TextWrapping = TextWrapping.Wrap, LineStackingStrategy = LineStackingStrategy.BlockLineHeight,
            HorizontalAlignment = HorizontalAlignment.Left };
        heading.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.title.size");
        heading.SetResourceReference(TextBlock.LineHeightProperty, "Design.type.title.line");
        heading.SetResourceReference(MarginProperty, "Design.space.l.bottom");
        DockPanel.SetDock(heading, Dock.Top);
        var stack = new DockPanel();
        stack.Children.Add(heading);
        stack.Children.Add(body);
        Child = stack;
        Focusable = true;
        KeyboardNavigation.SetTabNavigation(this, KeyboardNavigationMode.Cycle);
        KeyboardNavigation.SetControlTabNavigation(this, KeyboardNavigationMode.Cycle);
        Title = title;
    }

    internal string Title
    {
        set
        {
            heading.Text = value;
            AutomationProperties.SetName(this, value);
        }
    }

    internal object Content { set => body.Content = value; }

    internal void Show()
    {
        if (open) return;
        open = true;
        previousFocus = Keyboard.FocusedElement;
        owner.AddModal(this);
        Focus();
    }

    internal void Close()
    {
        if (!open) return;
        var args = new CancelEventArgs();
        Closing?.Invoke(this, args);
        if (args.Cancel) return;
        open = false;
        owner.RemoveModal(this, previousFocus);
        Closed?.Invoke(this, EventArgs.Empty);
    }

    internal void HandleEscape(KeyEventArgs args)
    {
        if (args.Handled || args.Key != Key.Escape || Keyboard.Modifiers != ModifierKeys.None) return;
        args.Handled = true;
        if (args.IsRepeat) return;
        if (Keyboard.FocusedElement is DependencyObject focused
            && Views.TranscriptView.FindAncestor<ComboBox>(focused) is { IsDropDownOpen: true } combo)
        {
            combo.IsDropDownOpen = false;
            return;
        }
        if (!KeepOnEscape) Close();
    }

    internal bool HandleTab(KeyEventArgs args)
    {
        if (args.Key != Key.Tab || Keyboard.Modifiers is not (ModifierKeys.None or ModifierKeys.Shift) ||
            MoveActionFocus?.Invoke(Keyboard.Modifiers == ModifierKeys.Shift) != true) return false;
        args.Handled = true;
        return true;
    }
}
