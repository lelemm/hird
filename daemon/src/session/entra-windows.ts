// P693. Windows PowerShell only, including from WSL. No PATH search, script file,
// execution policy override, debug port or persistent browser profile.
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { release } from "node:os";
import { win32 } from "node:path";
import { passkeyScript, PASSKEY_NOTICE } from "../browser/passkeys.js";
import { RpcError } from "../protocol/rpc.js";

export function powershellPath(platform = process.platform, kernel = release(), root = process.env.SystemRoot): string | undefined {
  const exe = "System32/WindowsPowerShell/v1.0/powershell.exe";
  if (platform === "win32" && root && /^[a-z]:\\/i.test(root)) return win32.join(root, exe);
  if (platform === "linux" && /microsoft/i.test(kernel)) return "/mnt/c/Windows/" + exe;
}

const unavailable = (reason: string) => new RpcError("entra_not_eligible", reason, { reason });
const blocked = (reason: string) => new RpcError("entra_policy_blocked", reason, { reason });
export const cancelled = () => new RpcError("entra_cancelled", "Entra sign-in was cancelled.");

// -Command - parses one statement at a time. Use one block with a terminating
// empty line. Nothing from stderr or unexpected stdout goes into RPC errors.
async function run(script: string, timeout: number, signal?: AbortSignal): Promise<string> {
  const exe = powershellPath();
  if (!exe) throw unavailable("Windows or WSL with Windows interop is required.");
  signal?.throwIfAborted();
  return new Promise((resolve, reject) => {
    const child = spawn(exe, ["-NoProfile", "-Sta", "-NonInteractive", "-Command", "-"], {
      windowsHide: true, stdio: ["pipe", "pipe", "ignore"], timeout, signal,
    });
    let output = "";
    child.stdout.setEncoding("utf8").on("data", (part: string) => {
      if (output.length < 65536) output += part;
      else child.kill();
    });
    child.stdin.on("error", () => {}); // early PowerShell exit; close handles the failure
    let failedToStart = false;
    child.on("error", () => { failedToStart = true; });
    child.on("close", (code) => {
      if (signal?.aborted) reject(cancelled());
      else if (failedToStart) reject(unavailable("Windows PowerShell could not start."));
      else if (code !== 0 || !output.trim()) reject(blocked("Windows PowerShell could not complete the request."));
      else if (output.trim() === "policy") reject(blocked("PowerShell requires Full Language mode for Entra sign-in."));
      else resolve(output.trim());
    });
    child.stdin.end(script);
  });
}

function block(body: string): string {
  return `& {
$ErrorActionPreference = 'Stop'
if ($ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage') { 'policy'; return }
${body.trim()}
}\n\n`;
}

export const probeScript = block(String.raw`
$key = 'Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
$runtime = $false
$machine = if ([Environment]::Is64BitProcess) { 'HKLM:\Software\WOW6432Node' } else { 'HKLM:\Software' }
foreach ($base in $machine,'HKCU:\Software') {
    $pv = Get-ItemPropertyValue -LiteralPath "$base\$key" -Name pv -ErrorAction SilentlyContinue
    if ($pv -and $pv -ne '0.0.0.0') { $runtime = $true }
}
if ($runtime) { 'ready' } else { 'missing' }
`);

export function eligibility(result: string): true | RpcError {
  return result === "ready" ? true : blocked("The WebView2 runtime is missing.");
}

let cached: Promise<true | RpcError> | undefined;
export function entraSupport(): Promise<true | RpcError> {
  return cached ??= run(probeScript, 5000).then(eligibility)
    .catch(e => e instanceof RpcError ? e : unavailable("Could not check Entra sign-in support."));
}

// Diagnostic only. A missing or slow dsregcmd must never disable sign-in or
// hold up the initialize handshake. Capture only the join line from /status.
export const joinScript = block(String.raw`
& "$env:SystemRoot\System32\dsregcmd.exe" /status | Select-String '^\s*AzureAdJoined\s*:' | ForEach-Object { $_.Line }
`);

