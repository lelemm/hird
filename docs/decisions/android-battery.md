# Android battery optimizations

- **Status:** Confirmed (owner, 2026-12-17: every detail below, including the 90 s foreground keepalive, the 5-minute reattach cap with a 30-minute fallback while offline, the background deferral set and pausing WebViews).

Follow-up to [P620](P620.md), [P703](P703.md), and [P711](P711.md) eliminating the remaining background CPU wakeups, Tailscale/cellular radio wakeups, redundant background view rebuilds, and Android IPC/WebView drain without breaking wire compatibility or delaying urgent notifications (`NeedsAttention`, `call_user`, `finishNotice`, exhausted orchestration budgets).

Explicitly supersedes P620 on three background rules — non-exhausted root turn flips, non-attention thread removals, and background keepalive (300/600 s → 900/1200 s; foreground 30 s → 90 s) — and supersedes P711's activity projection interval (30 s → 60 s, confirmed by the owner on 2026-12-16).

## Changes

1. **Blocking JNI frame reader (0 idle CPU wakeups):** `ViewController::next_frame` blocks on the frame channel and `hird-android` `wait_frame(handle, -1)` blocks until a frame arrives or the controller stops, replacing `NativeTransport`'s 500 ms polling loop (7,200 CPU wakeups/hour per saved hub).
2. **Tailscale-safe keepalives and activity interval:**
   - *Superseded by [foreground-keepalive](foreground-keepalive.md) (back to 30 s):* Foreground `KEEPALIVE_IDLE`: 30 s → 90 s (above Tailscale's 45 s `sessionActiveTimeout` so an idle reading screen lets disco heartbeats settle while active sends keep the 2.5 s liveness probe).
   - Background keepalive: 300 s → 900 s (15 min) on the client and 600 s → 1200 s (20 min) on the hub (3× fewer idle radio wakeups per saved hub; a silently dead hub is noticed within ~15 min, a vanished phone reaped within ~20 min, and screen-on P703 / network changes P618 probe immediately).
   - Ongoing notification `hub/notifications/activity` interval (P711): 30 s → 60 s (above Tailscale's 45 s heartbeat window), projected only while at least one subscribed client is in the background (foreground computes from its sidebar), reusing the cached snapshot on backgrounding when clean.
3. **Narrow background hub forwarding:**
   - Root thread `Running <-> Done` and `control` transitions only wake background clients when that root's orchestration budget is actually exhausted; when a root becomes exhausted, its latest summary is flushed immediately so `budget_mark` stays exact.
   - `thread/removed` is skipped in the background unless the removed thread needed attention or was an exhausted root (other removals arrive in the foreground sync since background clients do not advance their sync token).
   - Non-urgent hub broadcasts (`hub/rateLimits/changed`, `hub/view/changed` for non-attention/non-exhausted threads, `hub/desktop/changed` not crossing `NeedsYou`, `hub/projectIcon/changed`, `hub/catalog/skillsChanged`, `hub/tailscale/status`, `hub/discovery/changed`, provider updates, forge PR/schedule/target-browser/maintenance notifications, and non-edge `mesh/budget/changed`) are deferred and replayed in arrival order on foreground return (coalescing only known snapshot methods keyed by their full identity, e.g. `schedule.id`/`deleted` and `root+branch`, never collapsing unknown delta notifications). Upload progress is foreground-only with a current snapshot replayed for active uploads on foreground return; icon generation progress is foreground-only.
4. **Background controller and offline reattach efficiency:**
   - Out-of-sight Android frames compute `AttentionMap` at most once per pass, build and diff only the `shell` view (skipping `sidebar`, `transcript`, `composer`, `agents`, `settings`, browser/files/terminal JSON, and background `save_startup` writes — so a cold kill in background reopens the last foreground snapshot), and keep `pump_links` running so pending links do not time out spuriously.
   - `refresh_saved_pages` exits early in background mode, `QUIET_RECONNECT` skips hidden repaint timers, and tray `need_you()` skips non-Windows builds.
   - Disconnected Android background reattach backoff caps at 5 minutes (desktop tray keeps its 30 s cap) and pauses to a 30-minute safety fallback when Android reports no default network (`onLost` → `shell.networkState { online: false }`), rechecking `ConnectivityManager.activeNetwork` on screen-on and resuming immediately when connectivity returns or the app comes to the foreground.
5. **Android UI & WebView hygiene:**
   - `Notifier` observes only the `shell.requests` / ongoing summary slices plus notification permission state (`MainActivity.onResume` calls `Notifier.refreshPermissions`) and deduplicates `NotificationManager.notify` Binder IPC calls.
   - `BrowserHost` pauses open WebViews (`onPause()` and `pauseTimers()`) when the app enters the background without an active agent browser call and resumes them (`onResume()` and `resumeTimers()`) on foreground return, incoming agent calls, or before destroying the last tab.

## Docs

[02](../02-architecture.md#index-forwarding-and-background-windows-p619), [14](../14-android.md#in-the-background-p619-p620)
