# HIRD Windows WPF renderer

WPF is an opt-in development preview (P594). Build the preview and a HIRD executable
with the `wpf-preview` feature using the commands below. Choose **Windows WPF** under
**Settings → Window → Renderer** and restart HIRD, or launch with `--renderer windows-wpf`.
The WPF window shares the Rust controller with Android and exchanges messages with it over
anonymous pipes.

Windows tray behavior follows **Keep running in the tray when closed**. The tray icon opens
HIRD, shows when a thread needs attention, and offers **Quit** in its menu.

To test with demo data on Windows:

```powershell
.\hird.exe --demo fleet --renderer windows-wpf --theme dark
.\hird.exe --demo fresh --renderer windows-wpf --theme dark
```

**Demo: play the story** includes the standard fleet scenarios and **Mark finished agents unread**.
Use the latter to try **Mark all as read** in the related-agents card or dock.
**Stream a reply in this thread** runs the existing scripted demo turn. Choose an idle thread for the test.

In a demo thread, use the composer to exercise Markdown styling, drop an image to see the
attachment thumbnail, and open a finished turn to reveal its tool activity and file changes.

## Build

From the repository root in Windows PowerShell with Rust and the .NET 10 SDK:

```powershell
cargo build --locked --release -p hird-app --bin hird --features wpf-preview
dotnet publish tools/wpf-preview/Hird.WpfPreview.csproj -c Release -r win-x64 --self-contained -o dist/wpf-preview/wpf
Copy-Item target/release/hird.exe dist/wpf-preview/hird.exe
```

Run the demo commands from `dist/wpf-preview` and keep its contents together. To test a
native local provider, stage the Windows HIRD daemon and its Node.js runtime alongside the
preview build as described in the [install guide](../../docs/install.md#windows-installer).
