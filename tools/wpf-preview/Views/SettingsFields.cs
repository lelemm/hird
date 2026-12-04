using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Data;
using System.Windows.Input;
using System.Windows.Media;
using Microsoft.Win32;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private sealed class Field
    {
        private string showLabel = "Show";
        private string hideLabel = "Hide";
        private Button? browseButton;
        private readonly SettingsView owner;
        private readonly Action changed;
        private readonly Action<FontFamily?> previewFont;
        private readonly TextBlock label = Heading(12);
        private readonly TextBlock detail = Text(12);
        private readonly ContentControl body = new() { Focusable = false };
        private readonly TextBlock placeholder = Text(13);
        private readonly Dictionary<string, ContentControl> options = new(StringComparer.Ordinal);
        private string type = "";
        private string remote = "";
        private string fontSample = "";
        private bool codeFont;
        private readonly string radioGroup = Guid.NewGuid().ToString();
        private bool initialized;
        private bool applying;
        private bool dirty;
        private bool required;
        private bool clearOnSubmit;
        private bool enabled;
        private bool revealed;
        private bool panelField;
        private string validation = "";
        private string? selection;
        private string selectorScope = "";
        private ChoiceMenuLayout? selectorMenuLayout;
        private string selectorPlaceholder = "";
        private Button? selector;
        private TextBox? text;
        private PasswordBox? secret;
        private TextBox? reveal;
        private Button? revealButton;
        private ComboBox? combo;
        private WrapPanel? radios;
        private ProgressBar? progress;
        private Grid? providerKindSlot;
        private Grid? editorChoiceSlot;
        private TextBox? wrappedEditorLine;

        public StackPanel Root { get; } = new()
        {
            Margin = new Thickness(0, 2, 10, 5)
        };
        public string Id { get; }
        public string ActionId { get; private set; } = "";

        public void CopyText()
        {
            if (text is null || text.Text.Length == 0)
                return;
            try { Clipboard.SetText(text.Text); }
            catch (System.Runtime.InteropServices.ExternalException)
            {
                text.Focus();
                text.SelectAll();
            }
        }
        public bool IncludeInSubmit => enabled && Id.Length > 0 && type != "progress";
        public bool NeedsAny => IncludeInSubmit && validation == "any";

        // The caller reads a password only when dispatching an explicit submit.
        public string Value => type switch
        {
            "password" => revealed ? reveal?.Text ?? "" : secret?.Password ?? "",
            "choice" or "radio" or "selector" => selection ?? "",
            _ => text?.Text ?? ""
        };

        public bool HasValue
        {
            get
            {
                if (type != "password")
                    return !string.IsNullOrWhiteSpace(Value);

                using var secure = secret?.SecurePassword;
                return revealed ? !string.IsNullOrEmpty(reveal?.Text) : secure is { Length: > 0 };
            }
        }

        public bool IsValid => !IncludeInSubmit ||
            ((!required || HasValue) && validation switch
            {
                "port" => ushort.TryParse(Value.Trim(), NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out var port) && port > 0,
                "noNull" => !Value.Contains('\0'),
                _ => true,
            });

        public Field(SettingsView owner, Action changed, string id, Action<FontFamily?> previewFont)
        {
            this.owner = owner;
            this.changed = changed;
            this.previewFont = previewFont;
            Id = id;

            label.Margin = new Thickness(1, 0, 0, 4);
            detail.Margin = new Thickness(1, 4, 0, 0);
            placeholder.Foreground = owner.Tone("");
            placeholder.TextTrimming = TextTrimming.CharacterEllipsis;
            placeholder.TextWrapping = TextWrapping.NoWrap;
            placeholder.VerticalAlignment = VerticalAlignment.Center;
            placeholder.IsHitTestVisible = false;

            Root.Children.Add(label);
            Root.Children.Add(body);
            Root.Children.Add(detail);
        }

        public void Apply(JsonElement field, bool reset)
        {
            applying = true;
            try
            {
                var subtype = Str(field, "type", "text");
                if (!initialized || type != subtype)
                {
                    Create(subtype);
                    reset = true;
                }

                var name = Str(field, "label");
                var hint = Str(field, "placeholder");
                var description = Str(field, "detail");
                Say(label, name);
                owner.SayDetail(detail, description);
                Say(placeholder, hint);
                Describe(body, description);
                var input = (Control?)secret ?? (Control?)text ?? (Control?)combo ?? (Control?)selector ?? progress;
                if (input is not null)
                {
                    AutomationProperties.SetName(input, Str(field, "accessName", name.Length == 0 ? hint : name));
                    AutomationProperties.SetAutomationId(input, Str(field, "anchor"));
                    AutomationProperties.SetLabeledBy(input, label);
                    Describe(input, description);
                }
                if (reveal is not null)
                {
                    AutomationProperties.SetName(reveal, name);
                    AutomationProperties.SetAutomationId(reveal, Str(field, "anchor"));
                }

                panelField = Flag(field, "panelField");
                if (type == "textarea" && text is not null)
                {
                    if (field.TryGetProperty("height", out var height) && height.TryGetDouble(out var pixels))
                        text.Height = Math.Clamp(pixels, 64, 500);
                    text.MaxLength = field.TryGetProperty("maxLength", out var limit) && limit.TryGetInt32(out var length)
                        ? Math.Max(0, length) : 0;
                    if (panelField)
                    {
                        Root.MaxWidth = double.PositiveInfinity;
                        Root.Margin = new Thickness();
                        text.Style = (Style)owner.FindResource("YaacSettingsPanelInput");
                        text.VerticalContentAlignment = VerticalAlignment.Stretch;
                        text.SetResourceReference(Control.FontSizeProperty, "Design.type.ui.size");
                        var x = Metric("control.inputPadX");
                        var y = Metric("space.m");
                        text.Padding = new Thickness(x, y, x, y);
                        placeholder.Margin = new Thickness(x, y, x, 0);
                        placeholder.VerticalAlignment = VerticalAlignment.Top;
                        placeholder.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
                    }
                }

                selectorScope = Str(field, "menu");
                selectorMenuLayout = field.Value("menuLayout") is { ValueKind: JsonValueKind.Object } menu
                    ? new ChoiceMenuLayout(menu.GetProperty("minOuterWidth").GetDouble(),
                        menu.GetProperty("maxOuterWidth") is { ValueKind: JsonValueKind.Number } maxWidth ? maxWidth.GetDouble() : null,
                        menu.GetProperty("outerFrame").GetDouble(), menu.GetProperty("trailingGap").GetDouble(),
                        menu.GetProperty("rightAligned").GetBoolean())
                    : null;
                selectorPlaceholder = hint;
                if (browseButton is not null)
                {
                    browseButton.Content = Str(field, "browseLabel", "Browse…");
                    AutomationProperties.SetAutomationId(browseButton, Str(field, "actionAnchor"));
                }
                showLabel = Str(field, "showLabel", "Show");
                hideLabel = Str(field, "hideLabel", "Hide");
                if (revealButton is not null)
                {
                    revealButton.Content = revealed ? hideLabel : showLabel;
                    AutomationProperties.SetAutomationId(revealButton, Str(field, "actionAnchor"));
                }

                fontSample = Str(field, "sample");
                codeFont = Flag(field, "codeFont");
                required = Flag(field, "required");
                clearOnSubmit = Flag(field, "clear", type is "text" or "file");
                enabled = Flag(field, "enabled", true);
                validation = Str(field, "validation");
                ActionId = Str(field, "action");
                body.IsEnabled = enabled;

                if (reset)
                    dirty = false;
                if (type == "password")
                {
                    if (reset)
                        ClearSecret();
                    if (revealButton is not null)
                    {
                        var canReveal = Flag(field, "show");
                        if (!canReveal && revealed)
                            ShowSecret(false);
                        revealButton.Visibility = canReveal ? Visibility.Visible : Visibility.Collapsed;
                    }
                }
                else
                {
                    var previous = remote;
                    remote = Str(field, "value");
                    var sync = reset || (!dirty && previous != remote) || (dirty && Value == remote);
                    if (sync)
                        dirty = false;
                    if (combo is not null || radios is not null || selector is not null)
                    {
                        var selectedByController = SyncOptions(Items(field, "options"));
                        if (sync || (selection is not null && !options.ContainsKey(selection)))
                        {
                            dirty = false;
                            selection = options.ContainsKey(remote) ? remote : selectedByController;
                        }
                        else if (!dirty && remote.Length == 0 && selectedByController is not null)
                            selection = selectedByController;
                        SyncSelection();
                    }
                    if (text is not null && sync && text.Text != remote)
                        text.Text = remote;
                    if (progress is not null)
                    {
                        var numeric = double.TryParse(remote, NumberStyles.Float, CultureInfo.InvariantCulture, out var percent)
                            && double.IsFinite(percent);
                        progress.IsIndeterminate = !numeric;
                        progress.Value = numeric ? Math.Clamp(percent, 0, 100) : 0;
                    }
                }

                ShowPlaceholder();
            }
            finally
            {
                applying = false;
            }
        }

        private void Create(string subtype)
        {
            Detach();
            initialized = true;
            providerKindSlot = null;
            type = subtype;
            selection = null;
            options.Clear();
            text = null;
            browseButton = null;
            secret = null;
            reveal = null;
            revealButton = null;
            combo = null;
            selector = null;
            radios = null;
            progress = null;
            body.Content = null;
            body.Content = subtype switch
            {
                "password" => CreateSecret(),
                "file" => CreatePath(),
                "choice" => CreateChoice(),
                "selector" => selector = CreateSelector(),
                "radio" => radios = new WrapPanel { MaxWidth = 540 },
                "textarea" => CreateArea(),
                "progress" => progress = new ProgressBar { Minimum = 0, Maximum = 100, Height = 6, Width = 176 },
                _ => CreateText()
            };
            body.HorizontalContentAlignment = subtype == "textarea" ? HorizontalAlignment.Stretch : HorizontalAlignment.Left;
            Root.MaxWidth = subtype switch { "textarea" => 720, "radio" => 540, _ => 380 };
            Root.Margin = new Thickness(0, 2, subtype == "textarea" ? 0 : 10, 5);
            if (subtype == "textarea")
            {
                Root.SetBinding(FrameworkElement.WidthProperty, new Binding(nameof(FrameworkElement.ActualWidth))
                {
                    RelativeSource = new RelativeSource(RelativeSourceMode.FindAncestor, typeof(WrapPanel), 1)
                });
            }
            else
                BindingOperations.ClearBinding(Root, FrameworkElement.WidthProperty);
        }

        private Grid WithPlaceholder(FrameworkElement input, double width)
        {
            var grid = new Grid { Width = width };
            grid.Children.Add(input);
            placeholder.Margin = new Thickness(9, 0, input is ComboBox ? 29 : 9, 0);
            grid.Children.Add(placeholder);
            return grid;
        }

        private Grid CreateText()
        {
            text = new TextBox { MinHeight = 29, Padding = new Thickness(8, 4, 8, 4) };
            text.TextChanged += (_, _) => Edited();
            return WithPlaceholder(text, 180);
        }

        private Grid CreateArea()
        {
            text = new TextBox
            {
                AcceptsReturn = true,
                TextWrapping = TextWrapping.Wrap,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Padding = new Thickness(8, 6, 8, 6)
            };
            text.TextChanged += (_, _) => Edited();
            return WithPlaceholder(text, double.NaN);
        }

        private UIElement CreatePath()
        {
            text = new TextBox
            {
                MinHeight = 29,
                Padding = new Thickness(8, 4, 8, 4),
            };
            text.TextChanged += (_, _) => Edited();
            text.SetResourceReference(Control.FontFamilyProperty, YaacFonts.CodeResource);
            var browse = browseButton = new Button
            {
                Content = "Browse…",
                Margin = new Thickness(6, 0, 0, 0),
                Padding = new Thickness(9, 4, 9, 4)
            };
            AutomationProperties.SetName(browse, "Browse for key file");
            browse.Click += (_, _) =>
            {
                var dialog = new OpenFileDialog { Title = "Choose a key file", CheckFileExists = true };
                var window = Window.GetWindow(owner);
                var result = window is null ? dialog.ShowDialog() : dialog.ShowDialog(window);
                if (result == true && Root.IsVisible && text is not null)
                    text.Text = dialog.FileName;
            };
            var stack = new StackPanel { Orientation = Orientation.Horizontal };
            stack.Children.Add(WithPlaceholder(text, 220));
            stack.Children.Add(browse);
            return stack;
        }

        private UIElement CreateSecret()
        {
            secret = new PasswordBox { MinHeight = 29, Padding = new Thickness(8, 4, 8, 4) };
            secret.PasswordChanged += (_, _) => Edited();
            reveal = new TextBox
            {
                MinHeight = 29,
                Padding = new Thickness(8, 4, 8, 4),
                IsUndoEnabled = false,
                IsInactiveSelectionHighlightEnabled = false,
                Visibility = Visibility.Collapsed
            };
            // The reveal is meant for visual checking. Keep its contents out of clipboard workflows.
            DataObject.AddCopyingHandler(reveal, (_, args) => args.CancelCommand());
            reveal.TextChanged += (_, _) => Edited();
            revealButton = new Button
            {
                Content = "Show",
                Margin = new Thickness(6, 0, 0, 0),
                Padding = new Thickness(9, 4, 9, 4),
                Visibility = Visibility.Collapsed
            };
            revealButton.Click += (_, _) => ShowSecret(!revealed, true);

            var grid = WithPlaceholder(secret, 210);
            grid.Children.Insert(1, reveal);
            var stack = new StackPanel { Orientation = Orientation.Horizontal };
            stack.Children.Add(grid);
            stack.Children.Add(revealButton);
            return stack;
        }

        private void ShowSecret(bool show, bool focus = false)
        {
            if (secret is null || reveal is null || revealButton is null || revealed == show)
                return;

            var wasApplying = applying;
            applying = true;
            try
            {
                if (show)
                {
                    reveal.Text = secret.Password;
                    secret.Clear();
                }
                else
                {
                    secret.Password = reveal.Text;
                    reveal.Clear();
                }
                revealed = show;
                reveal.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
                secret.Visibility = show ? Visibility.Collapsed : Visibility.Visible;
                revealButton.Content = show ? hideLabel : showLabel;
                if (focus)
                {
                    if (show)
                    {
                        reveal.Focus();
                        reveal.CaretIndex = reveal.Text.Length;
                    }
                    else
                    {
                        secret.Focus();
                    }
                }
            }
            finally
            {
                applying = wasApplying;
            }

            ShowPlaceholder();
        }

        private Grid CreateChoice()
        {
            combo = new ComboBox { MinHeight = 29, MaxDropDownHeight = 260 };
            combo.SelectionChanged += (_, _) =>
            {
                if (!applying && combo.SelectedItem is ComboBoxItem { Tag: string id })
                    Choose(id);
            };
            return WithPlaceholder(combo, 222);
        }

        private Button CreateSelector()
        {
            var button = new Button { Style = (Style)owner.FindResource("YaacQuietButton"),
                HorizontalContentAlignment = HorizontalAlignment.Right };
            button.SetResourceReference(HeightProperty, "Design.control.height");
            button.SetResourceReference(MaxWidthProperty, "Design.settings.choiceMax");
            button.Click += (_, _) =>
            {
                if (button.IsVisible) OpenSelector();
            };
            return button;
        }

        private void OpenSelector()
        {
            if (selector is not { IsEnabled: true } button || selectorScope.Length == 0) return;
            var choices = options.Select(pair => (pair.Key, (string)pair.Value.Content, pair.Key == selection,
                pair.Value.IsEnabled ? null : (string?)pair.Value.ToolTip ?? "Unavailable")).ToArray();
            var trailing = options.Where(pair => pair.Value.IsEnabled && pair.Value.ToolTip is string)
                .ToDictionary(pair => pair.Key, pair => (string)pair.Value.ToolTip);
            owner.OpenSettingsMenu(button, choices, Choose, selectorScope, trailing: trailing,
                preview: fontSample.Length == 0 ? null : id => previewFont(id is null ? null : options.GetValueOrDefault(id)?.Tag as FontFamily),
                layout: selectorMenuLayout);
        }

        public bool ShowCaptureChoice(string scope)
        {
            // Capture arranges the Settings tree without showing the window.
            if (selector is not { IsEnabled: true, Visibility: Visibility.Visible, IsArrangeValid: true } button ||
                button.RenderSize.Width <= 0 || button.RenderSize.Height <= 0 || selectorScope != scope)
                return false;
            OpenSelector();
            return true;
        }

        private string? SyncOptions(IEnumerable<JsonElement> items)
        {
            string? checkedOption = null;
            var present = new HashSet<string>(StringComparer.Ordinal);
            var index = 0;
            foreach (var item in items)
            {
                var id = Str(item, "id");
                if (id.Length == 0 || !present.Add(id))
                    continue;
                if (!options.TryGetValue(id, out var option))
                {
                    if (combo is not null)
                    {
                        option = new ComboBoxItem { Tag = id };
                    }
                    else if (selector is not null)
                    {
                        option = new ContentControl();
                    }
                    else
                    {
                        var radio = new RadioButton
                        {
                            Tag = id,
                            GroupName = radioGroup,
                            Margin = new Thickness(0, 2, 14, 4)
                        };
                        radio.Checked += (_, _) =>
                        {
                            if (!applying)
                                Choose(id);
                        };
                        option = radio;
                    }
                    options.Add(id, option);
                }

                var optionLabel = Str(item, "label", id);
                var notes = Str(item, "detail");
                var content = combo is not null && notes.Length > 0 ? optionLabel + " · " + notes : optionLabel;
                if (!Equals(option.Content, content))
                    option.Content = content;
                if (combo is not null && fontSample.Length > 0)
                {
                    option.ToolTip ??= new TextBlock
                    {
                        Text = fontSample,
                        FontFamily = YaacFonts.Preview(item.Value("fontPreview"), codeFont),
                        FontSize = 15,
                        Margin = new Thickness(5, 3, 5, 3),
                    };
                    ToolTipService.SetInitialShowDelay(option, 250);
                }
                else
                    Describe(option, notes);
                if (selector is not null && fontSample.Length > 0)
                    option.Tag = YaacFonts.Preview(item.Value("fontPreview"), codeFont);
                option.IsEnabled = Flag(item, "enabled", true);
                AutomationProperties.SetName(option, optionLabel);
                AutomationProperties.SetAutomationId(option, Str(item, "anchor"));
                if (checkedOption is null && Flag(item, "checked"))
                    checkedOption = id;

                if (combo is not null && (index >= combo.Items.Count || combo.Items[index] != option))
                {
                    if (combo.Items.Contains(option))
                        combo.Items.Remove(option);
                    combo.Items.Insert(index, option);
                }
                else if (radios is not null && (index >= radios.Children.Count || radios.Children[index] != option))
                {
                    radios.Children.Remove(option);
                    radios.Children.Insert(index, option);
                }

                index++;
            }

            foreach (var id in options.Keys.Where(id => !present.Contains(id)).ToArray())
            {
                var option = options[id];
                combo?.Items.Remove(option);
                radios?.Children.Remove(option);
                options.Remove(id);
            }

            return checkedOption;
        }

        public UIElement? FormFocusTarget => (UIElement?)selector ?? text;

        public void AlignSkillEditorField(JsonElement layout, JsonElement field)
        {
            Root.MaxWidth = double.PositiveInfinity;
            Root.SetBinding(WidthProperty, new Binding(nameof(FrameworkElement.ActualWidth))
            {
                RelativeSource = new RelativeSource(RelativeSourceMode.FindAncestor, typeof(WrapPanel), 1),
            });
            Root.Margin = new Thickness(0, layout.GetProperty("fieldGap").GetDouble(), 0, 0);
            label.FontWeight = FontWeights.Normal;
            label.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
            label.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
            label.Margin = new Thickness(0, 0, 0, layout.GetProperty("labelGap").GetDouble());

            if (selector is not null)
            {
                if (editorChoiceSlot is null)
                {
                    editorChoiceSlot = new Grid();
                    Root.Children.Clear();
                    editorChoiceSlot.Children.Add(label);
                    editorChoiceSlot.Children.Add(body);
                    Root.Children.Add(editorChoiceSlot);
                }
                var pad = layout.GetProperty("choicePadding").GetDouble();
                editorChoiceSlot.Height = layout.GetProperty("activationHeight").GetDouble();
                label.VerticalAlignment = VerticalAlignment.Center;
                label.Margin = new Thickness();
                body.HorizontalAlignment = HorizontalAlignment.Right;
                body.Margin = new Thickness(0, 0, -pad, 0);
                selector.Height = editorChoiceSlot.Height;
                selector.Padding = new Thickness(pad, 0, pad, 0);
                selector.MaxWidth = layout.GetProperty("choiceTextMax").GetDouble() + 2 * pad;
            }
            else if (text is not null && body.Content is Grid input)
            {
                var padX = layout.GetProperty("inputPadX").GetDouble();
                var padY = field.GetProperty("padY").GetDouble();
                body.HorizontalContentAlignment = HorizontalAlignment.Stretch;
                input.Width = double.NaN;
                text.Style = (Style)owner.FindResource("YaacSettingsPanelInput");
                text.Height = field.GetProperty("height").GetDouble();
                text.Padding = new Thickness(padX, padY, padX, padY);
                text.SetResourceReference(Control.FontSizeProperty, "Design.type.ui.size");
                placeholder.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
                placeholder.Margin = new Thickness(padX, 0, padX, 0);
                if (Flag(field, "wrapSingleLine") && wrappedEditorLine != text)
                {
                    wrappedEditorLine = text;
                    text.PreviewKeyDown += AdvanceWrappedEditorLine;
                    DataObject.AddPastingHandler(text, PasteWrappedEditorLine);
                }
            }
        }

        private static void AdvanceWrappedEditorLine(object sender, KeyEventArgs e)
        {
            if (e.Key != Key.Enter) return;
            e.Handled = true;
            if (Keyboard.Modifiers == ModifierKeys.None && !e.IsRepeat)
                ((TextBox)sender).MoveFocus(new TraversalRequest(FocusNavigationDirection.Next));
        }

        private static void PasteWrappedEditorLine(object sender, DataObjectPastingEventArgs e)
        {
            if (e.DataObject.GetData(DataFormats.UnicodeText) is not string pasted ||
                !pasted.Contains('\r') && !pasted.Contains('\n')) return;

            e.DataObject = new DataObject(DataFormats.UnicodeText,
                pasted.Replace("\r\n", " ", StringComparison.Ordinal).Replace('\r', ' ').Replace('\n', ' '));
            e.FormatToApply = DataFormats.UnicodeText;
        }

        public void AlignProviderFormField()
        {
            Root.MaxWidth = double.PositiveInfinity;
            Root.SetBinding(WidthProperty, new Binding(nameof(FrameworkElement.ActualWidth))
            {
                RelativeSource = new RelativeSource(RelativeSourceMode.FindAncestor, typeof(WrapPanel), 1),
            });
            label.FontWeight = FontWeights.Normal;
            label.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
            label.Margin = new Thickness(0, 0, 0, Metric("settings.providerForm.labelGap"));
            if (selector is not null)
            {
                Root.Margin = new Thickness();
                if (providerKindSlot is null)
                {
                    providerKindSlot = new Grid { Height = Metric("settings.providerForm.fieldHeight") };
                    Root.Children.Clear();
                    var caption = new Border { Child = label, Margin = new Thickness(0, 0,
                        Metric("settings.providerForm.choiceNameReserve"), 0) };
                    AutomationProperties.SetAutomationId(caption, "settings.row.providerKind");
                    label.Name = "SettingName";
                    providerKindSlot.Children.Add(caption);
                    providerKindSlot.Children.Add(body);
                    Root.Children.Add(providerKindSlot);
                }
                label.FontSize = Metric("type.ui.size");
                label.Foreground = owner.Tone("normal");
                label.Margin = new Thickness();
                label.VerticalAlignment = VerticalAlignment.Center;
                body.HorizontalAlignment = HorizontalAlignment.Right;
                var pad = Metric("settings.providerForm.choicePadX");
                body.Margin = new Thickness(0, 0, -Metric("settings.providerForm.choiceOutset"), 0);
                selector.Padding = new Thickness(pad, 0, pad, 0);
                selector.MaxWidth = Metric("settings.providerForm.choiceMaxWidth");
            }
            else if (text is not null && body.Content is Grid input)
            {
                Root.Margin = new Thickness(0, Metric("settings.providerForm.fieldGap"), 0, 0);
                body.HorizontalContentAlignment = HorizontalAlignment.Stretch;
                input.Width = double.NaN;
                text.Style = (Style)owner.FindResource("YaacSettingsPanelInput");
                text.Height = Metric("settings.providerForm.fieldHeight");
                var pad = Metric("settings.providerForm.inputPadX");
                text.Padding = new Thickness(pad, 0, pad, 0);
                placeholder.Margin = new Thickness(pad, 0, pad, 0);
                text.SetResourceReference(Control.FontSizeProperty, "Design.type.ui.size");
                placeholder.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
                text.VerticalContentAlignment = VerticalAlignment.Center;
            }
        }

        public void AlignSettingSelector()
        {
            var pad = Metric("settings.choiceHitPad");
            Root.Margin = new Thickness(0, 0, -pad, 0);
            if (selector is null) return;
            selector.Padding = new Thickness(pad, 0, pad, 0);
            selector.MaxWidth = Metric("settings.choiceMax") + 2 * pad;
        }

        public void SizeDistroField(double width, bool first)
        {
            var gap = Metric("space.s");
            Root.Width = width;
            Root.Margin = new Thickness(0, 0, first ? gap : 0, 0);
            label.FontWeight = FontWeights.Normal;
            label.LineHeight = Metric("type.caption.line");
            label.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
            label.Margin = new Thickness(0, 0, 0, Metric("space.labelGap"));
            label.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
            detail.Margin = new Thickness(0, Metric("space.labelGap"), 0, 0);
            if (first && selector is not null)
            {
                body.RenderTransform = new TranslateTransform(-gap, 0);
                selector.HorizontalContentAlignment = HorizontalAlignment.Left;
                selector.Padding = new Thickness(gap, 0, gap, 0);
            }
            if (body.Content is FrameworkElement inner)
            {
                inner.Width = width;
                inner.Height = Metric("control.height");
            }
            if (text is not null) text.Height = Metric("control.height");
        }

        public void SizeSshSignIn(double room, double width, double columnGap, double groupGap)
        {
            Root.MaxWidth = double.PositiveInfinity;
            Root.Width = room;
            Root.Margin = new Thickness(0, groupGap, 0, 0);
            if (radios is not null)
            {
                radios.HorizontalAlignment = HorizontalAlignment.Left;
                foreach (var option in options.Values.OfType<RadioButton>())
                {
                    option.Style = (Style)owner.FindResource("YaacSettingsSignInMethod");
                    var caption = AutomationProperties.GetName(option);
                    option.Content = PreferenceText(caption, "ui");
                    ((TextBlock)option.Content).Name = "SettingName";
                    option.Width = Math.Ceiling(owner.SettingsTextWidth(caption, "ui") + 2 * Metric("control.padX"));
                    option.Margin = new Thickness(0, 0, columnGap, 0);
                }
                return;
            }

            if ((revealButton ?? browseButton) is Button button)
            {
                button.Style = (Style)owner.FindResource("YaacQuietButton");
                button.Padding = new Thickness(Metric("control.padX"), 0, Metric("control.padX"), 0);
                button.Margin = new Thickness(columnGap, 0, 0, 0);
                button.Height = Metric("control.height");
                button.MinHeight = button.Height;
                var caption = button.Content as TextBlock ?? PreferenceText(button.Content as string ?? "", "ui");
                caption.Name = "SettingName";
                button.Content = caption;
                var actionWidth = Math.Ceiling(owner.SettingsTextWidth(caption.Text, "ui") + 2 * Metric("control.padX"));
                width = Math.Min(width, Math.Max(1, room - actionWidth - columnGap));
            }
            label.FontWeight = FontWeights.Normal;
            label.Width = detail.Width = width;
            label.HorizontalAlignment = detail.HorizontalAlignment = HorizontalAlignment.Left;
            label.LineHeight = Metric("type.caption.line");
            label.LineStackingStrategy = LineStackingStrategy.BlockLineHeight;
            label.Margin = new Thickness(0, 0, 0, Metric("space.labelGap"));
            label.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
            detail.Margin = new Thickness(0, Metric("space.labelGap"), 0, 0);
            var input = (FrameworkElement?)secret ?? text;
            if (input?.Parent is Grid grid) grid.Width = width;
            foreach (var box in new Control?[] { secret, reveal, text })
            {
                if (box is null) continue;
                box.Height = Metric("control.height");
                box.VerticalContentAlignment = VerticalAlignment.Center;
                box.Padding = new Thickness(Metric("control.inputPadX"), 0, Metric("control.inputPadX"), 0);
                box.SetResourceReference(Control.FontSizeProperty, "Design.type.ui.size");
            }
        }

        public void SizePanelText(double width, double gap)
        {
            if (text is null || body.Content is not Grid plate) return;
            Root.MaxWidth = double.PositiveInfinity;
            Root.Width = plate.Width = width;
            Root.Margin = new Thickness(0, gap, 0, 0);
            label.FontWeight = FontWeights.Normal;
            label.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.caption.size");
            label.SetResourceReference(TextBlock.ForegroundProperty, "YaacMuted");
            label.SetResourceReference(MarginProperty, "Design.space.labelGap.bottom");
            text.Style = (Style)owner.FindResource("YaacSettingsPanelInput");
            text.SetResourceReference(HeightProperty, "Design.control.height");
            text.SetResourceReference(Control.FontSizeProperty, "Design.type.ui.size");
            text.SetResourceReference(Control.PaddingProperty, "Design.control.inputPadX.horizontal");
            text.VerticalContentAlignment = VerticalAlignment.Center;
            placeholder.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
            placeholder.SetResourceReference(MarginProperty, "Design.control.inputPadX.horizontal");
        }

        private void SyncSelection()
        {
            if (combo is not null)
            {
                var item = selection is not null && options.TryGetValue(selection, out var option) ? option : null;
                if (combo.SelectedItem != item)
                    combo.SelectedItem = item;
            }
            else if (selector is not null)
            {
                var label = selection is not null && options.TryGetValue(selection, out var option) ? (string)option.Content : selectorPlaceholder;
                if (selector.Content is TextBlock text)
                    text.Text = label;
                else
                {
                    text = PreferenceText(label, "ui");
                    text.Name = "SettingName";
                    selector.Content = text;
                }
            }
            else if (radios is not null)
            {
                foreach (var (id, option) in options)
                    if (option is RadioButton radio && radio.IsChecked != (id == selection))
                        radio.IsChecked = id == selection;
            }
        }

        private void Choose(string value)
        {
            if (selection == value)
                return;

            selection = value;
            if (selector is not null) SyncSelection();
            Edited();
            if (ActionId.Length > 0 && enabled && Id.Length > 0)
            {
                // Immediate choices remain controller-owned, even when the user selects twice before a snapshot.
                dirty = false;
                owner.SendAction(ActionId, new Dictionary<string, object?> { [Id] = value });
            }
        }

        private void Edited()
        {
            if (!applying)
            {
                dirty = true;
                changed();
            }

            ShowPlaceholder();
        }

        private void ShowPlaceholder()
        {
            var empty = type switch
            {
                "text" or "file" => string.IsNullOrEmpty(text?.Text),
                "textarea" when panelField => string.IsNullOrEmpty(text?.Text),
                "choice" => selection is null,
                "password" => !HasValue,
                _ => false
            };
            placeholder.Visibility = empty && placeholder.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        }

        public void ClearSecret()
        {
            if (secret is null)
                return;

            secret.Clear();
            reveal?.Clear();
            if (revealed)
                ShowSecret(false);
        }

        public void ClearDraft()
        {
            ClearSecret();
            if (!clearOnSubmit)
                return;
            text?.Clear();
            if (combo is not null || radios is not null || selector is not null)
            {
                applying = true;
                selection = null;
                SyncSelection();
                applying = false;
                ShowPlaceholder();
                changed();
            }
            dirty = true;
        }

        public void Detach()
        {
            ClearSecret();
            if (placeholder.Parent is Panel panel)
                panel.Children.Remove(placeholder);
        }
    }
}
