using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Media;

namespace Hird.WpfPreview.Views;

public partial class SettingsView
{
    private sealed partial class Row
    {
        private TextBlock? factName;
        private TextBox? factValue;
        private TextBlock? factDetail;
        private StackPanel? factValues;

        public bool IsFact => factName is not null;
        public double FactNameWidth => factName is null ? 0 : owner.SettingsTextWidth(factName.Text, "ui");

        private void ApplyFact(JsonElement row)
        {
            if (factName is null)
            {
                Root.Children.Clear();
                Root.ColumnDefinitions[0].Width = GridLength.Auto;
                Root.ColumnDefinitions[1].Width = new GridLength(1, GridUnitType.Star);
                Root.Margin = new Thickness(0, Metric("space.s"), 0, Metric("space.s"));

                factName = Text(14);
                factName.SetResourceReference(TextBlock.ForegroundProperty, "HirdMuted");
                factName.MinHeight = Metric("type.ui.line");
                factName.VerticalAlignment = VerticalAlignment.Top;

                factValue = new TextBox
                {
                    Name = "SettingsFactValue", IsReadOnly = true, IsTabStop = false,
                    BorderThickness = new Thickness(), Padding = new Thickness(), MinHeight = 0,
                    Background = Brushes.Transparent, TextWrapping = TextWrapping.Wrap,
                    HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                    VerticalScrollBarVisibility = ScrollBarVisibility.Disabled,
                    HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Top,
                };
                factValue.SetResourceReference(TemplateProperty, "HirdTranscriptText");
                factValue.SetResourceReference(TextBox.FontSizeProperty, "Design.type.ui.size");
                factValue.SetResourceReference(TextBox.FontFamilyProperty, HirdFonts.UiResource);
                factValue.LayoutUpdated += (_, _) => AlignFactText();
                factDetail = Text(12);
                factValues = new StackPanel();
                factValues.Children.Add(factValue);
                factValues.Children.Add(factDetail);
                Root.Children.Add(factName);
                Root.Children.Add(factValues);
            }

            var anchor = Str(row, "anchor");
            Say(factName, Str(row, "label"));
            AutomationProperties.SetAutomationId(factName, anchor);
            var value = Str(row, "value");
            if (factValue!.Text != value) factValue.Text = value;
            AutomationProperties.SetAutomationId(factValue, anchor + ".value");
            AutomationProperties.SetName(factValue, factName.Text);
            owner.SayDetail(factDetail!, Str(row, "detail"));
            if (Str(row, "tone") == "warning")
                factDetail!.SetResourceReference(TextBlock.ForegroundProperty, "HirdWarning");
        }

        private void AlignFactText()
        {
            if (factValue is not { IsArrangeValid: true, LineCount: 1, Text.Length: > 0 } value) return;
            var leading = value.GetRectFromCharacterIndex(0);
            var trailing = value.GetRectFromCharacterIndex(value.Text.Length - 1, trailingEdge: true);
            if (leading.IsEmpty || trailing.IsEmpty) return;
            var textWidth = Rect.Union(leading, trailing).Width;
            var inset = Math.Max(0, value.ActualWidth - textWidth) / 2;
            var margin = new Thickness(-inset, 0, 0, 0);
            if (value.Margin != margin) value.Margin = margin;
        }

        public void ResizeFact(double width, bool stacked)
        {
            if (factName is null || factValues is null) return;
            factName.Width = stacked ? double.NaN : width;
            factName.TextWrapping = stacked ? TextWrapping.Wrap : TextWrapping.NoWrap;
            factName.TextTrimming = stacked ? TextTrimming.None : TextTrimming.CharacterEllipsis;
            Grid.SetColumnSpan(factName, stacked ? 2 : 1);
            Grid.SetColumn(factValues, stacked ? 0 : 1);
            Grid.SetRow(factValues, stacked ? 1 : 0);
            Grid.SetColumnSpan(factValues, stacked ? 2 : 1);
            factValues.Margin = new Thickness(stacked ? 0 : Metric("space.l") + Metric("space.itemGapX"), 0, 0, 0);
        }
    }
}
