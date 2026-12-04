using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Media;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private sealed partial class Row
    {
        private Border? appearanceSample;
        private TextBlock? appearanceText;
        private TextBlock? appearanceSymbols;
        private StackPanel? appearanceSwatches;
        private string appearanceSwatchState = "";
        private string appearanceFontResource = YaacFonts.UiResource;
        private FontFamily? appearancePreviewFont;

        private void ApplyAppearance(JsonElement row)
        {
            var sampleId = Str(row, "sampleAnchor");
            if (sampleId.Length > 0)
                ApplyAppearanceSample(row, sampleId);
            if (row.Value("themeSwatches") is { ValueKind: JsonValueKind.Array } colors)
                ApplyAppearanceSwatches(colors, Str(row, "anchor"));
            var maximumSize = Str(row, "sizeStepperMaximum");
            if (maximumSize.Length > 0)
                ApplySizeStepper(maximumSize, Str(row, "statusAnchor"));
            if (fields.Count > 0 && Str(row, "id") == "themeMode")
                foreach (var field in fields.Values) field.AlignAppearanceSelector();
        }

        private void ApplyAppearanceSample(JsonElement row, string anchor)
        {
            if (appearanceSample is null)
            {
                appearanceText = PreferenceText("", "ui");
                appearanceText.Name = "SettingName";
                appearanceSymbols = PreferenceText("", "ui");
                appearanceSymbols.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
                var stack = new StackPanel();
                stack.Children.Add(appearanceText);
                stack.Children.Add(appearanceSymbols);
                appearanceSample = new Border
                {
                    Name = "AppearanceSample", Child = stack, HorizontalAlignment = HorizontalAlignment.Left,
                    Padding = new Thickness(Metric("space.m")),
                };
                appearanceSample.SetResourceReference(Border.BackgroundProperty, "YaacInput");
                appearanceSample.SetResourceReference(Border.CornerRadiusProperty, "Design.radius.card.corners");
                Grid.SetRow(appearanceSample, 3);
                Grid.SetColumnSpan(appearanceSample, 3);
                Root.Children.Add(appearanceSample);
                AutomationProperties.SetAutomationId(appearanceSample, anchor);
            }
            var minimum = detail.Visibility == Visibility.Visible ? "row.two" : "row.one";
            Root.RowDefinitions[0].MinHeight = Metric(minimum);
            Root.RowDefinitions[0].Height = GridLength.Auto;
            Root.Margin = new Thickness(0, Flag(row, "sampleLeadingGap") ? Metric("space.s") : 0, 0, 0);
            Grid.SetColumn(actionHost, 1);
            actionHost.Margin = new Thickness(0, 0, Metric("space.s"), 0);
            foreach (var field in fields.Values) field.AlignAppearanceSelector();
            foreach (var action in actions.Values) action.Root.Width = TargetActionWidth(action);
            Say(appearanceText!, Str(row, "fontSample"));
            Say(appearanceSymbols!, Str(row, "fontSymbols"));
            appearanceFontResource = Flag(row, "codeFontSample") ? YaacFonts.CodeResource : YaacFonts.UiResource;
            if (Flag(row, "codeFontSample"))
            {
                appearanceText!.FontSize = Metric("type.mono.size");
                appearanceSymbols!.FontSize = Metric("type.mono.size");
            }
            PreviewAppearanceFont(appearancePreviewFont);
        }

        public void ResizeAppearance(double width)
        {
            if (appearanceSample is not null && width > 0)
                appearanceSample.Width = Math.Min(width, Metric("shell.columnMin"));
        }

        private void PreviewAppearanceFont(FontFamily? font)
        {
            appearancePreviewFont = font;
            if (appearanceText is null || appearanceSymbols is null) return;
            foreach (var line in new[] { appearanceText, appearanceSymbols })
            {
                if (font is null)
                    line.SetResourceReference(TextBlock.FontFamilyProperty, appearanceFontResource);
                else
                    line.FontFamily = font;
            }
        }

        private void ApplyAppearanceSwatches(JsonElement colors, string anchor)
        {
            if (appearanceSwatches is null)
            {
                appearanceSwatches = new StackPanel
                {
                    Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center,
                    IsHitTestVisible = false,
                };
                AutomationProperties.SetAutomationId(appearanceSwatches, anchor + ".status");
                Grid.SetColumn(appearanceSwatches, 2);
                Root.Children.Add(appearanceSwatches);
                if (nameButton is not null)
                {
                    lines.Children.Remove(nameButton);
                    nameButton.Content = null;
                    lines.Children.Insert(0, label);
                    lines.IsHitTestVisible = false;
                    selectionMark.IsHitTestVisible = false;
                    Grid.SetColumnSpan(nameButton, 3);
                    Panel.SetZIndex(nameButton, -1);
                    Root.Children.Add(nameButton);
                }
            }
            AutomationProperties.SetAutomationId(detail, "");
            var slot = Metric("row.slot");
            lines.Margin = new Thickness(slot + Metric("row.gap"), 0, Metric("space.l"), 0);
            selectionMark.Width = slot;
            selectionMark.Margin = new Thickness(0);
            selectionMark.VerticalAlignment = VerticalAlignment.Center;
            var signature = colors.GetRawText();
            if (signature == appearanceSwatchState) return;
            appearanceSwatchState = signature;
            appearanceSwatches.Children.Clear();
            var size = Metric("settings.themeSwatch");
            foreach (var value in colors.EnumerateArray())
            {
                if (ColorConverter.ConvertFromString(value.GetString()) is not Color color) continue;
                var sample = new Border
                {
                    Width = size, Height = size, Background = new SolidColorBrush(color),
                    CornerRadius = new CornerRadius(Metric("settings.themeSwatchRadius")),
                    BorderThickness = new Thickness(Metric("line.hairline")),
                    Margin = appearanceSwatches.Children.Count == 0 ? new Thickness() : new Thickness(Metric("space.xs"), 0, 0, 0),
                };
                sample.SetResourceReference(Border.BorderBrushProperty, "YaacRule");
                appearanceSwatches.Children.Add(sample);
            }
        }

        private void ApplySizeStepper(string maximum, string anchor)
        {
            var height = Metric("control.height");
            var reset = actions["appearance.reset"];
            var valueWidth = owner.SettingsTextWidth(maximum, "ui");
            var resetWidth = TargetActionWidth(reset);
            var resetInset = height * 2 + valueWidth + Metric("space.xs");
            var top = (Metric("row.two") - height) / 2;
            Grid.SetColumnSpan(lines, 3);
            lines.Margin = new Thickness(0, 0, resetInset + resetWidth + Metric("space.l"), 0);
            Grid.SetColumn(status, 0);
            Grid.SetColumnSpan(status, 3);
            AutomationProperties.SetAutomationId(status, anchor);
            status.TextAlignment = TextAlignment.Right;
            status.FontSize = Metric("type.ui.size");
            status.LineHeight = Metric("type.ui.line");
            status.Padding = new Thickness(0, (height - status.LineHeight) / 2, 0, 0);
            status.Height = height;
            Place(status, valueWidth, height, top);
            Place(actions["appearance.larger"].Root, height, 0, top);
            Place(actions["appearance.smaller"].Root, height, height + valueWidth, top);
            Place(reset.Root, resetWidth, resetInset, top);

            static void Place(FrameworkElement control, double width, double right, double top)
            {
                control.Width = width;
                control.HorizontalAlignment = HorizontalAlignment.Right;
                control.VerticalAlignment = VerticalAlignment.Top;
                control.Margin = new Thickness(0, top, right, 0);
            }
        }
    }
}
