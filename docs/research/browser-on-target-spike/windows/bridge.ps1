# Starts a Chromium browser with DevTools on two anonymous pipes and relays them to stdin/stdout.
# Nothing is installed and no port is opened; the relay is compiled in memory by PowerShell's Add-Type.
param([string]$exe, [string]$mode)
$extra = $args
Add-Type -TypeDefinition @"
using System; using System.IO; using System.IO.Pipes; using System.Threading; using System.Diagnostics;
public static class Relay {
  static void Copy(Stream a, Stream b, string tag) { var buf = new byte[65536]; int n; try { while ((n = a.Read(buf, 0, buf.Length)) > 0) { Console.Error.WriteLine(tag + " " + n); b.Write(buf, 0, n); b.Flush(); } Console.Error.WriteLine(tag + " EOF"); } catch (Exception e) { Console.Error.WriteLine(tag + " ERR " + e.Message); } }
  public static int Run(string exe, string args) {
    var toB = new AnonymousPipeServerStream(PipeDirection.Out, HandleInheritability.Inheritable);
    var fromB = new AnonymousPipeServerStream(PipeDirection.In, HandleInheritability.Inheritable);
    var psi = new ProcessStartInfo(exe, "--remote-debugging-io-pipes=" + toB.GetClientHandleAsString() + "," + fromB.GetClientHandleAsString() + " --remote-debugging-pipe " + args);
    psi.UseShellExecute = false;
    var p = Process.Start(psi);
    toB.DisposeLocalCopyOfClientHandle(); fromB.DisposeLocalCopyOfClientHandle();
    Console.Error.WriteLine("bridge: started pid " + p.Id);
    var stdin = Console.OpenStandardInput(); var stdout = Console.OpenStandardOutput();
    var t1 = new Thread(() => Copy(stdin, toB, "in")); var t2 = new Thread(() => Copy(fromB, stdout, "out"));
    t1.IsBackground = true; t2.IsBackground = true; t1.Start(); t2.Start();
    while (t1.IsAlive && t2.IsAlive) Thread.Sleep(100);
    try { p.Kill(); } catch {}
    return 0;
  }
}
"@
[Relay]::Run($exe, ($extra -join ' ')) | Out-Null
