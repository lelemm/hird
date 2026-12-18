# Foreground keepalive

- **Status:** Proposed (owner, 2026-12-18: after android-battery the app became unresponsive —
  "até o SEND demora pra habilitar" — and needs a middle ground between battery and usability).

Supersedes one line of [android-battery](android-battery.md): the foreground TCP keepalive goes
back from 90 s to **30 s** on both ends. The background keepalive (15 min on the phone, 20 on
the hub) and every other android-battery change stay.

**Why.** Tailscale keeps a peer's path active for 45 s after the last packet
(`sessionActiveTimeout`). At 90 s, any pause longer than 45 s while the app was in front let the
path go cold; the phone's connection timeline on the owner's hub shows it alternating between
`direct` and `unknownPath` every few minutes. The next action — a send, whose Send button waits
for the hub's answer to the previous one, opening a thread, a reply — then waited for the path to
be found again, and a silently dead link took about two minutes to notice instead of one.

**Cost.** A keepalive packet every 30 s, and Tailscale's heartbeat, only while the app is in
front with the screen on: small next to the screen. In the background nothing changes.