export function azureAdJoined(status: string): boolean | undefined {
  const lines = status.split(/\r?\n/).filter(line => /^\s*AzureAdJoined\s*:/i.test(line));
  if (lines.length !== 1) return undefined;
  const answer = /^\s*AzureAdJoined\s*:\s*(YES|NO)\s*$/i.exec(lines[0]);
  return answer ? answer[1].toUpperCase() === "YES" : undefined;
}

let joinState: Promise<boolean | undefined> | undefined;
export function entraJoined(): Promise<boolean | undefined> {
  return joinState ??= run(joinScript, 5000).then(azureAdJoined).catch(() => undefined);
}

// NuGet flat container. Pin the archive before reading it, then verify the
// three selected entries on every load, including cache hits.
export const SDK = {
  version: "1.0.4370.26",
  sha256: "1c0dacac84b70109b3fd42f90c53a0ba942abc3a87590d7a4e0ccd86e4a06cf4",
  files: {
    "lib/net462/Microsoft.Web.WebView2.Core.dll": "43319abb99f77a74cc7e05c987e8e3dc9029bfd95bb2bbb9eef61c4976998313",
    "lib/net462/Microsoft.Web.WebView2.WinForms.dll": "ad7fa76950f997368c17e8cc83cbaa2e75f8f9b4e66ad793ced7db82cb66caec",
  },
  loaders: {
    ARM64: { path: "runtimes/win-arm64/native/WebView2Loader.dll", hash: "048df2f5366a771b8b358be6d0180b7f663f0c5fcc5ab61b5c78888e97408d13" },
    x86: { path: "runtimes/win-x86/native/WebView2Loader.dll", hash: "1e6a7d2b10b407073e2f8a9d984e1148d31587e6a9e4617c4148e3d4217e9f61" },
    AMD64: { path: "runtimes/win-x64/native/WebView2Loader.dll", hash: "37996d81f0f3a13e93549f74f722fce25d70b00e93e4a470c34b75d7231bfd1d" },
  },
};

const paths = String.raw`
$root = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'HIRD'
$cache = Join-Path $root 'webview2-sdk'
$profiles = Join-Path $root 'entra-signin'
`;

export const removeScript = block(paths + String.raw`
foreach ($dir in $cache,$profiles) {
    if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Force -Recurse }
}
'removed'
`);

export async function removeSignInFiles(): Promise<void> {
  if (await run(removeScript, 30000) !== "removed") throw blocked("Could not remove sign-in files.");
}

const loadSdk = String.raw`
$loader = $config.sdk.loaders.psobject.Properties[$env:PROCESSOR_ARCHITECTURE].Value
if (!$loader) { throw 'loader' }
$config.sdk.files | Add-Member -NotePropertyName $loader.path -NotePropertyValue $loader.hash
function Test-Sdk {
    foreach ($file in $config.sdk.files.psobject.Properties) {
        $path = Join-Path $dir ([IO.Path]::GetFileName($file.Name))
        if (!(Test-Path -LiteralPath $path) -or (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $file.Value) { return $false }
    }
    return $true
}
$version = $config.sdk.version
$dir = Join-Path $cache $version
if (!(Test-Sdk)) {
    Add-Type -AssemblyName System.Net.Http,System.IO.Compression
    $http = [Net.Http.HttpClient]::new()
    try {
        $http.Timeout = [TimeSpan]::FromSeconds(40)
        $http.MaxResponseContentBufferSize = 32MB
        $url = "https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/$version/microsoft.web.webview2.$version.nupkg"
        $bytes = $http.GetByteArrayAsync($url).GetAwaiter().GetResult()
    } finally { $http.Dispose() }
    $stage = 'hash'
    $stream = [IO.MemoryStream]::new($bytes)
    if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $config.sdk.sha256) { throw 'hash' }
    $stream.Position = 0
    $zip = [IO.Compression.ZipArchive]::new($stream)
    try {
        [void][IO.Directory]::CreateDirectory($dir)
        foreach ($file in $config.sdk.files.psobject.Properties) {
            $entry = $zip.GetEntry($file.Name)
            $out = Join-Path $dir ([IO.Path]::GetFileName($file.Name))
            $src = $entry.Open()
            try {
                $dst = [IO.File]::Create($out)
                try { $src.CopyTo($dst) } finally { $dst.Dispose() }
            } finally { $src.Dispose() }
        }
    } finally { $zip.Dispose() }
    if (!(Test-Sdk)) { throw 'hash' }
}
$stage = 'assemblies'
Add-Type -AssemblyName System.Windows.Forms
[void][Reflection.Assembly]::LoadFrom("$dir\Microsoft.Web.WebView2.Core.dll")
[void][Reflection.Assembly]::LoadFrom("$dir\Microsoft.Web.WebView2.WinForms.dll")
[Microsoft.Web.WebView2.Core.CoreWebView2Environment]::SetLoaderDllFolderPath($dir)
`;

