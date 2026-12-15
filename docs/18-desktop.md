# 18 — Remote desktop

**Desktops** is a place of its own in the sidebar, beside **Threads** and **Schedules**
([07](07-ui.md#the-sidebar-switch)). It lists the graphical desktops the hub can reach and
shows one in the main area, where the user works in it: the Windows host of a WSL target, a
target machine itself, or any RDP server a target reaches by name or address. The pixels and the
input travel over the target's one connection (invariant 1); nothing new is opened to the target
and nothing is installed on the desktop's machine.

A desktop is **not part of a thread** (the owner's decision, 2026-12-12): one Windows machine
takes one session, so a desktop belongs to the hub, which holds its connection, and every client
of the hub sees the same session ([Who owns a session](#who-owns-a-session-p698)).

Status: ***Proposed*** (P690–P699). The owner asked for the feature on 2026-12-10 and set its
bar on 2026-12-11: it must not be fixed on one use case (the first proof of concept signed in
only with Microsoft Entra ID); "it needs to understand which way to go". So nothing below is
chosen by the kind of machine: HIRD asks the server what it accepts, chooses from that, and
moves to the next way when a typed failure says this one cannot work.

**Built so far:** the probe and endpoints (`hirdd`), the `hird-rdp` session (one accepted
method, typed failures, pinning, reactivation, Display Control resize, Suppress Output,
MS-RDPEI touch, Unicode text), opaque tunnels (P697), the target-hosted Entra page (`hirdd`),
and the hub's desktop service (`hub/desktop/*`: discovery, probes, sign-in steps, Entra when
required, sessions shared by every client, pictures, input, driver size, pins and choices in
`<data>/desktop/servers.json`, one session per machine), and the Desktops place in egui
(list, sign-in steps, picture, keys and pointer, thread panel docked or over it, full screen,
dynamic resize), and on Android in portrait and landscape (pointer and touch modes, key row,
docked and floating chat, density scale factor). Both viewers draw the server's cursor locally
(P715). **Not built yet:** the client-browser Entra route and its redemption by `hirdd`, the
interactive Entra step through the cast, explicit **This is the same desktop as…**, Kerberos.

```
egui window ─┐  hub/desktop/* (frames: tiles or RGBA bands,      hub: hird-rdp (IronRDP), one session per desktop
Android ─────┴─ pointer, keys, sign-in steps) ──attach──▶      │ tunnel/open (opaque)
                                                                 ▼
                                    hirdd on the target ──TCP──▶ RDP server <host>:<port>
                                    (desktop/endpoints, desktop/probe, desktop/entraSignIn)
```

## What it must never need

These are the owner's rules for the desktop's machine (2026-12-10 and 2026-12-12):

- **Nothing that needs an administrator.** No service, no firewall rule, no port proxy, no
  driver, no registry change under `HKLM`. An open port must not need an administrator to allow
  it. Turning on Remote Desktop in Windows Settings is the user's own step, and HIRD only says
  where it is.
- **No program of HIRD's on Windows**, and no `.bat`. The one thing HIRD places on a Windows
  target is for an Entra sign-in the server requires, under the user's own `%LOCALAPPDATA%`, run by
  Windows' own `powershell.exe` ([below](#signing-in-with-entra-id-p693)).
- **No second connection** to the target (invariant 1). The RDP stream is one tunnel on the
  target's existing connection, opened by the hub with `tunnel/open`.
- **The window opens no socket to the target** (invariant 14). The RDP client runs in the hub;
  windows and phones get pictures and send input over the attach protocol.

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
| `windowsHost` | In a WSL distribution: the Windows host, on the distribution's own virtual network. With NAT networking the host is the distribution's default gateway (`/proc/net/route`); with mirrored networking (`wslinfo --networking-mode`) it shares loopback, `127.0.0.1`. No firewall rule or port proxy is added by HIRD; on the Cloud PC tried, the Windows host answered from WSL with no rule of HIRD's (to verify on an ordinary Windows). |
| `thisMachine` | The target's own RDP server on loopback (Windows' Remote Desktop, xrdp, GNOME Remote Desktop, KRdp). |
| `typed` | Any `host[:port]` the user adds with **New** in Desktops, choosing the target to reach it from. It is resolved and reached **on the target**, exactly as `tunnel/open` reaches it (P323), so Desktops can show a machine on the target's LAN or VPN that the user's own machine cannot see. The default port is 3389. |

Each endpoint carries `protocol: "rdp"`. The field is there so that a later VNC endpoint
(`"vnc"`, RFB) is an additive value of an open enum rather than a new method; nothing else of
VNC is designed here.

A candidate whose port refuses, times out or answers as something else is listed with that
outcome and a sentence the user can act on ("Turn on Remote Desktop in Settings → System →
Remote Desktop"; "Windows Firewall may block Remote Desktop from WSL; HIRD does not change
firewall rules"). Desktops lists every endpoint of every connected target that answered as RDP, the discovered ones first, and the typed ones the user saved. The hub asks each target with `desktop/endpoints` when it connects and when Desktops is opened, not on a timer.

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

A desktop offers **only the methods the probe found accepted**, in this order of preference, and
remembers the user's choice per endpoint (target, host, port) in the hub
([Certificates and memory](#certificates-and-what-is-remembered-p695)):

1. **User name and password** (`nla`). The normal way into a Windows machine, and the default
   whenever the server accepts it (the owner's decision, 2026-12-12). The user name is
   remembered per endpoint; the password is asked **every time** (the owner, 2026-12-12), used
   once for CredSSP and dropped (invariant 12): a reconnect asks again. `DOMAIN\user`, `user@domain` and `AzureAD\user@example.com` are accepted as
   typed.
2. **Microsoft Entra ID** (`entra`), **only when the server requires it** (the owner's decision,
   2026-12-12: "if the authentication needs to be by Entra"): it accepts RDSAAD and refuses NLA,
   or an NLA sign-in fails because the server's policy refuses the password path (NTLM). A
   server that takes a user name and password is never signed in with Entra by default; the
   user may still pick Entra from the toolbar when it is accepted. Where the sign-in page runs
   is decided [below](#where-the-sign-in-runs).
3. **Sign in on the remote screen** (`tls`), when the server accepts TLS without NLA (xrdp's
   default, and Windows with NLA turned off). HIRD connects with no credentials and the server's
   own logon screen appears in the desktop; the user types there. Nothing passes through HIRD's
   forms.

The user can pick another accepted method from the desktop's toolbar at any time; a failure that
says the chosen method cannot work moves to the next accepted one and says why
([Typed failures](#typed-failures-p694)). A server that accepts none of the three gets a
sentence naming what it asked for (for example "This server requires standard RDP security,
which HIRD does not support").

## Signing in with Entra ID (P693)

RDS AAD Auth (MS-RDPBCGR 5.4.5.4) needs an access token for the host's resource, bound to a
proof-of-possession (PoP) key, and an Entra nonce. The RDP client then signs an assertion over
the server's nonce with that key.

- **The PoP key never leaves the RDP client**, which is the hub. It is an RSA-2048 key made
  for one sign-in and held in memory only. What leaves is `req_cnf`, the key's
  RFC 7638 thumbprint, for the token request.
- **Nothing is fixed in code that belongs to the tenant.** The public client (`a85cf173-4192-42f8-
  81fa-777a763e6e2c`, the Microsoft Remote Desktop client that FreeRDP's `/sec:aad` also uses),
  its redirect (`<authority host>/common/oauth2/nativeclient`), the authority
  (`https://login.microsoftonline.com/common` by default) and the resource form
  (`ms-device-service://termsrv.wvd.microsoft.com/name/<computer name>`) are defaults in one
  table, each overridable per desktop in its **Sign-in options**: authority host and
  tenant (FreeRDP's `/azure:ad:` and `tenantid:`), resource name, and account hint. Endpoints
  are read from the authority's OpenID configuration (`/.well-known/openid-configuration`), as
  FreeRDP 3 does, so a sovereign cloud is a different authority host, not new code.
- **The resource's name is the certificate's**, from the probe; the user can change it.

### Where the sign-in runs

Conditional Access may require the sign-in to come from a managed, compliant device. Only the
device itself can satisfy that. So the page runs in one of two places:

- **On the target**, in a WebView2 window that Windows' own PowerShell hosts, whenever the
  target reports `entraSignIn`: it can host the page (Windows, or WSL with interop to its
  Windows; Windows' own `powershell.exe`; the WebView2 runtime; not Constrained Language Mode).
  No model or product check decides it (the owner, 2026-12-12): the server's requirement does.
  On an Entra-joined target the device's own single sign-on completes the page without a prompt
  (proven on a Cloud PC on 2026-12-10, even when started over a non-interactive SSH session), and
  the device satisfies Conditional Access; `hirdd` reports the join state (`dsregcmd /status`,
  no administrator) so the desktop can say why a sign-in asks for more.
  Before navigating, the host disables native WebAuthn prompts for this WebView (P730)
  and exposes WebAuthn as unavailable in the page and its frames. If the page requests
  a passkey or security key anyway, the host shows the same notice as the target browser
  cast. HIRD carries the notice to the desktop step if the sign-in ends without a redirect.
  The site and administrator determine which in-page sign-in methods are available.
- **In the client's own browser** when the target cannot host it: the browser host's off-screen
  tab in the egui window ([11](11-preview.md#the-browser-host)), the system WebView on Android,
  or, without either, the system browser, with the final `…/nativeclient?code=…` address pasted
  back. The hub builds the PKCE pair and the authorize address; the client shows the page and
  hands the redirect to the hub; the code is redeemed by the target's `hirdd` on the hub's
  behalf (the hub has no HTTP client; `hirdd` gets the verifier, the code and `req_cnf`, never
  the key).

If the client's route ends with a Conditional Access error that demands a managed device
(`AADSTS53000`, `AADSTS53001`, `AADSTS53003`), the desktop says so, and moves to the target route when the target can host it; otherwise it
explains that this machine can only be reached from a device the organisation manages.

### The target route on Windows

`desktop/entraSignIn { resource, reqCnf, authority?, loginHint? }` (HIRD protocol, under
`entraSignIn`), sent by the hub, runs on the target:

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
must see and answer it from HIRD, though the page runs on the target. HIRD does not build a
second way of showing a remote screen for this: it uses the **browser-on-the-target cast**
([11](11-preview.md#browser-on-the-target), P622–P625; its frames and input are that design's
slice 2, not yet built). Two sources can feed it, in this order:

1. **The sign-in window itself.** After a few seconds without reaching the redirect (or at once,
   if the page asks for input), the script shows its WinForms window on the target and starts
   a screencast of its own WebView in process, through `CoreWebView2.CallDevToolsProtocolMethodAsync`
   (`Page.startScreencast`, and `Input.dispatchMouseEvent` / `dispatchKeyEvent` / `insertText`
   for the user's input). Frames go out on its standard output and input comes in on its
   standard input, framed, to `hirdd`, which the hub presents to the client
   in the same way as a cast tab (P624, P625), inside the desktop's sign-in step. Nothing listens on a port and no
   debugging switch is used. Whether a managed WebView2 allows these calls is to be verified
   on the owner's Cloud PC.
2. **A paired browser profile on the target**, when the user has one (P638): `hirdd` opens the
   authorize address in a tab there, the tab is cast as usual, and `hirdd` catches the
   `…/nativeclient` address from the tab's navigation events and closes the tab.

So the interactive step **depends on the cast's slice 2**; the silent path does not and is built
first. Until the cast exists, a sign-in that does not finish silently is cancelled after 2
minutes with "The sign-in on the target needs you; sign in there once, then try
again", and the client's own browser is offered when the authority does not require the device.

**What HIRD places on Windows, and how it goes away.** The SDK assemblies are not part of
Windows. `hirdd` downloads the NuGet package `Microsoft.Web.WebView2` at a version pinned in
`hirdd`, checks its SHA-256 against the pin, and extracts the three files to
`%LOCALAPPDATA%\HIRD\webview2-sdk\<version>\` (user-only, like the rest of the profile). The
WebView's user data goes to a fresh folder under `%LOCALAPPDATA%\HIRD\entra-signin\` that is
deleted when the sign-in ends. Removing the target from HIRD, and **Settings → Targets → Remove
sign-in files**, delete `%LOCALAPPDATA%\HIRD\webview2-sdk\` and `entra-signin\`. Nothing is
written outside `%LOCALAPPDATA%\HIRD\`, and nothing runs after the sign-in.

Where policy forbids it (Constrained Language Mode under AppLocker or WDAC, or the WebView2
runtime missing), `hirdd` reports `entraSignIn` absent with the reason, and the desktop shows it.

### The token and the nonce

The access token is useless without the PoP key, but it is still treated as a secret: it is
never journaled, logged, cached or shown; `desktop/entraSignIn` is a secret method, so its
frames never enter the compressed context (P616); and the hub drops the token as soon as
the server has accepted the assertion.

## Windows 365 and Azure Virtual Desktop sessions

On a Windows 365 Cloud PC tested on 2026-12-14, the user's working session came through
Windows App and the Windows 365 gateway. HIRD signed in over loopback with Entra on the classic
`rdp-tcp` listener. The Windows account was the same and single-session-per-user was enabled.
Windows disconnected the gateway client (Local Session Manager event 40, reason 5) and logged
on a second session. Later HIRD connections rejoined that second session. An explicit Windows
session switch returned 7069 (`ERROR_TS_INCOMPATIBLE_SESSIONS`). The sequence is consistent
with a split between the reverse-connect and classic RDP stacks. Microsoft's error reference
does not specify the internal compatibility rule.
[Windows 365 transport](https://learn.microsoft.com/en-us/windows-365/enterprise/understanding-remote-desktop-protocol-traffic),
[SxS stack](https://learn.microsoft.com/en-us/azure/virtual-desktop/troubleshoot-agent),
[Windows error codes](https://learn.microsoft.com/en-us/windows/win32/debug/system-error-codes--6000-8199-).

The Entra primary refresh token renewed and the network checks passed in the HIRD session.
Teams, Outlook and Edge were already running in the original session, and none of those
processes were in the second. Separate sessions using the same profile may explain why those
apps fail when opened again. The diagnostic did not inspect the apps' connection state.

A direct HIRD connection can disconnect an active Windows App client without warning. The
second session cannot be relied on for SSO-dependent apps or HIRD's Teams-call work in this
configuration. Ordinary Windows PCs without a gateway stack are expected to avoid this session
split. That expectation remains unverified. The [warning and gateway test](pending.md#windows-365-session-follow-ups)
are on hold at the owner's request.

## Typed failures (P694)

The session reports failures as values, not sentences, and the desktop chooses the next step
from them. IronRDP's typed errors (`ConnectorErrorKind::Negotiation`, `Credssp` with the SSPI error
kind, `EntraAuth` with its HRESULT, and the server's Set Error Info and disconnect reasons) are
kept, never flattened to text and searched for words. The hub reports them to clients as values, and each client words them.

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

The hub stores the certificate's SHA-256 in the user-only `<data>/desktop/servers.json`,
keyed by target, host, port and sign-in method. It also remembers the user's chosen method, the
user name and typed addresses. All viewers see the same trust decision.

- When a method has no pin, the hub negotiates that method and completes TLS to inspect its
  certificate. It closes the inspection before sending credentials, tokens or desktop input.
  A **typed** address requires the user's decision. For a **discovered** endpoint
  (`windowsHost`, `thisMachine`) with no trust history, the certificate can be pinned silently
  if it matches the discovery certificate. A different certificate or a new method on an
  already trusted endpoint requires a decision.
- During upgrade, an exact match between the legacy endpoint pin and the certificate inspected
  for the selected method migrates that pin to the method. The old `probed` value is discovery
  data. A different certificate requires a decision. The store also writes the latest trusted
  fingerprint in the legacy `pinned` field for an older hub reading the file.
- Every real session verifies its method's pin in its own TLS handshake. A mismatch stops
  before authentication, displays the previous and presented fingerprints (`pinned` and
  `presented`), and waits for the user to accept or reject the presented certificate. The
  decision updates only the selected method. Windows may present different certificates for
  NLA, Entra and TLS-only, and may renew them independently.
- Discovery's certificate can still supply the computer name for Entra's resource. A change to
  that discovery certificate alone leaves existing method pins and certificate decisions intact.

CredSSP also binds the password to the certificate's public key, so a relay cannot reuse it; the
pin protects the TLS-only and Entra methods, which have no such binding, and the user's view of
the screen.

## The session (P696)

`hird-rdp` (IronRDP, MIT/Apache-2.0) runs in the hub, one session per desktop, on its own thread with no socket and no
async runtime: tunnel bytes in, bytes for the tunnel out, decoded regions into a shared RGBA
screen with its dirty rectangle, and a wake when there is something new.

- **Asks, does not guess.** The hub's desktop goes through states that say what it needs —
  `NeedsCertificateDecision`, `NeedsPassword { user? }`, `NeedsEntraToken { resource, reqCnf }`,
  `Connecting`, `Connected`, `Closed(failure)` — based on the methods the probe found and the
  certificate that the selected method presented. An Entra desktop with a pin makes its key and
  gets its token before opening the authenticated session. If a new certificate is accepted
  after a mismatch, Entra makes a fresh key and gets a fresh token and nonce.
- **Reconnect** after a reachability failure starts a fresh probe and shows `Connecting` while
  it waits. A failed sign-in can reuse a successful probe. When the WSL route fails and
  discovery knows a reachable native route to the same machine, the failure names that route
  for the user to select. Retries require a user action.
- **Kerberos-free NTLM, for now.** NLA uses NTLM; Kerberos waits for P699.
- **Deactivation–reactivation.** A Server Deactivate All PDU (sent when the server goes from the
  logon screen to the user's desktop, after "sign in anyway", and on a resolution change) runs
  the Deactivation–Reactivation sequence (MS-RDPBCGR 1.3.1.3) with IronRDP's
  `ConnectionActivationSequence` and continues; it does not end the session.
- **Multitransport advertised, always declined (P729, Proposed).** The client's GCC request
  carries Client Multitransport Channel Data with `TRANSPORT_TYPE_UDP_FECR`, as mstsc and
  FreeRDP do. Both sign-in paths answer the server's Initiate Multitransport Request with
  `E_ABORT` (MS-RDPBCGR 2.2.15.2, 3.2.5.15.1), so the session stays on TCP and HIRD opens no
  UDP socket. Without the block, Windows fails a server-to-client dynamic channel write that
  falls inside a Deactivation–Reactivation and closes that channel for the rest of the
  session: sound, the Teams relay and any other dynamic channel could be lost on a resize
  (see [the research note](#dynamic-channels-across-a-reactivation-2026-12-14)).
- **"Another user is signed in."** Windows asks this inside the session when the account already
  has a session (a Cloud PC used from the Windows app, a laptop in use). It is ordinary screen
  content: the desktop shows it and the user answers with the pointer or keys. HIRD never
  answers it. Before signing in, the sign-in step says that signing in may disconnect a
  session of the same account elsewhere.
- **Size.** The session asks for the driving client's area in device pixels; a resize after connecting
  uses the Display Control channel when the server offers it, else the picture scales.
- **Nobody looking.** When no client shows the desktop, the session sends Suppress Output and
  the server stops sending pictures; when one does again, it asks for a full redraw.

## The tunnel's traffic (P697)

RDP over TLS is already encrypted and, for the picture, compressed. On HIRD's links (P616):

- The desktop's tunnel is opened **opaque**: its data frames travel plain, outside the shared
  compressed stream, so random TLS bytes neither cost CPU on both ends nor push useful history
  out of the window. `opaque` is an additive field of `tunnel/open`; an older `hirdd` ignores
  it and keeps compressing. The pictures to clients are already compressed (zstd or JPEG) and travel
  plain too.
- Pictures (hub → client) are **bulk** class and input (client → hub → target) is
  **interactive**, so a desktop never delays terminal echo or voice and a key press never
  waits behind a frame.
- The RDP client requests 32-bit color and advertises RemoteFX with surface commands and
  frame acknowledgements. It sets no RDP bulk compression type. The opaque tunnel starts
  with 1 MiB of credit, replenished as the RDP worker consumes bytes.

## Viewer time zone (P741, proposed)

If the hub advertises `desktopTimeZone: true` in `hub/hello`, the desktop or Android viewer
reads its device's civil time and sends optional `timeZone: { iana?, offsetMinutes }` on
`hub/desktop/open`. The offset is in minutes
east of UTC. The viewer opening a new session supplies its zone for the initial RDP handshake,
including when a sign-in step delays the connection. Joining a shared session or taking
control leaves its time zone as negotiated. A fresh open samples the device again. The hub
holds the offer in memory and does not use its scheduling time zone for RDP.

The hub sends the 172-byte `clientTimeZone` in RDP Client Info. It translates the device offset
to the RDP bias (`UTC = local time + bias`) and supplies standard and daylight transition
dates for stable yearly DST rules that fit the RDP format. Otherwise it sends the device's
current offset with both transition dates zero. With an absent or invalid offer it keeps
the previous default (zero bias, no rules). Older hubs receive opens without the field, and
older viewers omit it. The target and daemon protocol are unaffected.
[MS-RDPBCGR Extended Info](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/05ada9e4-a468-494b-8694-eb806a0ecc89),
[Time Zone Information](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/526ed635-d7a9-4d3c-bbe1-4e3fb17585f4),
[System Time](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/41b1f581-53c9-4f75-b9c2-9afc3cb9d08f).

CLDR maps `America/Sao_Paulo` to the Windows key `E. South America Standard Time`, which
Microsoft lists for Brasília at UTC−03:00. Windows documents the time zone key separately
from the localized standard and daylight names. The legacy RDP fields carry names for
display and explicit bias and transition data. The optional Dynamic DST fields carry
the key and use the client and server Dynamic DST capabilities. The pinned IronRDP
connector emits the legacy fields only and supplies no Dynamic DST key. For São Paulo,
HIRD sends bias +180, zero transition dates and the descriptive name `UTC-03:00`.
[CLDR Windows zones](https://github.com/unicode-org/cldr/blob/main/common/supplemental/windowsZones.xml),
[Microsoft default time zones](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/default-time-zones?view=windows-11),
[Windows Dynamic Time Zone Information](https://learn.microsoft.com/en-us/windows/win32/api/timezoneapi/ns-timezoneapi-dynamic_time_zone_information),
[MS-RDPBCGR client capabilities](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/00f1da4a-ee9c-421a-852f-c19f92343d73),
[MS-RDPBCGR product behavior](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/cbe1ed0a-d320-4ea5-be5a-f2eb6e032853).

Windows honors redirection when its **Allow time zone redirection** policy is enabled and
otherwise uses the server's time zone. HIRD sends client data only. The Windows policy and system clock are
administered on the server.
[Microsoft Windows policy documentation](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver#ts_time_zone),
[Windows 365 provisioning behavior](https://learn.microsoft.com/en-us/troubleshoot/windows-365/provisioning-errors#time-zone-redirection-error).

On 2026-12-14, a headless client tested a disposable Windows 11 VM snapshot with native UTC
and the Terminal Services policy `fEnableTimeZoneRedirection=1`. The lab runner issued a
logoff for the test user before each connection. The control run with no viewer data
reported `+00:00` in `Get-Date -Format o` and `Local` in `Get-TimeZone`. With
`America/Sao_Paulo` and offset −180, those commands reported `-03:00` and `UTC-03:00`,
respectively. `Get-TimeZone` also reported `UTC-03:00` as the standard name and
`-03:00:00` as the base UTC offset.

## Who owns a session (P698)

The owner's decision of 2026-12-12: the desktop belongs to the hub, not to a thread or a window.
The rest of this section is *Proposed*.

- **One session per desktop.** Opening a desktop that has a session joins it, from any client.
  Nothing on the wire names a thread.
- **One desktop, several routes.** The same Windows host can be reached from two targets (two
  WSL distributions of one PC, a discovered endpoint and a typed address). Entries are keyed by
  target, host and port; two entries are **the same desktop** only on independent evidence:
  - two discovered entries whose targets report the same machine identity for that desktop
    (`machineId` in `desktop/endpoints`: Windows' `MachineGuid`, read without an administrator
    through `reg.exe query HKLM\SOFTWARE\Microsoft\Cryptography /v MachineGuid`, or
    `/etc/machine-id` for a Linux machine's own server) **and** the same certificate;
  - or entries the user joined explicitly (**This is the same desktop as…**, kept in the hub).

  A certificate alone is not enough: two servers can present one certificate. An entry that is
  the same desktop as one with a session is shown with it (`sameAs`), and opening it joins that
  session instead of starting a second one, which would disconnect the first.
- **Every client that shows it gets the pictures**; input is taken from any of them. The client
  that last interacted **drives**: the desktop's size follows its area, as the cast's viewport
  follows the client that last interacted (P624). The others scale the picture.
- **Adaptive pictures (P716, Proposed).** A viewer offers `adaptiveTiles` together with
  `atomicPictures` and `clientPointer` on open. Otherwise the hub uses the bands below.
  A worker for that viewer copies a tile-aligned crop under the session screen lock, releases
  it and compares 64×64 tiles with the previous source pixels. Only changed tiles travel.
  The first picture and any change of dimensions cover the entire grid. A restarted session
  discards the encoder and ignores completions from its previous worker.
  - Each tile starts unknown. A lossless replacement or delta makes it exact. Only an exact
    reference may be XORed with new pixels. A JPEG replacement makes the tile approximate,
    even when the decoder seems to have reproduced the source. The hub never decodes its own
    JPEG. It estimates the cost of plain pixels and eligible deltas with at most two 4 KiB
    zstd probes per tile. A cheap delta wins directly. Costly opaque tiles can switch to JPEG
    even after a lossless picture, as when the first black screen becomes a wallpaper.
  - A picture uses kind 3 for each 512 KiB continuation and kind 4 for its final piece.
    The format and bounds are in [hird-desktop-codec](../crates/hird-desktop-codec/src/lib.rs).
    Groups of up to 32 same-mode tiles share a compressed payload. Each viewer decodes on a
    worker, fills gaps from its displayed pixels, presents a single patch and acknowledges it
    once. The hub schedules no second job until the previous job and picture have completed.
    New damage accumulates meanwhile. Once an ordered update is encoded it cannot be skipped.
  - An approximate tile unchanged for 600 ms is refined losslessly from the current screen:
    the first such tile and those right of it in its row, up to eight, and on a measured link
    no more than about 50 ms of it by the tiles' estimated sizes (text tiles are small, image
    tiles are not). Each tile counts its own quiet time, so a video, a carousel or a
    spinner does not keep the text beside it lossy. While change keeps pending, a refinement
    goes ahead of it at most every 100 ms and never twice in a row; the change follows in the
    next picture. A refinement in flight costs at most eight tiles (128 KiB raw) and its
    acknowledgement (decision `cast-slow-link`).
    Refinement stops when every tile is exact. No client polling or repaint timer is needed.
  - **Lean pictures on a slow link** (decision `cast-slow-link`, Proposed). A viewer with paced
    pictures goes lean when its link's bottleneck carries under about 400 KB/s (and stops over
    600 KB/s). The pacer measures it with probe trains: a picture's first fragments (up to four)
    go out together, so the last one's credit comes after the first's by the bottleneck's time
    to carry the rest, whatever the route's length or the pacing window. Jitter on the way and
    back stretches some trains and squeezes others, so the median of the last eight counts; a
    train of four is long enough that jitter cannot squeeze a slow link's to nothing. Once
    measured, the rate also bounds the pacing: fragments are spaced no more than the link takes
    to carry one, so a long but fast route does not spread a picture over its round trip.
    A long but fast route or a LAN never goes lean. Lean applies to motion, a change of at least
    four tiles: any tile in it that is not a tiny delta goes as a JPEG at quality 45 (70
    otherwise). A smaller change (a caret, a clock, a spinner) is never lean. A probe train is
    as long as the pacing window lets it go at once (at least two fragments, so a slow link that
    keeps the window small is still measured, and one held at a window of one sends, with
    nothing out, a train of two one fragment over it about once a second); the estimate holds
    until a new train changes it,
    through sustained motion that leaves no room for one and through idle spells. On a 1 Mbit/s link this cut a browser cast's pictures from about 10 KB to
    about 3 KB.
  - Each endpoint retains one extra RGBA reference per active viewer, 4 bytes per pixel plus
    tile metadata (7.91 MiB at 1920×1080, at most 256 MiB and 16,384 tiles at 8192²).
    This excludes transient crops, compressed pieces, the patch and display buffers. The
    encoded picture limit is 270,663,686 bytes. Closing the viewer releases its reference.
- **Compatibility pictures (P714).** The hub takes the bounding rectangle of changes since the
  viewer's previous picture. Each horizontal band carries a 13-byte header and up to 512 KiB
  of raw RGBA compressed at zstd level 1. This fits the 1 MiB frame limit even for noise.
  A viewer offering `atomicPictures: true` in `hub/desktop/open` gets kind 2 for every band
  except the last. Kind 1 completes the picture. The worker checks that the bands form one
  contiguous rectangle on the same screen, then decodes directly into a single patch.
  egui applies one texture update and Android receives one bitmap through JNI. Each viewer
  sends one `frameAck` after drawing the patch. The hub keeps only one picture in flight per
  viewer and accumulates new damage while waiting. There is no repaint timer. With an older
  viewer the hub sends only kind 1 and counts one acknowledgement per band. An older hub
  ignores the offer, so the new viewer also draws and acknowledges each kind 1 independently.
- **When no client shows it**, the session keeps its connection with output suppressed for
  **10 minutes**, so switching to a thread and back, or a phone locking its screen, does not
  sign the user in again. Then the hub disconnects; Windows keeps the user's session signed in
  (a disconnect, not a sign-out), and the next open signs in again. **Disconnect** in the
  toolbar ends it at once. A hub restart ends every session.
- **Needs you.** A sign-in step that needs the user (a password, a certificate decision, an
  Entra page that did not finish by itself) is a hub-level item in Needs you, named after the
  desktop, not a thread's request. Screen content (Windows' own prompts) is not.
- **No agent tools.** Agents have no access to desktops in this design; giving them some would
  be a later decision of its own.

## The Desktops place

- **The switch.** The sidebar's switch reads **Threads | Schedules | Desktops** (P627's
  component, a third entry; in a narrow sidebar a third icon, a monitor). The Commander has **Go
  to Desktops**. Android has the same third tab, from the shared controller (P376).
- **The list**, drawn like the thread list and grouped by machine (target). Line 1: the state
  mark (connected, signing in, needs you, failed), the desktop's name (the certificate's name,
  else the address). Line 2: the target, `host:port` when typed, and the method. **New** in this
  place adds a desktop by address, from a chosen target. Search filters it.
- **The main area** is the desktop: its picture, and the sign-in steps in place (the method
  choice, the user name and password, the certificate, the Entra page or its progress). The
  toolbar has the method, Sign-in options, Ctrl+Alt+Del, Fit / 100 %, Disconnect, and the
  certificate.
- **egui**: the picture is a texture updated with the changed rectangles only; the UI repaints
  when the hub sends a frame, never on a timer (invariant 7). Pointer and wheel map to desktop
  pixels; keys map to set-1 scancodes from egui's physical keys, so the remote keyboard layout
  decides characters. While the desktop has focus it takes every key egui receives; losing
  focus sends Release All.
- **Android**: frames reach Compose through a shared buffer, not JSON view frames. Input and
  the two orientations are [below](#touch-keys-and-android-p698).

### Committed text (P742)

Android soft-keyboard and egui input-method commits use the `hub/desktop/input`
text event. The egui RDP viewer discards native clipboard paste events. The hub
hands each commit to the RDP session as a single string. The session sends Unicode key presses and releases in Fast-Path
packets of up to 12 Unicode scalars, with at least 16 ms between text packets
at the sender. Each scalar's full UTF-16 sequence stays in the same packet.
Repeated characters, combining marks, and the order of later viewer input are
preserved. The worker can receive server data between packets. Physical keys
still use scancodes.

A loopback TLS RDP receiver saw the same ordered events for both the original
and paced paths, including for 260- and 3,120-scalar mixed Unicode commits. For
260 scalars, the original path sent 528 transport writes in a burst. The paced
path sent 30 writes, and the receiver saw the complete input in about 342 ms.
A private attach client also sent both fixtures through the hub and `hirdd`'s
tunnel. The TLS receiver saw all 564 and 6,724 keyboard events in order,
including the physical keys around the text.
In the Cloud PC run, a single `hub/desktop/input` text event of roughly 255
characters dropped and repeated characters in PowerShell 5.1 with PSReadLine
in Windows Terminal. Separate 12-character requests sent 600 ms apart were
correct for commands of up to about 420 characters. The Cloud PC run did not
measure the shortest reliable interval. FreeRDP Shadow accepted the Unicode
events in a private Xvfb session and reported that its X11 backend could not
inject them into the editor. The headless Windows VM opened the target apps,
but the test could not verify editor or prompt focus reliably. Those captures
are invalid. Application delivery on the Cloud PC remains to be verified.

## A thread beside the desktop (P698, the owner's request)

The owner's request of 2026-12-12: while working in a desktop, the user keeps an eye on a
thread and talks to it, without leaving the desktop.

- **The side panel.** The desktop's toolbar has **Thread** (a speech bubble). It opens a slim
  panel at the right with a thread picker in its header (the thread list's search and rows, in
  a menu) and that thread below, in the narrow layout: transcript, Needs-you cards and composer,
  fully usable (read, send, answer requests and approvals). It is the **same egui thread view**
  that already works beside the side pane (its 320-point minimum, the composer's buttons on
  their own row below 500 points; [07](07-ui.md#composer)), drawn in a column, not a new chat.
  What egui lacks today is only the panel's header picker and hiding the transcript's timeline
  gutter at that width. The panel's width is dragged and remembered; the last thread chosen is
  remembered per desktop in the window. Choosing a thread binds nothing: the desktop stays
  hub-level and one session per desktop; the panel is a view of a thread beside it.
  A thread opened from inside the panel — an agent pill, **Open worker**, a card's link —
  opens in the panel: the desktop stays, and the panel's thread for that desktop becomes the
  opened one, on both frontends.
- **The desktop fits its area by resizing, not scaling.** When the area changes — the panel
  opens, closes or its divider is dragged, the window is resized, full screen toggles, a phone
  turns — the hub asks the server for the area's real size over the **Display Control** channel
  (MS-RDPEDISP) once the size has stayed put for 300 ms. The worker waits for the
  server's capabilities on the current channel, including after a reopen. Windows can
  ignore a layout on reconnect even after sending those capabilities. The worker checks
  the active size after 500 ms, then 1 s and 2 s after each resend. It resends only while
  the size differs from the requested layout within the server's limits, at most three
  times. A new request replaces the old one. A scale-only change still goes out once.
  The hub reports the dimensions from activation and the picture changes size on
  reactivation ([The session](#the-session-p696)). Until then, and on a server that refuses or lacks
  Display Control, the last picture is scaled to fit, letterboxed, and the toolbar's size menu
  says why ("This server does not resize; the picture is scaled"). The
  size requested follows the driving client ([Who owns a session](#who-owns-a-session-p698));
  others scale. Resize over this link remains to be verified with xrdp.
- **Full screen, in two forms** (the owner's request, 2026-12-12). **Full screen** in the
  toolbar gives the desktop the whole window, with the chat either **docked** or **over** the
  desktop, and the user switches between them from the chat's header (a dock and an undock
  button):
  - **Docked**: the side panel keeps its piece of the screen at the right and the desktop is
    resized to exactly what is left, so the remote screen announces the size it really has.
    Dragging the divider resizes it again (debounced, above).
  - **Over the desktop**: the desktop keeps the whole screen and the panel closes into a
    **bubble**: the chosen thread's
  harness icon in a 40-point circle at the bottom-right corner, draggable to any edge and
  remembered. It wears the thread's marks as the Pill does: a needs-you badge, the unseen
  outline, the running arc. A click expands the chat over the desktop as a floating panel the
  size of the side panel, anchored to the bubble's edge; a click on the desktop, or Escape in
  the chat, collapses it. With no thread chosen the bubble opens the picker. The desktop is
  not resized when the overlay opens.
- **HIRD's sign-in steps are never covered.** A sign-in step (method, password, certificate,
  Entra progress) is drawn in the desktop's area above everything: while one shows, an expanded
  chat collapses to the bubble, and the bubble moves off the step's card. Windows' own prompts
  are part of the picture; the bubble can be dragged off them.
- **Keys go to exactly one place.** A click in the picture gives the desktop the keyboard; a
  click in the chat or the bubble gives it to the chat. While the desktop holds the keyboard it
  takes every key, except **Ctrl+Alt+Home**, which hands the keyboard back to HIRD (the chat,
  or the toolbar when no chat is open), and **Ctrl+Alt+Break**, which toggles full screen, as
  Windows' Remote Desktop client does. Whenever the desktop loses the keyboard it sends Release
  All, so no key stays pressed on the remote side.
- **Android** has the same panel, dock and bubble, designed per orientation
  [below](#touch-keys-and-android-p698).

## Touch, keys and Android (P698)

Everything in Desktops is for Android as much as for egui (the owner, 2026-12-12): the switch's
third tab, the list, every sign-in step, the desktop with touch, the chat docked and over it,
full screen and the dynamic resize, in **portrait and in landscape**, each designed on purpose.
One controller model drives both clients.

### Client cursor (P715, Proposed)

Android and egui offer `clientPointer: true` on open. The hub sends an initial
`hub/desktop/pointer` notification for that stream, including to a viewer joining a running
session. This confirms the offer. A viewer on an older hub gets no confirmation and leaves the
cursor to the picture. IronRDP decodes pointer changes separately from the shared screen.
Only a viewer that omitted the offer gets the bitmap composited into its picture tiles.

The client hides the system pointer over the remote surface. The mouse, virtual trackpad and
real touch update one cursor immediately, in desktop pixels. The server can hide it, restore
the default arrow or supply an RGBA bitmap and hotspot. When Windows hides the pointer
after a direct touch, a local ring marks the last contact until the input tool changes or
the server moves the pointer. Position and shape travel independently
of picture acknowledgements. A shape change alone leaves local motion intact. The hub forwards
movement to other viewers and accepts server repositioning. To avoid snapping back on delayed
echoes, it ignores server positions matching the last 256 local moves for up to two seconds.
An intentional server warp to one of those exact coordinates can therefore be missed.

### Two ways a finger drives the desktop

The owner's decision of 2026-12-12 ("better to cover both"):

- **Pointer mode**, the default when no mouse is in use: HIRD draws a **virtual cursor** over the
  picture, and the finger moves it like a trackpad, because a direct tap is too imprecise on a
  desktop shown that small. The cursor is drawn with the server's own pointer shape when IronRDP
  delivers one (`PointerBitmap`), else an arrow.
- **Touch mode**, a toggle in the toolbar: real Windows touch through the multitouch input
  channel (MS-RDPEI; `ironrdp-rdpei` 0.3 has the client), for applications made for touch. It is
  offered only where the server opens that channel, and otherwise shown disabled with the reason.
- **A mouse or a hardware keyboard** behaves as on the desktop. The choice is made per pointer
  event, by the event's own tool type, as the browser cast does (P625), never by asking which
  devices are attached.

*Proposed details*, the gestures of pointer mode: one finger drags the cursor (relative, with
acceleration); a tap clicks where the cursor is; a two-finger tap is the right button; a
two-finger drag scrolls; touch and hold, then drag, is a drag with the left button down; a pinch
zooms **the view** locally (the remote size does not change), and a zoomed view follows the
cursor near its edges. A double tap is a double click at the cursor.

### Keys

The soft keyboard's text goes as Unicode key events; a **key row** above it gives what a phone
lacks: Ctrl, Alt and Win (each latches for the next key, a second tap holds it), Esc, Tab, the
arrows, and a page with F1–F12, Home, End, PgUp, PgDn, Del and Ctrl+Alt+Del. The row exists in
both orientations and on egui when it runs on a touch screen without a keyboard.

### The size a phone asks for

A phone's area in its own pixels would make a remote desktop of a few hundred points, too small
to use. So the client asks Display Control for its area in **physical pixels** together with a
**scale factor** from the screen's density (for example 1080 × 1280 at 250 %); Windows then lays
out its interface at a readable size and the picture is sharp. Whether Windows honours the
scale factor over Display Control is to be verified live; if not, the client asks for a
size with a minimum width of 1024 and relies on the local zoom.

The **soft keyboard never resizes the remote desktop**: it covers the lower part, the view pans
so the cursor stays visible above the key row, and the remote size stays as it was. This avoids
a reactivation each time the keyboard opens, and matches P626 for the cast browser.

### Portrait

- **The list** and the **sign-in steps** are ordinary full-width screens (the password form, the
  certificate, the Entra progress, the method choice).
- **The desktop** fills the width at the top of the screen, at the remote aspect, with the
  toolbar folded into a ⋮ menu beside the key row.
- **The chat docked** sits **below** the desktop: a divider splits the height (40 % chat by
  default, dragged and remembered), and the desktop is resized to the part above. A side-by-side
  dock is not offered in portrait: a desktop narrower than a phone is unusable.
- **The chat over it**: the bubble, and a tap opens the chat as a bottom sheet at half height,
  dragged up to full; the desktop keeps its size.
- **With the keyboard open** a docked chat collapses to the bubble for as long as the desktop has
  the keyboard; the composer's keyboard is the chat's, and the desktop stays visible above the
  sheet.

### Landscape

The short-height layout of P626 applies (at least 600 dp wide and under the short-height bound):

- **The desktop** takes the full height, full screen by default with the system bars hidden; a
  swipe from the edge shows them for a moment.
- **The chat docked** is a side panel at the right, the desktop resized to the rest, as on egui;
  the list is in the drawer.
- **The chat over it**: the bubble opens a panel from the right edge over the desktop, the width
  of the docked panel.
- **With the keyboard open** almost no height is left: the desktop shows the strip above the key
  row, panned to the cursor; the composer keeps to one line as P626 says; a docked chat stays
  docked.

### Tablet and unfolded

At the expanded width the egui layout applies as it is: the switch, the list beside the desktop,
the side panel and full screen.

### Verification planned

Both orientations on the `yaac-phone` and `yaac-tablet` emulators once the Android slice exists;
MS-RDPEI and the scale factor live against the test VM.

## Kerberos (P699)

A domain machine that refuses NTLM needs Kerberos, whose KDC the window cannot reach. The KDC
traffic will go the way RDP does: `desktop/kdc { realm }` asks `hirdd` for the realm's KDCs
(DNS SRV `_kerberos._tcp.<realm>`, resolved on the target), and IronRDP's network client sends
each KDC request through its own tunnel to port 88. Not in the first slices.

## Protocol summary

HIRD protocol (hub → `hirdd`):

| Method | Purpose |
| --- | --- |
| `desktop/endpoints` | → `{ endpoints: [ { host, port, kind, protocol, probe } ], reason? }` |
| `desktop/probe` | `{ host, port }` → `{ reach, methods: [ { method, accepted, failureCode? } ], certificate?, reason? }` |
| `desktop/entraSignIn` | feature `entraSignIn`: `{ resource, reqCnf, authority?, loginHint? }` → `{ accessToken, aadNonce, resource }`; a secret method |
| `tunnel/open` | existing; gains the additive `opaque` field (P697) |

Attach protocol (client → hub), *Proposed*:

| Method | Purpose |
| --- | --- |
| `hub/desktop/list` | The desktops of every target and the saved typed ones, with their probe, remembered method and state; changes arrive as `hub/desktop/changed` |
| `hub/desktop/add` / `remove` | Save or forget a typed address (and its pin) |
| `hub/desktop/observeTeams` | `{ target, host, port, enabled }` → `{}`. Save the choice for the next connection. |
| `hub/desktop/open` | `{ target, host, port, width, height, scale?, timeZone?, clientPointer?, atomicPictures?, adaptiveTiles?, pacedPictures?, teamsRelay? }` → `{ stream, desktop, pacedPictures?, relayStream? }` joins or starts the session. Frames arrive on `stream`. |
| `hub/desktop/pointer` | Hub → opted-in viewer, `{ stream, position?, shape? }`. Shape is `arrow`, `hidden` or `bitmap` with width, height, hotspot and base64 straight-alpha RGBA up to 384 × 384. |
| `hub/desktop/answer` | A sign-in step: the method, a certificate decision, user name and password (a secret method), or the Entra code from the client's browser |
| `hub/desktop/input` | Pointer, wheel, keys, Release All; interactive class |
| `hub/desktop/frameAck`, `hub/desktop/hide` | Pacing; this client no longer shows it |
| `hub/targetBrowser/pictures` | `{ target, cast, pacedPictures? }` → `{ stream, pacedPictures? }`: the browser cast this window started comes on `stream` as these pictures, with the same `frameAck`, `hide` and fragment credits (P748; [11](11-preview.md#browser-on-the-target)) |
| `hub/desktop/disconnect` | End the session now |
| `hub/desktop/moved` | Hub → the window concerned: its stream now shows the same machine's session reached another way; the window selects that entry |

The daemon advertises `remoteDesktop` and, where eligible, `entraSignIn` in `initialize`'s
features; a daemon without them answers `method_not_found`, which the dialect folds into a
missing feature, and Desktops lists that target's desktops as unavailable with the reason.

## Media layer

**Proposed (P723, P724).** This is a local rendering experiment with synthetic
pixels. It adds a rendering surface without a call engine, new media connection,
Teams negotiation, camera capture or Settings entry. It leaves the existing
Teams relay and observer independent. A future engine would run on the
controlling viewer.
Decoded call frames never travel through the hub, attach link or JSON views.
A busy desktop still owes one ACK for each ordered picture. Video can discard
any number of intermediate frames independently of that ACK.

### Handoff

The [Rust media layer](../crates/hird-core/src/desktop_media.rs) belongs to one
visible desktop. A slot and an increasing generation identify one source.
The viewer adds a fresh `VideoSource` for that generation and drains every
slot on a coalesced wake or a change of membership. `take` immediately moves
out the latest change or returns nothing. The first frame adds the surface.
Each subsequent frame carries its own dimensions. A pause releases pixels and
leaves a placeholder. A new frame resumes it. Clear or removal retires the
surface. A replacement cannot inherit a pending image or a returned buffer.
The owner drops the layer and presentation resources when leaving the viewer.

* The source does decoding, colour conversion and A/V scheduling off the UI
  thread before publication. HIRD checks increasing stream-relative presentation
  times (`Duration`) but never waits on them. A separate local monotonic
  `Instant` dates publication before the wake. The renderers can correlate
  a frame by sequence without comparing clocks on different hosts.
* The adapter contract agreed with the port is one viewer per surface,
  `take_timed` for generation, handoff instant and frame or clear, and
  `recycle` for an optional spare moved buffer. An adapter must bind events to
  the right generation, assign sequence numbers if needed and discard stale
  clears. The pixels are tightly packed RGBA8, top left first, stride
  `4 × width`, opaque alpha. The source guarantees opacity. No additional
  colour transform runs here. The port uses codec defaults and has no negotiated
  matrix or range yet. Local preview would be an independent source.
* Four slots can hold, for example, two participants, a preview and a share.
  These are engineering limits, with no confirmed remote stream count or
  layout. Both dimensions must be at least 16 pixels, the shorter at most
  1080 and the longer at most 1920. Check these before multiplication, exact
  byte length before drawing and capacity before reuse
  (up to 8,294,400 bytes). A single full-size buffer is 7.91 MiB, four are
  31.64 MiB. Budget separately for the producer's working and spare buffers
  and each frontend's display resources. The source must bound allocation
  before decode and throttle publication and wakes upstream. The consumer
  independently limits accepted frames to 60/s per slot with one spare
  arrival for jitter, using its own clock. Malformed frames cannot extend
  the life of the last picture.
* A sleeping watchdog tracks the last accepted handoff per slot. It wakes the
  viewer on two seconds of silence, once. There is no idle repaint loop.
  Only the developer source generates a cadence. Its single worker publishes
  through one replaceable slot per stream, reusing overwritten or returned
  allocations. It signals the consumer as each slot's burst completes so
  an early frame can start uploading while the producer fills other slots.
  A late consumer sees the newest complete frame. No backlog accumulates. `synthetic_sequence` can change size and rate, send bursts or
  pause. Sample red at the centres of a 16 × 4 grid (threshold 128, row
  major, low bit first). The first 32 bits encode sequence, the rest encode
  milliseconds from stream start modulo 2³².

### Placement

A floating tile moves and resizes inside the visible desktop pane. It stays
upright. A desktop placement takes a rectangle and optional clip in original
desktop pixels. Normalize by the current picture dimensions, rotate by zero
to three clockwise quarter turns and project into the full picture destination
after pan, zoom, scaling and letterboxing. Fit the video at its aspect ratio
inside this rectangle, then intersect with the transformed clip, picture and
visible pane. Clipping crops the result without moving or stretching it.
Use the picture still on screen while a new desktop size is pending. An
orientation change that merely lays out an upright picture again needs zero
turns. All remote rectangles here are synthetic.

### Future camera preview and indicator

The call integration would reserve one of the four slots for self-view
when the user grants camera access. A local preview source would use the
same contract and its own generation. It would take frames from the existing
camera worker, so showing a preview never opens a second camera. Distinguish
the preview by its local source binding, never by remote labels or pixels.
Default to a movable floating tile. Hiding or pausing a preview does not
prove the camera stopped.

The viewer should display a camera icon and **Camera on** beside the tiles
in HIRD's own controls, above the remote pixels, including full screen
and docked layouts. Keep it visible if self-view is hidden or stalls.
Drive it from actual local capture state. Keep the indicator through a stop
request until the device is released. A remote message cannot switch it off.
Stop capture and retire the generation when the controlling viewer leaves.
Neither capture nor the indicator is part of these synthetic scenes.

### Linux egui measurement method

The on-demand benchmark runs the egui wgpu renderer offscreen on Linux. It
paces draws at 59.94 Hz to sweep the phase relative to the video producer.
It reads back rows from the rendered target and checks the sequence and time
encoded in every tile. Handoff to display ends at GPU completion and readback.
Physical scanout, an OS window compositor and video decoding are outside that
interval. The busy case sends alternating 1280 × 720 lossless pictures through
the picture worker at up to 30 pictures/s and admits the next picture only
after the previous one draws.

For wgpu, a worker can box-filter a frame by two or four when the previous
mapped width fits the smaller image and both dimensions divide evenly. It
uploads the texture before passing it to egui. The renderer pins each bound
texture and keeps the UI thread out of the upload fence wait. The worker
allows at most two upload batches in flight.

Run the benchmark and screenshot fixtures from the repository root with a
Vulkan adapter. The test and development profiles use opt-level 2 and no
debug info, with the workspace's opt-level 1 override for dependencies.

```sh
export CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_PROFILE_DEV_OPT_LEVEL=2 CARGO_PROFILE_TEST_OPT_LEVEL=2
HIRD_VIDEO_SHOTS=target/egui-video-shots cargo test --locked -p hird-app --lib video_scenes -- --ignored --nocapture
HIRD_VIDEO_CASE=1080,30,4,1,20 cargo test --locked -p hird-app --lib video_latency -- --ignored --nocapture
```

The case arguments are source height, fps, stream count, busy desktop (0 or 1)
and run length in seconds. Use zero streams for the matching baseline. To
exercise the synthetic source in a desktop viewer, set
`HIRD_DESKTOP_MEDIA=1` through `4` for floating tiles, or `overlay` for a
clipped rectangle. Select `HIRD_RENDERER=vulkan` for native texture uploads
on Linux. The automatic Glow renderer uses egui texture deltas and requires
its own performance validation.

### Linux egui measurements on RTX 2060, Rust test opt-level 2

The complete matrices and 30-minute soaks below used `d87f07f5`. The shared
handoff and box filter, egui video texture and picture workers, and Android
video receiver and overlay renderer are unchanged in the later integration
of Teams preflight and controls.

Each case ran for 20 seconds on Vulkan (NVIDIA driver 620.73.04, Ryzen 7
3700X, Rust 1.100.1). Other builds ran on the host CPU during the matrix.
The emulator was offline, and this was the only GPU benchmark running.

Handoff to display is p50/p95/p99 in milliseconds. Skips are missing frame
sequences before the last presentation. Zero to four frames were still
pending at the measurement boundary, and the latency percentiles include
only frames that drew. UI p95 is wall time from taking a desktop patch and
building the frame through command submission. GPU readback waits are
outside that interval. The four busy video tiles use the same 29.9 desktop
pictures/s as the control. CPU deltas are percentage points of one core,
including the synthetic source and measurement. RSS deltas are high-water
marks relative to the matching baseline, 305.1 MiB and 0.1% CPU for still
and 316.5 MiB and 20.8% CPU for busy. The texture column counts texel bytes
in the worker's native pool, separately from process RSS.

| Desktop | Video | Handoff → display ms | Skipped / produced | UI p95 ms | ΔCPU pp | Δpeak RSS MiB | Peak video texture MiB | Desktop fps |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Still | Baseline | — | — | 0.36 | 0 | 0 | 0 | 0.0 |
| Still | 1 × 720p30 | 11.46/19.64/22.03 | 0 / 601 | 0.41 | +5.9 | +14.0 | 3.5 | 0.0 |
| Still | 4 × 720p30 | 13.21/21.29/24.60 | 0 / 2400 | 0.83 | +27.9 | +25.0 | 14.1 | 0.0 |
| Still | 1 × 720p60 | 11.94/20.62/23.54 | 16 / 1201 | 0.82 | +12.1 | +14.4 | 3.5 | 0.0 |
| Still | 4 × 720p60 | 10.58/17.18/20.28 | 133 / 4796 | 0.74 | +42.0 | +26.0 | 14.1 | 0.0 |
| Still | 1 × 1080p30 | 14.03/20.61/22.34 | 0 / 600 | 0.41 | +12.3 | +19.5 | 7.9 | 0.0 |
| Still | 4 × 1080p30 | 13.48/23.50/30.85 | 0 / 2400 | 1.50 | +50.1 | +44.0 | 31.6 | 0.0 |
| Busy | Baseline | — | — | 5.36 | 0 | 0 | 0 | 29.9 |
| Busy | 1 × 720p30 | 17.12/27.21/30.42 | 0 / 601 | 5.45 | +7.4 | +9.9 | 3.5 | 29.9 |
| Busy | 4 × 720p30 | 13.67/21.32/25.31 | 0 / 2404 | 6.21 | +24.6 | +21.3 | 14.1 | 29.9 |
| Busy | 1 × 720p60 | 14.22/25.06/28.75 | 5 / 1199 | 6.23 | +11.4 | +10.4 | 3.5 | 29.9 |
| Busy | 4 × 720p60 | 13.09/23.90/30.58 | 117 / 4804 | 5.46 | +40.9 | +24.8 | 14.1 | 29.9 |
| Busy | 1 × 1080p30 | 18.18/27.50/30.91 | 0 / 601 | 5.43 | +13.8 | +15.6 | 7.9 | 29.9 |
| Busy | 4 × 1080p30 | 15.86/25.62/31.94 | 0 / 2402 | 6.11 | +50.8 | +39.7 | 31.6 | 29.9 |

All measured Vulkan cases met the 35 ms p95 target. Before reduction, the
four-stream 1080p30 runs had 56.62 ms still and 37.36 ms busy handoff
p95, and 9.26 and 10.15 ms UI-submit p95. Reducing to the mapped tile size
cut the maximum pool from 94.9 to 31.6 MiB and brought the same cases to
39.70 and 34.88 ms, with UI-submit p95 of 0.59 and 4.79 ms. wgpu copies
texture data into staging memory while holding its pending-writes lock.
Smaller uploads reduce work that can overlap the UI's queue submission.
The final 4 × 1080p30 UI-submit p95 was 1.50 ms still and 6.11 ms busy,
against 5.36 ms for the no-video busy control. The remaining still-desktop
latency improved after the producer started waking each completed stream
independently and the shared box filter switched to packed channel sums.
In an isolated opt-level 2 probe at 1920 × 1080 the new filter produced
the same bytes and averaged 0.66 ms per reduction, down from 1.72 ms.

The Vulkan screenshot fixtures checked four tiles, clipping against a
letterboxed desktop and alignment while zoomed and panned. The rapid
drop/reopen test and all matrix processes exited cleanly. The measurement
covers tiles sized for the viewport, with full-size source buffers
throughout. Simultaneous full-resolution uploads at larger display sizes,
OS presentation and the Glow fallback have no validated budget here.

### Linux 30-minute soak

One 720p30 stream over a still desktop completed in the same optimized
test profile and exited cleanly. Pixel checks verified 53,996 frames
with five skipped. Handoff to readback was 12.27/19.81/22.12 ms
and UI-submit time was 0.46 ms p95. The one-minute latency p95 samples
ranged from 19.20 to 20.36 ms throughout, with no upward trend. The
process used 6.8% of one core and the video texture pool peaked at 3.5 MiB.
Minute RSS ranged from 310.8 to 321.6 MiB. The median moved from 317.3
MiB in the first five minutes to 321.4 MiB in the last five, a 4.1 MiB
increase. RSS includes driver and allocator memory and does not isolate
retained allocations. Host builds and a software-rendered VM probe ran
during parts of the soak. Neither used the measurement GPU.

### Android measurements on yaac-phone, Rust release opt-level 2, LTO off, 16 codegen units, non-debuggable APK

The 60 Hz emulator used host graphics acceleration on the RTX 2060. This
measures guest presentation. A physical phone and panel scanout are outside
the test. See the [device instructions](14-android.md#viewer-local-video-test)
for reproduction and timestamp matching. Each case ran for ten seconds
after three seconds of warm-up, with compilation active on the host CPU.
Of 6,379 committed draws, 6,378 matched presentation timestamps. One video
sequence had no presentation timestamp and is excluded from latency.
PixelCopy verified the last stable sequence and timestamp in every surface.

Handoff to display is p50/p95/p99. Skips count missing sequences between the
first and last committed sequence per stream, summed across streams. The
span can differ from requested fps × time when production runs late or a
boundary frame lands outside the interval. UI time is p95 for the window
from DrawStart to SyncQueued. The video draw alone took at most 0.08 ms p95.
Deltas include generation and measurement, relative to a separate run with
zero video streams. CPU is percentage points of one core. PSS is median
sampled process memory. The still baseline used 1.0% and 72.6 MiB. With a
changing 1280 × 720 desktop through the picture decoder and one ACK per draw,
the baseline was 87.6%, 90.3 MiB and 59.2 pictures/s.

| Desktop | Video | Handoff → display ms | Skipped / span | UI p95 ms | ΔCPU pp | ΔPSS MiB | Desktop fps |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Still | Baseline | — | — | — | 0 | 0 | 0.0 |
| Still | 1 × 720p30 | 29.26/31.42/35.76 | 0 / 299 | 0.86 | +20.5 | +4.2 | 0.0 |
| Still | 4 × 720p30 | 28.61/30.82/38.93 | 0 / 1200 | 0.61 | +27.9 | +34.2 | 0.0 |
| Still | 1 × 720p60 | 20.94/38.21/39.19 | 151 / 598 | 0.51 | +33.5 | +30.1 | 0.0 |
| Still | 4 × 720p60 | 31.05/32.70/33.46 | 4 / 2400 | 0.49 | +52.9 | +41.2 | 0.0 |
| Still | 1 × 1080p30 | 23.14/40.63/42.47 | 0 / 300 | 0.50 | +35.4 | +44.6 | 0.0 |
| Still | 4 × 1080p30 | 38.39/42.48/44.29 | 0 / 1196 | 0.53 | +51.0 | +57.4 | 0.0 |
| Busy | Baseline | — | — | 0.86 | 0 | 0 | 59.2 |
| Busy | 1 × 720p30 | 23.47/25.91/39.62 | 0 / 300 | 0.84 | +5.5 | +29.4 | 58.7 |
| Busy | 4 × 720p30 | 23.59/26.63/39.54 | 0 / 1200 | 0.96 | +14.4 | +24.3 | 58.6 |
| Busy | 1 × 720p60 | 35.29/51.78/52.02 | 26 / 600 | 1.32 | +15.5 | +21.8 | 59.1 |
| Busy | 4 × 720p60 | 21.87/32.15/38.07 | 180 / 2391 | 0.95 | +29.3 | +41.2 | 58.3 |
| Busy | 1 × 1080p30 | 26.21/42.10/44.50 | 0 / 300 | 0.78 | +26.5 | +49.4 | 58.1 |
| Busy | 4 × 1080p30 | 29.60/44.57/48.88 | 4 / 1201 | 1.38 | +35.7 | +64.3 | 53.4 |

Eleven video cases met 50 ms at p95. One busy 720p60 stream reached
51.78 ms, and the still 720p60 single-stream run skipped 151 of 598.
With build processes paused on the host, two 20-second repeats of the
busy case measured 27.78 and 28.58 ms p95, with 5 and 4 skips across
1,199 sequences and 59.6 desktop pictures/s in each repeat. The still
repeat reached 28.90 ms p95 with 5 skips across 1,200 sequences and one
unmatched presentation. These runs show variation with the 60 Hz
producer and guest presentation phase and host load. Only matched,
presented frames contribute to the latency percentiles.

Four busy 1080p30 streams reached 44.57 ms p95 and kept 53.4 desktop
pictures/s. CPU and memory deltas include changes in desktop throughput.
Sampling with a forced GC instead of `meminfo --local` raised the
worst p95 to 54.47 ms in an earlier trial.

The first full-size bitmap path took 83.67 ms p95 for four busy 1080p30
streams (644 of 704 shown, 258 MiB PSS). Reducing each input by two on the
worker when the mapped tile could use that resolution brought the same
six-second probe to 46.08 ms (716 of 720, 175 MiB). Keep the Canvas path
and redraw on the next animation frame. In a separate busy single-stream
720p60 trial immediate invalidation skipped 79 of 600 and the desktop fell
to 23.5 fps. Recheck on real hardware before committing to a phone budget.

### Android 30-minute soak

One 720p30 stream over a still desktop completed on the same 60 Hz
emulator and APK profile. PixelCopy verified the final frame. All 53,991
committed draws matched presentation timestamps. The sequence span was
53,999, with eight skipped. Handoff to display was 35.44/37.66/40.39 ms,
and UI time was 0.22 ms p95. The first and last five minutes presented
30.00 and 29.98 unique frames/s at 37.36 and 38.52 ms p95, respectively.
The process used 19.5% of one core. PSS ranged from 69.2 to 115.0 MiB
at one sample per minute, with an 88.6 MiB median. It rose and fell
throughout the run. These samples show no sustained memory growth or
loss of presentation rate over the measured interval.

### Android comparison across Teams preflight changes

A cold regression run after merging `2b073c40` showed 149.71 ms p95 for
four still 1080p30 inputs, with only 659 sequences in ten seconds.
The host was compiling, and the emulator logged invalid graphics-buffer
bindings. To check the released desktop path, we built the same media
fixture on `c34426e1` and `2b073c40` and alternated four 20-second tests
on one warmed AVD with compilation paused. Both APKs used the Android
profile above. The fixture sent changing pictures with zero video
streams, allowing one outstanding picture per draw acknowledgement.

| Pair | Main base | Desktop fps | Picture ACKs | Unfilled 60 Hz opportunities | UI p50/p95/p99 ms | Matched draws |
| --- | --- | ---: | ---: | ---: | --- | --- |
| 1 | Before #81 | 59.55 | 1191 | 9 | 0.23/0.56/1.46 | 1190/1190 |
| 1 | With #81 | 59.45 | 1189 | 11 | 0.25/0.60/1.54 | 1188/1188 |
| 2 | Before #81 | 59.40 | 1188 | 12 | 0.25/0.42/1.20 | 1187/1187 |
| 2 | With #81 | 59.91 | 1199 | 2 | 0.24/0.42/1.06 | 1198/1198 |

Unfilled opportunities subtract ACKs from the nearest whole number of
refresh intervals in the wall-clock window. The fixture waits for each
ACK, so these are unused refresh opportunities rather than discarded
source pictures. The comparisons showed no material slowdown in the
ordinary desktop picture path on this emulator.

The warmed short comparison below used ten-second samples. A single
busy 4 × 1080p30 run with #81 exceeded 50 ms. Desktop throughput rose
slightly and UI time fell in that pair.

| Main base | Desktop | Video | Handoff to display p50/p95/p99 ms | Skipped / span | UI p95 ms | Desktop fps |
| --- | --- | --- | --- | --- | ---: | ---: |
| Before #81 | Still | 4 × 1080p30 | 25.66/34.36/42.90 | 0 / 1200 | 0.89 | — |
| With #81 | Still | 4 × 1080p30 | 24.37/41.61/46.68 | 2 / 1196 | 0.41 | — |
| Before #81 | Busy | 4 × 1080p30 | 30.75/35.28/45.29 | 5 / 1200 | 1.15 | 58.0 |
| With #81 | Busy | 4 × 1080p30 | 23.73/51.78/55.25 | 3 / 1204 | 1.02 | 58.7 |
| With #81 | Still | 4 × 720p60 | 21.53/23.08/29.65 | 77 / 2396 | 0.41 | — |
| With #81 | Busy | 4 × 720p60 | 25.33/26.62/28.23 | 48 / 2401 | 1.07 | 58.5 |

Two additional alternating 20-second comparisons of busy 4 × 1080p30
measured 37.95 and 36.28 ms p95 before #81 and 31.55 and 38.08 ms with #81.
DrawStart to guest present p95 was 18.79 and 19.38 ms before, and 18.33
and 18.53 ms with #81. The latest runs kept 58.4 and 59.1 desktop
pictures/s and skipped three and two of 2,400 video sequences. The
large cold-run slowdown and the single warm p95 over 50 ms did not
persist in these paired runs. The fixture exercises local picture
decoding, draw and ACK pacing with Teams inactive. Measurements on a
physical phone or with a live session are still outstanding.

### Linux timing on the later main base

The Vulkan scenes and rapid teardown check passed again at `0da7405a`,
which includes main `2b073c40`. Four 20-second cases used the same
optimized test profile and viewport as the complete matrix. The host
ran compilation during these tests, and the emulator was offline.

| Desktop | Video | Handoff to readback p50/p95/p99 ms | Skipped / produced | UI p95 ms |
| --- | --- | --- | --- | ---: |
| Still | 4 × 1080p30 | 13.45/20.72/27.79 | 0 / 2400 | 1.81 |
| Busy | 4 × 1080p30 | 12.43/23.44/33.89 | 2 / 2403 | 5.43 |
| Still | 4 × 720p60 | 10.87/19.47/23.71 | 98 / 4804 | 1.47 |
| Busy | 4 × 720p60 | 10.12/21.80/27.97 | 123 / 4792 | 5.40 |

## What is verified

### Graphics pipeline research (2026-12-13)

HIRD disables the RDP graphics pipeline. IronRDP's `ironrdp-egfx` 0.5.0 has the dynamic
channel, AVC420/444 parsing and decoder hooks. On the Windows 11 test VM, FreeRDP 3 offering
AVC444 received graphics version 10.7 with flags 0x02. A 1080p Notepad drag produced 1,053
ClearCodec and 12 progressive surface updates, with no AVC payload. Offering AVC420 alone
gave 8.1 with the AVC bit cleared. This result applies to that server and workload.
Forwarding AVC alone would leave these viewers without the desktop.

### Dynamic channels across a reactivation (2026-12-14)

Symptom: after some Display Control resizes (a phone rotating, a second viewer joining)
Windows closed a dynamic channel (RdpCoreTS event 148) a few milliseconds after the
reactivation, and never reopened it in that session. FreeRDP 3.33.1 against the same Windows 11
VM never lost it.

Cause, read in Windows' own trace (RdpCoreTS debug state machine and the sound endpoint's
WPP events via `logman`): the close follows only a reactivation during which the server
*writes* to the channel, in practice a write while RdpCoreTS waits for the client's Confirm
Active. A channel that is silent across the reactivation survives. The same write is queued
for a client that sent Client Multitransport Channel Data and fails for one that did not.
IronRDP 0.12 writes that block only when `Config::multitransport_flags` is set, and HIRD left
it unset. HIRD's Confirm Active wait was about 3 ms on the test LAN (FreeRDP's 0.3 ms), so about one
rotation in seven lost sound. Over a WAN the wait is at least one round trip, so a channel
written every 20–30 ms would be lost on nearly every rotation.

Evidence on the VM. A forced 30 ms delay before the Confirm Active makes a server write fall
inside every reactivation. The test channel was opened by a program in the Windows session
with `WTSVirtualChannelOpenEx(WTS_CHANNEL_OPTION_DYNAMIC)` and written every 20–30 ms:

| Client | Block | Forced delay | Result |
| --- | --- | --- | --- |
| HIRD (IronRDP) | absent | yes | sound lost at the first rotation (10 of 10 runs); test channel closed 3 of 3 |
| HIRD (IronRDP) | absent | no | sound lost after 1–14 rotations (every one of 25+ runs) |
| HIRD (IronRDP) | `UDP_FECR` | yes | sound kept 24 of 24 rotations, 2 runs; test channel 650 messages over 24 of 24 |
| HIRD (IronRDP) | `UDP_FECR` | no | sound kept 24 of 24, 2 runs |
| FreeRDP 3.33.1 | `UDP_FECR` (its default) | yes | sound kept 24 of 24; test channel 48 of 48 |
| FreeRDP 3.33.1 | removed | no | the server dropped the transport after 3 reactivations (2 runs) |

What does not change the result (each tried on one client or both): rdpdr announcements and
replies, static channel option flags and order, early capability flags (monitor layout,
heartbeat, relative mouse, dynamic time zone, skip channel join), RDP version, connection type,
bulk compression, performance flags, `INFO_VIDEO_DISABLE`, `INFO_FORCE_ENCRYPTED_CS_PDU`, OS
type, the whole Confirm Active (FreeRDP sending IronRDP's bytes), the finalization PDUs'
stream ids, Synchronize target and Font List entry size, the timing of the Confirm Active
and Synchronize, a focus-in after reactivation, wave-confirm timing, the dynamic channel
create-response status code, the audio format and quality mode.

No recovery inside the session works once the channel is closed. A dynamic channel is created only by the server (MS-RDPEDYC), and the
audio format exchange starts from the server (MS-RDPEA). A further reactivation (2 px
nudge and back, 3 tries per run, 2 runs) and a display off/on (Suppress Output, then allow
with the full rect, 0.5 s and 3 s) did not make Windows create the channel again.

### Paced pictures (P717, Proposed)

A viewer needing low-latency streams can request `pacedPictures` alongside
`adaptiveTiles`, `atomicPictures` and `clientPointer`. Both directions use
the existing attach connection. The hub confirms `pacedPictures` in the open
result. Without confirmation the old picture transport applies. Ordinary opens
continue to use that path.

For a grant, the reader sends one byte `0` on the picture id ORed with
`0x40000000` after installing the route. This starts a per-viewer window. The hub
sends each original opaque picture DATA frame on that id as ordered pieces of
1 KiB (32 KiB on fast links, shorter final pieces allowed), each prefixed by 0 for more or 1
for final. A one-byte `1` from the reader returns one fragment credit. The
reader reconstructs the original frame before waking the viewer. The picture
decoder, reference and one ACK per complete picture stay the same, including
the lossless fallback. Hiding retires the route.

A full-size 512 KiB tile piece occupies about 4.2 seconds at 1 Mbit/s. The
sender measures time to each fragment credit on its monotonic clock. Once
per window it compares mean turnaround to the fastest response and adjusts
between one and 32 fragments, starting at 24. The window grows when excess
turnaround is below 24 ms and shrinks above 34 ms. Space fragments by mean
turnaround divided by the new window, capped at 20 ms, so a burst of credits
does not delay realtime traffic. The writer services priority queues during
this wait. Below 4 ms it uses four large pieces. Credits
work across Unix sockets, pipes and forwarded TCP where socket tuning alone
cannot control the next queue. Neither traffic already on the wire nor a
blocked write can be preempted. Run `cargo test -p hird-hub --lib realtime_picture_latency -- --ignored --nocapture`
on Unix to compare 4, 8 and 16 KiB windows with adaptive and unpaced delivery.

### Observe Teams media offer (P718–P720, Proposed)

**Invariant.** The Teams relay carries complete DVC control messages only.
Call media never crosses the hub or attach link. Any future engine, devices
and peer network connections run on the controlling viewer. The hub owns RDP
and Entra sign-in exactly as before.

**Observe Teams media offer (experimental)** defaults off in the hub's
per-desktop `servers.json`. Changing it is visible to all clients and never
restarts a session. Registration requires both this choice and the initiating
viewer's `teamsRelay` offer. The hub registers `com.microsoft.rdc.dvc.cpc.1`
beside Display Control and touch before activation. Joining an existing session
cannot claim the stream. The grant binds the initiating viewer and picture
stream. A change of driver, hide, detach, session end or target loss cancels it.
No other viewer inherits an opening. A new connection is needed for a new grant.

**Teams mode and the calls grant (P725, Proposed).** The per-desktop setting
is now one of **Off**, **Observe Teams media offer** and **Use this device for
Teams calls (experimental)**, default Off, saved in `servers.json` and applied
at the next connection. Calls are granted only when the setting is calls, the
initiating viewer offers `teamsCalls` beside `teamsRelay`, and the hub confirms
`teamsCalls` in the open reply. The viewer offers it only after a separate
consent on that device. A viewer that does not offer it, including any older
viewer, gets at most the observe relay: legacy viewers never receive call
access. Leaving calls mode before the session starts withdraws a pending calls
grant entirely. The older on/off switch still works: on means observe, off
means off. The hub runs no engine in any mode and still sees only opaque
complete control messages.

The close sent on a change of driver is best effort: it is lost when the
window is full or the route is torn down silently. A calls grant therefore
adds **ownership renewal**: while it holds an opening, the viewer sends Renew
with a nonce for that opening, and the hub echoes it only while this grant is
current, its owner still drives, and that opening is neither closed nor
closing. Renew is never forwarded to the server. An echo waits for window room
rather than revoking the route. The viewer measures each request on its own
monotonic clock and ends the call, releasing devices and closing the channel,
when no echo arrives by its deadline. Renew on an observe grant is a protocol
error that ends only the relay.

**What a first release can attempt.** The engine port (lelemm/slimcore-rs)
has no real engine yet. A first live release can open the DVC, answer Ping
with Pong, receive VMHello, classify a startup failure, close the channel and
time Teams' fallback. It cannot complete a ClientHello or answer a service
offer: readiness and identity, framing after the hello, signalling, ICE and
relay, authenticated keying and the service's media profiles are unknown.
Nothing in HIRD claims a working call. Audio is offered as Opus only and video
as H.264 only; HIRD ships no H.264 implementation.

**The calls preflight on the viewer (P726–P728, Proposed).** This release
does exactly the first-release steps above and nothing more. On a confirmed
calls grant the viewer's relay worker (off the UI thread, the same bounded
worker the observer uses) hosts the port's `VoiceOpening` instead of the
observer:

1. Teams opens `com.microsoft.rdc.dvc.cpc.1`; the hub relays Opened and the
   engine opens for that channel and generation.
2. Each Ping is answered with Pong (status *Ping answered. Waiting for
   VMHello.*).
3. VMHello arrives. The engine cannot start (the port's
   **EngineStartBlocked**: no offer is sent), so the viewer closes the
   channel. Status: *Teams offer received; HIRD's engine cannot answer it yet
   (EngineStartBlocked). No successful ClientHello. Closed so Teams can fall
   back.* When the channel's close comes back, the time from HIRD's close is
   added (*The channel closed N ms later.*): that is Teams' fallback as the
   viewer sees it.

Every other end also sends one Closed for the opening, with a named
category in status and trace: an unsupported VMHello version, a malformed or
unexpected message, Teams' goodbye, too many unanswered Pings, a message over
the limit, no VMHello within 10 s, the hub not echoing a renewal within 3 s
(renewals are sent every second on the viewer's monotonic clock), and a local
stop (hide, driver change, link loss, consent withdrawn). A stopping worker
keeps its attach sender until the writer has taken that Closed (at most 2 s),
because dropping the sender would cancel it; only a lost link loses it, and
then the hub's own revocation closes the channel. Every hub frame, renewal echoes included, is acknowledged after its
replies.

**The hub closes the opening itself.** A clean close never depends on the
viewer alone. Whenever the hub retires a viewer's route while an opening is
held and not already closing — the client goes, the driver changes, the
viewer hides, the relay stalls for 15 s, the viewer breaks the protocol, or
its window overflows — releasing the route queues one close for that channel
and generation to the RDP worker and wakes it, so Windows sees the DVC close
whether or not the viewer's Closed arrives. An opening the viewer or the
server already closed gets no second close. When the session itself ends
(disconnect, target loss, idle timeout) the RDP connection goes and Windows
tears down every dynamic channel with it; no separate close is needed or
possible then. The renewal timeout is covered end to end: a loopback test
through the real attach and hub relay withholds the hub's echoes and checks
that the viewer's Closed reaches the server as a close for that opening
within the renewal deadline.

No device is opened: the preflight starts no audio, so
`teamsAudioActive` stays false and the RDP sound path is never muted by it.
Mute has nothing to act on and says so; the camera is refused with *The camera
is not available for Teams calls yet.*

The viewer offers `teamsCalls` only when all of these hold: the build has the
engine (the desktop egui build and the Android build), the viewer is not on
Windows (Windows viewers only observe), the desktop is in calls mode, and the
user ticked **Allow this device to answer Teams' media offer** on this device.
That consent is stored in the client's own data directory
(`teams-consent.json`, beside the device's drafts), never on the hub, and is
off until given. Withdrawing it ends a running calls relay at once. Linux
desktop viewers can offer calls: the preflight opens no device. Linux capture
and video are deferred because the Linux media adapter needs a newer PipeWire
than the release builder has.

**Nothing new runs on the Cloud PC.** The engine runs on the viewer. HIRD
puts no helper binary, native addon or downloaded executable on the target;
the target side is only Windows' own RDP server (and, where it already runs,
the existing `hirdd`).

**Teams trace (P727).** For the owner only, the viewer keeps a bounded ring
of 256 entries for the last opening: milliseconds since the opening, the
direction (In, Out, Local, or Engine for the port's own
`VoiceOpening::trace` events), the message class, its size in bytes, the
stage reached and a named failure. It never holds payload bytes, identities,
peer addresses, versions or keys; no field can. **Copy trace** (egui) and
`teamsTrace` (Android) export it as plain text. Counts and timings are
appended only while diagnostic telemetry is on. A negotiated codec name will
be added only when the port reports one; it reports none.
The export also lists the last 16 Display Control layout changes this viewer
saw, each placed in milliseconds against the traced opening (negative before
it): `requested` when the viewer asked for another size, `applied` when the
connected desktop's size changed. A `Closed` from the hub with no viewer close
before it, shortly after an `applied` line, would be the reactivation close described below.

**Fixed issue: a Display Control reactivation closed dynamic channels (#87, P729).**
Measured on 2026-12-14 against the Windows 11 VM with a plain test DVC that the
server writes every 20–30 ms through HIRD's generic relay channel: on HIRD's
connection Windows closed the channel in 3 of 3 forced reactivations (the
server-side writer got `ERROR_PIPE_NOT_CONNECTED` right at Deactivate All),
while on FreeRDP's it survived 48 of 48, queued and delivered after
finalization. The cause: HIRD's GCC Conference Create Request carried no Client
Multitransport Channel Data block, which FreeRDP always sends. Without it
Windows fails a server-to-client DVC write that falls inside a reactivation and
tears the channel down, and only the server can create it again, so the Teams
channel was exposed whenever the remote was resized, e.g. on rotation. HIRD now
advertises UDP multitransport and declines the server's request, opening no UDP
socket (#87). With it the test DVC carried 650 messages across 24 of 24 forced
reactivations with no close. The exported Teams trace keeps its `layout` lines
so a close after a resize stays recognisable; on the owner's Cloud PC the fix
is not yet observed, so the first manual check still keeps one orientation.

The RDP worker accepts one opening at a time, tags events and commands with
the channel id and a process-unique generation, and writes on its session
thread. It rejects stale replies. A local close cancels pending writes and
uses IronRDP's client-initiated close on the session's TCP route. A detached
factory rejects later creates. The hub never decodes SCPie. Per direction,
the worker allows eight queued events or commands and HIRD caps a complete
message at 64 KiB (512 KiB of queued payload for control). This is a provisional
memory budget. No live VMHello size distribution is known. On the 1 Mbit/s
`Shape::mobile` rig with a 500 KiB picture in flight, a separate 64 KiB
control message took about 3.7 s each way. Small 20 ms audio probes reached
p95 of 113 ms up and 153 ms down in that trial. A maximum-size offer on
such a path could outlast the observer's three-second deadline. The worker checks
declared lengths before dynamic channel reassembly. An oversized declaration
closes the opening with a count, malformed outer framing can end the session.
See [the attach framing](03-protocol.md#teams-control-stream-p718-proposed)
for credit and cancellation.

The shared Rust observer runs off the UI thread. It recognizes a JSON SCPie
VMHello with an unsigned request id and string version. It displays only
fixed status text, a short dotted numeric version when available, or an
oversize byte count. The port has no typed VM platform field. The observer
requests close after VMHello, four unrecognized messages, or three seconds
without a recognized hello. It sends no handshake or heartbeat response.
There is no working engine and opening the channel may degrade Teams.
Whether a normal close speeds fallback remains unknown.

**Research, 2026-12-13.** Inspected the portable endpoint, transport,
SCPie protocol, IronRDP adapter and upgrade guide in lelemm/slimcore-rs at
`dce116fdf6360024f5d6ab43f404d7d55af7fb66`. Its owner reports a native
Pong to a synthetic Ping, no live VMHello and no verified fallback response.
Its MIT license was added at `65b40f8c584472cec080d26f7ad576603b5fd71f`.
The observer needs only the relay and still sends no engine messages.
IronRDP synthetic tests drive the DVC client. The loopback
test substitutes the RDP worker at its relay queue and uses a real core,
attach connection and viewer.

Run `cargo test -p hird-hub --lib relay_observer_latency -- --ignored --nocapture`
for 200 synthetic VMHello openings over loopback. `relay_calls_latency` does the
same with the viewer's calls preflight (Ping to Pong, then VMHello to Close);
on 2026-12-14 on the owner's Arch machine, in an optimized build (`--release`
with LTO off and 16 codegen units, the machine loaded by other builds), its p95
was 87 µs Ping to Pong and 59 µs VMHello to Close (200 openings each) and 11 µs
for viewer dispatch with the engine (the last 32 dispatches).
`calls_preflight_through_real_attach` runs one such opening in CI. The provisional p95 budget
is 5 ms per host for local queue and dispatch, 10 ms combined. Use monotonic
timing on each host and round trips across hosts. Report sizes separately.
Serialization alone takes 524 ms for 64 KiB at 1 Mbit/s. Large messages also
wait for piece credits. Use the P717 rig for picture contention.

**Manual check after release.** On the owner's Cloud PC, with the same
viewer and network each time. Keep the phone in one orientation and do not
change the desktop's layout (rotation, split screen, folding)
from connecting until the end of the call: until #87's fix is seen working on
that machine, a reactivation could close the Teams channel (see above). If it does change, say so with the trace;
its `layout` lines show when.

1. Baseline: Teams setting **Off**, connect, open Teams, start a 1:1 call and
   time how long ordinary media takes to work.
2. Observe: choose **Observe Teams media offer**, disconnect, reconnect,
   repeat. Expect the observed offer, a timeout or an oversize count.
3. Calls: on the phone (or a Linux desktop viewer) choose **Use this device
   for Teams calls (experimental)**, tick **Allow this device to answer Teams'
   media offer**, disconnect, reconnect, open Teams and start a 1:1 call.
   Expect *Ping answered* (if Teams pings first), then the named outcome
   *EngineStartBlocked* and the close, and the time to Teams' fallback. Compare
   with the baseline: the call must still work through Teams' own fallback.
4. Copy the trace (**Copy trace**, or `teamsTrace` on Android) and attach it
   to the report.
5. Change drivers or hide the owner during a call opening and check that the
   second viewer inherits nothing and the first closes within about 3 s.
6. A Windows viewer offers observe only; check it never shows calls as
   available. Turn the setting off and reconnect.

Report only builds, status text, elapsed times, sizes, counts and the trace.
Never collect raw frames, identities or sign-in content. No Cloud PC run,
fallback or call has been verified by the automated tests.

### Teams viewer build dependencies

Desktop viewers and Android JNI builds resolve SlimCore at full revision
`bfcdce1307ba5522ee993265cda42c1b8ced1459`. The workspace requires Rust 1.94
or later. The existing egui desktop stack requires Rust 1.95. The viewer enables `slimcore-core` with defaults disabled and
`keying` plus `platform-video`. Keying enables SRTP and Opus voice. The platform
video API includes the viewer API and leaves codec implementation to the
platform. The Android JNI build adds `slimcore-android`. The headless hub and
hirdd do not use SlimCore.
This dependency stage adds no media startup or device access. See the
[third-party notices](third-party.md) and [build prerequisites](install.md#using-it).

### Teams viewer build dependencies

Desktop viewers and Android JNI builds resolve SlimCore at full revision
`bfcdce1307ba5522ee993265cda42c1b8ced1459`. The workspace declares Rust 1.94
for SlimCore. The locked egui controller requires Rust 1.95 or later for
the desktop binaries and Android JNI library. The viewer enables `slimcore-core` with defaults disabled and
`keying` plus `platform-video`. Keying enables SRTP and Opus voice. The platform
video API includes the viewer API and leaves codec implementation to the
platform. The Android JNI build adds `slimcore-android`. The headless hub and
hirdd do not use SlimCore.
This dependency stage adds no media startup or device access. See the
[third-party notices](third-party.md) and [build prerequisites](install.md#using-it).

### Session checks

| Fact | How | When |
| --- | --- | --- |
| Offering one protocol alone tells accepted from refused (NLA-only Windows) | Live X.224 probe of a Windows 11 machine on the tailnet; no sign-in | 2026-12-12 |
| A Windows RDP certificate's CN is the computer name | Same probe | 2026-12-12 |
| IronRDP 0.12 keeps typed negotiation, CredSSP and Entra errors; requests RDSAAD alone in Entra mode; leaves `DeactivateAll` to the client | Its source, `ironrdp-connector` 0.12.0 and `ironrdp-session` 0.13.0 | 2026-12-12 |
| FreeRDP 3 uses the same client id, `nativeclient` redirect and `/name/<host>` resource, with configurable authority host and tenant | `xfreerdp3 /help` and the strings of `libfreerdp3` 3.33.1 | 2026-12-12 |
| On a Cloud PC, the server prefers RDSAAD and refuses NTLM; the PowerShell + WebView2 host signs in silently through SSO; the token redeemed on the target let the client reach the logon screen in about 4 s | Proof of concept on the owner's Cloud PC | 2026-12-10 |
| On a Windows 11 VM with NLA off, TLS alone is accepted beside NLA; RDSAAD offered alone is answered with standard RDP security (selected 0), counted as not accepted | Live probe | 2026-12-12 |
| NLA sign-in to the desktop; a wrong password is `SignInRefused` (the server's `STATUS_LOGON_FAILURE` inside `SEC_E_INVALID_TOKEN`); a wrong pin is refused before anything is sent, with the seen fingerprint and name | `hird-rdp` against the Windows 11 VM | 2026-12-12 |
| Display Control comes up about 2.5 s after connecting; a resize from 1280×800 to 1024×768 shows its first frame at the new size **58 ms** after the request, through a Deactivate All and reactivation, without reconnecting | Same | 2026-12-12 |
| TLS only: Windows' logon screen appears in the session; signing in there through the session's input reaches the user's desktop and the session continues | Same | 2026-12-12 |
| Reconnecting to a signed-in Windows 11 Pro desktop with Edge open, an early layout could go unanswered even after logon and Display Control capabilities. The channel stayed open and no Deactivate All followed. At 1024×768 the original worker missed 0/20 initially and 1/20 in paired runs (first seven baseline runs in the pairs observed for 5 s, others for 7 s). The new worker missed 0/20 in 7 s. Fresh sign-in, 1366×768 and a later change to 1152×864 also worked. | Instrumented `hird-rdp` connect example against the Windows 11 VM | 2026-12-14 |
| Through a real hub and the egui window against the Windows 11 VM: certificate and password steps, the connected desktop, and the dynamic resize following the area — 1320×922 alone, 928×922 with the chat docked, 1208×962 full screen docked, 1600×962 full screen with the bubble; opening the floating chat kept the size | egui offscreen capture, temporary hub and daemon | 2026-12-12 |
| Android phone and tablet emulators, portrait and landscape, through a real hub against the Windows 11 VM: list, password, connected desktop, pointer mode opening Start, docked chat (below in portrait, right in landscape), bubble and overlay, keyboard with the key row; direct touch opened Start on the tablet; rotation resized the remote; the density scale factor was honoured (taskbar about 120 px at 263 % on the phone, 96 px at 200 % on the tablet) | `yaac-phone` and `yaac-tablet` emulators | 2026-12-12 |
| Reaching a WSL host's RDP without a firewall rule on an ordinary Windows; the "another user is signed in" prompt (needs a second account); clients sharing a session; Android; MS-RDPEI and the scale factor | Not yet | — |
| The target route's real sign-in and token on an Entra-joined machine since the rework; in-process screencast in a managed WebView2 | Needs the owner's Cloud PC | — |
| On the test VM (not joined): `dsregcmd` parsing, the WebView2 SDK download checked against its pin (a wrong pin refused), the WebView2 environment and control created over SSH, a synthetic redirect captured, the profile removed | `hirdd`'s sign-in host against the Windows 11 VM | 2026-12-12 |
| MS-RDPEI 2.0 is negotiated with Windows 11; a tap opened Start, a swipe scrolled it, touch keeps working after a Display Control resize | `hird-rdp` against the Windows 11 VM | 2026-12-12 |
