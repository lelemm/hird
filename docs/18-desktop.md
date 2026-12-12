# 18 — Remote desktop

A **Desktop** tab in the side pane ([12](12-files.md#the-pane-and-its-tabs)) shows a graphical
desktop that the thread's target can reach, and lets the user work in it: the Windows host of a
WSL target, the target machine itself, or any RDP server the target reaches by name or address.
The pixels and the input travel over the target's one connection (invariant 1), as the web
preview's do ([11](11-preview.md)); nothing new is opened to the target and nothing is installed
on the desktop's machine.

Status: ***Proposed*** (P690–P699). The owner asked for the feature on 2026-12-10 and set its
bar on 2026-12-11: it must not be fixed on one use case (the first proof of concept signed in
only with Microsoft Entra ID); "it needs to understand which way to go". So nothing below is
chosen by the kind of machine: HIRD asks the server what it accepts, chooses from that, and
moves to the next way when a typed failure says this one cannot work.

```
window (hird-rdp, IronRDP) ──hub/preview/tunnel──▶ hub ──tunnel/open──▶ hirdd ──TCP──▶ RDP server <host>:<port>
         ▲ frames, pointer, keys                                         │
         └──────────── desktop/endpoints, desktop/probe, desktop/entraSignIn (HIRD protocol)
```

## What it must never need

These are the owner's rules for the desktop's machine (2026-12-10 and 2026-12-12):

- **Nothing that needs an administrator.** No service, no firewall rule, no port proxy, no
  driver, no registry change under `HKLM`. An open port must not need an administrator to allow
  it. Turning on Remote Desktop in Windows Settings is the user's own step, and HIRD only says
  where it is.
- **No program of HIRD's on Windows**, and no `.bat`. The one thing HIRD places on a Windows
  target is for the Entra sign-in on a Cloud PC, under the user's own `%LOCALAPPDATA%`, run by
  Windows' own `powershell.exe` ([below](#signing-in-with-entra-id-p693)).
- **No second connection** to the target (invariant 1). The RDP stream is one tunnel on the
  target's existing connection, opened with `hub/preview/tunnel` (P380) and `tunnel/open`.
- **The window opens no socket to the target** (invariant 14). The RDP client runs in the
  window process (and in the controller on Android), fed bytes from the hub tunnel.

## What the user turns on, and HIRD does not

On an ordinary Windows machine HIRD connects only to what is already enabled, because enabling
it needs an administrator, and says what is missing in words:

- **Remote Desktop on**: Settings → System → Remote Desktop (Windows Pro, Enterprise or
  Education; Home has no Remote Desktop server). The switch is expected to enable Windows Firewall's
  *Remote Desktop* rule as well (to verify on the test VM). HIRD never turns it on and never touches the firewall.
- **The account allowed in**: the account that turned it on is; others must be in *Remote
  Desktop Users* (an administrator adds them).
- **A password the server can check**: an account that signs in only with Windows Hello (a PIN,
  or "passwordless" for Microsoft accounts) cannot use NLA with a password; the server answers
  with a typed failure ([below](#typed-failures-p694)).
- A Linux server (xrdp, GNOME Remote Desktop, KRdp) is set up by the user the same way.

## Where the desktop is (P690)

`desktop/endpoints` (HIRD protocol, feature `remoteDesktop`) returns a **list** of candidate
endpoints, each probed ([next section](#what-the-server-accepts-p691)):

| Kind | Found how |
| --- | --- |
| `windowsHost` | In a WSL distribution: the Windows host, on the distribution's own virtual network. With NAT networking the host is the distribution's default gateway (`/proc/net/route`); with mirrored networking (`wslinfo --networking-mode`) it shares loopback, `127.0.0.1`. No firewall rule or port proxy is involved: Windows' Remote Desktop rule already admits the WSL network when it admits the LAN. |
| `thisMachine` | The target's own RDP server on loopback (Windows' Remote Desktop, xrdp, GNOME Remote Desktop, KRdp). |
| `typed` | Any `host[:port]` the user types in the tab. It is resolved and reached **on the target**, exactly as `tunnel/open` reaches it (P323), so the tab can show a machine on the target's LAN or VPN that the user's own machine cannot see. The default port is 3389. |

Each endpoint carries `protocol: "rdp"`. The field is there so that a later VNC endpoint
(`"vnc"`, RFB) is an additive value of an open enum rather than a new method; nothing else of
VNC is designed here.

A candidate whose port refuses, times out or answers as something else is listed with that
outcome and a sentence the user can act on ("Turn on Remote Desktop in Settings → System →
Remote Desktop"; "Windows Firewall may block Remote Desktop from WSL; HIRD does not change
firewall rules"). The tab offers every endpoint that answered as RDP, the discovered ones first.

## What the server accepts (P691)

`desktop/probe { host, port }` asks the server, before any sign-in, which security protocols it
accepts. It opens a short TCP connection per protocol and sends an X.224 Connection Request
offering **that protocol alone** (MS-RDPBCGR 2.2.1.1.1, `requestedProtocols`):

| Method offered alone | Flag | What it means for the user |
| --- | --- | --- |
| `nla` — user name and password | `PROTOCOL_HYBRID_EX \| PROTOCOL_HYBRID` (`0x0A`) | CredSSP before the session: the credentials are checked before any screen is sent. |
| `entra` — Microsoft Entra ID | `PROTOCOL_RDSAAD` (`0x10`) | RDS AAD Auth: an Entra token bound to a key the client holds; no password. |
| `tls` — sign in on the remote screen | `PROTOCOL_SSL` (`0x01`) | TLS only; the server shows its own logon screen inside the session. |

The server answers each with an RDP Negotiation Response, whose `selectedProtocol` means
*accepted*, or an RDP Negotiation Failure, whose `failureCode` says why not
(`HYBRID_REQUIRED_BY_SERVER` = 5, `SSL_REQUIRED_BY_SERVER` = 1, `SSL_NOT_ALLOWED_BY_SERVER` = 2,
`SSL_CERT_NOT_ON_SERVER` = 3, `SSL_WITH_USER_AUTH_REQUIRED_BY_SERVER` = 6, and IronRDP's
`ENTRA_AUTH_REQUIRED_BY_SERVER` = 7). Standard RDP security (no TLS) is never offered: IronRDP
only supports it without encryption.

On the first accepted protocol that runs over TLS, the probe completes the TLS handshake and
reads the server certificate's **subject name** (CN, and DNS names), its **SHA-256**, and its
expiry, then closes without sending anything else. No credentials are sent and nobody is signed
in, so probing a machine in use does not disturb its session (a failed connection may appear in
Windows' event log).

The result:

```json
{ "outcome": "rdp",
  "methods": { "nla": "accepted", "entra": { "refused": 5 }, "tls": { "refused": 5 } },
  "certificate": { "name": "WORKSTATION-7", "sha256": "4A:15:…:59:56", "notAfter": "2027-05-22T17:32:09Z" } }
```

Verified live on 2026-12-12 against a Windows machine with Remote Desktop and NLA on (not
Entra joined): TLS alone and RDSAAD alone were refused with failure code 5, NLA alone was
accepted (`HYBRID_EX` selected, then `HYBRID` when offered alone), and the certificate's CN was
the computer name. Offering everything at once selected `HYBRID_EX` and would have hidden the
other answers. See [What is verified](#what-is-verified) for the rest.

The certificate's name is the computer name Windows gives its self-signed RDP certificate,
which is what the Entra resource needs ([below](#signing-in-with-entra-id-p693)): an endpoint
found as a WSL gateway address (`172.x.y.1`) has no other usable name.

## Choosing how to sign in (P692)

The tab offers **only the methods the probe found accepted**, in this order of preference, and
remembers the user's choice per endpoint (target, host, port) in the hub
([Certificates and memory](#certificates-and-what-is-remembered-p695)):

1. **User name and password** (`nla`). The normal way into a Windows machine, and the default
   whenever the server accepts it (the owner's decision, 2026-12-12). The user name is
   remembered per endpoint; the password is typed each time, used once for CredSSP and dropped
   (invariant 12). `DOMAIN\user`, `user@domain` and `AzureAD\user@example.com` are accepted as
   typed.
2. **Microsoft Entra ID** (`entra`), when the server accepts RDSAAD. Where the sign-in page runs
   is decided [below](#where-the-sign-in-runs).
3. **Sign in on the remote screen** (`tls`), when the server accepts TLS without NLA (xrdp's
   default, and Windows with NLA turned off). HIRD connects with no credentials and the server's
   own logon screen appears in the tab; the user types there. Nothing passes through HIRD's
   forms.

The user can pick another accepted method from the tab's toolbar at any time; a failure that
says the chosen method cannot work moves to the next accepted one and says why
([Typed failures](#typed-failures-p694)). A server that accepts none of the three gets a
sentence naming what it asked for (for example "This server requires standard RDP security,
which HIRD does not support").

## Signing in with Entra ID (P693)

RDS AAD Auth (MS-RDPBCGR 5.4.5.4) needs an access token for the host's resource, bound to a
proof-of-possession (PoP) key, and an Entra nonce. The RDP client then signs an assertion over
the server's nonce with that key.

- **The PoP key never leaves the RDP client** (the window, or the phone's controller). It is an
  RSA-2048 key made for one sign-in and held in memory only. What leaves is `req_cnf`, the key's
  RFC 7638 thumbprint, for the token request.
- **Nothing is fixed in code that belongs to the tenant.** The public client (`a85cf173-4192-42f8-
  81fa-777a763e6e2c`, the Microsoft Remote Desktop client that FreeRDP's `/sec:aad` also uses),
  its redirect (`<authority host>/common/oauth2/nativeclient`), the authority
  (`https://login.microsoftonline.com/common` by default) and the resource form
  (`ms-device-service://termsrv.wvd.microsoft.com/name/<computer name>`) are defaults in one
  table, each overridable per endpoint in the tab's **Sign-in options**: authority host and
  tenant (FreeRDP's `/azure:ad:` and `tenantid:`), resource name, and account hint. Endpoints
  are read from the authority's OpenID configuration (`/.well-known/openid-configuration`), as
  FreeRDP 3 does, so a sovereign cloud is a different authority host, not new code.
- **The resource's name is the certificate's**, from the probe; the user can change it.

### Where the sign-in runs

Conditional Access may require the sign-in to come from a managed, compliant device. Only the
device itself can satisfy that. So the page runs in one of two places:

- **On the target, for an Entra-joined Cloud PC only** (the owner's decision, 2026-12-12). HIRD
  uses this route when all of these hold, and never otherwise: the server accepts RDSAAD; the
  endpoint is the target's own desktop (`windowsHost` or `thisMachine`); and the target reports
  `entraSignIn`, which `hirdd` sets only when that Windows is Entra joined (`dsregcmd /status`:
  `AzureAdJoined : YES`, readable without an administrator) **and** is a Windows 365 Cloud PC.
  Which signal tells a Cloud PC apart is to be verified on the owner's Cloud PC before this
  route is offered (candidates: the computer model `Win32_ComputerSystem.Model`, the Windows 365
  agent's presence); no route is offered on a guess. The device's own single sign-on completes
  the page without a prompt (proven on a Cloud PC on 2026-12-10, even when started over a
  non-interactive SSH session).
- **In the window's own browser** everywhere else that accepts Entra: the browser host's
  off-screen tab on the desktop ([11](11-preview.md#the-browser-host)), the system WebView on
  Android, or, without either, the system browser, with the final `…/nativeclient?code=…`
  address pasted back. The window builds the PKCE pair, catches the redirect, and redeems the
  code itself. An ordinary Windows machine is not signed in this way: it asks for a user name
  and password.

If the window route ends with a Conditional Access error that demands a managed device
(`AADSTS53000`, `AADSTS53001`, `AADSTS53003`), the tab says so. On a Cloud PC that is the
target's own desktop it moves to the target route; anywhere else it explains that this machine
can only be reached from a device the organisation manages.

### The target route on Windows

`desktop/entraSignIn { resource, reqCnf, authority?, loginHint? }` (HIRD protocol, under
`entraSignIn`) runs on the target:

1. `hirdd` builds the PKCE pair and starts **Windows' own** `powershell.exe -NoProfile -Sta
   -NonInteractive -Command -` and writes a script to its standard input (no script file, so
   execution policy does not apply). From WSL it starts the same program through interop.
2. The script loads the **WebView2 SDK** assemblies (`Microsoft.Web.WebView2.Core.dll`,
   `Microsoft.Web.WebView2.WinForms.dll`, `WebView2Loader.dll`), shows a small WinForms window
   hosting the WebView2 control with single sign-on on
   (`CoreWebView2EnvironmentOptions(…, allowSingleSignOnUsingOSPrimaryAccount: true, …)`), and
   navigates to the authorize address. It writes the redirect address to its standard output
   when the WebView reaches `…/nativeclient`, and closes. The WebView2 runtime is part of
   Windows 11 and of every Cloud PC.
3. `hirdd` redeems the code at the token endpoint (`grant_type=authorization_code`, the PKCE
   verifier, `req_cnf`) and fetches the Entra nonce (`grant_type=srv_challenge`), both from the
   target's own network, and returns `{ accessToken, aadNonce, resource }`.

**When the sign-in is not silent** (the owner, 2026-12-12). Single sign-on usually finishes
the page by itself. When it does not — an account picker, MFA, a consent, a password — the user
must see and answer it from HIRD, though the page runs on the Cloud PC. HIRD does not build a
second way of showing a remote screen for this: it uses the **browser-on-the-target cast**
([11](11-preview.md#browser-on-the-target), P622–P625; its frames and input are that design's
slice 2, not yet built). Two sources can feed it, in this order:

1. **The sign-in window itself.** After a few seconds without reaching the redirect (or at once,
   if the page asks for input), the script shows its WinForms window on the Cloud PC and starts
   a screencast of its own WebView in process, through `CoreWebView2.CallDevToolsProtocolMethodAsync`
   (`Page.startScreencast`, and `Input.dispatchMouseEvent` / `dispatchKeyEvent` / `insertText`
   for the user's input). Frames go out on its standard output and input comes in on its
   standard input, framed, to `hirdd`, which presents them to the client as one more cast tab
   with the same frame and input messages (P624, P625). Nothing listens on a port and no
   debugging switch is used. Whether a managed WebView2 allows these calls is to be verified
   on the Cloud PC.
2. **A paired browser profile on the Cloud PC**, when the user has one (P638): `hirdd` opens the
   authorize address in a tab there, the tab is cast as usual, and `hirdd` catches the
   `…/nativeclient` address from the tab's navigation events and closes the tab.

So the interactive step **depends on the cast's slice 2**; the silent path does not and is built
first. Until the cast exists, a sign-in that does not finish silently is cancelled after 2
minutes with "The sign-in on the Cloud PC needs you; open the Cloud PC and sign in once, then try
again", and the window's own browser is offered when the authority does not require the device.

**What HIRD places on Windows, and how it goes away.** The SDK assemblies are not part of
Windows. `hirdd` downloads the NuGet package `Microsoft.Web.WebView2` at a version pinned in
`hirdd`, checks its SHA-256 against the pin, and extracts the three files to
`%LOCALAPPDATA%\HIRD\webview2-sdk\<version>\` (user-only, like the rest of the profile). The
WebView's user data goes to a fresh folder under `%LOCALAPPDATA%\HIRD\entra-signin\` that is
deleted when the sign-in ends. Removing the target from HIRD, and **Settings → Targets → Remove
sign-in files**, delete `%LOCALAPPDATA%\HIRD\webview2-sdk\` and `entra-signin\`. Nothing is
written outside `%LOCALAPPDATA%\HIRD\`, and nothing runs after the sign-in.

Where policy forbids it (Constrained Language Mode under AppLocker or WDAC, or the WebView2
runtime missing), `hirdd` reports `entraSignIn` absent with the reason, and the tab shows it.

### The token and the nonce

The access token is useless without the PoP key, but it is still treated as a secret: it is
never journaled, logged, cached or shown; `desktop/entraSignIn` is a secret method, so its
frames never enter the compressed context (P616); and the RDP client drops the token as soon as
the server has accepted the assertion.

## Typed failures (P694)

The session reports failures as values, not sentences, and the tab chooses the next step from
them. IronRDP's typed errors (`ConnectorErrorKind::Negotiation`, `Credssp` with the SSPI error
kind, `EntraAuth` with its HRESULT, and the server's Set Error Info and disconnect reasons) are
kept, never flattened to text and searched for words.

| Failure | Shown | Next |
| --- | --- | --- |
| Negotiation failure *n* | What the server asked for | The accepted methods, re-probed |
| Wrong user name or password (`SEC_E_LOGON_DENIED`) | "The user name or password is wrong" | Ask again, user name kept |
| NTLM refused by policy (`SEC_E_UNSUPPORTED_FUNCTION` and kin after NTLM was offered) | "This machine does not accept passwords sent this way (NTLM)" | Entra if accepted; Kerberos when it exists (P699); else the reason |
| Password expired or must change | "Change the password on the machine itself" | Sign in on the remote screen if accepted |
| Account restricted, not allowed to sign in remotely | The server's reason | — |
| Entra: the authority's `AADSTS` code | The authority's own description | Device-required codes: [the target route](#where-the-sign-in-runs) if eligible |
| Entra: `EntraAuth(hresult)` from the server | The HRESULT and its meaning | — |
| Certificate changed | [below](#certificates-and-what-is-remembered-p695) | Stop until the user decides |
| Another session took over, server logoff, idle timeout | The server's disconnect reason | **Reconnect** button; nothing automatic (invariant 10) |

## Certificates and what is remembered (P695)

The server certificate is **pinned on first use**, as HIRD does for SSH host keys (P40):

- The pin is the certificate's SHA-256, kept by the **hub** in `<data>/desktop/servers.json`
  (user-only), keyed by target, host and port, with the user's chosen method, the user name
  (never a password) and the Entra options. Every window and the phone use the same file, read
  and written through `hub/desktop/servers`, `hub/desktop/remember` and `hub/desktop/forget`.
- First contact with a **discovered** endpoint (`windowsHost`, `thisMachine`), whose last hop
  never leaves the target's machine, pins silently and shows the fingerprint in the tab's
  information. First contact with a **typed** address shows the certificate's name and
  fingerprint and asks the user to accept it before any credential or token is sent, whatever
  the method.
- A **changed** certificate stops the connection before any credential is sent, shows the old
  and the new fingerprint and asks. Windows renews its self-signed RDP certificate from time to
  time, so a change is not always an attack; the user decides.
- The session checks the pin itself, in its TLS verifier: the probe's answer is a hint, not the
  check.

CredSSP also binds the password to the certificate's public key, so a relay cannot reuse it; the
pin protects the TLS-only and Entra methods, which have no such binding, and the user's view of
the screen.

## The session (P696)

`hird-rdp` (IronRDP, MIT/Apache-2.0) runs one session on its own thread with no socket and no
async runtime: tunnel bytes in, bytes for the tunnel out, decoded regions into a shared RGBA
screen with its dirty rectangle, and a wake when there is something new.

- **Asks, does not guess.** The session starts with the probe's answer and the chosen method,
  and states what it needs as a status rather than requiring everything up front:
  `NeedsCertificateDecision`, `NeedsPassword { user? }`, `NeedsEntraToken { resource, reqCnf }`,
  `Connecting`, `Connected`, `Closed(reason)`. An Entra session can therefore read the
  certificate name, make its key, and only then ask for the token.
- **Kerberos-free NTLM, for now.** NLA uses NTLM; Kerberos waits for P699.
- **Deactivation–reactivation.** A Server Deactivate All PDU (sent when the server goes from the
  logon screen to the user's desktop, after "sign in anyway", and on a resolution change) runs
  the Deactivation–Reactivation sequence (MS-RDPBCGR 1.3.1.3) with IronRDP's
  `ConnectionActivationSequence` and continues; it does not end the session.
- **"Another user is signed in."** Windows asks this inside the session when the account already
  has a session (a Cloud PC used from the Windows app, a laptop in use). It is ordinary screen
  content: the tab shows it and the user answers with the pointer or keys. HIRD never answers
  it. Before connecting to a discovered endpoint whose machine has an active console session,
  the tab says that signing in may disconnect it.
- **Size.** The session asks for the tab's size in device pixels; a resize after connecting
  uses the Display Control channel when the server offers it, else the picture scales.
- **Hidden tab.** When the tab is hidden or the window is out of sight, the session sends
  Suppress Output and the server stops sending pictures; on return, Refresh Rect redraws.

## The tunnel's traffic (P697)

RDP over TLS is already encrypted and, for the picture, compressed. On HIRD's links (P616):

- The desktop's tunnel is opened **opaque**: its data frames travel plain, outside the shared
  compressed stream, so random TLS bytes neither cost CPU on both ends nor push useful history
  out of the window. `opaque` is an additive field of `tunnel/open` and `hub/preview/tunnel`;
  an older side ignores it and keeps compressing.
- The picture (target → window) is **bulk** class and the input (window → target) is
  **interactive**, so a desktop never delays terminal echo or voice and a key press never
  waits behind a frame.
- Inside RDP, bulk compression (RDP 6.1) is offered; RemoteFX and the planar codec are the
  bitmap codecs.

## The tab (P698)

- **Desktop**: the screen is an egui texture updated with the dirty rectangle only; the UI
  repaints when the session wakes it, never on a timer (invariant 7). Pointer and wheel map to
  desktop pixels; keys map to set-1 scancodes from egui's physical keys, so the remote keyboard
  layout decides characters. While the tab has focus it takes every key egui receives; leaving
  it sends Release All.
- **Toolbar**: the endpoint picker (with **Type an address…**), the method, Sign-in options,
  Ctrl+Alt+Del, Reconnect, Fit / 100 %, and the certificate.
- **Android** gets the tab from the shared controller (P376); the session runs in the
  controller and frames reach Compose through a shared buffer, not JSON view frames. Touch maps
  to the pointer (P375's touch mapping): tap is a click, touch and hold a right-click, two-finger
  drag the wheel, pinch zooms the picture; a keyboard button opens the soft keyboard, whose text
  is sent as Unicode key events.

## Kerberos (P699)

A domain machine that refuses NTLM needs Kerberos, whose KDC the window cannot reach. The KDC
traffic will go the way RDP does: `desktop/kdc { realm }` asks `hirdd` for the realm's KDCs
(DNS SRV `_kerberos._tcp.<realm>`, resolved on the target), and IronRDP's network client sends
each KDC request through its own tunnel to port 88. Not in the first slices.

## Protocol summary

| Method | Where | Purpose |
| --- | --- | --- |
| `desktop/endpoints` | host → daemon | → `{ endpoints: [ { host, port, kind, protocol, outcome, reason? } ] }` |
| `desktop/probe` | host → daemon | `{ host, port }` → `{ outcome, methods, certificate? }` |
| `desktop/entraSignIn` | host → daemon, feature `entraSignIn` | `{ resource, reqCnf, authority?, loginHint? }` → `{ accessToken, aadNonce, resource }`; secret method |
| `hub/desktop/servers` / `remember` / `forget` | window → hub | The remembered methods, user names, options and certificate pins |
| `tunnel/open`, `hub/preview/tunnel` | existing | Gain the additive `opaque` field (P697) |

The daemon advertises `remoteDesktop` and, where eligible, `entraSignIn` in `initialize`'s
features; a daemon without them answers `method_not_found`, which the dialect folds into a
missing feature, and the + menu shows Desktop disabled with the reason.

## What is verified

| Fact | How | When |
| --- | --- | --- |
| Offering one protocol alone tells accepted from refused (NLA-only Windows) | Live X.224 probe of a Windows 11 machine on the tailnet; no sign-in | 2026-12-12 |
| A Windows RDP certificate's CN is the computer name | Same probe | 2026-12-12 |
| IronRDP 0.12 keeps typed negotiation, CredSSP and Entra errors; requests RDSAAD alone in Entra mode; leaves `DeactivateAll` to the client | Its source, `ironrdp-connector` 0.12.0 and `ironrdp-session` 0.13.0 | 2026-12-12 |
| FreeRDP 3 uses the same client id, `nativeclient` redirect and `/name/<host>` resource, with configurable authority host and tenant | `xfreerdp3 /help` and the strings of `libfreerdp3` 3.33.1 | 2026-12-12 |
| On a Cloud PC, the server prefers RDSAAD and refuses NTLM; the PowerShell + WebView2 host signs in silently through SSO; the token redeemed on the target let the client reach the logon screen in about 4 s | Proof of concept on the owner's Cloud PC | 2026-12-10 |
| TLS-only servers, Windows with NLA off, reactivation after the logon screen, a typed address, Android; reaching a WSL host's RDP without a firewall rule on an ordinary Windows | Not yet (the last was seen on one Cloud PC only) | — |
| Which signal tells a Windows 365 Cloud PC apart; in-process screencast in a managed WebView2 | Needs the owner's Cloud PC | — |
