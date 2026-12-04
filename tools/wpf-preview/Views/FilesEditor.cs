using System.Globalization;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Input;
using System.Windows.Media;
using ICSharpCode.AvalonEdit;
using ICSharpCode.AvalonEdit.Document;
using ICSharpCode.AvalonEdit.Editing;
using ICSharpCode.AvalonEdit.Rendering;

namespace Yaac.WpfPreview.Views;

internal sealed class FilesEditor : Grid
{
    private readonly TextEditor left;
    private readonly TextEditor right;
    private readonly Canvas foldOverlay = new() { ClipToBounds = true };
    private readonly Dictionary<int, Button> foldButtons = new();
    private readonly HashSet<int> expanded = new();
    private CancellationTokenSource? pending;
    private FileDocument? document;
    private FileLayout? layout;
    private ulong revision;
    private bool syncing;
    private int? navigationRow;
    private bool rightActive;
    private MainWindow? menuWindow;
    internal JsonElement Menu { get; set; }

    internal event Action<string, object>? Command;

    internal FilesEditor()
    {
        ColumnDefinitions.Add(new ColumnDefinition());
        ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(0) });
        ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(0) });
        ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(0) });
        left = CreateEditor(false);
        right = CreateEditor(true);
        SetColumn(right, 2);
        SetColumnSpan(right, 2);
        Children.Add(left);
        Children.Add(right);
        SetColumnSpan(foldOverlay, ColumnDefinitions.Count);
        Children.Add(foldOverlay);
        left.TextArea.TextView.VisualLinesChanged += (_, _) => UpdateFolds();
        left.TextArea.TextView.ScrollOffsetChanged += (_, _) =>
        {
            Sync(left, right);
            UpdateFolds();
        };
        right.TextArea.TextView.ScrollOffsetChanged += (_, _) => Sync(right, left);
        SizeChanged += (_, _) => UpdateFolds();
        IsVisibleChanged += (_, _) => { if (!IsVisible) CloseDocumentMenu(); };
    }

    internal void Clear()
    {
        CloseDocumentMenu();
        pending?.Cancel();
        expanded.Clear();
        document = null;
        layout = null;
        foldOverlay.Children.Clear();
        foldButtons.Clear();
        left.Document = null;
        right.Document = null;
    }

    internal void Render(IncomingFileDocument value)
    {
        pending?.Cancel();
        expanded.Clear();
        revision = value.Id;
        navigationRow = null;
        rightActive = false;
        document = value.Data;
        Apply(value.Layout, null);
    }

    internal void Navigate(bool forward)
    {
        if (layout?.Left.Rows is not { Count: > 0 } rows) return;
        var editor = rightActive ? right : left;
        var anchor = editor.TextArea.TextView.GetPosition(new Point(0, editor.VerticalOffset))?.Line;
        int? row = navigationRow ?? (anchor is > 1 && anchor <= rows.Count ? rows[anchor.Value - 1].Row : null);
        Command?.Invoke("change", new { document = revision, row, forward });
    }

    internal void GoTo(ulong id, int row)
    {
        if (id != revision || layout?.Left.Rows is not { } rows) return;
        var line = rows.FindIndex(item => item.Row == row) + 1;
        if (line == 0) return;
        var editor = rightActive ? right : left;
        editor.TextArea.Caret.Line = line;
        editor.TextArea.Caret.Column = 1;
        editor.SelectionLength = 0;
        editor.ScrollToLine(line);
        navigationRow = row;
    }

    private TextEditor CreateEditor(bool second)
    {
        var editor = new TextEditor
        {
            IsReadOnly = true,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        editor.Resources[typeof(System.Windows.Controls.Primitives.ScrollBar)] = FindResource("YaacDocumentScrollbar");
        editor.SetResourceReference(Control.FontSizeProperty, "Design.type.mono.size");
        editor.SetResourceReference(Control.FontFamilyProperty, YaacFonts.CodeResource);
        editor.SetResourceReference(BackgroundProperty, "YaacCanvas");
        editor.SetResourceReference(Control.ForegroundProperty, "YaacText");
        editor.SetResourceReference(TextEditor.LineNumbersForegroundProperty, "YaacMuted");
        editor.TextArea.SelectionBrush = Palette.Brush("YaacSelected");
        editor.TextArea.SelectionBorder = null;
        editor.Options.EnableHyperlinks = false;
        editor.Options.EnableEmailHyperlinks = false;
        editor.Options.HighlightCurrentLine = false;
        // Matching viewport heights keep vertical offsets aligned even when only one side has long lines.
        var gutter = new DiffMargin(this, second) { ClipToBounds = true };
        gutter.SetResourceReference(TextElement.FontFamilyProperty, YaacFonts.UiResource);
        gutter.SetResourceReference(TextElement.FontSizeProperty, "Design.type.caption.size");
        editor.Tag = gutter;
        editor.TextArea.TextView.ElementGenerators.Add(new DiffLineHeight(() => View(second)));
        editor.TextArea.TextView.LineTransformers.Add(new SyntaxColorizer(() => View(second)));
        editor.TextArea.TextView.BackgroundRenderers.Add(new DiffBackground(() => View(second)));
        var accessibleName = second ? "Working copy" : "File or diff contents";
        AutomationProperties.SetName(editor.TextArea, accessibleName);
        AutomationProperties.SetAutomationId(editor.TextArea, second ? "pane.document.editor.right" : "pane.document.editor.left");

        editor.PreviewMouseRightButtonUp += (_, e) =>
            e.Handled = OpenDocumentMenu(editor, second, e.GetPosition(editor));
        editor.GotKeyboardFocus += (_, _) => rightActive = second;
        editor.PreviewMouseWheel += (_, _) => navigationRow = null;
        editor.PreviewKeyDown += (_, e) =>
        {
            navigationRow = null;
            var key = e.Key == Key.System ? e.SystemKey : e.Key;
            if ((key == Key.Apps && Keyboard.Modifiers == ModifierKeys.None) ||
                (key == Key.F10 && Keyboard.Modifiers == ModifierKeys.Shift))
            {
                e.Handled = OpenDocumentMenu(editor, second, null);
                return;
            }
            if (e.Key != Key.A || Keyboard.Modifiers != (ModifierKeys.Control | ModifierKeys.Shift)) return;
            if (!e.IsRepeat) AddSelection(editor, second);
            e.Handled = true;
        };
        editor.PreviewMouseLeftButtonDown += (_, _) => navigationRow = null;
        return editor;
    }

    private void CloseDocumentMenu() => menuWindow?.DismissDialogMenu();

    private bool OpenDocumentMenu(TextEditor editor, bool second, Point? at, bool capture = false)
    {
        var choices = Menu.Value("choices");
        var window = Window.GetWindow(this) as MainWindow ?? (capture ? Application.Current.MainWindow as MainWindow : null);
        if (choices.ValueKind != JsonValueKind.Array || window?.Content is not FrameworkElement root) return false;
        var reason = editor.SelectionLength > 0 ? null : Menu.Value("selectionRequired").OptionalText();
        var entries = JsonSerializer.SerializeToElement(choices.Elements().Select(item => new
        {
            id = item.Value("id").String(), label = item.Value("label").String(),
            trailing = item.Value("trailing").String(), disabled = reason,
        }));
        var point = at ?? new Point(DesignResources.Number("row.inset"), DesignResources.Number("row.one"));
        CloseDocumentMenu();
        menuWindow = window;
        window.OpenDialogMenu(editor.TextArea, "pane.document", entries, id =>
        {
            if (id == "pane.document.copy" && ApplicationCommands.Copy.CanExecute(null, editor.TextArea))
                ApplicationCommands.Copy.Execute(null, editor.TextArea);
            else if (id == "pane.document.add")
                AddSelection(editor, second);
        }, editor.TranslatePoint(point, root), leadingCheck: false, onClose: () => menuWindow = null);
        return menuWindow is not null;
    }

    internal void ShowCaptureMenu(bool selected)
    {
        if (Visibility != Visibility.Visible || left.Visibility != Visibility.Visible) return;
        if (selected && left.Document is { TextLength: > 0 } document)
        {
            var first = document.GetLineByNumber(1);
            left.Select(first.Offset, first.Length);
        }
        OpenDocumentMenu(left, false, null, capture: true);
    }

    internal void CaptureDiffAnchors(Visual root, Action<string, Rect, Rect?> record)
    {
        foreach (var editor in new[] { left, right })
        {
            if (editor.Visibility != Visibility.Visible || editor.Tag is not DiffMargin margin ||
                !editor.TextArea.LeftMargins.Contains(margin)) continue;
            margin.CaptureAnchors(root, record);
        }
    }

    private EditorDocument? View(bool second) => second ? layout?.Right : layout?.Left;

    private void UpdateFolds()
    {
        var view = left.TextArea.TextView;
        if (!view.VisualLinesValid) return;
        var visible = new HashSet<int>();
        if (layout?.Left is { Rows: { } rows } documentView && left.Document == documentView.Text &&
            document?.Folds is { Count: > 0 } folds)
        {
            var inset = DesignResources.Number("row.inset");
            var width = Math.Max(0, ActualWidth - 2 * inset - DesignResources.Number("scroll.gutter"));
            foreach (var line in view.VisualLines)
            {
                var index = line.FirstDocumentLine.LineNumber - 1;
                if (index >= rows.Count || rows[index] is not { FoldCount: > 0 } row ||
                    !folds.TryGetValue(row.Row, out var fold)) continue;
                visible.Add(row.Row);
                if (!foldButtons.TryGetValue(row.Row, out var button))
                {
                    var label = new TextBlock { TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center };
                    label.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
                    button = new Button { Content = label, HorizontalContentAlignment = HorizontalAlignment.Left };
                    button.SetResourceReference(StyleProperty, "YaacQuietButton");
                    button.SetResourceReference(Control.ForegroundProperty, "YaacMuted");
                    button.SetResourceReference(Control.PaddingProperty, "Design.row.padX.horizontal");
                    button.Click += (_, _) => ToggleFold(row.Row);
                    foldOverlay.Children.Add(button);
                    foldButtons.Add(row.Row, button);
                }
                var text = row.Expanded ? fold.Hide : fold.Show;
                ((TextBlock)button.Content).Text = text;
                AutomationProperties.SetAutomationId(button, fold.Anchor);
                AutomationProperties.SetName(button, text);
                button.Height = line.Height;
                button.Width = width;
                Canvas.SetLeft(button, inset);
                Canvas.SetTop(button, view.TranslatePoint(new Point(0, line.VisualTop - view.VerticalOffset), this).Y);
            }
        }
        foreach (var row in foldButtons.Keys.Where(row => !visible.Contains(row)).ToArray())
        {
            foldOverlay.Children.Remove(foldButtons[row]);
            foldButtons.Remove(row);
        }
    }

    private async void ToggleFold(int row)
    {
        if (document is not { } source) return;
        if (!expanded.Add(row)) expanded.Remove(row);
        pending?.Cancel();
        using var next = new CancellationTokenSource();
        pending = next;
        try
        {
            var folds = new HashSet<int>(expanded);
            var prepared = await Task.Run(() => source.Layout(folds, next.Token), next.Token);
            if (pending == next) Apply(prepared, row);
        }
        catch (OperationCanceledException)
        {
        }
        finally
        {
            if (pending == next) pending = null;
        }
    }

    private void Apply(FileLayout value, int? anchor)
    {
        layout = value;
        bool paired = value.Right is not null;
        ColumnDefinitions[1].Width = new GridLength(paired ? DesignResources.Number("pane.diffColumnGap") : 0);
        ColumnDefinitions[2].Width = paired ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
        ColumnDefinitions[3].Width = new GridLength(paired ? DesignResources.Number("scroll.gutter") : 0);
        right.Visibility = paired ? Visibility.Visible : Visibility.Collapsed;
        Attach(left, value.Left, paired);
        if (value.Right is { } workingCopy) Attach(right, workingCopy, paired, rightColumn: true);
        else right.Document = null;

        if (anchor is int row) GoTo(revision, row);
        else
        {
            left.ScrollToHome();
            right.ScrollToHome();
        }
    }

    private static void Attach(TextEditor editor, EditorDocument view, bool paired, bool rightColumn = false)
    {
        var margin = (DiffMargin)editor.Tag;
        editor.ShowLineNumbers = view.Rows is null;
        if (view.Rows is not null && !editor.TextArea.LeftMargins.Contains(margin))
            editor.TextArea.LeftMargins.Add(margin);
        else if (view.Rows is null)
            editor.TextArea.LeftMargins.Remove(margin);
        editor.HorizontalScrollBarVisibility = paired ? ScrollBarVisibility.Visible : ScrollBarVisibility.Auto;
        editor.VerticalScrollBarVisibility = !paired ? ScrollBarVisibility.Auto
            : rightColumn ? ScrollBarVisibility.Visible : ScrollBarVisibility.Hidden;
        view.Text.SetOwnerThread(Thread.CurrentThread);
        editor.Document = view.Text;
        margin.InvalidateMeasure();
        margin.InvalidateVisual();
    }

    private void Sync(TextEditor source, TextEditor target)
    {
        if (syncing || layout?.Right is null || Math.Abs(source.VerticalOffset - target.VerticalOffset) < 0.01) return;
        syncing = true;
        try { target.ScrollToVerticalOffset(source.VerticalOffset); }
        finally { syncing = false; }
    }

    private void AddSelection(TextEditor editor, bool second)
    {
        if (editor.SelectionLength == 0 || View(second) is not { } view) return;
        var start = editor.Document.GetLineByOffset(editor.SelectionStart);
        var end = editor.SelectionStart + editor.SelectionLength;
        var finish = editor.Document.GetLineByOffset(end - 1);
        var first = start.LineNumber - 1;
        var last = finish.LineNumber - 1;
        int? firstColumn = Math.Min(start.Length, editor.SelectionStart - start.Offset);
        int? lastColumn = Math.Min(finish.Length, end - finish.Offset);
        if (view.Rows is not { } rows)
        {
            Command?.Invoke("add", new { document = revision, first, last, firstColumn, lastColumn });
            return;
        }

        var side = layout!.Right is null ? "unified" : second ? "new" : "old";
        while (first <= last && IsPadding(rows[first])) first++;
        while (last >= first && IsPadding(rows[last])) last--;
        if (first > last) return;
        if (first != start.LineNumber - 1) firstColumn = null;
        if (last != finish.LineNumber - 1) lastColumn = null;
        List<int> folded = [];
        for (var i = first; i <= last; i++)
            if (rows[i] is { FoldCount: > 0, Expanded: false }) folded.Add(rows[i].Row);
        Command?.Invoke("add", new
        {
            document = revision, side,
            first = rows[first].Row, firstOffset = rows[first].Offset,
            last = rows[last].Row, lastOffset = rows[last].Offset,
            firstColumn, lastColumn, folded,
        });
    }

    private static bool IsPadding(DiffLine line) => line.Old < 0 && line.New < 0;

    private sealed class SyntaxColorizer(Func<EditorDocument?> state) : DocumentColorizingTransformer
    {
        protected override void ColorizeLine(DocumentLine line)
        {
            var view = state();
            var index = line.LineNumber - 1;
            if (view is null) return;
            if (!view.Styles.TryGetValue(index, out var style)) return;
            foreach (var span in style.Spans)
            {
                var color = span.Scope switch
                {
                    "keyword" => "YaacCodeKeyword",
                    "string" => "YaacCodeString",
                    "comment" => "YaacCodeComment",
                    "number" or "constant" => "YaacCodeNumber",
                    "type" or "function" or "tag" => "YaacCodeType",
                    "attribute" or "heading" or "emphasis" => "YaacCodeKeyword",
                    "link" => "YaacUnread",
                    "operator" or "punctuation" => "YaacMuted",
                    _ => "YaacText",
                };
                Color(span.Start, span.End, part => part.TextRunProperties.SetForegroundBrush(Palette.Brush(color)));
            }

            if (view.Rows is not { } diff || index >= diff.Count || diff[index].Sign.Length == 0) return;
            var word = Palette.Brush(diff[index].Sign == "+" ? "YaacDiffAddWord" : "YaacDiffDelWord");
            foreach (var range in style.Words ?? [])
                Color(range[0], range[1], part => part.TextRunProperties.SetBackgroundBrush(word));

            void Color(int start, int end, Action<VisualLineElement> apply)
            {
                if (0 <= start && start < end && end <= line.Length)
                    ChangeLinePart(line.Offset + start, line.Offset + end, apply);
            }
        }
    }

    private sealed class DiffLineHeight(Func<EditorDocument?> state) : VisualLineElementGenerator
    {
        public override int GetFirstInterestedOffset(int startOffset)
        {
            var line = CurrentContext.VisualLine.FirstDocumentLine;
            if (startOffset > line.EndOffset || state()?.Rows is not { } rows || line.LineNumber > rows.Count)
                return -1;
            return line.EndOffset;
        }

        public override VisualLineElement? ConstructElement(int offset)
        {
            var row = state()!.Rows![CurrentContext.VisualLine.FirstDocumentLine.LineNumber - 1];
            var height = DesignResources.Number(row.FoldCount > 0 ? "row.activity" : "type.mono.line");
            var view = CurrentContext.TextView;
            var extra = height - view.DefaultLineHeight;
            if (extra <= 0) return null;
            // A zero-width run extends the native line box without adding selectable document text.
            var spacer = new Border { Width = 0, Height = height, IsHitTestVisible = false };
            TextBlock.SetBaselineOffset(spacer, view.DefaultBaseline + extra / 2);
            return new InlineObjectElement(0, spacer);
        }
    }

    private sealed class DiffBackground(Func<EditorDocument?> state) : IBackgroundRenderer
    {
        public KnownLayer Layer => KnownLayer.Background;

        public void Draw(TextView view, DrawingContext context)
        {
            if (state()?.Rows is not { } rows || !view.VisualLinesValid) return;
            foreach (var line in view.VisualLines)
            {
                var index = line.FirstDocumentLine.LineNumber - 1;
                if (index >= rows.Count) continue;
                var resource = rows[index].Sign switch
                {
                    "+" => "YaacDiffAdded",
                    "−" => "YaacDiffRemoved",
                    _ => null,
                };
                if (resource is null) continue;
                context.DrawRectangle(Palette.Brush(resource), null,
                    new Rect(0, line.VisualTop - view.VerticalOffset, view.ActualWidth, line.Height));
            }
        }
    }

    private sealed class DiffMargin(FilesEditor owner, bool second) : AbstractMargin
    {
        private bool Paired => owner.layout?.Right is not null;
        private double SignWidth => DesignResources.Number("pane.diffSignWidth");
        private double NumberWidth => (owner.document?.LineNumberDigits ?? 1) * Number("0").Width
            + DesignResources.Number("pane.lineNumberPad");

        protected override Size MeasureOverride(Size availableSize) => new(NumberWidth * (Paired ? 1 : 2) + SignWidth, 0);

        private FormattedText Format(string text, FontFamily family, double size, string color) =>
            new(text, CultureInfo.InvariantCulture, FlowDirection.LeftToRight,
                new Typeface(family, FontStyles.Normal, FontWeights.Normal, FontStretches.Normal),
                size, Palette.Brush(color), VisualTreeHelper.GetDpi(this).PixelsPerDip);

        private FormattedText Number(string text) =>
            Format(text, TextElement.GetFontFamily(this), TextElement.GetFontSize(this), "YaacMuted");

        protected override void OnTextViewChanged(TextView oldView, TextView newView)
        {
            if (oldView is not null) oldView.VisualLinesChanged -= Redraw;
            base.OnTextViewChanged(oldView, newView);
            if (newView is not null) newView.VisualLinesChanged += Redraw;
        }

        private void Redraw(object? sender, EventArgs e) => InvalidateVisual();

        protected override void OnRender(DrawingContext context) => RenderCells(context, null);

        internal void CaptureAnchors(Visual root, Action<string, Rect, Rect?> record)
        {
            var transform = TransformToAncestor(root);
            var clip = new Rect(RenderSize);
            RenderCells(null, (id, bounds, text) =>
            {
                bounds.Intersect(clip);
                if (bounds.IsEmpty) return;
                var ink = text is Rect label ? Rect.Intersect(label, clip) : Rect.Empty;
                record(id, transform.TransformBounds(bounds), ink.IsEmpty ? null : transform.TransformBounds(ink));
            });
        }

        private void RenderCells(DrawingContext? context, Action<string, Rect, Rect?>? record)
        {
            if (owner.View(second)?.Rows is not { } rows || TextView is not { VisualLinesValid: true } view) return;
            var numberWidth = NumberWidth;
            var signStart = numberWidth * (Paired ? 1 : 2);
            var endInset = DesignResources.Number("pane.lineNumberEndInset");
            var other = Paired ? owner.View(!second)?.Rows : null;
            foreach (var line in view.VisualLines)
            {
                var index = line.FirstDocumentLine.LineNumber - 1;
                if (index >= rows.Count) continue;
                var row = rows[index];
                var top = line.VisualTop - view.VerticalOffset;
                if (row.Sign is "+" or "−")
                    context?.DrawRectangle(Palette.Brush(row.Sign == "+" ? "YaacDiffAdded" : "YaacDiffRemoved"), null,
                        new Rect(0, top, ActualWidth, line.Height));
                string? anchor = null;
                if (record is not null && row.FoldCount == 0)
                {
                    var otherRow = other is not null && index < other.Count ? other[index] : (DiffLine?)null;
                    var old = second ? otherRow?.Old ?? row.Old : row.Old;
                    var newer = second ? row.New : otherRow?.New ?? row.New;
                    var side = Paired ? second ? "new" : "old" : "unified";
                    anchor = $"pane.diff.{side}.{LineId(old)}.{LineId(newer)}";
                }

                if (!Paired || !second) DrawNumber(row.Old, 0, "old");
                if (!Paired || second) DrawNumber(row.New, Paired ? 0 : numberWidth, "new");
                FormattedText? marker = null;
                if (row.Sign.Length > 0)
                {
                    var color = row.Sign == "+" ? "YaacGitAdded" : "YaacGitDeleted";
                    marker = Format(row.Sign, YaacFonts.Mono, DesignResources.Number("type.mono.size"), color);
                }
                DrawCell("sign", signStart, SignWidth, marker, centered: true);

                void DrawNumber(int number, double start, string side) =>
                    DrawCell("number." + side, start, numberWidth, number < 0 ? null : Number(LineId(number)));

                void DrawCell(string part, double start, double width, FormattedText? text, bool centered = false)
                {
                    Rect? bounds = null;
                    if (text is not null)
                    {
                        var x = start + (centered ? (width - text.Width) / 2 : width - endInset - text.Width);
                        var y = top + (line.Height - text.Height) / 2;
                        context?.DrawText(text, new Point(x, y));
                        bounds = new Rect(x, y, text.Width, text.Height);
                    }
                    if (anchor is not null) record?.Invoke(anchor + "." + part, new Rect(start, top, width, line.Height), bounds);
                }
            }
        }

        private static string LineId(int line) => line < 0 ? "_" : (line + 1).ToString(CultureInfo.InvariantCulture);

    }
}
