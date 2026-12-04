using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Linq;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private sealed partial class Row
    {
        private Grid? skillStatus;
        private int skillActionColumn;

        private void ApplySkillRow(JsonElement layout)
        {
            Root.Height = layout.GetProperty("height").GetDouble();
            lines.Margin = new Thickness(0, layout.GetProperty("padY").GetDouble(), 0, 0);
            lines.VerticalAlignment = VerticalAlignment.Top;
            if (nameButton is not null)
                nameButton.Height = layout.GetProperty("nameLineHeight").GetDouble();

            if (skillStatus is null)
            {
                Root.Children.Remove(status);
                var sample = PreferenceText(Str(layout, "statusSample"), "ui");
                sample.Visibility = Visibility.Hidden;
                skillStatus = new Grid { VerticalAlignment = VerticalAlignment.Center };
                skillStatus.Children.Add(sample);
                skillStatus.Children.Add(status);
                Root.Children.Add(skillStatus);
                ConfigureSkillColumns(layout);
            }
            Grid.SetColumn(actionHost, skillActionColumn);
            status.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
            status.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
            status.LineHeight = layout.GetProperty("nameLineHeight").GetDouble();
            status.Height = status.LineHeight;
            status.HorizontalAlignment = HorizontalAlignment.Stretch;
            status.TextAlignment = TextAlignment.Right;
            status.Margin = new Thickness();
        }

        private void ApplySkillEditor(JsonElement row, JsonElement layout)
        {
            Root.Margin = new Thickness();
            fieldHost.Orientation = Orientation.Vertical;
            Grid.SetRow(fieldHost, 0);
            Grid.SetRow(lines, 1);
            lines.Margin = new Thickness(0, layout.GetProperty("summaryGap").GetDouble(), 0, 0);
            detail.Margin = new Thickness();
            detail.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
            detail.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");

            foreach (var item in Items(row, "fields"))
                fields[Str(item, "id")].AlignSkillEditorField(layout, item.Value("editorField"));

            actionHost.Margin = new Thickness(0, layout.GetProperty("actionsGap").GetDouble(), 0, 0);
            var gap = layout.GetProperty("actionSpacing").GetDouble();
            var buttons = Items(row, "actions").Select(item => actions[Str(item, "id")]).ToArray();
            for (var i = 0; i < buttons.Length; i++)
            {
                buttons[i].SetFormButtonGeometry(i + 1 < buttons.Length ? gap : 0);
                buttons[i].UseSettingsPanelPrimary();
            }
        }

        private void ConfigureSkillColumns(JsonElement layout)
        {
            Root.ColumnDefinitions.Clear();
            foreach (var slot in layout.GetProperty("columns").EnumerateArray())
            {
                var role = slot.String();
                var width = role switch
                {
                    "name" => new GridLength(1, GridUnitType.Star),
                    "gap" => new GridLength(layout.GetProperty("columnGap").GetDouble()),
                    _ => GridLength.Auto,
                };
                var column = Root.ColumnDefinitions.Count;
                Root.ColumnDefinitions.Add(new ColumnDefinition { Width = width });
                if (role == "name") Grid.SetColumn(lines, column);
                if (role == "status") Grid.SetColumn(skillStatus!, column);
                if (role == "action") skillActionColumn = column;
            }
        }
    }
}
