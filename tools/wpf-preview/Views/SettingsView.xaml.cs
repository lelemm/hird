using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Media3D;
using System.Windows.Threading;

namespace Hird.WpfPreview.Views;

public partial class SettingsView : UserControl
{
    internal bool CatalogueLoading { get; private set; }
    public event Action<string, object?>? Command;

    public bool IsRecordingShortcut => capturing is not null;

    private (string Id, string Label)[] pages = [];
    private string modeShown = "hidden";
    private string activePage = "";

    private readonly Dictionary<string, Surface> surfaces = new(StringComparer.Ordinal);
    private Surface? current;
    private KeyboardRow? capturing;
    private bool closeAllowed = true;
    private bool settingPage;
    private int navigationVersion;

    public SettingsView()
    {
        InitializeComponent();
        IsVisibleChanged += (_, _) =>
        {
            if (!IsVisible)
            {
                DismissSettingsMenu();
                ClearSensitiveInputs();
            }
            else if (current?.Mode is "firstRun" or "hubRecovery")
                FocusEntrySurface();
        };
    }

    /// <summary>Applies this window's settings or onboarding section of the Rust snapshot.</summary>
    public void Render(JsonElement view)
    {
        var requestedMode = Str(view, "mode");
        if (requestedMode == "hidden")
        {
            ClearSensitiveInputs();
            return;
        }
        var mode = requestedMode switch
        {
            "firstRun" => "firstRun",
            "updateNeeded" => "updateNeeded",
            "hubRecovery" => "hubRecovery",
            _ => "settings"
        };
        var page = Str(view, "page");
        CatalogueLoading = Flag(view, "catalogLoading");
        modeShown = mode;
        closeAllowed = Flag(view, "closeAllowed", true);
        settingPage = true;
        if (mode == "settings")
        {
            var descriptors = view.Value("pages").Elements().Select(row => (Str(row, "id"), Str(row, "label"))).ToArray();
            if (!descriptors.SequenceEqual(pages))
            {
                pages = descriptors;
                Pages.Items.Clear();
                foreach (var entry in pages)
                {
                    var title = PreferenceText(entry.Label, "ui");
                    title.Name = "SettingName";
                    var row = new ListBoxItem { Content = title, Tag = entry.Id, Margin = new Thickness() };
                    row.SetResourceReference(HeightProperty, "Design.row.one");
                    row.Padding = new Thickness(Metric("row.padX") - Metric("line.hairline"), 0, 0, 0);
                    AutomationProperties.SetAutomationId(row, "settings.nav." + entry.Id);
                    AutomationProperties.SetName(row, entry.Label);
                    Pages.Items.Add(row);
                }
            }
            if (activePage != page) DismissSettingsMenu();
            activePage = page;
            Pages.SelectedIndex = Array.FindIndex(pages, entry => entry.Id == page);
            CompactPageLabel.Text = Str(view, "pageSelector");
            CompactPageValue.Text = Str(view, "title");
        }
        settingPage = false;
        UpdateSettingsNavigation(ActualWidth);

        var key = mode == "settings" ? page : mode;
        if (!surfaces.TryGetValue(key, out var next))
        {
            next = new Surface(this, mode);
            surfaces.Add(key, next);
        }

        if (mode == "settings") SetSettingsWidth(next, ActualWidth - NavigationColumn.Width.Value);
        next.Apply(view, mode == "firstRun" ? "HIRD" : Str(view, "title"));
        if (current == next)
            return;
        if (view.Value("preferences").ValueKind != JsonValueKind.Object) preferenceRows.Clear();

        if (current is not null)
        {
            current.Offset = Scroller.VerticalOffset;
            ClearSensitiveInputs();
        }
        current = next;
        SurfaceHost.Content = next.Root;
        RestoreScroll(next);
        if (IsVisible && (mode is "firstRun" or "hubRecovery"))
            FocusEntrySurface();
    }

