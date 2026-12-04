using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Documents;
using System.Windows.Media;
using System.Windows.Input;
using System.Windows.Threading;
using System.Windows.Media.Imaging;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private static TextBlock Text(double size = 13)
    {
        var block = new TextBlock { TextWrapping = TextWrapping.Wrap };
        SetTextSize(block, size);
        return block;
    }

    private static TextBlock Heading(double size)
    {
        var heading = Text(size);
        heading.FontWeight = FontWeights.SemiBold;
        return heading;
    }

    private static void SayRich(TextBlock block, string text)
    {
        if (!Equals(block.Tag, text))
        {
            block.Tag = text;
            var ticks = text.Count(ch => ch == '`');
            if (ticks > 0 && ticks % 2 == 0)
            {
                block.Inlines.Clear();
                var spans = text.Split('`');
                for (var i = 0; i < spans.Length; i++)
                {
                    var run = new Run(spans[i]);
                    if (i % 2 != 0)
                        run.SetResourceReference(TextElement.FontFamilyProperty, YaacFonts.CodeResource);
                    block.Inlines.Add(run);
                }
            }
            else
            {
                block.Text = text;
            }
        }
        block.Visibility = text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    }

    private void SayDetail(TextBlock block, string text)
    {
        SayRich(block, text);
        block.Foreground = Tone("");
    }

    private sealed class Surface
    {
        private readonly SettingsView owner;
        private readonly TextBlock title = Heading(28);
        private readonly TextBlock detail = Text(14);
        private readonly TextBlock footer = Text(13);
        private readonly Panel sectionHost;
        private readonly Dictionary<string, Section> sections = new(StringComparer.Ordinal);
        private readonly Row header;
        private string? preferencesSignature;
        private KeyboardPage? keyboard;
        private UIElement? panelOpener;

        public StackPanel Root { get; }
        public string Mode { get; }
        public double Offset { get; set; }

        public Surface(SettingsView owner, string mode)
        {
            this.owner = owner;
            Mode = mode;
            var settings = mode == "settings";
            Root = new StackPanel
            {
                MaxWidth = settings ? 1012 : 1160,
                Margin = settings ? new Thickness(36, 22, 36, 30) : new Thickness(28, 54, 28, 24)
            };
            if (settings)
            {
                Root.HorizontalAlignment = HorizontalAlignment.Left;
                Root.SetResourceReference(MaxWidthProperty, "Design.shell.columnMax");
                var inset = DesignResources.Number("space.xl");
                Root.Margin = new Thickness(inset, inset, inset - DesignResources.Number("scroll.gutter"), inset);
                title.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.title.size");
                title.SetResourceReference(TextBlock.LineHeightProperty, "Design.type.title.line");
                title.FontWeight = FontWeights.Bold;
                title.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
                System.Windows.Automation.AutomationProperties.SetAutomationId(title, "settings.title");
            }
            var intro = new StackPanel { Margin = new Thickness(0, 0, 0, settings ? 0 : 24) };
            if (!settings)
            {
                title.TextAlignment = TextAlignment.Center;
                detail.TextAlignment = TextAlignment.Center;
                footer.TextAlignment = TextAlignment.Center;
                SetTextSize(title, 32);
            }

            title.Margin = new Thickness(0, 0, 0, settings ? 0 : 6);
            detail.MaxWidth = settings ? double.PositiveInfinity : 640;
            intro.Children.Add(title);
            intro.Children.Add(detail);

            header = new Row(owner);
            if (settings)
            {
                var top = new Grid();
                top.ColumnDefinitions.Add(new ColumnDefinition());
                top.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                Grid.SetColumn(header.Root, 1);
                header.Root.VerticalAlignment = VerticalAlignment.Center;
                top.Children.Add(intro);
                top.Children.Add(header.Root);
                Root.Children.Add(top);
            }
            else
            {
                Root.Children.Add(intro);
                header.Root.HorizontalAlignment = HorizontalAlignment.Center;
                Root.Children.Add(header.Root);
            }

            sectionHost = mode == "firstRun"
                ? new WrapPanel { HorizontalAlignment = HorizontalAlignment.Center }
                : new StackPanel();
            Root.Children.Add(sectionHost);
            footer.Margin = new Thickness(0, settings ? 12 : 20, 0, 0);
            Root.Children.Add(footer);

            if (mode == "firstRun")
                Root.SizeChanged += (_, _) => SizeCards();
        }

        public void Apply(JsonElement view, string defaultTitle)
        {
            if (view.Value("keyboard") is { ValueKind: JsonValueKind.Object } keyboardView)
            {
                if (keyboard is null)
                {
                    keyboard = new KeyboardPage(owner);
                    Root.Children.Clear();
                    Root.Children.Add(keyboard.Root);
                }
                keyboard.Apply(defaultTitle, keyboardView);
                keyboard.Resize(Root.Width);
                return;
            }
            Say(title, Str(view, "title", defaultTitle));
            owner.SayDetail(detail, Str(view, "detail"));
            owner.SayDetail(footer, Str(view, "footer"));
            header.Apply(view, actionsOnly: true, reverseActions: Mode == "settings");
            if (view.Value("preferences") is { ValueKind: JsonValueKind.Object } preferences)
            {
                title.Margin = new Thickness();
                detail.Visibility = Visibility.Collapsed;
                if (preferences.GetRawText() != preferencesSignature || owner.current != this)
                {
                    preferencesSignature = preferences.GetRawText();
                    owner.DismissSettingsMenu();
                    owner.RenderPreferences(preferences, sectionHost);
                }
                return;
            }
            var oldPanel = InlinePanel;
            var previousFocus = Keyboard.FocusedElement as UIElement;
            var focusedInPanel = oldPanel?.Root.IsKeyboardFocusWithin == true;
            Arrange(sectionHost, sections, Items(view, "sections"), item => Str(item, "id"),
                _ => new Section(owner, Mode == "firstRun"), (section, item) => section.Apply(item),
                section => section.Root, section => section.Detach());
            if (InlinePanel is not null)
            {
                if (oldPanel is null && previousFocus is not null && Root.IsAncestorOf(previousFocus))
                    panelOpener = previousFocus;
            }
            else if (oldPanel is not null)
            {
                var opener = panelOpener;
                panelOpener = null;
                if (focusedInPanel && (opener is not null || oldPanel.FocusReturn.Length > 0))
                    Root.Dispatcher.BeginInvoke(DispatcherPriority.Input, () =>
                    {
                        if (owner.current != this || InlinePanel is not null) return;
                        if (opener is { IsVisible: true, IsEnabled: true } && Root.IsAncestorOf(opener) && opener.Focus())
                            return;
                        if (opener is not null && FocusAction(AutomationProperties.GetAutomationId(opener)))
                            return;
                        foreach (var anchor in oldPanel.FocusReturn)
                            if (FocusAction(anchor)) break;
                    });
            }

            if (Mode == "firstRun")
                SizeCards();
        }

        public void ResizeKeyboard() => keyboard?.Resize(Root.Width);

        public bool RevealInitialSection()
        {
            var section = sections.Values.FirstOrDefault(item => item.RevealOnOpen);
            if (section is null) return false;
            owner.RevealSection(section.Root, section.RevealBottomInset);
            return true;
        }

        private Section? InlinePanel => sections.Values.FirstOrDefault(item => item.IsPanel && item.RevealOnOpen);

        private bool FocusAction(string anchor) =>
            anchor.Length > 0 && sections.Values.SelectMany(section => section.Rows)
                .SelectMany(row => row.ActionFocusTargets)
                .Any(control => control.IsVisible && control.IsEnabled &&
                    AutomationProperties.GetAutomationId(control) == anchor && control.Focus());

        private void SizeCards()
        {
            var width = Root.ActualWidth;
            if (width <= 0)
                return;

            var columns = Math.Min(Math.Clamp((int)(width / 266), 1, 3), Math.Max(1, sections.Count));
            var cardWidth = Math.Min((width - 1) / columns, 350) - 12;
            if (cardWidth <= 0)
                return;

            foreach (var section in sections.Values)
                section.Root.Width = cardWidth;
        }

        public bool ShowCaptureChoice(string scope) =>
            sections.Values.SelectMany(section => section.Rows).Any(row => row.ShowCaptureChoice(scope));

        public Row? FindRow(DependencyObject? origin)
        {
            foreach (var section in sections.Values)
                foreach (var row in section.Rows)
                    if (row.Contains(origin))
                        return row;

            return null;
        }

        public ActionControl? FindAction(bool isCancel)
        {
            var panelAction = sections.Values.Where(section => section.IsPanel)
                .SelectMany(section => section.Rows)
                .Select(row => row.FindAction(isCancel)).FirstOrDefault(action => action is not null);
            return panelAction ?? header.FindAction(isCancel) ??
                sections.Values.SelectMany(section => section.Rows)
                    .Select(row => row.FindAction(isCancel)).FirstOrDefault(action => action is not null);
        }

        public void ClearSecrets()
        {
            header.ClearSecrets();
            foreach (var section in sections.Values)
                section.ClearSecrets();
        }
    }

    private sealed record RowColumns(double StatusWidth, (string Slot, double Width)[] Actions, bool Stacked, bool HasToggle);

    private sealed class Section
    {
        private readonly SettingsView owner;
        private readonly bool card;
        private readonly TextBlock title = Heading(17);
        private readonly TextBlock detail = Text(13);
        private readonly Grid titleRow = new();
        private readonly StackPanel sectionActions = new();
        private readonly StackPanel stackedTargetActions = new();
        private readonly StackPanel rowHost = new();
        private readonly WrapPanel previews = new();
        private string previewState = "";
        private bool presented;
        private string[] targetSlots = [];
        private (double MinimumTitleWidth, double ActionGap, double FirstOutset)? targetHeader;
        private readonly Dictionary<string, Row> rows = new(StringComparer.Ordinal);
        private readonly Row header;

        public Border Root { get; }
        public bool IsPanel { get; private set; }
        public bool RevealOnOpen { get; private set; }
        public string[] FocusReturn { get; private set; } = [];
        public double? RevealBottomInset { get; private set; }
        public IEnumerable<Row> Rows => rows.Values.Prepend(header);

        public Section(SettingsView owner, bool card)
        {
            this.owner = owner;
            this.card = card;
            var stack = new StackPanel();
            Root = new Border { Child = stack };
            if (card)
                Root.MinHeight = 206;
            Root.SizeChanged += (_, args) =>
            {
                if (args.WidthChanged) ResizeRows(args.NewSize.Width);
            };

            title.Margin = new Thickness(0, 0, 0, 5);
            detail.Margin = new Thickness(0, 0, 0, 6);
            titleRow.ColumnDefinitions.Add(new ColumnDefinition());
            titleRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            titleRow.Children.Add(title);
            stack.Children.Add(titleRow);
            stack.Children.Add(stackedTargetActions);
            stack.Children.Add(detail);
            stack.Children.Add(rowHost);
            stack.Children.Add(previews);
            header = new Row(owner);
            stack.Children.Add(sectionActions);
            sectionActions.Children.Add(header.Root);
        }

        public void Apply(JsonElement section)
        {
            IsPanel = Str(section, "kind") == "panel";
            var setting = Str(section, "kind") == "setting";
            var framed = card || IsPanel;
            Root.Margin = card ? new Thickness(6, 0, 6, 12)
                : Str(section, "kind") == "settingContinuation" ? new Thickness() : new Thickness(0, 15, 0, 4);
            Root.BorderThickness = framed ? new Thickness(1) : new Thickness();
            Root.BorderBrush = framed ? owner.BrushFor("YaacRule") : null;
            Root.Background = framed ? owner.BrushFor("YaacCard") : null;
            Root.Padding = framed ? new Thickness(16, 14, 16, 13) : new Thickness();
            Root.CornerRadius = framed ? new CornerRadius(7) : new CornerRadius();
            Say(title, Str(section, "title"));
            Say(detail, Str(section, "detail"));
            detail.Foreground = owner.Tone(Str(section, "tone"));
            var inlineActions = Flag(section, "inlineActions");
            title.Margin = inlineActions ? new Thickness() : new Thickness(0, 0, 0, 5);
            title.VerticalAlignment = inlineActions ? VerticalAlignment.Center : VerticalAlignment.Stretch;
            if (setting)
            {
                Root.Margin = new Thickness(0, Metric("space.xl"), 0, 0);
                title.Margin = new Thickness();
                title.FontWeight = FontWeights.Bold;
                title.FontSize = Metric("type.section.size");
                title.LineHeight = Metric("type.section.line");
                title.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
                title.TextTrimming = TextTrimming.CharacterEllipsis;
                title.TextWrapping = TextWrapping.NoWrap;
                detail.FontSize = Metric("type.caption.size");
                detail.Margin = new Thickness();
                rowHost.Margin = new Thickness(0, Flag(section, "flushRows") ? 0 : Metric("space.s"), 0, 0);
                if (section.Value("skillLayout") is { ValueKind: JsonValueKind.Object } skill)
                {
                    detail.Margin = new Thickness(0, skill.GetProperty("beforeGuidance").GetDouble(), 0, 0);
                    rowHost.Margin = new Thickness(0, skill.GetProperty("afterGuidance").GetDouble(), 0, 0);
                }
            }
            var anchor = Str(section, "anchor");
            if (IsPanel && anchor.Length > 0)
            {
                var after = section.Value("gapAfter") is { ValueKind: JsonValueKind.Number } gapAfter
                    ? gapAfter.GetDouble() : 0;
                Root.Margin = new Thickness(0, Metric(Flag(section, "providerForm") ? "settings.providerForm.openGap" : "space.l"), 0, after);
                Root.Padding = new Thickness(Metric("space.l"));
                Root.BorderThickness = new Thickness();
                Root.SetResourceReference(Border.BackgroundProperty, "YaacPanel");
                AutomationProperties.SetAutomationId(Root, anchor);
                title.FontSize = Metric("type.section.size");
                title.LineHeight = Metric("type.section.line");
                title.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
            }
            var editor = section.Value("editorLayout");
            RevealBottomInset = null;
            if (editor.ValueKind == JsonValueKind.Object)
            {
                Root.Margin = new Thickness(0, editor.GetProperty("panelGap").GetDouble(), 0, 0);
                Root.Padding = new Thickness(editor.GetProperty("panelPadding").GetDouble());
                Root.CornerRadius = new CornerRadius(editor.GetProperty("radius").GetDouble());
                title.Margin = new Thickness();
                RevealBottomInset = editor.GetProperty("revealBottomInset").GetDouble();
            }
            if (Flag(section, "tightTitle")) title.Margin = new Thickness();
            if (section.Value("guidanceGap") is { ValueKind: JsonValueKind.Number } guidance)
            {
                var gap = guidance.GetDouble();
                title.Margin = new Thickness();
                detail.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
                detail.Margin = new Thickness(0, gap, 0, gap);
                detail.LineHeight = section.GetProperty("guidanceLine").GetDouble();
                detail.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
            }
            var sharedHeader = setting && inlineActions;
            var appearanceHeader = Str(section, "id") == "customThemes";
            var auxiliaryHeader = sharedHeader && Flag(section, "flushRows");
            var labelHeader = sharedHeader && Flag(section, "labelHeader");
            var titleOwnsAnchor = appearanceHeader || auxiliaryHeader || labelHeader;
            title.Name = sharedHeader ? "SettingName" : "";
            AutomationProperties.SetAutomationId(title, sharedHeader && !titleOwnsAnchor ? "" : IsPanel && anchor.Length > 0 ? anchor + ".title" : anchor);
            AutomationProperties.SetAutomationId(titleRow, sharedHeader && !titleOwnsAnchor ? anchor : "");
            targetHeader = section.Value("targetHeader") is { ValueKind: JsonValueKind.Object } headerLayout
                ? (headerLayout.GetProperty("minimumTitleWidth").GetDouble(), headerLayout.GetProperty("actionGap").GetDouble(),
                    headerLayout.GetProperty("stackedFirstOutset").GetDouble())
                : null;
            if (targetHeader is null && MoveHeader(inlineActions ? titleRow : sectionActions))
                header.Root.Margin = inlineActions ? new Thickness(Metric("space.s"), 0, 0, 0) : new Thickness();
            header.Apply(section, true);
            if (sharedHeader && targetHeader is null)
                header.PositionSectionActions(!labelHeader && !auxiliaryHeader);
            if (titleOwnsAnchor)
            {
                var outset = section.Value("headerActionOutset") is { ValueKind: JsonValueKind.Number } headerOutset
                    ? headerOutset.GetDouble() : labelHeader ? 0 : Metric("control.padX");
                header.Root.Margin = new Thickness(0, 0, -outset, 0);
                title.Margin = new Thickness(0, 0, Metric(auxiliaryHeader || labelHeader ? "space.l" : "space.s"), 0);
                title.Height = Metric("control.height");
                title.Padding = new Thickness(0, (title.Height - title.LineHeight) / 2, 0, 0);
            }
            if (section.TryGetProperty("cards", out var cards) && cards.GetRawText() != previewState)
            {
                previewState = cards.GetRawText();
                previews.Children.Clear();
                foreach (var card in cards.EnumerateArray())
                {
                    var name = Str(card, "name");
                    var stack = new StackPanel();
                    var sample = new Grid { Width = 264, Height = 144, ClipToBounds = true };
                    var status = new TextBlock
                    {
                        Text = Str(card, "status"), HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center, Foreground = owner.Tone("")
                    };
                    var image = new Image { Stretch = Stretch.Uniform };
                    sample.Children.Add(status);
                    sample.Children.Add(image);
                    stack.Children.Add(sample);
                    var path = Str(card, "imagePath");
                    if (path.Length > 0)
                        _ = LoadPreviewAsync(path, image, status);
                    else if (Str(card, "error") is { Length: > 0 } error)
                        sample.ToolTip = error;
                    stack.Children.Add(new TextBlock { Text = name, Margin = new Thickness(4) });
                    var button = new Button { Content = stack, Padding = new Thickness(1), Margin = new Thickness(0, 0, 8, 8),
                        BorderThickness = new Thickness(Flag(card, "selected") ? 2 : 1) };
                    AutomationProperties.SetName(button, name);
                    button.Click += (_, _) => owner.SendAction("appearance.selectTheme", new() { ["name"] = name });
                    previews.Children.Add(button);
                }
            }
            Arrange(rowHost, rows, Items(section, "rows"), item => Str(item, "id"),
                _ => new Row(owner), (row, item) => row.Apply(item), row => row.Root, row => row.Detach());
            var slots = Prop(section, "targetSlots");
            targetSlots = slots.ValueKind == JsonValueKind.Array
                ? slots.EnumerateArray().Select(item => item.String()).ToArray()
                : [];
            ResizeRows(Root.ActualWidth);
            RevealOnOpen = Flag(section, "focus");
            FocusReturn = section.Value("focusReturn") is { ValueKind: JsonValueKind.Array } focusReturn
                ? focusReturn.EnumerateArray().Select(item => item.String()).ToArray()
                : [];
            if (!presented && RevealOnOpen)
            {
                Root.Dispatcher.BeginInvoke(DispatcherPriority.Loaded, () =>
                {
                    if (!Root.IsVisible || owner.IsVisible && Keyboard.FocusedElement is DependencyObject focused &&
                        Window.GetWindow(owner)?.IsActive == true && !owner.IsAncestorOf(focused)) return;
                    if (RevealBottomInset is null) owner.RevealSection(Root);
                    Root.MoveFocus(new TraversalRequest(FocusNavigationDirection.First));
                    if (RevealBottomInset is not null) owner.RevealSection(Root, RevealBottomInset);
                });
            }
            presented = true;
        }

        private bool MoveHeader(Panel target)
        {
            if (target.Children.Contains(header.Root)) return false;
            var focused = header.Root.IsKeyboardFocusWithin ? Keyboard.FocusedElement as UIElement : null;
            (header.Root.Parent as Panel)?.Children.Remove(header.Root);
            target.Children.Add(header.Root);
            Grid.SetColumn(header.Root, 1);
            focused?.Focus();
            return true;
        }

        private void ResizeRows(double width)
        {
            if (targetHeader is { } layout)
            {
                var stacked = width > 0 && width <= header.TargetHeaderWidth(layout.ActionGap) + layout.MinimumTitleWidth;
                MoveHeader(stacked ? stackedTargetActions : titleRow);
                title.VerticalAlignment = stacked ? VerticalAlignment.Stretch : VerticalAlignment.Center;
                header.PositionTargetHeaderActions(stacked, layout.ActionGap, layout.FirstOutset);
            }
            var facts = rows.Values.Where(row => row.IsFact).ToArray();
            if (facts.Length > 0)
            {
                var nameWidth = Math.Min(width * Metric("settings.factNameMaxShare"), facts.Max(row => row.FactNameWidth));
                var stacked = width - nameWidth - Metric("space.l") < Metric("settings.nameColumnMin");
                foreach (var fact in facts) fact.ResizeFact(nameWidth, stacked);
            }
            foreach (var row in rows.Values)
            {
                var contentWidth = Math.Max(0, width - Root.Padding.Left - Root.Padding.Right);
                row.ResizeSavedHub(width);
                row.ResizeAppearance(width);
                row.ResizeDistro(contentWidth);
                row.ResizeSshSignIn(contentWidth);
                row.ResizePanelText(contentWidth);
            }
            if (targetSlots.Length == 0) return;
            var targets = rows.Values.Where(row => row.IsTarget).ToArray();
            if (targets.Length == 0) return;
            var statusWidth = targets.Max(row => row.StatusWidth);
            var actions = targetSlots.Select(slot => (Slot: slot, Width: targets.Max(row => row.TargetSlotWidth(slot))))
                .Where(column => column.Width > 0).ToArray();
            var cluster = statusWidth + actions.Sum(column => column.Width) + Metric("control.toggleW") + 2 * Metric("space.l");
            var columns = new RowColumns(statusWidth, actions, width - cluster < Metric("settings.nameColumnMin"), HasToggle: true);
            foreach (var target in targets)
                target.ResizeColumns(columns);
        }

        private static async System.Threading.Tasks.Task LoadPreviewAsync(string path, Image image, TextBlock status)
        {
            var source = await System.Threading.Tasks.Task.Run(() =>
            {
                try
                {
                    using var stream = System.IO.File.OpenRead(path);
                    var bitmap = new BitmapImage();
                    bitmap.BeginInit();
                    bitmap.StreamSource = stream;
                    bitmap.CacheOption = BitmapCacheOption.OnLoad;
                    bitmap.EndInit();
                    bitmap.Freeze();
                    return bitmap;
                }
                catch (Exception error) when (error is System.IO.IOException or NotSupportedException)
                {
                    return null;
                }
            });
            image.Source = source;
            status.Text = source is null ? "Preview unavailable" : "";
        }

        public void ClearSecrets()
        {
            foreach (var row in Rows)
                row.ClearSecrets();
        }

        public void Detach()
        {
            foreach (var row in Rows)
                row.Detach();
        }
    }

    private sealed partial class Row
    {
        private readonly SettingsView owner;
        private readonly TextBlock label = Heading(13);
        private readonly TextBlock status = Text(13);
        private readonly TextBlock detail = Text(12);
        private readonly StackPanel lines = new();
        private readonly TextBlock selectionMark = PreferenceText("✓", "ui");
        private ContentControl? flowStatusLead;
        private Button? nameButton;
        private string nameActionId = "";
        private JsonElement nameActionValues;
        private (double ColumnGap, double GroupGap, double FieldWidthAtLeast)? sshSignIn;
        private double? panelTextFieldGap;
        private readonly WrapPanel fieldHost = new();
        private readonly WrapPanel actionHost = new();
        private readonly Grid targetHost = new();
        private readonly TextBlock fontSample = Text(14);
        private readonly Dictionary<string, Field> fields = new(StringComparer.Ordinal);
        private readonly Dictionary<string, ActionControl> actions = new(StringComparer.Ordinal);
        private readonly TextBox code = new()
        {
            IsReadOnly = true,
            IsUndoEnabled = false,
            TextWrapping = TextWrapping.Wrap,
            Padding = new Thickness(9, 6, 9, 6),
            Visibility = Visibility.Collapsed
        };
        private string resetKey = "";
        private (string Slot, string Label)[] savedHubSlots = [];
        private string statusSample = "";
        private bool columnToggle, providerInstance, providerFormNavigation;
        private bool applying;
        private TextBlock? formStatusMark;

        public bool IsTarget { get; private set; }
        public double StatusWidth => Math.Ceiling(owner.SettingsTextWidth(status.Text, "ui"));

        public double TargetSlotWidth(string slot) =>
            actions.Values.Where(action => action.Slot == slot).Select(TargetActionWidth).DefaultIfEmpty().Max();

        private double ActionWidth(string label) =>
            Math.Ceiling(owner.SettingsTextWidth(label, "ui") + 2 * Metric("control.padX"));

        private double TargetActionWidth(ActionControl action) => ActionWidth(action.VisibleLabel);

        public Grid Root { get; } = new()
        {
            Margin = new Thickness(0, 2, 0, 6),
            VerticalAlignment = VerticalAlignment.Top
        };

        public Row(SettingsView owner)
        {
            this.owner = owner;
            Root.ColumnDefinitions.Add(new ColumnDefinition());
            Root.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            Root.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            for (var index = 0; index < 4; index++)
                Root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

            detail.Margin = new Thickness(0, 2, 0, 0);
            lines.Children.Add(label);
            lines.Children.Add(status);
            lines.Children.Add(detail);
            lines.Children.Add(code);
            Root.Children.Add(lines);
            Grid.SetRow(fieldHost, 1);
            Grid.SetColumnSpan(fieldHost, 3);
            Root.Children.Add(fieldHost);
            Root.Children.Add(actionHost);
            Grid.SetColumnSpan(targetHost, 3);
            Root.Children.Add(targetHost);
            Grid.SetRow(fontSample, 3);
            Grid.SetColumnSpan(fontSample, 3);
            fontSample.Margin = new Thickness(0, 3, 0, 5);
            fontSample.Visibility = Visibility.Collapsed;
            Root.Children.Add(fontSample);
            code.SetResourceReference(Control.FontFamilyProperty, YaacFonts.CodeResource);
        }

        public void Apply(JsonElement row, bool actionsOnly = false, bool reverseActions = false)
        {
            var key = Str(row, "resetKey");
            var reset = resetKey != key;
            resetKey = key;
            applying = true;
            try
            {
                DetachDistroReason();
                if (!actionsOnly)
                {
                    var layout = Str(row, "layout");
                    if (layout == "fact")
                    {
                        ApplyFact(row);
                        return;
                    }
                    IsTarget = Flag(row, "targetRow");
                    providerInstance = Flag(row, "providerInstance");
                    savedHubSlots = Items(row, "columnActions").Select(item => (Str(item, "id"), Str(item, "label"))).ToArray();
                    statusSample = Str(row, "statusSample");
                    columnToggle = Flag(row, "columnToggle");
                    var rowLabel = Str(row, "label");
                    var rowDetail = Str(row, "detail");
                    if (layout == "setting")
                        PresentSetting(row, rowDetail.Length > 0);
                    if (providerInstance || Flag(row, "providerIndent"))
                        Root.Margin = new Thickness(Flag(row, "providerIndent") ? Metric("space.l") : 0,
                            Flag(row, "instanceGap") ? Metric("space.l") : 0, 0, 0);
                    lines.Opacity = Flag(row, "dimmed") ? 0.65 : 1.0;
                    Say(label, rowLabel);
                    SayStatus(Str(row, "status"), Str(row, "tone"));
                    owner.SayDetail(detail, layout == "code" ? "" : rowDetail);
                    if (Flag(row, "flowSummary"))
                    {
                        Root.Margin = detail.Margin = new Thickness();
                        detail.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
                    }
                    if (row.Value("flowStatus") is { ValueKind: JsonValueKind.Object } flowStatus)
                        PositionFlowStatus(flowStatus);
                    if (providerInstance)
                    {
                        detail.MinHeight = Metric("type.caption.line");
                        detail.Visibility = Visibility.Visible;
                    }
                    if (row.Value("targetNoteLine") is { ValueKind: JsonValueKind.Number } noteLine)
                    {
                        Root.Margin = new Thickness(0, row.GetProperty("noteGap").GetDouble(), 0, 0);
                        detail.Margin = new Thickness();
                        detail.LineHeight = noteLine.GetDouble();
                        detail.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
                    }
                    SetCode(layout == "code" ? rowDetail : "", rowLabel);
                    AutomationProperties.SetAutomationId(code, Str(row, "codeAnchor"));
                    Arrange(fieldHost, fields, Items(row, "fields"), item => Str(item, "id"),
                        item => new Field(owner, DraftChanged, Str(item, "id"), PreviewAppearanceFont), (field, item) => field.Apply(item, reset),
                        field => field.Root, field => field.Detach());
                    sshSignIn = row.Value("sshSignIn") is { ValueKind: JsonValueKind.Object } signIn
                        ? (signIn.GetProperty("columnGap").GetDouble(), signIn.GetProperty("groupGap").GetDouble(),
                            signIn.GetProperty("fieldWidthAtLeast").GetDouble())
                        : null;
                    panelTextFieldGap = row.Value("panelTextFieldGap") is { ValueKind: JsonValueKind.Number } gap
                        ? gap.GetDouble() : null;
                    if (panelTextFieldGap is not null && lines.Children[^1] != status)
                    {
                        lines.Children.Remove(status);
                        lines.Children.Add(status);
                    }
                    PositionActions(layout);
                    if (Flag(row, "controlsFirst"))
                        PositionStatusForm(row);
                    if (Flag(row, "reservedChoice"))
                        ReserveChoiceColumn();
                    else if (Flag(row, "measuredChoice"))
                        AlignChoiceColumn();
                    var sample = Str(row, "fontSample");
                    Say(fontSample, Str(row, "sampleAnchor").Length == 0 ? sample : "");
                    var fontKey = Flag(row, "codeFontSample") ? YaacFonts.CodeResource : YaacFonts.UiResource;
                    if (sample.Length > 0 && !Equals(fontSample.Tag, fontKey))
                    {
                        fontSample.Tag = fontKey;
                        fontSample.SetResourceReference(TextBlock.FontFamilyProperty, fontKey);
                    }
                }
                else
                {
                    // Header and section actions use the same native controls as row actions.
                    lines.Visibility = Visibility.Collapsed;
                    Grid.SetColumn(actionHost, 0);
                    Grid.SetColumnSpan(actionHost, 3);
                }

                var visibleActions = Items(row, "actions");
                Panel controls = IsTarget || savedHubSlots.Length > 0 || Str(row, "sizeStepperMaximum").Length > 0 ? targetHost : actionHost;
                Arrange(controls, actions, reverseActions ? visibleActions.Reverse() : visibleActions, item => Str(item, "id"),
                    _ => new ActionControl(owner, InvokeAction), (action, item) => action.Apply(item),
                    action => action.Root);
                if (row.Value("formHeader") is { ValueKind: JsonValueKind.Object } formHeader)
                    PositionFormHeader(formHeader);
                if (row.Value("formActions") is { ValueKind: JsonValueKind.Object } formActions)
                {
                    var spacing = formActions.GetProperty("spacing").GetDouble();
                    Root.Margin = new Thickness();
                    Grid.SetRow(lines, 2);
                    Grid.SetRow(actionHost, 3);
                    detail.Margin = new Thickness(0, formActions.GetProperty("noteGap").GetDouble(), 0, 0);
                    actionHost.Margin = new Thickness(0, actions.Count == 0 ? 0 : formActions.GetProperty("gapBefore").GetDouble(), 0, 0);
                    foreach (var action in actions.Values) action.SetFormButtonGeometry(spacing, panel: true);
                }
                if (!actionsOnly) ApplyAppearance(row);
                if (Flag(row, "distroLayout")) ApplyDistro(row);
                if (Flag(row, "providerForm")) ApplyProviderForm();
                if (row.Value("editorLayout") is { ValueKind: JsonValueKind.Object } editor) ApplySkillEditor(row, editor);
                if (!actionsOnly && row.Value("skillLayout") is { ValueKind: JsonValueKind.Object } skill) ApplySkillRow(skill);
                Root.Visibility = actionsOnly && actions.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
            }
            finally
            {
                applying = false;
            }

            DraftChanged();
        }

        private void SayStatus(string state, string tone)
        {
            SayRich(status, state);
            status.Foreground = owner.Tone(tone.Length == 0 ? "accent" : tone);
        }

        public void ResizeSshSignIn(double room)
        {
            if (sshSignIn is not { } layout || room <= 0) return;
            var width = Math.Max((room - layout.ColumnGap) / 2, Math.Min(room, layout.FieldWidthAtLeast));
            foreach (var field in fields.Values)
                field.SizeSshSignIn(room, width, layout.ColumnGap, layout.GroupGap);
        }

        public void ResizePanelText(double room)
        {
            if (panelTextFieldGap is not double gap || room <= 0) return;
            foreach (var field in fields.Values) field.SizePanelText(room, gap);
        }

        private void PositionFlowStatus(JsonElement presentation)
        {
            if (flowStatusLead is null)
            {
                flowStatusLead = new ContentControl
                {
                    HorizontalContentAlignment = HorizontalAlignment.Center,
                    VerticalContentAlignment = VerticalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Top,
                    Focusable = false,
                };
                flowStatusLead.SetResourceReference(WidthProperty, "Design.row.slot");
                flowStatusLead.SetResourceReference(HeightProperty, "Design.type.ui.line");
                flowStatusLead.SetResourceReference(MarginProperty, "Design.row.gap.right");
                var layout = new DockPanel();
                Root.Children.Remove(lines);
                layout.Children.Add(flowStatusLead);
                layout.Children.Add(lines);
                Grid.SetColumnSpan(layout, Root.ColumnDefinitions.Count);
                Root.Children.Add(layout);
                status.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
                status.SetResourceReference(TextBlock.LineHeightProperty, "Design.type.ui.line");
                status.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
                detail.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
                detail.SetResourceReference(TextBlock.LineHeightProperty, "Design.type.caption.line");
                detail.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
                detail.SetResourceReference(MarginProperty, "Design.space.labelGap.top");
            }
            Root.Margin = new Thickness(0, presentation.GetProperty("gapBefore").GetDouble(), 0, 0);
            status.SetResourceReference(TextBlock.ForegroundProperty, "YaacText");
            var glyph = Str(presentation, "glyph");
            if (glyph.Length == 0)
            {
                if (flowStatusLead.Content is RunningSpinner) return;
                var spinner = new RunningSpinner { Foreground = RunningSpinner.Ink(false, false) };
                spinner.SetResourceReference(WidthProperty, "Design.mark.row");
                spinner.SetResourceReference(HeightProperty, "Design.mark.row");
                flowStatusLead.Content = spinner;
                return;
            }
            var mark = flowStatusLead.Content as TextBlock ?? new TextBlock { FontFamily = YaacFonts.Icons };
            mark.Text = glyph;
            mark.SetResourceReference(TextBlock.FontSizeProperty, "Design.row.icon");
            mark.Foreground = owner.Tone(Str(presentation, "tone"));
            flowStatusLead.Content = mark;
        }

        private void PositionFormHeader(JsonElement header)
        {
            Root.Margin = new Thickness(0, header.GetProperty("gapBefore").GetDouble(), 0, 0);
            label.FontSize = Metric("type.section.size");
            label.LineHeight = Metric("type.section.line");
            label.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
            label.Height = Metric("control.height");
            label.Padding = new Thickness(0, (label.Height - label.LineHeight) / 2, 0, 0);
            label.Margin = new Thickness(0, 0, Metric("space.l"), 0);
            AutomationProperties.SetAutomationId(label, Str(header, "anchor"));
            Grid.SetColumnSpan(lines, 2);
            Grid.SetRow(actionHost, 0);
            Grid.SetColumn(actionHost, 2);
            Grid.SetColumnSpan(actionHost, 1);
            actionHost.Margin = new Thickness(0, 0, -Metric("control.padX"), 0);
            actionHost.HorizontalAlignment = HorizontalAlignment.Right;
            actionHost.VerticalAlignment = VerticalAlignment.Center;
            // Follow the shared header and body order in native Tab navigation.
            if (Root.Children.IndexOf(actionHost) > Root.Children.IndexOf(fieldHost))
            {
                Root.Children.Remove(actionHost);
                Root.Children.Insert(Root.Children.IndexOf(fieldHost), actionHost);
            }
            PositionSectionActions(reserveLeadingGap: false);
        }

        private void PositionStatusForm(JsonElement row)
        {
            if (formStatusMark is null)
            {
                var statusLine = new DockPanel();
                formStatusMark = new TextBlock { FontFamily = YaacFonts.Icons };
                formStatusMark.SetResourceReference(TextBlock.TextProperty, "Design.icons.error");
                formStatusMark.SetResourceReference(FrameworkElement.WidthProperty, "Design.row.slot");
                formStatusMark.SetResourceReference(TextBlock.FontSizeProperty, "Design.row.icon");
                formStatusMark.SetResourceReference(TextBlock.ForegroundProperty, "YaacFailure");
                formStatusMark.SetResourceReference(MarginProperty, "Design.row.gap.right");
                lines.Children.Remove(status);
                statusLine.Children.Add(formStatusMark);
                statusLine.Children.Add(status);
                Grid.SetRow(statusLine, 1);
                Grid.SetColumnSpan(statusLine, Root.ColumnDefinitions.Count);
                Root.Children.Add(statusLine);
            }
            bool error = Str(row, "tone") == "error";
            formStatusMark.Visibility = error ? Visibility.Visible : Visibility.Collapsed;
            status.SetResourceReference(TextBlock.ForegroundProperty, error ? "YaacText" : "YaacMuted");
            status.SetResourceReference(TextBlock.FontSizeProperty, error ? "Design.type.ui.size" : "Design.type.caption.size");
            status.LineHeight = row.GetProperty("statusLine").GetDouble();
            status.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
            Root.Margin = new Thickness();
            Grid.SetRow(fieldHost, 0);
            Grid.SetRow(lines, 2);
            Grid.SetColumnSpan(lines, 2);
            lines.SetResourceReference(MarginProperty, "Design.space.l.right");
            Grid.SetColumnSpan(actionHost, 1);
            Grid.SetColumn(actionHost, 2);
            actionHost.HorizontalAlignment = HorizontalAlignment.Right;
            actionHost.VerticalAlignment = VerticalAlignment.Center;
            label.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
            label.SetResourceReference(TextBlock.LineHeightProperty, "Design.type.ui.line");
            label.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
            label.FontWeight = Flag(row, "labelBold") ? FontWeights.Bold : FontWeights.Normal;
            label.Height = Metric("control.height");
            label.Padding = new Thickness(0, (label.Height - label.LineHeight) / 2, 0, 0);
            AutomationProperties.SetAutomationId(label, Str(row, "labelAnchor"));
        }

        public double TargetHeaderWidth(double gap) => actions.Values.Sum(action => TargetActionWidth(action) + gap);

        public void PositionTargetHeaderActions(bool stacked, double gap, double firstOutset)
        {
            Root.Margin = stacked ? new Thickness(0, 0, -gap, 0) : new Thickness();
            actionHost.HorizontalAlignment = stacked ? HorizontalAlignment.Left : HorizontalAlignment.Right;
            actionHost.MaxWidth = double.PositiveInfinity;
            var outset = stacked ? firstOutset : 0;
            foreach (var action in actions.Values)
            {
                action.Root.Width = TargetActionWidth(action);
                action.Root.Margin = stacked ? new Thickness(-outset, 0, gap + outset, 0) : new Thickness(gap, 0, 0, 0);
                outset = 0;
            }
        }

        public void PositionSectionActions(bool reserveLeadingGap = true)
        {
            var gap = reserveLeadingGap ? Metric("space.s") : 0;
            foreach (var action in actions.Values)
            {
                action.Root.Width = TargetActionWidth(action);
                action.Root.Margin = new Thickness(gap, 0, 0, 0);
            }
        }

        private void SetCode(string text, string accessibleName)
        {
            if (code.Text != text)
                code.Text = text;
            code.Visibility = text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
            AutomationProperties.SetName(code, accessibleName);
        }

        private void PositionActions(string layout)
        {
            var showFields = fields.Count > 0;
            var inline = showFields && layout == "inline";
            var rightChoice = showFields && layout == "setting";
            var form = (showFields && !inline && !rightChoice) || layout == "form";
            var disclosure = layout == "disclosure";
            fieldHost.Visibility = showFields ? Visibility.Visible : Visibility.Collapsed;
            if (layout == "setting")
            {
                Root.RowDefinitions[0].Height = new GridLength(1, GridUnitType.Star);
                actionHost.VerticalAlignment = VerticalAlignment.Center;
            }
            // Give multi-field forms space to wrap.
            Grid.SetRow(fieldHost, rightChoice ? 0 : 1);
            Grid.SetColumn(fieldHost, rightChoice ? 2 : 0);
            Grid.SetColumnSpan(fieldHost, rightChoice ? 1 : inline ? 2 : 3);
            fieldHost.VerticalAlignment = rightChoice ? VerticalAlignment.Center : VerticalAlignment.Top;
            actionHost.MaxWidth = form || disclosure ? double.PositiveInfinity : 345;
            actionHost.HorizontalAlignment = disclosure ? HorizontalAlignment.Stretch : form ? HorizontalAlignment.Left : HorizontalAlignment.Right;
            actionHost.Orientation = disclosure ? Orientation.Vertical : Orientation.Horizontal;
            Grid.SetRow(actionHost, form ? 2 : inline ? 1 : 0);
            Grid.SetColumn(actionHost, form || disclosure ? 0 : 2);
            Grid.SetColumnSpan(actionHost, form || disclosure ? 3 : 1);
            Grid.SetColumnSpan(lines, form || inline ? 3 : layout == "setting" ? 1 : 2);
        }

        private void PresentSetting(JsonElement row, bool withCaption)
        {
            var anchor = Str(row, "anchor");
            var labelColumn = providerInstance || Flag(row, "labelColumn");
            Root.Tag = labelColumn ? "settings-label-column" : null;
            AutomationProperties.SetAutomationId(Root, labelColumn || savedHubSlots.Length == 0 ? anchor : "");
            AutomationProperties.SetAutomationId(lines, !labelColumn && savedHubSlots.Length > 0 ? anchor : "");
            AutomationProperties.SetAutomationId(detail, anchor + ".caption");
            AutomationProperties.SetAutomationId(status, anchor + ".status");
            label.Name = "SettingName";
            if (row.Value("nameAction") is { ValueKind: JsonValueKind.Object } nameAction)
            {
                if (nameButton is null)
                {
                    nameButton = new Button
                    {
                        Style = (Style)owner.FindResource("YaacQuietButton"),
                        MinHeight = 0, Name = "SettingNameAction",
                        HorizontalContentAlignment = HorizontalAlignment.Stretch, Padding = new Thickness(),
                    };
                    nameButton.Click += (_, _) => owner.SendAction(nameActionId, ReadValues(nameActionValues));
                    lines.Children.Remove(label);
                    nameButton.Content = label;
                    lines.Children.Insert(0, nameButton);
                }
                nameActionId = Str(nameAction, "id");
                nameActionValues = SnapshotValues(nameAction);
                nameButton.IsEnabled = Flag(nameAction, "enabled");
                AutomationProperties.SetName(nameButton, Str(row, "label"));
                Describe(nameButton, Str(nameAction, "detail"));
            }
            Root.Margin = new Thickness(0, 0, 0,
                row.Value("gapAfter") is { ValueKind: JsonValueKind.Number } gap ? gap.GetDouble() : 0);
            Root.MinHeight = Metric(withCaption ? "row.two" : "row.one");
            lines.VerticalAlignment = VerticalAlignment.Center;
            var check = row.Value("selected");
            var hasMark = check.ValueKind is JsonValueKind.True or JsonValueKind.False;
            if (hasMark && !Root.Children.Contains(selectionMark))
            {
                selectionMark.Width = Metric("control.height");
                selectionMark.TextAlignment = TextAlignment.Center;
                selectionMark.VerticalAlignment = VerticalAlignment.Top;
                selectionMark.Margin = new Thickness(0, Metric("row.padY"), 0, 0);
                selectionMark.HorizontalAlignment = HorizontalAlignment.Left;
                Root.Children.Add(selectionMark);
            }
            selectionMark.Visibility = check.ValueKind == JsonValueKind.True ? Visibility.Visible : Visibility.Collapsed;
            var labelGap = Metric("space.l");
            if (labelColumn && !providerInstance && Items(row, "actions").Any(action => Flag(action, "iconOnly")))
                labelGap -= Metric("space.xs");
            lines.Margin = new Thickness(hasMark ? Metric("control.height") : 0, 0, labelGap, 0);
            detail.Margin = new Thickness();
            label.FontWeight = nameButton is not null || Flag(row, "bold") ? FontWeights.Bold : FontWeights.Normal;
            foreach (var (block, role) in new[] { (label, "ui"), (detail, "caption"), (status, "caption") })
            {
                block.TextWrapping = TextWrapping.NoWrap;
                block.TextTrimming = TextTrimming.CharacterEllipsis;
                block.FontSize = Metric("type." + role + ".size");
                block.LineHeight = Metric("type." + role + ".line");
                block.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
            }
            if (lines.Children.Contains(status))
            {
                lines.Children.Remove(status);
                status.Margin = new Thickness(0, 0, Metric("space.l"), 0);
                Grid.SetColumn(status, 1);
                Root.Children.Add(status);
            }
            status.VerticalAlignment = VerticalAlignment.Center;
            status.HorizontalAlignment = HorizontalAlignment.Right;
        }

        private void ApplyProviderForm()
        {
            Root.Margin = new Thickness();
            fieldHost.Orientation = Orientation.Vertical;
            foreach (var field in fields.Values) field.AlignProviderFormField();
            actionHost.Margin = new Thickness(0, Metric("settings.providerForm.actionsGap"), 0, 0);
            foreach (var action in actions.Values) action.AlignProviderFormButton();
            if (!providerFormNavigation)
            {
                Root.PreviewKeyDown += ProviderFormKeyDown;
                providerFormNavigation = true;
            }
        }

        private void ProviderFormKeyDown(object sender, KeyEventArgs e)
        {
            if (e.Key != Key.Tab || Keyboard.Modifiers is not (ModifierKeys.None or ModifierKeys.Shift))
                return;

            var controls = fields.Values.Select(field => field.FormFocusTarget)
                .Concat(actions.Values.Select(action => action.FormFocusTarget))
                .Where(control => control is { IsVisible: true, IsEnabled: true }).ToArray();
            var focused = Array.IndexOf(controls, Keyboard.FocusedElement as UIElement);
            var next = focused + (Keyboard.Modifiers == ModifierKeys.Shift ? -1 : 1);
            if (focused >= 0 && next >= 0 && next < controls.Length)
                e.Handled = controls[next]!.Focus();
        }

        private void AlignChoiceColumn()
        {
            foreach (var field in fields.Values) field.AlignSettingSelector();
            // The selector's hit extends past its text by the padding on both sides.
            // The name's gap is measured from text, so the left padding uses part of it.
            lines.Margin = new Thickness(0, 0, Metric("settings.choiceLabelMargin"), 0);
        }

        private void ReserveChoiceColumn()
        {
            foreach (var field in fields.Values) field.AlignSettingSelector();
            Grid.SetColumnSpan(lines, 3);
            lines.Margin = new Thickness(0, 0, Metric("settings.providerForm.choiceNameReserve"), 0);
        }

        public void ResizeSavedHub(double width)
        {
            if (savedHubSlots.Length == 0) return;
            var slots = savedHubSlots.Select(item => (item.Slot, Width: ActionWidth(item.Label))).ToArray();
            var statusWidth = owner.SettingsTextWidth(statusSample, "ui");
            var cluster = statusWidth + slots.Sum(slot => slot.Width) + 2 * Metric("space.l") +
                (columnToggle ? Metric("control.toggleW") + Metric("space.l") : 0);
            ResizeColumns(new RowColumns(statusWidth, slots, width - cluster < Metric("settings.nameColumnMin"), HasToggle: columnToggle));
        }

        public void ResizeColumns(RowColumns columns)
        {
            var one = Metric("row.one");
            var nameHeight = providerInstance || detail.Visibility == Visibility.Visible ? Metric("row.two") : one;
            var gap = Metric("space.l");
            var toggleWidth = Metric("control.toggleW");
            var actionsWidth = columns.Actions.Sum(column => column.Width);
            var actionInset = columns.HasToggle ? toggleWidth + gap : 0;
            var statusInset = columns.Stacked ? 0 : actionInset + actionsWidth + gap;
            var nameInset = statusInset + columns.StatusWidth + gap;
            var nameTop = (nameHeight - (Metric("type.ui.line") +
                (detail.Visibility == Visibility.Visible ? Metric("type.caption.line") : 0))) / 2;

            Root.Height = nameHeight + (columns.Stacked ? one : 0);
            Grid.SetColumnSpan(lines, 3);
            lines.VerticalAlignment = VerticalAlignment.Top;
            var hub = !columns.HasToggle;
            var labelTop = hub ? nameTop : 0;
            lines.Margin = new Thickness(hub ? one : 0, hub ? 0 : nameTop,
                hub || providerInstance || !columns.Stacked ? nameInset : 0, 0);
            lines.Height = hub ? nameHeight : double.NaN;
            label.Margin = new Thickness(0, labelTop, !hub && !providerInstance && columns.Stacked ? nameInset : 0, 0);
            Grid.SetColumn(status, 0);
            Grid.SetColumnSpan(status, 3);
            status.TextAlignment = TextAlignment.Right;
            status.Width = columns.StatusWidth;
            status.Height = Metric("type.ui.line");
            status.FontSize = Metric("type.ui.size");
            status.LineHeight = status.Height;
            status.VerticalAlignment = VerticalAlignment.Top;
            status.Margin = new Thickness(0, columns.Stacked ? nameTop : (nameHeight - status.Height) / 2, statusInset, 0);
            var y = columns.Stacked ? nameHeight + one / 2 : nameHeight / 2;
            var right = actionInset + actionsWidth;
            foreach (var (slot, width) in columns.Actions)
            {
                right -= width;
                var action = actions.Values.FirstOrDefault(item => item.Slot == slot);
                if (action is null) continue;
                var height = Metric("control.height");
                action.Root.Width = columns.HasToggle ? TargetActionWidth(action) : width;
                Place(action.Root, right, y - height / 2);
            }
            if (actions.Values.FirstOrDefault(item => item.Slot == "toggle") is { } toggle)
                Place(toggle.Root, -Metric("space.xs"), y - (Metric("control.toggleH") + 2 * Metric("space.xs")) / 2);

            static void Place(FrameworkElement control, double right, double top)
            {
                control.HorizontalAlignment = HorizontalAlignment.Right;
                control.VerticalAlignment = VerticalAlignment.Top;
                control.Margin = new Thickness(0, top, right, 0);
            }
        }

        public bool ShowCaptureChoice(string scope) => fields.Values.Any(field => field.ShowCaptureChoice(scope));

        public bool Contains(DependencyObject? element) => Root == Ancestor<Grid>(element) ||
            (element is Visual visual && Root.IsAncestorOf(visual));

        public IEnumerable<UIElement> ActionFocusTargets => actions.Values.Select(action => action.FormFocusTarget);

        public ActionControl? FindAction(bool isCancel) =>
            actions.Values.FirstOrDefault(control => control.Root.IsEnabled &&
                (isCancel ? control.Cancel : control.Default));

        private void DraftChanged()
        {
            if (!applying)
                foreach (var action in actions.Values)
                    action.Validate(!action.Submit || FormValid());
        }

        private bool FormValid() => fields.Values.All(field => field.IsValid) &&
            (!fields.Values.Any(field => field.NeedsAny) || fields.Values.Any(field => field.NeedsAny && field.HasValue));

        private void InvokeAction(ActionControl control, bool? check, Dictionary<string, object?> values)
        {
            if (control.CopyField.Length > 0 && fields.TryGetValue(control.CopyField, out var copied))
            {
                copied.CopyText();
                return;
            }

            if (check.HasValue)
                values["checked"] = check.Value;

            if (control.Submit)
            {
                if (!FormValid())
                    return;

                foreach (var field in fields.Values)
                    if (field.IncludeInSubmit)
                        values[field.Id] = field.Value;

                // Credential widgets are scrubbed before dispatch, including if a command fails.
                ClearSecrets();
                if (control.Clear)
                    foreach (var field in fields.Values)
                        field.ClearDraft();
            }

            if (control.Cancel)
                owner.ClearSensitiveInputs();
            owner.SendAction(control.Id, values);
        }

        public void ClearSecrets()
        {
            foreach (var field in fields.Values)
                field.ClearSecret();
        }

        public void Detach()
        {
            foreach (var field in fields.Values)
                field.Detach();
        }
    }
}
