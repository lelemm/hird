# YAAC Windows WPF renderer

WPF is an opt-in development preview (P594). Build the preview and a YAAC executable
with the `wpf-preview` feature using the commands below. Choose **Windows WPF** under
**Settings → Window → Renderer** and restart YAAC, or launch with `--renderer windows-wpf`.
The WPF window shares the Rust controller with Android and exchanges messages with it over
anonymous pipes.

Windows tray behavior follows **Keep running in the tray when closed**. The tray icon opens
YAAC, shows when a thread needs attention, and offers **Quit** in its menu.

To test with demo data on Windows:

```powershell
.\yaac.exe --demo fleet --renderer windows-wpf --theme dark
.\yaac.exe --demo fresh --renderer windows-wpf --theme dark
```

**Demo: play the story** includes the standard fleet scenarios and **Mark finished agents unread**.
Use the latter to try **Mark all as read** in the related-agents card or dock.
**Stream a reply in this thread** runs the existing scripted demo turn. Choose an idle thread for the test.

In a demo thread, use the composer to exercise Markdown styling, drop an image to see the
attachment thumbnail, and open a finished turn to reveal its tool activity and file changes.

## Build

From the repository root in Windows PowerShell with Rust and the .NET 10 SDK:

```powershell
cargo build --locked --release -p yaac-app --bin yaac --features wpf-preview
dotnet publish tools/wpf-preview/Yaac.WpfPreview.csproj -c Release -r win-x64 --self-contained -o dist/wpf-preview/wpf
Copy-Item target/release/yaac.exe dist/wpf-preview/yaac.exe
```

Run the demo commands from `dist/wpf-preview` and keep its contents together. To test a
native local provider, stage the Windows YAAC daemon and its Node.js runtime alongside the
preview build as described in the [install guide](../../docs/install.md#windows-installer).
