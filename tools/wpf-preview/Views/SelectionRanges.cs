using System.Globalization;

namespace Yaac.WpfPreview.Views;

/// <summary>
/// What a double or triple click selects in the transcript. A port of
/// <c>yaac_core::selection::{word_at, block_at}</c> (whose tests cover it): keep the two the same.
/// Indices are UTF-16 code units here, characters there.
/// </summary>
internal static class SelectionRanges
{
    /// <summary>Letters and digits of any script, combining marks (an accent typed as its own
    /// code point), and <c>_</c>, so an identifier is one word.</summary>
    public static bool IsWordChar(char c) => char.IsLetterOrDigit(c) || c == '_'
        || CharUnicodeInfo.GetUnicodeCategory(c) is UnicodeCategory.NonSpacingMark
            or UnicodeCategory.SpacingCombiningMark or UnicodeCategory.EnclosingMark;

    private static int Class(char c) => c is '\n' or '\r' ? 2 : IsWordChar(c) ? 0 : char.IsWhiteSpace(c) ? 1 : 3;

    /// <summary>The word under the character at <paramref name="at"/>: the run of word
    /// characters around it, or of spaces or of punctuation when that is what was clicked. Past
    /// the end of a line it takes the line's last run; on an empty line it is empty.</summary>
    public static (int Start, int End) Word(string text, int at)
    {
        if (text.Length == 0) return (0, 0);
        var i = Math.Clamp(at, 0, text.Length - 1);
        if (Class(text[i]) == 2)
        {
            if (i > 0 && Class(text[i - 1]) != 2) i--;
            else return (i, i);
        }
        var k = Class(text[i]);
        var start = i;
        while (start > 0 && Class(text[start - 1]) == k) start--;
        var end = i + 1;
        while (end < text.Length && Class(text[end]) == k) end++;
        return (start, end);
    }

    /// <summary>The paragraph (lines up to a blank line) or, for a code block, the one line
    /// around <paramref name="at"/>, without the line breaks that bound it.</summary>
    public static (int Start, int End) Block(string text, int at, bool line)
    {
        var lines = new List<(int Start, int End)>();
        var start = 0;
        for (var n = 0; n < text.Length; n++)
        {
            if (text[n] != '\n') continue;
            lines.Add((start, n));
            start = n + 1;
        }
        lines.Add((start, text.Length));
        at = Math.Clamp(at, 0, text.Length);
        var i = lines.FindIndex(l => at <= l.End);
        if (i < 0) i = lines.Count - 1;
        bool Blank(int l) => string.IsNullOrWhiteSpace(text[lines[l].Start..lines[l].End]);
        int first = i, last = i;
        if (!line && !Blank(i))
        {
            while (first > 0 && !Blank(first - 1)) first--;
            while (last + 1 < lines.Count && !Blank(last + 1)) last++;
        }
        var end = lines[last].End;
        if (end > lines[first].Start && text[end - 1] == '\r') end--;
        return (lines[first].Start, end);
    }
}
