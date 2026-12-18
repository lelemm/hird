# Tailnet hub secret

- **Status:** Confirmed (owner, 2026-12-18, "pode ter o segredo"). The security review of #164
  found that `tailscale whois` names a machine, not an OS user. This decision adds a secret per
  hub and target, proved both ways on every connection.

Amends [tailnet-transport](tailnet-transport.md). The tailnet login stays the trust boundary
between machines. The secret covers what the login cannot: the other users and processes on a
trusted machine.

## What it closes

1. **An impostor on the target.** Port 47381 is unprivileged. Another local user of the target
   could bind it while `hirdd listen` is down (a restart, before linger, the rebind window). The
   hub would send its header and stage 0 to that impostor. The impostor could then receive
   prompts, attachments and mesh messages, and show forged transcripts and approvals. SSH tied
   the connection to the server's host key; Tailscale ties it only to the machine.
2. **Another account on the hub's PC.** Any account, process or container on the hub's PC that
   reaches `target:47381` passes `whois` and `hubs.json`. It would then get stage 0, which is a
   shell as the target user.

## The secret

- **Generation.** At `tailnet/enroll`, the hub generates 32 random bytes from the OS CSPRNG and
  sends them in `hub.secret` (64 lowercase hex). Enrolment only travels a path already
  authenticated: the live target connection, or the short SSH session of **Add machine**.
- **On the target.** The secret is stored in that hub's entry in `~/.hird/hubs.json` (`0600` in
  `0700`). Re-enrolling the same hub replaces it. An enrolment that fails, or after which the
  machine does not listen, puts the previous entry (or no file) back: the hub keeps the new
  secret only on success, so both ends keep the same one.
- **One user per machine.** `hubs.json` and the listener belong to one OS user, while the hub
  knows a machine by its node. So a machine has **at most one host (non-WSL) tailnet target**;
  WSL targets reached through it are fine. **Use Tailscale** and **Add machine** refuse a second
  user's target of a machine that has one (*‹machine› is already a Tailscale target as ‹name›;
  one user per machine over Tailscale*): the switch by the machine's name before enrolling, and
  by its node once the machine answers, when it releases the enrolment it just made over the
  same live connection. Otherwise that user's listener could take port 47381 and the other
  target would prove the new secret into that user's `hirdd`.
- **On the hub.** It is stored in `<data>/tailnet/secrets.json` (`0600` in `0700`), keyed by
  the machine's stable node id: **one secret per hub and machine**, as the listener keeps one
  `hubs.json` entry per hub. Every target of one machine (its host and the WSL distros reached
  through it) proves the same secret. Re-enrolling the machine from any of its targets replaces
  it on both ends, and the machine's other running targets reconnect with the new one. The
  secret is deleted when the machine's last tailnet target is removed (`hub/targets/remove` or
  `hub/tailnet/remove`); while another target of the machine stays, `hub/tailnet/remove` does
  not send `tailnet/release` and says so. `tailnet/release` goes only over the connection of the
  machine's host target, whose `hubs.json` holds the entry: removing a WSL target last forgets it
  and the secret, and says the machine still lists this hub. It is never in settings, the target list, the attach
  protocol, the cache, logs, journals, diagnostics or the operation log. The operation log
  records that an enrolment happened, never its params.
- **A move.** Until the move wizard exists, a hub move carries `secrets.json` as it carries
  HIRD's own SSH keys (interim, user-only on both ends). With the wizard, the old hub enrols the
  new hub on each target with a fresh secret instead.
- **Without a secret.** A tailnet target the hub has no secret for, or a `hubs.json` entry without
  one, cannot connect. The user is told to use **Use Tailscale** or **Add machine** again. There
  is no fallback to the login-only check.

## The proof (before stage 0, bound to this connection)

`N_h` and `N_l` are 32 random bytes each, hex-encoded. `H` is the hub's stable node id as
`whois` reports it to the listener. `T` is the target machine's stable node id. `HMAC` is
HMAC-SHA256 keyed with the raw 32-byte secret, hex output. Every comparison is constant-time.

1. **Hub → listener:** the header line as before, plus `"nonce": N_h`.
2. **Listener:** it runs `whois` (same login, untagged), reads the header, and finds `H` in
   `hubs.json` (otherwise `notSetUp`, `notOwner`, or the new `noSecret` when the entry has no
   secret). It answers with one line:
   `{"challenge":{"nonce":N_l,"proof":HMAC("hird-tailnet listener\n"+H+"\n"+T+"\n"+N_h+"\n"+N_l)}}`.
3. **Hub:** it checks the listener's proof. On a mismatch it closes and reports *"This machine's
   listener could not prove it is HIRD's; another program may hold port 47381."* It sends
   nothing more. Otherwise it answers with one line:
   `{"proof":HMAC("hird-tailnet hub\n"+H+"\n"+T+"\n"+N_l+"\n"+N_h)}`.
4. **Listener:** it checks the hub's proof within the same 15 s header deadline. On a mismatch it
   answers `{"error":{"code":"badProof",…}}` and closes. Otherwise it sends the existing
   `{"ok":true,…}` line, and the stream continues as before (stage 0, or `hirdd connect`).

The secret never crosses the network after enrolment. Each proof covers both nonces and both
node ids, so a proof from one connection, direction or pair of machines is useless in another.

**Accepted (review of #164).** The proofs are not bound to the TCP connection. An attacker with
a local account on the hub's PC and another on the target holding the listener's address could
relay them between the real hub and listener. Closing this needs channel binding. It is recorded
as an accepted risk in the threat model.

## Invariant 12

The secret is HIRD-generated: not a password and not one of the user's keys. It follows the
rules for HIRD's own SSH keys. It is user-only wherever it is written. It is never shown or
copied except by an interim move. The hub deletes its copy when the machine's last tailnet
target is removed, and `tailnet/release` removes the machine's copy with the hub's entry.
