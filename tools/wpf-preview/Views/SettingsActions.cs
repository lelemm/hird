using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Data;

namespace Yaac.WpfPreview.Views;

public partial class SettingsView
{
    private sealed class ActionControl
    {
        private bool explicitActivation;
        private readonly SettingsView owner;
        private readonly Action<ActionControl, bool?, Dictionary<string, object?>> invoke;
        private readonly Dictionary<string, MenuEntry> children = new(StringComparer.Ordinal);
        private JsonElement initialValues;
        private ButtonBase control = null!;
        private string? kind;
        private bool enabled;
        private bool applicable = true;
        private bool checkedValue;
        private string detail = "";
        private string copyText = "";
        private string plainLabel = "";
        private string keyHint = "";

        public ContentControl Root { get; } = new()
        {
            Margin = new Thickness(0, 2, 6, 4),
            VerticalAlignment = VerticalAlignment.Center,
            Focusable = false
        };

        public string Id { get; private set; } = "";
        public string Slot { get; private set; } = "";
        public string VisibleLabel { get; private set; } = "";
        public bool Default { get; private set; }
        public bool Cancel { get; private set; }
        public bool Submit { get; private set; }
        public bool Clear { get; private set; }
        public string CopyField { get; private set; } = "";

        public ActionControl(SettingsView owner, Action<ActionControl, bool?, Dictionary<string, object?>> invoke)
        {
            this.owner = owner;
            this.invoke = invoke;
        }

        public void Apply(JsonElement action)
        {
            Id = Str(action, "id");
            explicitActivation = Flag(action, "explicit");
            Slot = Str(action, "slot");
            Default = Flag(action, "default");
            Cancel = Flag(action, "cancel");
            Submit = Flag(action, "submit");
            Clear = Flag(action, "clear");
            enabled = Id.Length > 0 && Flag(action, "enabled");
            checkedValue = Flag(action, "checked");
            initialValues = SnapshotValues(action);
            copyText = Str(action, "text");
            CopyField = Str(action, "copyField");
            var label = Str(action, "label", Id);
            plainLabel = label;
            detail = Str(action, "detail");
            var newKind = Str(action, "kind");
            if (Items(action, "children").Any())
                newKind = "menu";

            if (kind != newKind)
                Create(newKind);

            if (control is ToggleButton toggle && toggle.IsChecked != checkedValue)
                toggle.IsChecked = checkedValue;
            var hint = Str(action, "keyHint");
            keyHint = hint;
            var text = kind == "menu" ? label + "  ▾" : label;
            if (hint.Length > 0) text += "  " + hint;
            VisibleLabel = text;
            var anchor = Str(action, "anchor");
            object? content = Flag(action, "iconOnly") ? null : text;
            if (anchor.Length > 0 && control is Button && content is string value)
            {
                var caption = control.Content as TextBlock ?? new TextBlock { Name = "SettingName" };
                caption.Text = value;
                caption.SetResourceReference(TextBlock.FontSizeProperty, "Design.type.ui.size");
                content = caption;
            }
            if (!Equals(control.Content, content))
                control.Content = content;

            AutomationProperties.SetAutomationId(control, anchor);
            if (anchor.Length > 0)
            {
                var switchOnly = kind == "toggle" && content is null;
                var inset = 2 * Metric("space.xs");
                control.Height = switchOnly ? Metric("control.toggleH") + inset : Metric("control.height");
                control.MinHeight = control.Height;
                if (switchOnly)
                {
                    control.Width = Metric("control.toggleW") + inset;
                    Root.Margin = new Thickness(0, 0, -Metric("space.xs"), 0);
                }
                else
                {
                    Root.Margin = new Thickness();
                    control.Padding = new Thickness(Metric("control.padX"), 0, Metric("control.padX"), 0);
                    control.FontSize = Metric("type.ui.size");
                }
            }
            if (kind == "disclosure")
            {
                var body = new DockPanel();
                var verb = PreferenceText(label, "ui");
                DockPanel.SetDock(verb, Dock.Right);
                body.Children.Add(verb);
                var caption = PreferenceText(Str(action, "disclosureLabel"), "ui");
                caption.Name = "SettingName";
                body.Children.Add(caption);
                control.Content = body;
                control.HorizontalContentAlignment = HorizontalAlignment.Stretch;
                control.Padding = new Thickness(Metric("space.s"), 0, Metric("space.s"), 0);
                Root.HorizontalContentAlignment = HorizontalAlignment.Stretch;
                Root.SetBinding(FrameworkElement.WidthProperty, new Binding(nameof(FrameworkElement.ActualWidth))
                {
                    RelativeSource = new RelativeSource(RelativeSourceMode.FindAncestor, typeof(WrapPanel), 1),
                });
            }
            AutomationProperties.SetName(control, Str(action, "accessName", label));
            Describe(control, detail);
            if (control.ContextMenu is { } menu)
                SyncMenu(menu.Items, children, Items(action, "children"), owner.SendAction);

            Validate(applicable);
        }

