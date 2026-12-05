using System.Text.Json;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Threading;

namespace Hird.WpfPreview;

public partial class MainWindow
{
    private DispatcherTimer? geometryTimer;
    private WindowInsets.Measurement? sentGeometry;
    private ulong geometryRequest;

    private void InitializeWindowGeometry()
    {
        SourceInitialized += (_, _) =>
        {
            if (PresentationSource.FromVisual(this) is HwndSource source)
                source.AddHook(GeometryMessage);
            QueueWindowGeometry();
        };
        StateChanged += (_, _) =>
        {
            sentGeometry = null;
            QueueWindowGeometry();
        };
        LocationChanged += (_, _) => QueueWindowGeometry();
        SizeChanged += (_, _) => QueueWindowGeometry();
        DpiChanged += (_, _) => QueueWindowGeometry();
        Closed += (_, _) => geometryTimer?.Stop();
    }

    private IntPtr GeometryMessage(IntPtr hwnd, int message, IntPtr wparam, IntPtr lparam, ref bool handled)
    {
        const int workAreaChanged = 0x001A;
        const int displayChanged = 0x007E;
        const int exitSizeMove = 0x0232;
        if (message is workAreaChanged or displayChanged or exitSizeMove) QueueWindowGeometry();
        return IntPtr.Zero;
    }

    private void QueueWindowGeometry()
    {
        if (captureFile is not null || controller is null || WindowState == WindowState.Minimized) return;
        if (geometryTimer is null)
        {
            geometryTimer = new DispatcherTimer(DispatcherPriority.Background, Dispatcher)
            {
                Interval = TimeSpan.FromMilliseconds(100),
            };
            geometryTimer.Tick += (_, _) =>
            {
                geometryTimer.Stop();
                ReportWindowGeometry();
            };
        }
        geometryTimer.Stop();
        geometryTimer.Start();
    }

    private void ReportWindowGeometry()
    {
        if (WindowInsets.Measure(this) is not { } measurement || sentGeometry == measurement) return;
        sentGeometry = measurement;
        Send("shell.windowGeometry", new
        {
            request = ++geometryRequest, dpi = measurement.Dpi,
            work = WireFrame(measurement.Work), frame = WireFrame(measurement.Frame),
            insetWidth = measurement.InsetWidth, insetHeight = measurement.InsetHeight,
        });

        static object WireFrame(WindowInsets.Frame frame) => new
        {
            left = frame.Left, top = frame.Top, width = frame.Width, height = frame.Height,
        };
    }

    private void ApplyWindowGeometry(JsonElement geometry)
    {
        if (geometry.GetProperty("request").GetUInt64() != geometryRequest
            || sentGeometry is not { } original || WindowInsets.Measure(this) != original)
            return;
        var minimum = geometry.GetProperty("minimumClient");
        MinWidth = (minimum[0].GetDouble() + original.InsetWidth + original.HiddenWidth) / original.Dpi;
        MinHeight = (minimum[1].GetDouble() + original.InsetHeight + original.HiddenHeight) / original.Dpi;
        if (WindowState != WindowState.Normal) return;
        var frame = geometry.GetProperty("frame");
        int Coordinate(string name) => (int)Math.Round(frame.GetProperty(name).GetDouble());
        WindowInsets.Apply(this, original, new WindowInsets.Frame(
            Coordinate("left"), Coordinate("top"), Coordinate("width"), Coordinate("height")));
    }
}
