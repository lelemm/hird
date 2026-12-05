using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;

namespace Hird.WpfPreview.Views;

public partial class SettingsView
{
    private sealed partial class Row
    {
        private TextBlock? distroHelp;
        private TextBlock? distroNote;
        private TextBlock? distroReason;

        private void DetachDistroReason()
        {
            if (distroReason is not null)
                actionHost.Children.Remove(distroReason);
        }

        private void ApplyDistro(JsonElement row)
        {
            var groupGap = Metric("depth.dialogGroupGap");
            var actionsGap = Metric("depth.dialogActionsGap");
            var height = Metric("control.height");
            if (distroNote is null)
            {
                var notes = new StackPanel { Margin = new Thickness(0, groupGap, 0, 0) };
                distroHelp = Text(12);
                distroNote = Text(12);
                notes.Children.Add(distroHelp);
                notes.Children.Add(distroNote);
                Grid.SetRow(notes, 2);
                Grid.SetColumnSpan(notes, 3);
                Root.Children.Add(notes);
                distroReason = PreferenceText("", "caption");
                distroReason.Height = height;
                distroReason.Margin = new Thickness(Metric("space.xs"), 0, 0, 0);
                distroReason.Padding = new Thickness(0, (height - Metric("type.caption.line")) / 2, 0, 0);
                distroReason.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
            }
            Root.Margin = new Thickness();
            fieldHost.Margin = new Thickness(0, groupGap, 0, 0);
            Grid.SetRow(actionHost, 3);
            actionHost.Margin = new Thickness(0, actionsGap, 0, 0);
            owner.SayDetail(distroHelp!, Str(row, "distroHelp"));
            owner.SayDetail(distroNote, Str(row, "distroNote"));
            Say(distroReason!, Str(row, "distroReason"));
            AutomationProperties.SetAutomationId(distroReason!, Str(row, "distroReasonAnchor"));
            if (distroReason!.Visibility == Visibility.Visible)
                actionHost.Children.Add(distroReason);
            foreach (var action in actions.Values) action.SetFormButtonGeometry(Metric("space.s"));
            ResizeDistro(Root.ActualWidth);
        }

        public void ResizeDistro(double width)
        {
            if (distroNote is null || width <= 0) return;
            var column = Math.Min(Metric("settings.distroFieldMax"), (width - Metric("space.s")) / 2);
            foreach (var field in fields.Values)
                field.SizeDistroField(Math.Max(0, column), field.Id == "distro");
        }
    }
}