        public UIElement FormFocusTarget => control;

        public void UseSettingsPanelPrimary()
        {
            if (kind != "primary") return;
            ((Button)control).Style = (Style)owner.FindResource("YaacSettingsPanelPrimary");
            if (control.Content is TextBlock caption)
                caption.ClearValue(TextBlock.ForegroundProperty);
        }

        public void AlignProviderFormButton()
        {
            var label = PreferenceText(plainLabel, "ui");
            label.Name = "SettingName";
            label.FontWeight = kind == "primary" ? FontWeights.Bold : FontWeights.Normal;
            control.Content = label;
            UseSettingsPanelPrimary();
            var inset = Metric("settings.providerForm.actionPadX");
            control.Padding = new Thickness(inset, 0, inset, 0);
            Root.Margin = new Thickness(0, 0, Metric("settings.providerForm.actionSpacing"), 0);
        }

        public void SetFormButtonGeometry(double trailingGap, bool panel = false)
        {
            var bold = kind == "primary";
            var label = PreferenceText(plainLabel, "ui");
            label.Name = "SettingName";
            label.FontWeight = bold ? FontWeights.Bold : FontWeights.Normal;
            if (panel && bold)
            {
                UseSettingsPanelPrimary();
                label.ClearValue(TextBlock.ForegroundProperty);
            }
            var width = owner.SettingsTextWidth(plainLabel, "ui", bold) + 2 * Metric("control.padX");
            if (keyHint.Length == 0)
                control.Content = label;
            else
            {
                var hint = PreferenceText(keyHint, "caption");
                if (panel && bold) hint.ClearValue(TextBlock.ForegroundProperty);
                var hintWidth = owner.SettingsTextWidth(keyHint, "caption");
                if (keyHint == "Enter")
                {
                    hint.FontFamily = YaacFonts.Icons;
                    hint.SetResourceReference(TextBlock.TextProperty, "Design.icons.return");
                    hintWidth = Metric("type.caption.size");
                    hint.Width = hintWidth;
                }
                hint.Margin = new Thickness(Metric("row.gap"), 0, 0, 0);
                hint.VerticalAlignment = label.VerticalAlignment = VerticalAlignment.Center;
                hint.FontWeight = FontWeights.Normal;
                var text = new StackPanel { Orientation = Orientation.Horizontal };
                text.Children.Add(label);
                text.Children.Add(hint);
                control.Content = text;
                width += Metric("row.gap") + hintWidth;
                AutomationProperties.SetAcceleratorKey(control, keyHint);
            }
            Root.Width = Math.Ceiling(width);
            Root.Margin = new Thickness(0, 0, trailingGap, 0);
        }

        private void Create(string newKind)
        {
            kind = newKind;
            children.Clear();
            if (kind == "toggle")
            {
                control = new CheckBox
                {
                    Style = (Style)owner.FindResource("YaacSwitch"),
                    VerticalContentAlignment = VerticalAlignment.Center,
                    MinHeight = 28
                };
            }
            else
            {
                var button = new Button { Padding = new Thickness(10, 4, 10, 4), MinHeight = 28 };
                if (kind == "primary")
                    button.Style = (Style)owner.FindResource("YaacPrimaryButton");
                else if (kind is "quiet" or "danger" or "disclosure")
                {
                    button.Style = (Style)owner.FindResource("YaacQuietButton");
                    if (kind == "danger") button.SetResourceReference(Control.ForegroundProperty, "YaacFailure");
                }
                else if (kind == "link")
                    button.Style = (Style)owner.FindResource("YaacLinkButton");
                else if (kind == "menu")
                {
                    button.ContextMenu = DropdownPlacement.CreateMenu(button);
                }

                control = button;
            }

            control.PreviewKeyDown += (_, args) =>
            {
                var key = args.Key == System.Windows.Input.Key.System ? args.SystemKey : args.Key;
                if (explicitActivation && key == System.Windows.Input.Key.Enter)
                    args.Handled = true;
            };
            control.Click += (_, _) => Activate();
            Root.Content = control;
        }