const webView = String.raw`
$stage = 'runtime'
if ($env:WEBVIEW2_BROWSER_EXECUTABLE_FOLDER -or $env:WEBVIEW2_USER_DATA_FOLDER -or $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -or $env:WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER) { throw 'runtime' }
$form = [Windows.Forms.Form]::new()
$form.Text = 'Sign in to Remote Desktop'
$form.Width = 600
$form.Height = 740
$view = [Microsoft.Web.WebView2.WinForms.WebView2]::new()
$view.Dock = 'Fill'
$form.Controls.Add($view)
[void]$form.Handle
[void]$view.Handle
$options = [Microsoft.Web.WebView2.Core.CoreWebView2EnvironmentOptions]::new($null,$null,$null,$true,$null)
$clock = [Diagnostics.Stopwatch]::StartNew()
function Wait-WebView($task) {
    while (!$task.IsCompleted) {
        if ($clock.Elapsed.TotalSeconds -ge 25) { throw 'runtime' }
        [Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 20
    }
    $task.GetAwaiter().GetResult()
}
$environment = Wait-WebView ([Microsoft.Web.WebView2.Core.CoreWebView2Environment]::CreateAsync($null,$userData,$options))
if ($environment.UserDataFolder.TrimEnd([IO.Path]::DirectorySeparatorChar) -ne $userData) { throw 'runtime' }
$stage = 'control'
[void](Wait-WebView ($view.EnsureCoreWebView2Async($environment)))
$core = $view.CoreWebView2
$core.Settings.AreDevToolsEnabled = $false
$core.Settings.AreDefaultContextMenusEnabled = $false
$core.add_NewWindowRequested({ param($sender,$eventArgs) $eventArgs.Handled = $true })
$core.add_DownloadStarting({ param($sender,$eventArgs) $eventArgs.Cancel = $true })
$outcome = @{ value = $null }
$core.add_NavigationStarting({
    param($sender,$eventArgs)
    if ($eventArgs.Uri.StartsWith($config.redirect + '?', [StringComparison]::Ordinal)) {
        $eventArgs.Cancel = $true
        $outcome.value = $eventArgs.Uri
    }
})
$stage = 'passkeys'
$notice = [Windows.Forms.Label]::new()
$notice.Dock = 'Bottom'
$notice.Height = 56
$notice.Text = $config.passkeyNotice
$notice.Visible = $false
$form.Controls.Add($notice)
$notice.BringToFront()
$passkey = @{ blocked = $false }
$onPasskey = {
    param($sender,$eventArgs)
    if (!$passkey.blocked -and $eventArgs.WebMessageAsJson -ceq $config.passkeyMessage) {
        $passkey.blocked = $true
        $notice.Visible = $true
    }
}
# WebView-level messages are raised for the main document. Frames receive
# their own event, including a FrameCreated event for their immediate children.
$onFrame = {
    param($sender,$eventArgs)
    $eventArgs.Frame.add_WebMessageReceived($onPasskey)
    $eventArgs.Frame.add_FrameCreated($onFrame)
}
$core.add_WebMessageReceived($onPasskey)
$core.add_FrameCreated($onFrame)
[void](Wait-WebView ($core.CallDevToolsProtocolMethodAsync('WebAuthn.enable','{"enableUI":false}')))
[void](Wait-WebView ($core.AddScriptToExecuteOnDocumentCreatedAsync($config.passkeyScript)))
$stage = 'navigation'
$core.Navigate($config.authorize)
$clock.Restart()
while (!$outcome.value) {
    [Windows.Forms.Application]::DoEvents()
    if ($form.IsDisposed) { $outcome.value = if ($passkey.blocked) { 'passkeyBlocked' } else { 'cancelled' }; break }
    if (!$form.Visible -and ($passkey.blocked -or $clock.Elapsed.TotalSeconds -ge 6)) {
        $form.Show()
        # P624/P625: start the in-process WebView cast here once framed
        # bidirectional stdio exists. Never open a remote debugging port.
    }
    if ($clock.Elapsed.TotalSeconds -ge 120) { $outcome.value = if ($passkey.blocked) { 'passkeyBlocked' } else { 'needsUser' }; break }
    Start-Sleep -Milliseconds 20
}
$result = $outcome.value
`;

