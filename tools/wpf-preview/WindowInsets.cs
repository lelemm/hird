using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Interop;

namespace Yaac.WpfPreview;

internal static class WindowInsets
{
    // WindowChrome extends the client area over the invisible resize frame when maximized.
    // Use monitor and client coordinates so the inset also follows per-monitor DPI and taskbar placement.
    internal static Thickness ForMaximized(Window window)
    {
        if (PresentationSource.FromVisual(window) is not HwndSource source || source.CompositionTarget is null)
            return new Thickness();
        var monitor = MonitorFromWindow(source.Handle, 2);
        var info = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
        var origin = new NativePoint();
        if (monitor == IntPtr.Zero || !GetMonitorInfo(monitor, ref info)
            || !GetClientRect(source.Handle, out var client) || !ClientToScreen(source.Handle, ref origin))
            return new Thickness();

        var transform = source.CompositionTarget.TransformFromDevice;
        return new Thickness(
            Math.Max(0, info.Work.Left - origin.X) * transform.M11,
            Math.Max(0, info.Work.Top - origin.Y) * transform.M22,
            Math.Max(0, origin.X + client.Right - info.Work.Right) * transform.M11,
            Math.Max(0, origin.Y + client.Bottom - info.Work.Bottom) * transform.M22);
    }

    internal readonly record struct Frame(int Left, int Top, int Width, int Height);
    internal readonly record struct Measurement(Frame Work, Frame Frame, Frame Outer, double Dpi,
        int InsetWidth, int InsetHeight, int HiddenWidth, int HiddenHeight);

    internal static Measurement? Measure(Window window)
    {
        if (PresentationSource.FromVisual(window) is not HwndSource source || source.CompositionTarget is null)
            return null;
        var monitor = MonitorFromWindow(source.Handle, 2);
        var info = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
        if (monitor == IntPtr.Zero || !GetMonitorInfo(monitor, ref info)
            || !GetWindowRect(source.Handle, out var outer) || !GetClientRect(source.Handle, out var client))
            return null;
        const uint extendedFrameBounds = 9;
        var visible = DwmGetWindowAttribute(source.Handle, extendedFrameBounds, out var frame, Marshal.SizeOf<NativeRect>()) == 0
            ? frame : outer;
        var work = Rect(info.Work);
        var native = Rect(outer);
        var drawn = Rect(visible);
        var area = Rect(client);
        var dpi = source.CompositionTarget.TransformToDevice.M11;
        return new Measurement(work, drawn, native, dpi,
            Math.Max(0, drawn.Width - area.Width), Math.Max(0, drawn.Height - area.Height),
            Math.Max(0, native.Width - drawn.Width), Math.Max(0, native.Height - drawn.Height));
    }

    internal static void Apply(Window window, Measurement previous, Frame requested)
    {
        if (PresentationSource.FromVisual(window) is not HwndSource source || previous.Frame == requested) return;
        const uint noZOrder = 0x4;
        const uint noActivate = 0x10;
        SetWindowPos(source.Handle, IntPtr.Zero, requested.Left + previous.Outer.Left - previous.Frame.Left,
            requested.Top + previous.Outer.Top - previous.Frame.Top, requested.Width + previous.HiddenWidth,
            requested.Height + previous.HiddenHeight, noZOrder | noActivate);
    }

    private static Frame Rect(NativeRect rect) => new(rect.Left, rect.Top, rect.Right - rect.Left, rect.Bottom - rect.Top);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetWindowRect(IntPtr window, out NativeRect rect);

    [DllImport("dwmapi.dll")]
    private static extern int DwmGetWindowAttribute(IntPtr window, uint attribute, out NativeRect rect, int size);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetWindowPos(IntPtr window, IntPtr order, int x, int y, int width, int height, uint flags);

    [StructLayout(LayoutKind.Sequential)]
    private struct NativePoint { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    private struct NativeRect { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo { public int Size; public NativeRect Screen, Work; public uint Flags; }

    [DllImport("user32.dll")]
    private static extern IntPtr MonitorFromWindow(IntPtr window, uint flags);

    [DllImport("user32.dll", EntryPoint = "GetMonitorInfoW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetMonitorInfo(IntPtr monitor, ref MonitorInfo info);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetClientRect(IntPtr window, out NativeRect rect);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ClientToScreen(IntPtr window, ref NativePoint point);
}