        public void Validate(bool valid)
        {
            applicable = valid;
            Root.IsEnabled = enabled && valid;
        }

        public void Invoke()
        {
            if (!Root.IsEnabled)
                return;
            if (control is ToggleButton toggle)
                toggle.IsChecked = !checkedValue;
            Activate();
        }

        private void Activate()
        {
            if (!Root.IsEnabled)
                return;
            if (control.ContextMenu is { } menu)
            {
                menu.IsOpen = true;
                return;
            }

            if (kind == "copy" && copyText.Length > 0)
            {
                try
                {
                    Clipboard.SetText(copyText);
                }
                catch (System.Runtime.InteropServices.ExternalException)
                {
                    owner.SendAction(Id, ReadValues(initialValues));
                }
                return;
            }

            var check = control is ToggleButton toggle ? toggle.IsChecked : null;
            invoke(this, check, ReadValues(initialValues));
        }
    }

    private sealed class MenuEntry
    {
        private readonly Action<string, Dictionary<string, object?>?> send;
        private readonly Dictionary<string, MenuEntry> children = new(StringComparer.Ordinal);
        private string id = "";
        private JsonElement values;

        public MenuItem Root { get; } = new();

        public MenuEntry(Action<string, Dictionary<string, object?>?> send)
        {
            this.send = send;
            Root.Click += (_, args) =>
            {
                if (args.Source != Root || Root.HasItems || !Root.IsEnabled)
                    return;
                var payload = ReadValues(values);
                if (Root.IsCheckable)
                    payload["checked"] = Root.IsChecked;
                this.send(id, payload);
                args.Handled = true;
            };
        }

        public void Apply(JsonElement item)
        {
            id = Str(item, "id");
            var label = Str(item, "label", id);
            Root.IsEnabled = id.Length > 0 && Flag(item, "enabled");
            var check = Prop(item, "checked");
            Root.IsCheckable = check.ValueKind is JsonValueKind.True or JsonValueKind.False;
            Root.IsChecked = check.ValueKind == JsonValueKind.True;
            if (!Equals(Root.Header, label))
                Root.Header = label;
            values = SnapshotValues(item);
            Describe(Root, Str(item, "detail"));
            SyncMenu(Root.Items, children, Items(item, "children"), send);
        }
    }

    private static JsonElement SnapshotValues(JsonElement json)
    {
        var values = Prop(json, "values");
        return values.ValueKind == JsonValueKind.Object ? values.Clone() : default;
    }

    private static Dictionary<string, object?> ReadValues(JsonElement json)
    {
        var values = new Dictionary<string, object?>(StringComparer.Ordinal);
        if (json.ValueKind == JsonValueKind.Object)
            foreach (var pair in json.EnumerateObject())
                values[pair.Name] = pair.Value.Clone();
        return values;
    }

    private static void SyncMenu(ItemCollection host, Dictionary<string, MenuEntry> saved,
        IEnumerable<JsonElement> items, Action<string, Dictionary<string, object?>?> send)
    {
        var present = new HashSet<string>(StringComparer.Ordinal);
        var index = 0;
        foreach (var item in items)
        {
            var id = Str(item, "id");
            if (id.Length == 0 || !present.Add(id))
                continue;
            if (!saved.TryGetValue(id, out var entry))
            {
                entry = new MenuEntry(send);
                saved.Add(id, entry);
            }

            entry.Apply(item);
            if (index >= host.Count || host[index] != entry.Root)
            {
                if (host.Contains(entry.Root))
                    host.Remove(entry.Root);
                host.Insert(index, entry.Root);
            }
            index++;
        }

        foreach (var id in saved.Keys.Where(id => !present.Contains(id)).ToArray())
        {
            host.Remove(saved[id].Root);
            saved.Remove(id);
        }
    }
}
