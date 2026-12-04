using System.Globalization;
using System.Text.Json;
using System.Windows.Documents;

namespace Yaac.WpfPreview.Views;

internal static class TranscriptSyntax
{
    internal static void Append(Paragraph paragraph, string text, JsonElement syntax, object? lineNumberTag)
    {
        var lines = text.Split('\n');
        var digits = lines.Length.ToString(CultureInfo.InvariantCulture).Length;
        for (int i = 0; i < lines.Length; i++)
        {
            if (i != 0) paragraph.Inlines.Add(new LineBreak());
            if (lineNumberTag is not null)
            {
                var number = (i + 1).ToString(CultureInfo.InvariantCulture).PadLeft(digits);
                var label = new Run(number + "  ") { Foreground = TranscriptColors.Muted, Tag = lineNumberTag };
                label.SetResourceReference(TextElement.FontSizeProperty, "Design.type.caption.size");
                label.SetResourceReference(TextElement.FontFamilyProperty, YaacFonts.UiResource);
                paragraph.Inlines.Add(label);
            }
            if (syntax.ValueKind != JsonValueKind.Array || i >= syntax.GetArrayLength())
            {
                paragraph.Inlines.Add(new Run(lines[i]) { Foreground = TranscriptColors.Text });
                continue;
            }
            foreach (var token in syntax[i].EnumerateArray())
            {
                var role = token[1].GetString() switch
                {
                    "comment" => "YaacCodeComment",
                    "string" => "YaacCodeString",
                    "number" => "YaacCodeNumber",
                    "keyword" => "YaacCodeKeyword",
                    "type" => "YaacCodeType",
                    _ => "YaacText",
                };
                paragraph.Inlines.Add(new Run(token[0].GetString() ?? "") { Foreground = Palette.Brush(role) });
            }
        }
    }
}