const cleanup = String.raw`
    if ($userData) {
        for ($i = 0; $i -lt 50 -and (Test-Path -LiteralPath $userData); $i++) {
            Start-Sleep -Milliseconds 100
            Remove-Item -LiteralPath $userData -Force -Recurse -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $userData) { $result = 'cleanup' }
    }
`;

// Only the base64 alphabet crosses into the stdin script. URL, state and
// login hint are data, including when Windows interop drops environment vars.
export function signInScript(authorize: string, redirect: string) {
  // The daemon knows the unique directory too, so a child terminated on
  // disconnect or timeout gets a second cleanup after its handles close.
  const folder = paths + `$userData = Join-Path $profiles '${randomUUID()}'\n`;
  const marker = randomUUID();
  const report = `globalThis.chrome.webview.postMessage.bind(globalThis.chrome.webview, ${JSON.stringify(marker)})`;
  const data = Buffer.from(JSON.stringify({
    authorize, redirect, sdk: SDK, passkeyScript: passkeyScript(report, 0),
    passkeyMessage: JSON.stringify(marker), passkeyNotice: PASSKEY_NOTICE,
  })).toString("base64");
  const script = block(folder + `
$config = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('${data}')) | ConvertFrom-Json
$stage = 'download'
try {
${loadSdk}
${webView}
} catch { $result = $stage }
finally {
    if ($view) { $view.Dispose() }
    if ($form) { $form.Dispose() }
${cleanup}
}
$result
`);
  return { script, recovery: block(folder + cleanup + "\n'done'") };
}

export async function openWebView(authorize: string, redirect: string, signal: AbortSignal): Promise<string> {
  const { script, recovery } = signInScript(authorize, redirect);
  const result = await run(script, 200000, signal).catch(async e => {
    await run(recovery, 10000).catch(() => {});
    throw e;
  });
  if (result === "cancelled") throw cancelled();
  if (result === "passkeyBlocked") throw new RpcError("entra_needs_user", PASSKEY_NOTICE);
  if (result === "needsUser") throw new RpcError("entra_needs_user", "The sign-in on the target needs you: sign in there once, then try again.");
  if (result === "passkeys") throw blocked("The WebView2 runtime could not suppress native passkey prompts.");
  if (result === "download" || result === "hash") throw new RpcError("internal_error", "Could not download and verify the WebView2 SDK.");
  if (result === "cleanup") throw new RpcError("internal_error", "Could not clear the WebView profile. Remove sign-in files in Settings.");
  if (!result.startsWith(redirect + "?")) throw blocked("Windows could not start the WebView2 sign-in window.");
  return result;
}