    private void FocusEntrySurface()
    {
        Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(() =>
        {
            if (IsVisible && (current?.Mode is "firstRun" or "hubRecovery") && !IsKeyboardFocusWithin)
                Focus();
        }));
    }

    private void RestoreScroll(Surface surface)
    {
        // Apply after the new page has been measured so an old extent cannot clamp the offset.
        var version = ++navigationVersion;
        Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(() =>
        {
            if (navigationVersion == version)
                Scroller.ScrollToVerticalOffset(surface.Offset);
        }));
    }

    internal void PrepareCaptureScroll(double? offset)
    {
        if (current?.RevealInitialSection() == true || offset is not double requested) return;
        navigationVersion++;
        Scroller.ScrollToVerticalOffset(requested);
    }

    private void RevealSection(FrameworkElement section, double? bottomInset = null)
    {
        var viewport = Scroller.ViewportHeight;
        if (viewport <= 0 || section.ActualHeight <= 0 || !Scroller.IsAncestorOf(section)) return;
        var inset = Metric("space.xl");
        var top = section.TranslatePoint(new Point(), Scroller).Y - inset;
        var bottom = top + section.ActualHeight + 2 * inset;
        var delta = bottomInset is double padding ? bottom - inset + padding - viewport
            : bottom - top > viewport || top < 0 ? top : Math.Max(0, bottom - viewport);
        if (Math.Abs(delta) > 0.01)
            Scroller.ScrollToVerticalOffset(Math.Clamp(Scroller.VerticalOffset + delta, 0, Scroller.ScrollableHeight));
    }

    private void HandleScrollInput(object sender, MouseWheelEventArgs e) => navigationVersion++;

    private void CancelHiddenCapture(object sender, ScrollChangedEventArgs e)
    {
        if (capturing is { } row && !row.IsRecorderVisible(Scroller))
            StopCapture();
    }

    private void ClearSensitiveInputs()
    {
        StopCapture();
        current?.ClearSecrets();
    }

    private void CloseClicked(object sender, RoutedEventArgs e) => Emit("settings.close", null);

    private void PageChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!settingPage && Pages.SelectedItem is ListBoxItem { Tag: string id })
            Emit("settings.page", new { id });
    }

    private void Emit(string name, object? payload) => Command?.Invoke(name, payload);

    private void SendAction(string id, Dictionary<string, object?>? values = null)
    {
        if (id.Length == 0)
            return;

        if (values is { Count: > 0 })
            Emit("settings.action", new { id, values });
        else
            Emit("settings.action", new { id });
    }

    private void HandleKey(object sender, KeyEventArgs e)
    {
        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        var modifiers = Keyboard.Modifiers;
        if (key == Key.Escape && SettingsMenuLayer.Visibility == Visibility.Visible)
        {
            DismissSettingsMenu();
            e.Handled = true;
            return;
        }
        if (capturing is not null)
        {
            e.Handled = true;
            if (e.IsRepeat)
                return;
            if (key == Key.Escape && modifiers == ModifierKeys.None)
                StopCapture();
            else if ((key == Key.Back || key == Key.Delete) && modifiers == ModifierKeys.None)
                FinishCapture("", modifiers);
            else if (CanonicalKey(key, modifiers) is { } name)
                FinishCapture(name, modifiers);
            return;
        }

        if (current is null || modifiers != ModifierKeys.None || e.IsRepeat)
            return;

        var origin = e.OriginalSource as DependencyObject;
        if (Ancestor<ComboBox>(origin) is { IsDropDownOpen: true } ||
            Ancestor<MenuItem>(origin) is not null)
            return;

        if (key == Key.Enter && Ancestor<TextBox>(origin) is { AcceptsReturn: true })
            return;

        var focusedRow = current.FindRow(origin);
        if (key == Key.Enter && Ancestor<ButtonBase>(origin) is null &&
            (focusedRow is not null || current.Mode == "settings" || origin == this))
        {
            var candidate = focusedRow is null ? current.FindAction(isCancel: false) : focusedRow.FindAction(isCancel: false);
            if (candidate is not null)
            {
                e.Handled = true;
                candidate.Invoke();
            }
        }
        else if (key == Key.Escape)
        {
            var candidate = focusedRow?.FindAction(isCancel: true) ?? current.FindAction(isCancel: true);
            if (candidate is not null)
            {
                e.Handled = true;
                candidate.Invoke();
            }
            else if (current.Mode == "settings" && closeAllowed)
            {
                e.Handled = true;
                Emit("settings.close", null);
            }
            else if (current.Mode == "settings")
            {
                e.Handled = true;
            }
        }
    }

    private void HandleMouse(object sender, MouseButtonEventArgs e)
    {
        if (capturing is null || e.ChangedButton is not (MouseButton.XButton1 or MouseButton.XButton2))
            return;

        e.Handled = true;
        FinishCapture(e.ChangedButton == MouseButton.XButton1 ? "MouseBack" : "MouseForward", ModifierKeys.None);
    }

    private void StartCapture(KeyboardRow field)
    {
        if (capturing == field)
        {
            StopCapture();
            return;
        }

        StopCapture();
        capturing = field;
        field.SetRecording(true);
    }

    private void StopCapture()
    {
        var field = capturing;
        capturing = null;
        field?.SetRecording(false);
    }

    private void FinishCapture(string key, ModifierKeys modifiers)
    {
        if (capturing is not { } field)
            return;

        StopCapture();
        SendAction("keys.record/" + field.Id, new Dictionary<string, object?>
        {
            ["key"] = key,
            ["ctrl"] = modifiers.HasFlag(ModifierKeys.Control),
            ["alt"] = modifiers.HasFlag(ModifierKeys.Alt),
            ["shift"] = modifiers.HasFlag(ModifierKeys.Shift),
            ["command"] = modifiers.HasFlag(ModifierKeys.Windows)
        });
    }

    internal static string? CanonicalKey(Key key, ModifierKeys modifiers)
    {
        if (key is >= Key.A and <= Key.Z or >= Key.F1 and <= Key.F24)
            return key.ToString();
        if (key is >= Key.D0 and <= Key.D9)
            return ((int)key - (int)Key.D0).ToString(System.Globalization.CultureInfo.InvariantCulture);
        if (key is >= Key.NumPad0 and <= Key.NumPad9)
            return ((int)key - (int)Key.NumPad0).ToString(System.Globalization.CultureInfo.InvariantCulture);

        return key switch
        {
            Key.Escape => "Escape",
            Key.Back => "Backspace",
            Key.Return => "Enter",
            Key.Tab => "Tab",
            Key.Space => "Space",
            Key.Insert => "Insert",
            Key.Delete => "Delete",
            Key.Home => "Home",
            Key.End => "End",
            Key.Prior => "PageUp",
            Key.Next => "PageDown",
            Key.Left or Key.Right or Key.Up or Key.Down => key.ToString(),
            Key.OemPlus => modifiers.HasFlag(ModifierKeys.Shift) ? "Plus" : "Equals",
            Key.Add => "Plus",
            Key.OemMinus or Key.Subtract => "Minus",
            Key.OemComma => "Comma",
            Key.OemPeriod or Key.Decimal => "Period",
            Key.OemQuestion or Key.Divide => "Slash",
            Key.OemPipe or Key.OemBackslash => "Backslash",
            Key.OemSemicolon => modifiers.HasFlag(ModifierKeys.Shift) ? "Colon" : "Semicolon",
            Key.OemQuotes => "Quote",
            Key.OemTilde => "Backtick",
            Key.OemOpenBrackets => "OpenBracket",
            Key.OemCloseBrackets => "CloseBracket",
            _ => null
        };
    }

    private Brush BrushFor(string name) => (Brush)FindResource(name);

    private Brush Tone(string tone) => BrushFor(tone switch
    {
        "error" => "HirdFailure",
        "success" => "HirdSuccess",
        "warning" => "HirdWarning",
        "accent" => "HirdLink",
        _ => "HirdMuted"
    });

    private static T? Ancestor<T>(DependencyObject? element) where T : DependencyObject
    {
        while (element is not null)
        {
            if (element is T match)
                return match;
            element = element is Visual or Visual3D
                ? VisualTreeHelper.GetParent(element)
                : LogicalTreeHelper.GetParent(element);
        }

        return null;
    }


    private static JsonElement Prop(JsonElement json, string property) =>
        json.ValueKind == JsonValueKind.Object && json.TryGetProperty(property, out var value) ? value : default;

    private static string Str(JsonElement json, string property, string fallback = "")
    {
        var value = Prop(json, property);
        return value.ValueKind switch
        {
            JsonValueKind.String => value.GetString() ?? fallback,
            JsonValueKind.Number => value.GetRawText(),
            _ => fallback
        };
    }

    private static bool Flag(JsonElement json, string property, bool fallback = false) =>
        Prop(json, property).ValueKind switch
        {
            JsonValueKind.True => true,
            JsonValueKind.False => false,
            _ => fallback
        };

    private static IEnumerable<JsonElement> Items(JsonElement json, string property)
    {
        var array = Prop(json, property);
        if (array.ValueKind == JsonValueKind.Array)
            foreach (var item in array.EnumerateArray())
                if (item.ValueKind == JsonValueKind.Object)
                    yield return item;
    }

    private static void Say(TextBlock block, string text)
    {
        if (block.Text != text)
            block.Text = text;
        block.Visibility = text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    }

    private static void Describe(FrameworkElement control, string description)
    {
        control.ToolTip = description.Length == 0 ? null : description;
        ToolTipService.SetShowOnDisabled(control, true);
        if (AutomationProperties.GetHelpText(control) != description)
            AutomationProperties.SetHelpText(control, description);
    }

    private static void Arrange<T>(
        Panel panel, Dictionary<string, T> saved, IEnumerable<JsonElement> items,
        Func<JsonElement, string> idOf, Func<JsonElement, T> create, Action<T, JsonElement> apply,
        Func<T, UIElement> element, Action<T>? remove = null)
    {
        var index = 0;
        var present = new HashSet<string>(StringComparer.Ordinal);
        foreach (var item in items)
        {
            var id = idOf(item);
            if (id.Length == 0)
                id = index.ToString(System.Globalization.CultureInfo.InvariantCulture);
            if (!present.Add(id))
                continue;
            if (!saved.TryGetValue(id, out var child))
            {
                child = create(item);
                saved.Add(id, child);
            }

            apply(child, item);
            var control = element(child);
            if (index >= panel.Children.Count || panel.Children[index] != control)
            {
                if (panel.Children.Contains(control))
                {
                    var focus = Keyboard.FocusedElement;
                    var focusedHere = control.IsKeyboardFocusWithin;
                    panel.Children.Remove(control);
                    panel.Children.Insert(index, control);
                    if (focusedHere && focus is UIElement input)
                        input.Focus();
                }
                else
                {
                    panel.Children.Insert(index, control);
                }
            }

            index++;
        }

        foreach (var id in saved.Keys.Where(id => !present.Contains(id)).ToArray())
        {
            var child = saved[id];
            remove?.Invoke(child);
            panel.Children.Remove(element(child));
            saved.Remove(id);
        }
    }
}
