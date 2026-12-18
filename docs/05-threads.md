# 05 — Threads

## Identity

**Decided.** A thread is exactly one conversation in exactly one provider instance.

```
thread  ≡  ( target , provider instance , native conversation id )
```

The **native conversation id** is whatever the harness itself uses to resume that exact
conversation. It is not always the field called "session id":

| Harness | Native conversation id | Not this |
| --- | --- | --- |
| Codex | `Thread.id` | `Thread.sessionId` — shared by every thread in a session tree |
| Claude Code | the session id | — |

HIRD does not mint its own conversation ids. The thread id on the wire is an opaque string that
`hirdd` builds from the instance, that instance's store binding, and the native id — so the
same native id under a different Codex home is a different thread id. Because the identity *is* the harness
conversation, the one-to-one rule cannot be broken by a bookkeeping bug.

New conversations created by HIRD use a wire id of the form `hird-<guid>`. The GUID is
derived from the same immutable binding. Existing ids and ids of discovered conversations
keep their original format. The native conversation id remains the one used to resume the
conversation through its harness.

What follows from that:

- **The provider of a thread never changes.** There is no operation that could do it.
- **The model can change**, as long as it belongs to the same provider instance and the thread's
  effective capabilities include `ModelSwitch`. The session is untouched.
- **Effort can change** the same way, under `EffortSwitch`.
- **To change provider, fork.**

A thread that has not sent its first message is a **draft**. Drafts exist only on the host.
The thread is created together with its first message (`thread/start`), so an abandoned draft
leaves nothing behind in the harness. One Send of a draft is one `thread/start` with one
operation id: while it is on its way the draft cannot be sent again, and after a lost answer a
Send again reuses that id ([07](07-ui.md#composer)). The user can pick the project, its checkout and the
provider instance before sending. A new thread starts at the project's relative folder in
the chosen checkout, with the project's own checkout as the default.

### Binding a thread to an instance

With several instances of one kind on a target, "which instance does this thread belong to?"
needs a real answer, because two instances may share one conversation store.

- `hirdd` records an **immutable binding** for every thread it creates: the instance, and that
  instance's [store identity](04-providers.md#an-instance-has-a-store-identity) at the time.
- A thread discovered through listing is bound to the instance that reported it. If two
  instances report the same conversation (same kind, same store), it appears **once**; the
  other instance is recorded as also able to see it.
- *Seeing* a thread and *driving* it are tracked separately. Only one process can be a
  conversation's writer at a time.
- If an instance's endpoint or harness home is edited and now leads to a different store, its
  threads are not re-pointed. The edit needs the user's confirmation first; afterwards those
  threads stay listed with `ThreadSummary.unavailable` and are read-only until the instance
  leads back to their store (P10, P300;
  [04](04-providers.md#an-instance-has-a-store-identity)).

## Thread summary

What the sidebar needs, and what the cache stores per thread:

```rust
pub struct ThreadSummary {
    pub id: ThreadId,
    pub instance: InstanceId,
    pub title: String,               // user override, generated title, harness title or first prompt
    pub preview: String,             // short excerpt, at most 200 characters (P619)
    pub cwd: TargetPath,             // opaque; interpreted only on the target
    pub project: ProjectRef,         // a project the user created, or a temporary one; see below
    pub worktree: Option<WorktreeRef>,
    pub git: Option<GitStatus>,      // branch; files added / modified / deleted vs origin; commits ahead / behind; None outside git
    pub model: Option<String>,
    pub state: ThreadState,          // Idle | Running | NeedsAttention | Failed
    pub control: Control,            // Free | Mine | OtherClient | External
    pub forked_from: Option<ThreadId>,
    pub spawned_by: Option<Address>, // the agent that started this thread, possibly on another target
    pub resource_incident: Option<String>, // target-local incident, for resource coordinators only
    pub children: u32,               // threads this one spawned; listed on demand
    pub peers: u32,                  // threads it has exchanged messages with but did not spawn
    pub root: Option<Address>,       // the orchestration this thread belongs to, if any
    pub origin_kind: OriginKind,     // Interactive | Hird | Programmatic — drives the sidebar filter
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub archived: bool,              // off the list entirely; kept, and found by search
    pub native_id: Option<String>,   // the harness's own id, as shown in a terminal
    pub repo: Option<RepoLocation>,  // repository, path within the checkout, worktree name
    pub agents: AgentsPolicy,        // Ask | Allow — may this chat's agent work with others unasked
    pub gist: Option<ThreadGist>,    // the agent's five-W gist of its latest turn (post_update); cleared when a turn starts
}
```

**Titles for new chats (P457).** On a new chat started by the user, the target daemon sends the
first prompt's text to GPT-6.1 Terra at low effort, or to Haiku 5.5 at low effort when Terra is
unavailable on that target. Both are resolved against the target's live catalogs. The helper
uses a tool-free ephemeral harness call. It receives no attachments or HIRD-added context and
creates no HIRD thread. The chat starts immediately with its usual title. A valid generated
title is stored in HIRD and updates the sidebar when it arrives. A manual rename takes
precedence. Existing chats, forks and agent-spawned workers keep their usual titles.

`NeedsAttention` means a `request` item is pending: an approval or a question. It is the most
important state to surface in the sidebar, because an agent is blocked on the user.

**Background processes are not a state (P439, Confirmed).** A turn that ends while shell
processes it started still run leaves the thread `Idle` (or `Done`), with those processes in
`running_commands` — the live list the harness adapter reports, independent of the turn. The
window derives the **background** mark from that (`attention::base_mark`): state `Idle` or
`Done`, no turn active, the list non-empty and current. No protocol change, so an older window
shows the thread idle and an older `hirdd` that lacks the list shows nothing new. How each
harness reports them, verified against Claude Code 2.1.332 and Codex 0.172.0:

- **Claude Code**: the SDK's `system/background_tasks_changed` message, a level signal with
  replace semantics, sent on every start and end. Each `local_bash` task that is not `ambient` is one
  command. A background `Bash` (`run_in_background`) and a `Monitor` both register as
  `local_bash` tasks (Monitor with `kind: "monitor"`). When one ends, Claude Code sends the
  agent a task notification.
- **Codex**: the app-server's `thread/backgroundTerminals/list` (`itemId`, `processId`,
  `command`, …), polled every 2 s for loaded threads. The 0.172.0 schema has no
  notification for a terminal's end.

The successor daemon restores the previous inventory from runtime storage and reconciles it
through the adapter, even for idle threads, before publishing its index. Codex queries
remembered owners directly as well as loaded threads, without starting a turn or restarting
its daemon; stable process-run identities allow the successor to distinguish live commands
from those that disappeared. A command that ended across the gap gets a transcript notice.
Claude Code’s local SDK query owns its Bash tasks; a clean handover closes that query and
records the interruption (D160). No attach-to-local-task API is exposed to a new SDK query.
An orphan query that survived a crash retains the last command observation, without a
stop handle, until the existing process-identity watch confirms its exit.

## Pull requests

A thread in a git checkout has the pull requests of its **branch** (D119). The shared default
branch never displays a PR badge; PR tools may still explicitly list its PRs. Badges require
a matching current branch and source branch, not a stale answer from a previous checkout. They are worked
with **on the target**, by `hirdd` (`daemon/src/forge/`), using the target's own command-line
tools and their logins — the host never talks to a forge and holds no forge credentials.

- **Which forge.** From the checkout's `origin` URL: GitHub (`github.com`, and any GitHub
  Enterprise host the target's `gh auth status` lists) in its HTTPS, SSH and scp forms; Azure
  DevOps as `dev.azure.com/{org}/{project}/_git/{repo}`, `{org}.visualstudio.com/…`,
  `ssh.dev.azure.com:v3/…` or `vs-ssh.visualstudio.com:v3/…`. Anything else: no badge. A GitHub
  fork whose `upstream` remote is its parent works against the upstream repository (P47).
- **GitHub** is driven through `gh` with `-R HOST/OWNER/REPO`, JSON output, prompts disabled.
  **Azure DevOps** through `az` for a token and the REST API (P46), with the **tenant that can
  reach the organisation discovered** and remembered in `~/.hird/remotes.json` — a generic
  per-remote record (an open `data` map keyed by the normalised remote URL), not a forge
  schema.
- **Missing or signed out** is not an error: the capabilities are empty and a reason says what
  to do, on which machine ("gh is not logged in on devbox · run `gh auth login` there").
- **Caching and refresh** (P49): one entry per checkout and branch, fresh for 2 minutes;
  refreshed when the checkout's git status changes (a commit, a push — the same queue as the
  [sidebar's git line](07-ui.md#sidebar)) for branches someone asked about recently; asked again
  by the window only for rows it draws, at most every 5 minutes; never a busy poll; a
  rate-limit answer pauses that host.
- **Creating** pushes first when needed, carries an operation id, and never re-sends an
  uncertain create (P51). Agents have the same abilities through the `hird` MCP server's PR
  tools ([10](10-agent-mesh.md#pull-requests)).

## Threads that belong together

A thread can be started by another agent ([10 Agent mesh](10-agent-mesh.md#spawning)). That
gives threads a second kind of relationship besides fork lineage:

| Relationship | Meaning | Recorded on |
| --- | --- | --- |
| `forked_from` | Began with another thread's history. | The fork. |
| `spawned_by` / children | Was started by another agent to do part of its work. | Both: the child knows its parent, the parent lists its children — even across targets. |
| peers | Have exchanged messages, with neither having spawned the other. | Both, derived from the messages. |

A spawned thread is a full thread that the user can open, steer, or continue. It runs in the permission mode that
corresponds to its parent's, never a more permissive one, and keeps it when the parent's mode
changes later ([D146](10-agent-mesh.md#the-workers-permission-mode)). While its parent is in
the index, the worker appears under **Workers** in the parent's agents panel and contributes to
the parent's sidebar worker count (D171). A worker whose parent is missing can still appear in
the main list. A blocked worker is reachable through **Needs you**.

The [agents panel](07-ui.md#agents-in-the-thread-view) in the thread view shows the same
relationships as a tree, from the point of view of the open thread.

### Harness sub-agents

**Decided (D151):** every subagent is visible in HIRD, the harnesses' own included. A
sub-agent a harness runs inside its own process — Claude Code's `Agent` tool, its background
and workflow agents; Codex's `spawn_agent` — is a thread of its own in HIRD, linked to the
thread that started it. *Proposed* (P190–P194):

- **What it is.** Its summary carries `subagent { agentId, agentType, status, readOnly }`, and
  `spawnedBy` names its parent — the same relation a mesh worker has, always on the same target.
  The parent counts it among its `children`. Instances that list them declare
  `subagentThreads`. `subagent` is the flag the window branches on ("Claude subagent ·
  Explore" against "HIRD worker"), never the provider kind.
- **Where it shows.** Under its parent only: in the parent's agents pill, card and docked panel
  (Workers), and in the parent's worker count in the sidebar. It is never a sidebar row of its
  own while its parent is listed. It does not use up the discovery number cap: it is indexed
  while its parent is and it is itself within the age cap, at most `maxThreads` per parent,
  newest first; a running one is never cut.
- **Live.** It appears as soon as the harness reports it (Claude Code: the `task_started` of
  the parent's query; Codex: `thread/started`), runs a turn while it works, and its state
  follows the harness (running, done, failed, stopped). While any of a thread's sub-agents is
  running, waiting or needs the user and the thread has no turn of its own — an orchestrator
  that ended its turn while its background agents work — the thread's state is `waiting`, as
  on mesh workers (D188), not `idle`; a mesh `wait` on it is not over either. When they end
  and the harness resumes it (Claude Code's task notification turn), it runs as usual.
  Its transcript streams while HIRD runs
  the parent (Claude Code forwards the subagent's own messages); otherwise it is read again
  from the harness each time it is opened, like a thread in use elsewhere.
- **What the user can do.** Open and read it, always. It is **read-only**: neither harness
  offers a supported way to continue its sub-agent from outside without making a second
  writer (invariant 9). It is held by "the agent that started it" with the harness's reason
  (`takeOverBlocked`): no turns, no rename, archive, delete, move or fork, no **Take over**. Its
  banner names the parent and offers **Open parent**, the agent to message instead.
- **What it asks is the user's** (D162; Proposed P240–P242). An approval or question a
  sub-agent asks for is raised on **its own thread**, in its running turn — never on the
  parent, and it never opens or holds a turn there: an orchestrator whose background workers
  wait for approval still takes the user's next message. It shows in the sub-agent's
  transcript, in **Needs you**, and as the needs-you mark on that worker in the parent's agents
  pill, and it is answered there: the read-only hold does not cover answers, which follow the
  parent's writer (a parent in use elsewhere is answered there). It ends when the harness
  withdraws it or the sub-agent's run ends, not with a parent turn. A request whose asker
  cannot be told stays on the parent, bound to no turn, and the composer stays usable.
- **Its address** is an ordinary thread address, `<target id>/<thread id>`, where the thread
  id is `hirdd`'s usual one for `(instance, native id)`. Native ids: Claude Code
  `<sessionId>/agent-<agentId>`, Codex the sub-agent's thread id. An agent-call pill finds it
  with `hird_core::agentcall::resolve_subagent(caller, agentId)`: the thread beneath the caller
  whose `subagent.agentId` (or native id) is the id the call names.

### Workflow runs

**Confirmed (P447).** A workflow run updates its original tool-call item in the parent
transcript. Its agents still have their own read-only sub-threads under D151. The daemon
journals changes even with no host connected. It can also recover finished runs from
Claude Code's local workflow records when reading stored session history.

## Keeping the list small: pin, mute, and archive

**Decided.** A fleet produces more threads than anyone can watch. Three actions, all in a
thread's right-click menu. **Pin and mute — like dismiss below — are preferences of the host,
not facts about the thread** (D92): the hub keeps them on the user's computer, the daemon
never hears of them, and another computer does not share them. Archive is different: it
archives the conversation in the harness, so it does go to the target. **Pin** keeps a
thread in a *Pinned* section near the top of the sidebar, whatever its project (with the Order
menu's **Pinned always visible**, P610, that section stays on screen and view filters such as
Show only running do not hide it; a muted pinned thread is still only in *Muted*). The other two
take threads out of the way:

| | Mute | Archive |
| --- | --- | --- |
| For | A thread that is still working but that you do not need to watch. | A thread you are done with but may want again. |
| The thread | **Keeps working**, receives messages, and can be woken, exactly as before. | Is left as it is. |
| In the sidebar | Moves to a collapsed **Muted (n)** section at the foot of the list. | Disappears; shown by a "Show archived" switch, and found by search. |
| If it becomes blocked on you | **Comes back to the top of its group** (with the needs-you mark, D116) until answered, then goes back to muted. An agent is never silently stuck because it was muted. | Not applicable — an archived thread is not running. |
| Undo | Unmute — or it ends by itself: a mute can be given an end, a duration or a date and time, and the thread returns to the list when it passes. | Unarchive. |

Muting is about the user's attention, not the agent's behaviour: nothing about the thread
changes for the agents that work with it. Archive uses the harness's own archive where it has
one, and asks for confirmation first (D111).

### Tags

**Proposed** ([thread-tags](decisions/thread-tags.md)). Tags are the user's own labels for
threads. Each has a **name** (unique, ignoring case, at most 40 characters), a **colour**
(`#rrggbb`; the editor offers twelve swatches) and a **description** (what the tag is for, at
most 500 characters). There is **one list of tags for the whole hub** — not per machine,
target or project — so a tag means the same on every thread, whatever harness or machine runs
it. Like pin and mute, tags are **host preferences** (D92): the hub keeps the list and each
thread's tags in its durable store (`hub/tags/get|put|delete`, `hub/tags/changed`; a thread's
tags are the `tags` of its `hub/view/*` entry), the daemon never hears of them, and Clear cache
does not touch them. A tagged thread counts as kept (`thread/keep`), so discovery caps never cut
it.

- **Finding tags:** both the dialog and Settings → Tags have a **Filter**: the Commander's fuzzy
  match over names and descriptions (a name match counts double), best first; empty, the list's
  own order.
- **Making tags:** Settings → **Tags**: New tag…, Edit, Delete. Deleting a tag asks a second time,
  saying how many threads wear it; every thread loses it.
- **Tagging threads:** the thread menu's **Tags…**, or **Tag selected (n)…** for a selection,
  opens a dialog on its Filter, with the tags it shows as a checklist (each with its colour),
  **Save**, **Manage tags…** and Cancel. It is driven from the keyboard without leaving the
  filter: type to narrow, ↑ ↓ move the cursor, **Space** ticks the row under it (with no cursor
  Space types), **Enter** saves. For several threads a box starts ticked when all of them wear the
  tag; only the boxes the user changes are applied, so other tags stay as they were on each
  thread. On Android the filter narrows the boxes as it is typed.
- **Seeing them:** a row shows its tags as small dots of their colours at the end of its second
  line (the names on hover; read out on Android). Grouping by tag ([below](#sidebar-grouping))
  lists a section per tag.

### Unseen: a turn that finished while nobody looked

**Decided (D114).** When a thread's turn ends — its state moves from running, needs you, or
waiting to anything else — and **no attached window reports it as shown**, the hub marks it
**unseen**. Each window tells the hub what it shows (`hub/view/showing`, the open thread while
the thread view is on screen); with no window attached, every finished turn is unseen. The
mark is a view preference beside pin, mute and dismiss (D92): kept in the hub's durable store,
sent to every window in `hub/view/changed`, read back by `hub/view/get` after a restart. The
window clears it (`hub/view/set { unseen: false }`) when the thread is opened or is on screen
when the mark arrives. A thread gone from its target loses it. It is not *Needs you*.

**Tell me when it finishes** (P629, *Proposed*) is another view preference of the same kind
(`finishNotice`: `notify` or `call`), set from the thread's menu and kept until the user turns
it off; the hub, not the window, tells the user when the thread and everything it started have
stopped ([07](07-ui.md#tell-me-when-it-finishes)).

### Archive and delete follow the family

P498 is **Confirmed (owner, 2026-12-03)**. Archive, Restore and Delete review
and apply the family when the hub and participating targets support the action.
The rule covers the parent and all verified descendants,
including harness subagents. The confirmation names the worker count. A running or
waiting member, or a question or approval that needs the user, blocks the family.
Unread passive mesh notifications (such as a completed worker report) alone do not
block Archive or Restore. They remain in the mailbox and history; Delete keeps the
stronger pending-record guard.
A reference in a fork is not an ownership edge. Restoring the parent restores the
whole reviewed family, including separately archived workers (P514). If a participant
cannot be coordinated, show it and leave the family unchanged (P515).

A blocked review says why in plain words and what the user can do (P612). Its
title says "yet" only when waiting can unblock it. When the harness no longer has
a conversation's saved history, the review of that thread offers **Remove from
HIRD…**, the ordinary Forget confirmation. A Codex conversation with no messages
is absent from Codex's own list but can still be archived, restored and deleted.

P545 and P546 are **Confirmed** by the owner (2026-12-03). For a manual family action the initiating window
releases its view before reservation. A view in another window or on a phone still
protects the family and is named in the confirmation. Housekeeping keeps its full
open-view guard. If a member cannot make a required archive or restore transition,
show which member and why, and leave the family unchanged. A bulk archive can
continue with independent, eligible families. Members already in the requested
state are recorded as such after identity, state and reservation are verified.

For P547, check the entire reserved native scope for idle state, pending work
and observable outside opens immediately before each archive or restore call.
Read back identity, ancestry and archive state for each member afterwards. An
unexpected or uncertain observation stops the family and leaves its journaled
partial result. A terminal or another app can still open a session outside
HIRD's reservation between the check and the call. If work arrives while the
harness is archiving, the operation stops and reports the observed native state.
HIRD keeps the affected session visible and answerable. Its pending requests
continue to appear in **Needs you**, including when an older daemon reports it
as archived. The hub finishes the operation
if the confirming window closes. A later window can see the latest durable result,
including a stopped or unresolved operation. Checking its status never repeats a
native action. If the hub stops between saving a command and sending it, it checks
that command's original ID on the target. The target can record that it never
admitted the action, close the old command and leave the member untouched. The
window names any disconnected target that must reconnect for read-back.

The hub saves an accepted view before acknowledging its subscription. A
refused open creates no claim. Transfer settles any accepted grant already
being written before copying the journal. Under **P555**, a view protects
its thread while connected and for one hour after disconnect. It continues
to protect through a hub restart or transfer for the remainder of that hour.
If a crash prevents recording the disconnect, the hour starts at recovery.
The blocker shows how long ago the viewer disconnected and when its
protection expires. The original window or phone can reconnect with the same
window-run identity to renew the view or explicitly release it. Deliberate
Quit on a connected client closes its views.

The other members' target reservations close admission until explicit release
even if their 120-second allowances for starting a native step expire. The hub checks
every participant together before moving on and again after the final native
call.

For **P549** (Confirmed by the owner, 2026-12-03), a loaded Codex session that reports idle is eligible
after HIRD releases its own subscription and fences its views and work. An
active or unknown state blocks. The supported native loaded-session listing
does not distinguish a cached session with no subscriber from an idle session
another native client has subscribed to.

The review dialog shows **Checking dependencies** while verifying eligible threads,
then shows the confirmation or the specific blocker.

For **P550** (Confirmed by the owner, 2026-12-03), a family or bulk archive checks the store and journal
volumes before each native step. Only a direct manual action on one verified singleton is exempt. Stores
with an unverified layout or unidentified required volumes block the plan.
For Codex archive and restore, existing allocation is measured as the baseline,
not capped at the size of the calibration fixture. Native Delete retains its
separately calibrated eligibility envelope. After a call the target checks both the step and cumulative
store growth against the allowances. Results report observed growth and explain
that the native files may need compaction to shrink.

P552 and P553 are **Confirmed (owner, 2026-12-03)**. On WSL, the guard checks
guest volumes only. For a recognized Windows drive mount, HIRD measures the
identified Linux guest root and records the backing volume as unmeasured in the protocol. If
mount information can't identify the required Linux volume, the plan stops.
HIRD never queries
the mounted Windows disk or launches a Windows command for this check. The UI does not
show the measurement-scope note; it still reports actual space blockers. HIRD uses a guest floor of
`max(1 GiB, min(8 GiB, 4% of guest capacity))` plus the usual write allowances.
The missing Windows measurement alone does not block the operation.

**P554 (Confirmed, owner 2026-12-03).** An older daemon can still perform a
single-thread archive, restore or delete. Immediately before routing it, a newer
hub checks the current index for a known idle thread, pending question or
approval, running turn, waiting agent and known children. A named blocker
prevents the write. The full protection requires the newer `hirdd` on that
target. A request can arrive between the hub's check and the old daemon's
action. Archive and Restore update the row and its view preferences after
acknowledgement. Family archive and multi-select require the negotiated feature.
The new daemon enforces its own guards even for calls sent from an older hub.
If work arrives during a singleton native Delete, HIRD stops and preserves the
thread's journal and pending work. The result says whether the harness session
is still present, removed, or could not be checked. A preserved request remains
answerable if the native session is still present. Otherwise its history remains
available and HIRD explains why the harness cannot accept an answer.

An unreadable queue or request ledger, or a request ledger that cannot be
replaced, blocks retention. HIRD normally stages each native request before
replacing the primary. If staging fails, it tries the verified primary
directly. If both paths fail, HIRD reports a storage stall, preserves the
request in the thread's separate recovery directory when writable, and
retries storage. While all destinations are unavailable, the running daemon
retains the request in memory and waits for a durable write before publishing
it. A request recovered this way remains pending until the harness confirms
its settlement. During an outage, new queued work also uses a separate
recovery segment. HIRD resumes using the complete ledger after reconciling
the primary and all outstanding segments. An older snapshot cannot reopen a
settled request, even if the daemon stopped before retiring that snapshot.
Unsettled updates use their recorded order, so a refused automatic approval
can still return to the user. A queued message becomes eligible
for delivery only after durable admission. If its admission is uncertain,
checking the original operation ID can reconcile it. Recovery never
re-sends a message whose delivery is uncertain.

P548 applies the same observable protections before each native Delete.
The hub and source and destination daemons close admission before the first
native call. A message accepted before a close blocks the operation while it
is still unsettled. A message refused after closure retains its stamped ID
and terminal receipt, including on a repeated send. A fully removed family
keeps an independent tombstone for later mail.

Delete handles one member at a time, leaves first, where the harness allows it.
An unavoidable native cascade is one step with an explicitly reviewed
membership and artifact footprint. The confirmation explains that sessions
opened outside HIRD cannot always be detected. HIRD stops the whole operation
on any changed or uncertain observation. A late question or approval stays
visible and receives no automatic answer. The review and report distinguish
native removals, remaining artifacts and unresolved observations. The target
can only commit HIRD removals after all participants have verified the native
outcomes. Reporting or checking status never invokes native Delete again.

### Workers whose parent is unavailable

Workers remain under their parent. The recorded archive state of an ancestor applies to
its workers, and restoring that ancestor removes the inherited archive. Running and
waiting workers and those that need the user remain visible with their ancestry. These
presentation changes do not issue separate native mutations (P512).

**Parent not found on &lt;target&gt;** means the parent is missing from that target’s
synchronized index. **Parent unavailable on &lt;target&gt;** means the index cannot currently
be checked. With no recoverable parent target, the label is **Parent unavailable**.
A legacy native subagent remains a worker. A native subagent’s record can remember its
parent address for display, scoped to the native parent, instance and store. This
historical address does not establish writer or answer authority or authorize deletion.
If this attribution cannot be saved, the daemon logs the failure, keeps the address in
memory, and saves it on the child’s next successful record write.

For **P519** (Confirmed by the owner, 2026-12-03), one section per parent target follows the ordinary groups
and precedes Muted and Archived. It starts folded, shows the count of idle workers
once each, and remembers its fold with the hub’s view preferences. A matching search
finds workers through a closed fold. An idle worker’s own mute or archive setting is
shown on the row and kept when the section opens. Workers of an indexed archived
ancestor still follow that archive (P512). Pending work stays in the separate
**Workers with pending work** section when ancestry is missing or archived, and in
the *Needs you* cycle when a request needs the user.

P517 is **Confirmed (owner, 2026-12-03)**. Select individual workers or use the
unavailable-parent section’s **Delete all…** action to review one operation.
The review names skipped workers and their protections. A native subagent
whose adapter requires its parent for Delete stays unavailable for a separate
native operation. A parent that cannot be checked is described as unavailable.
Only the coordinated Delete journal can verify a removal.

**Keep as threads** (P513) adds an idle, verified worker to the ordinary thread
list while keeping its mute, archive and historical attribution. **Return to
orphan review** undoes that choice while the worker still qualifies. Keep and
undo change hub view preferences. They do not change the native session, its
permissions or a live ownership edge.

### Delete

**Decided (D110).** **Delete…** in the thread menu asks first. The existing single-thread
`thread/delete` carries an operation id and `alsoInHarness`, offered under the
`threadDelete` capability. Without it, HIRD removes its record and leaves the native
conversation out of discovery until an explicit lookup. With it, the current daemon
verifies the singleton and its native footprint before Delete. It removes the HIRD
record only after independent read-back confirms full removal and pending work is
still settled. A native call can leave only part of the footprint. The window shows a lost answer as an unknown
outcome and never re-sends it. `thread/removed` drops the thread from the list and
history and drops its pin, mute and unseen mark.

A standalone native Delete saves its operation ID and verified native scope
before calling the harness. After a crash the daemon reads that scope again and
preserves the history and any pending requests. If the session is still present,
its verified pending requests can be answered. If the native result is
unavailable or uncertain, HIRD keeps the requests and explains why it cannot
forward their answers.

Before committing HIRD removals, the hub rechecks every participant's native
identity, descendants and reviewed footprint. Each target repeats its check just
before publishing its local removals. A restart keeps outstanding commits protected
while the hub gathers fresh evidence. A later “not found” alone cannot confirm deletion.
For a partial or unresolved result, HIRD keeps the records, journals, relationships,
requests and mail. The thread can be opened for history while new work and destructive
actions remain fenced. That reader is exempt only for the operation that admitted
the read. If the thread survives, the view protects it against later operations
and follows P555 on disconnect. **Check status** reads the original native command
again. A recovered ledger or cleared residual can update the report, while a
measured write-budget overrun remains recorded. Checking never invokes native
Delete again.

A native deletion notification changes the thread's availability. HIRD keeps
the history and pending requests, including when the notification arrives after a
stopped Delete or after reconnect. On a current target that belongs to a hub,
native singleton Delete uses the hub's review so every possible source outbox
can be checked. The legacy request can delete in the harness only on a standalone
current target. The older-target P554 exception remains available through a
current hub while its known sources are reachable. Explicit local-only removal
still leaves the native conversation intact.

## In use elsewhere

**Decided:** when a thread is being used somewhere else, HIRD lets the user **watch** it but
not interact with it. The composer is disabled, with a line saying where the thread is in use;
approvals and questions are shown but cannot be answered from HIRD.

**Decided:** this includes a conversation that is merely *open* somewhere else but idle — a
`codex` or `claude` session sitting at its prompt in a terminal. As long as the harness reports
another holder, the thread is read-only in HIRD: that holder can start a turn at any moment.

"Elsewhere" covers two cases ([control states](03-protocol.md#thread-control-who-may-act)):

- **Another program on the target** — a `codex` or `claude` session open in a terminal, or
  another app attached to the same harness daemon.
- **Another HIRD client** attached to the same `hirdd` — a second computer. Here the rule is
  per turn: whoever started the running turn controls the thread until that turn ends; then it
  is free again.

Why read-only rather than "first answer wins": a harness has one writer per conversation, and a
Codex daemon really does hand the same approval to every attached client. Letting two places
answer produces cards that go stale, messages that collide, and a user who cannot tell what the
agent was actually told.

### Detecting it

Each provider reports whether a thread is being driven by someone else. This is a
harness-specific job and gets its own spike (S7):

| Harness | Signal |
| --- | --- |
| Codex (daemon) | The thread's status and loaded state on the daemon, and whether a turn is running that `hirdd` did not start; a writer conflict when trying to resume. |
| Claude Code | `claude agents --json` lists live interactive and background sessions with their session ids and state. |

*Confirmed (P386):* the answer is **kept true on its own**. Every 3 s `hirdd` asks again about
each thread it shows in use elsewhere, and about each watched thread whose holder was
uncertain — all at once, so Claude Code answers from one `claude agents`. The banner clears, or
Take over enables, within seconds of the holder leaving or going idle; nothing has to be
reopened. *Confirmed (P388):* the banner's refresh button ("Check again whether this thread is
in use elsewhere") asks at once, bypassing the harness's short cache (`thread/checkControl`,
under `threadCheckControl`; it changes nothing, so it carries no operation id).

The Claude Code processes `hirdd` runs are its own and never "another session" — including
those a previous `hirdd` started (below).

### After `hirdd` restarts (P385)

*Confirmed (P385).* If `hirdd` dies without closing its Claude Code processes (a crash), one that was
running a turn goes on: it finishes the turn and writes its session, its parent gone. The next
`hirdd` knows it as its own from `providers/<instance>/children.json` (pid, start time, thread,
turn; a pid whose start time differs was reused and is ignored). Then:

- The thread is **not** read-only and the turn is **still running**: it shows a running turn
  with the notice "Still finishing from before hirdd restarted…". What the process saves is
  brought into the transcript as it goes (re-read when the session file changes).
- Messages sent meanwhile — by the user or by agents — are **queued** like any running turn's.
  No second Claude Code process is opened on the session while it runs (invariant 9).
- **Stop** ends the process (SIGTERM) — the user's action, never automatic. Otherwise it is
  left to finish.
- When it exits, the turn completes with what it saved; for a spawned worker that is its
  result, delivered to its parent once. The thread is then an ordinary idle thread.

A process that was idle when `hirdd` died ends by itself (its input is closed); a send waits a
few seconds for that. Its own MCP tools (the mesh) died with the old `hirdd`, so an orphan that
calls one gets an error — it cannot be re-attached.

### Questions after a daemon crash

Under P584, a pending question stays in **Needs you** after a daemon restart, even if
the original turn ended while the daemon was down. An answer goes to the original native
request if its answer channel is available. Once the turn is known to have ended, the
user's explicit answer is saved and queued as a user message in a new turn on the same
thread. The message is labelled **Answer to the question from the previous turn** and
includes the original question. The same operation cannot deliver the answer twice.
An uncertain handoff is reported and is never repeated automatically.

If the harness has not exposed the surviving request again, the question stays pending
and HIRD explains that it cannot deliver the answer yet. If the native session was
removed or the thread cannot start a turn, HIRD keeps the question and its history and
explains the limitation. Secret answers need the original answer channel because a new
turn would write the answer into the transcript.

For a HIRD mesh question, an explicit answer submitted while its tool connection is
away is saved under the original operation ID. The card remains pending with a reason.
The saved answer goes to the reattached call or, after a verified turn ending, to the
user queue once HIRD verifies that the same session is present and writable. The card
resolves after one of those handoffs is durable. A draft that was never released can
still reach either route after restart. If the original reply was released and HIRD
has no receipt, only the original call can recover that result. A missing session
leaves the saved answer pending and queues no message.

The user can instead **Dismiss question** (P600). Where a live decline is
available, HIRD sends it to the asking request. If it cannot decline a live
request, confirmation can authorize stopping that exact turn; the dismissal
settles on the verified ending. With positive evidence that the
turn or provider request is gone, dismissal is local and drops any saved,
undelivered answer. A temporary disconnect by itself is not that evidence.
The dismissal remains in the transcript and never runs automatically.
A pending question or form does not gate either a new user turn or the user's
normal running-turn composer actions.

### A turn whose harness is gone (P425)

*Confirmed (P425).* A thread never shows **Running** for a turn no harness process runs. That
happened on a machine that crashed seconds after a worker was spawned: the Claude Code
session file and the thread's journal had not reached the disk. After the restart, the next
message resumed the session. Claude Code exited at once ("No conversation found with session
ID …"), but its prompt had already gone into the dead process's input. So a turn began that
nothing would ever end, and Stop could not end it either.

- **A prompt the harness never takes is a failed start, with the harness's reason.** This
  covers a harness that fails to start, a process that ends before it takes the prompt, and a
  launch hook that fails. Once its process has ended, hirdd hands it nothing more (its input is
  closed), so no turn begins on a dead process. `spawn_thread` fails with the reason, and no
  worker is created. The user's send fails with the reason. A queued message of the user's
  stays queued, paused, with a notice. An agent's message gets a *failed* receipt with the
  reason after at most three definite refusals, and a notice says so in the recipient's thread.
  A refusal is definite: the harness never took the message. Retrying it is not a blind retry.
  Claude Code confirms ordinary prompts by UUID through its command lifecycle or user-message
  acknowledgement. If the SDK took the prompt but the CLI exited without confirming it, or if
  Codex's start reply was lost, delivery may have happened. The thread gets a durable
  uncertain-delivery notice for a queued user message before the daemon removes it from the
  dispatch queue. The daemon never re-sends that entry, including after restart.
- **A process that ends mid-turn ends the turn** as *failed*, with the process's error or its
  last line of stderr, including before the turn's first event.
- **Stop on a turn the harness is not running.** If the turn has not ended after the stop wait,
  hirdd asks the harness which turn it runs (`runningTurn`). Only a definite "none" ends the
  turn: *failed*, "the harness is not running this turn: its process ended without saying
  so". `stop_thread` then reports *stopped*. Each probe is bounded by the Stop wait. A missing
  status, a probe error, or a failed force Stop leaves the turn open and reports that its end
  could not be confirmed. The user's Stop does the same in the background. Nothing is sent
  again (invariant 10). `stop_thread` holds the thread in either case.
- **A turn's opening is on disk first.** Its `turnStarted` and its prompt (the user's message
  or the agent messages) are fsynced in the journal: one fsync per turn. On restart, a turn the
  journal shows started and not ended is reconciled like a running one, even if the runtime
  file lost it. Startup reads that from the end of the journal file, back to the last turn
  boundary, without loading the rest (`lazy-journals`). A definite "none" ends it as interrupted and expires its pending harness
  requests. If the status is unknown, the turn and its pending requests stay open and the
  transcript says that hirdd could not verify the turn.

**Decided: when unsure, take over.** A thread is read-only only on **positive evidence** that
someone else is using it — a turn running that `hirdd` did not start, or a harness that
reports another live holder. When `hirdd` simply cannot tell, the thread is treated as free
and HIRD takes it.

Two consequences, both accepted by the owner:

- After `hirdd` restarts, the Codex threads it was holding are still loaded on the Codex
  daemon and `hirdd` cannot prove they are its own. They are usable at once, rather than
  read-only until Codex happens to unload them.
- On Codex, a terminal that has merely *opened* a thread and is sitting idle cannot be told
  apart from that case, and is not detected until it acts. So "open elsewhere but idle is in
  use" holds where the harness can report it (Claude Code lists its live sessions) and not
  where it cannot (Codex).


### A Codex daemon that restarts mid-turn (P712)

*Proposed (P712).* Codex's managed daemon updates and restarts itself. When it does, a turn
HIRD started ends *interrupted*, and the new daemon at once starts a turn of its own that
continues the work (`daemon_recovery`; `Turn.rootTurnId` names the interrupted turn). On
2026-12-12 HIRD read those turns as "another Codex client" — although nothing but HIRD drives
those threads — and held its workers' mail behind them for over an hour.

- **A turn whose `rootTurnId` is a turn HIRD drove is HIRD's own.** That is positive evidence
  that no other client is involved (P111, D72). The thread stays writable. It shows the running
  turn with the interrupted turn's origin. Messages for it are handled as for any running turn
  of HIRD's (steered in, or queued until it ends). HIRD records the interrupted turn's ending
  first, then adopts the continuation, whether it sees the continuation start, finds it running
  when it reconnects, or finds it already ended (then its items and ending are journaled); if
  Codex restarted more than once meanwhile, every continuation is adopted in order. If Codex
  restarted while `hirdd` was down, the start-up check keeps the open turn, then records its
  interrupted ending and adopts the continuation the same way, or journals it if it already ended. What
  it wrote before HIRD rejoined is read from Codex's history. The turn's origin is saved with its
  ownership, so a continuation after a `hirdd` restart keeps it (a mesh task stays the parent's).
- **The continuation has no HIRD tools.** It runs on the thread's saved configuration, without
  the per-thread `hird` and `hird_questions` MCP servers. The transcript gets a warning notice
  saying so. A worker's parent gets a notice that its worker lost its HIRD tools and cannot
  report until that turn ends; its last answer still reaches the parent as a result.
- **HIRD attaches them again when the turn ends, without the user.** A resume of a loaded
  thread does not apply new configuration, so HIRD unsubscribes and lets Codex unload the
  thread. Its next resume waits for the unload (`thread/closed`; codex-cli 0.177.4 unloads a thread about 60 s after its last subscriber leaves; HIRD waits at most 90 s) and starts
  the MCP servers again with the thread's ticket.
- The marker that a turn runs without the tools is saved with the turn's ownership
  (`codex-state.json`) until Codex has unloaded the thread, so a `hirdd` restart in between, or
  during the unload wait, still reattaches them. If Codex refuses the release, the obligation
  stays saved and the next resume releases the thread again. If the turn ended
  while `hirdd` was away, its first resume lets Codex unload the thread and resumes it again.
- A running turn whose root HIRD never drove is still another client's (unchanged).

### Watching it

How live the view is depends on what the harness offers (`FollowExternal`):

- Where the harness streams a thread's events to any attached client (a thread running on the
  Codex daemon `hirdd` is connected to), the view is fully live.
- Otherwise `hirdd` re-reads the stored transcript periodically while the thread is open. The
  view then updates message by message rather than token by token.

A thread in use elsewhere can still be **forked** — that is the way to act on it without
disturbing whoever has it.

### Taking it over

**Decided (D140):** the user can also **take over** a thread another program holds — usually
the owner moving from one client to another. One click, no confirmation; the other program is
not stopped and will not see what is sent from HIRD from then on. The thread is writable here
at once.

*Proposed (P110, P111):* `thread/takeOver` (an operation, under `threadTakeOver`) records on
the thread record which holders it was taken from, and journals "Taken over from <where> · the
other program is still open and will not see these messages". While the harness reports only
those holders, the thread stays writable; a *different* holder makes it read-only again (with a
notice); the holders going away simply ends the takeover. It survives a `hirdd` restart.

| Harness | Holder named by | Refused when |
| --- | --- | --- |
| Codex (daemon) | The last turn another client started (Codex cannot name clients), so a new turn from another client is a new holder. | That client's turn is running: input would join it. A second client can rejoin a loaded thread and start turns in it; the other client, if subscribed, does receive them. |
| Claude Code | The process of an interactive session; the id of a background one. | The holder is a **background** session: Claude Code refuses to resume it (`session_held_by_background`) until it is stopped there, which HIRD does only on the user's **Interrupt and take over** (P387). Also while the interactive session is mid-turn. An idle interactive `claude` does not stop a resume and does not see what is sent. |

*Confirmed (P387, the owner's request — changes D140):* where Take over is refused because the
holder is running a turn or is a background session, the banner also offers **Interrupt and
take over** (under `threadTakeOverInterrupt`). After a confirmation naming what will be
interrupted, `thread/takeOver` with `interrupt: true` interrupts the holder — Claude Code: SIGINT
to a busy interactive session's process, what Ctrl+C there sends; `claude stop <id>` for a
background session (its conversation is kept) — waits up to 30 s for the harness to report it
idle or gone, journals "Interrupted … to take this thread over", and takes over as above. Still
busy: refused with the reason; nothing is sent again (invariant 10). Never automatic. Codex does
not offer it yet.

After a takeover, approvals and questions the harness re-surfaces to `hirdd` (Codex re-sends a
pending request to a client that subscribes) are answerable here; those that stayed with the
other program are not.

## Discovery

`hirdd` builds the thread index by scanning each instance's conversations (`ThreadList`). **Settings → Providers → Automatic session discovery** can pause these
scans for the selected target. It defaults to on and is stored by that target's daemon.
Turning it off keeps indexed conversations, explicit lookup by ID, HIRD-started threads,
and live events for work that needs tracking. Turning it back on scans the target again.

**Decided:** show every conversation the harness knows about, not only those created in HIRD. A
conversation started in a terminal on the server appears in the sidebar and can be continued.
Conversations that were not started by a person — SDK, sub-agent, and background-worker
sessions — are hidden by default behind a sidebar filter.

Each summary carries an `origin_kind`, so the filter is a view over the cached index:

- `Interactive` — started by a person in the harness's own interface.
- `Hird` — started from HIRD. **Always shown.** These are technically SDK or app-server
  sessions, and must never be swept up by the "hide automated" filter. `hirdd` knows them from
  its own registry, not from what the harness labels them.
- `Programmatic` — everything else. Hidden by default.

The index is synchronised incrementally ([protocol](03-protocol.md#the-thread-index)): a
reconnect after a week costs one small exchange, not a full listing.

**Archived conversations are discovered too, marked archived** (P131). The scan lists what the
harness has archived as well as what it has not — Codex: a second `thread/list` with
`archived: true` after the active listing; Claude Code: `listSessions()` returns archived
sessions with `archived: true` — so a conversation archived from HIRD, or in the harness itself,
stays in the index and shows in the sidebar's **Archived** section, where **Unarchive** calls the
harness's own unarchive (`thread/unarchive`, `unarchiveSession()`). One archived from HIRD is
never cut by the caps below; one archived elsewhere is subject to them like any other.

**An instance that cannot list lists nothing.** Discovery runs only for an instance that is
`ready` with `ThreadList`; one that is *not installed*, *unreachable* or *could not start* shows
no conversations, and its status says why. `hirdd` is often started by a non-login shell
(`wsl.exe`, `ssh host cmd`) whose `PATH` leaves out `~/.local/bin`, so it looks for `codex`
there and in Codex's own package folder as well as on `PATH`, as it does for `claude` (P130).

### Discovery is capped by age and by number

**Decided.** A harness that has been used for months holds hundreds of old conversations.
Showing them all would flood the sidebar the first time a machine is connected. So a
conversation that HIRD did not create is brought in only if it is **recent enough** and
**among the most recent**:

| Cap | Default | Applies to |
| --- | --- | --- |
| Age | last active within **30 days** | each discovered conversation |
| Number | the **50 most recent** | per provider instance, per target |

Both must hold. The caps are applied **on the target, while scanning**: `hirdd` asks the
harness for conversations newest first and stops at the first one that is too old or once it
has enough — so an old machine costs a short listing, not a full one.

**Never cut by the caps**, however old or however many:

- threads started from HIRD, and threads an agent started through the mesh;
- anything pinned, muted, or archived by the user — the user has touched it;
- anything running, waiting, or needing the user right now;
- any thread that belongs to an orchestration still in progress.

### Dismissing a discovered thread

**Decided.** A thread HIRD discovered and the user does not care about can be **dismissed**
from its right-click menu. It disappears from the interface and nothing else happens: the
harness is not told, the conversation is not archived or changed, and it can still be opened
in a terminal as before.

- The choice is remembered by the hub on this computer (D92), so the thread stays hidden
  after the next scan; the daemon still knows the thread and is not told.
- It is for discovered threads. A thread started from HIRD has **Archive** instead — the
  difference is that Archive also archives the conversation in the harness.
- A dismissed thread still turns up when looked for by id, and a "Show dismissed" switch in
  the same menu as "Show archived" lists them, where each can be restored.
- If a dismissed thread ever needs the user — an agent messaged it and it is now blocked on an
  approval — it is listed again at the top of its group, like a muted one. It is never silently
  stuck.
- A temporary project's header offers **Dismiss all**, for a folder full of old conversations.

**Nothing is out of reach.** The caps decide what is *listed*, not what exists:

- **By id.** Looking a thread up by its id — in the sidebar search, or an agent's
  `find_thread` — asks the harness directly when the index does not have it, and brings that
  one thread in.
- With the global **Show older** filter enabled, **"Show older"** at the foot of a project section, and "Search older threads on *devbox*"
  under the search results, fetch the next batch from that target on demand.
- A thread brought in either way stays for as long as it is open, pinned, or active, and is
  dropped from the index again afterwards.

The caps are settings per target (Advanced), and can be raised or switched off.

### Discovery off for one project (P428)

**Confirmed (P428).** Right-clicking a project's header (a long press on the phone) offers **Disable
thread discovery for this project**. From then on `hirdd` does not index conversations HIRD
did not start (`originKind` other than `hird`) whose folder is in that project, by the same
rule that files threads under projects ([below](#which-project-a-thread-belongs-to)). The item
then reads **Resume thread discovery for this project**, which turns discovery back on.

- **On the target.** The setting is kept in `projects.json` with the project, since discovery
  runs there, so every window and phone sees the same state and label. It is changed with
  `project/setDiscovery` (an operation id; a failure or a lost answer is said, never re-sent).
  A project from an older `hirdd` says nothing about discovery and has no such item.
- **Off.** A scan skips the project's conversations: they are not filed, and they do not use
  up the number cap, which fills from other projects. Ones already indexed leave the index
  (`thread/removed`) unless the caps would keep them anyway — started from HIRD or by an agent,
  pinned, muted or archived, running or needing the user, part of a live orchestration — or the
  user put them there (a [move](#moving-a-thread-to-another-project)), has one open, or brought
  one in by id. Nothing is deleted from the harness or forgotten; a harness sub-agent follows
  its parent.
- **Nothing is out of reach** still: looking one up by id, and **Show older**, find them as
  beyond the caps.
- **On again.** The project's conversations come back at once where HIRD still knows them, and
  a scan starts at once for the rest, under the caps as anywhere.
- The project's header stays in the sidebar while discovery is off, even with no thread
  listed in it, so it can be turned on again there. Deleting the project lets its
  conversations fall to wherever the matching rule puts them now.

<a id="full-text-search-proposed-p631"></a>
### Full-text search (P631)

**Built** (owner, 2026-12-13: "real implementation, not the spike"; P631, P664–P667).
`hirdd` answers `search/text` when it announces `textSearch`. The target stores the
index beside its journals and returns bounded pages. The hub fans a search out to the
targets (`hub/threads/findText`), the sidebar shows the answers under **In conversations**
([07](07-ui.md#sidebar)), and agents search with the `search_threads` mesh tool
([10](10-agent-mesh.md)). The indexer is a child process of `hirdd` at nice 19; queries run on
a normal-priority worker thread with a read-only connection, never on the main thread.

A query is at most 256 UTF-8 bytes. Only words count, quoted separately and joined
with AND. Punctuation, quotes and operators have no special meaning. A page stops at
20 threads, 5,000 matching items, the caller's deadline or its snippet allowance
(default 16 KiB, maximum 32 KiB). Each snippet is about 200 bytes with UTF-8 byte
ranges. A partial page carries an opaque cursor tied to the query and prefix flag.
The next page continues below the last examined item. Keep the first appearance of
each thread across pages, since an older item can match on another page.

The optional `backfill` counts fully indexed threads and all known threads. The
indexer reads changed journals and plan ledgers, including after a restart. It
reconciles mesh records with native prompt echoes to retain sender attribution.
When no turn is running, it reads one native page at a time, with a pause between
pages. Codex summaries for available threads precede full pages on the same provider
connection. The child reads Claude sessions through the Agent SDK. When session
messages lack timestamps, native-only items use their order ending at the thread's
last activity. Journal timestamps take precedence. The indexer commits each page
and its resume cursor together. A store that is unavailable for now (the harness offline,
the store away, the instance disabled or its harness not installed) is retried a minute later
and its thread stays incomplete meanwhile. A
thread whose provider keeps no native history, or whose instance was removed, is complete
once its journal is read. A complete thread is read again when discovery finds the harness's own
history newer than the newest indexed item by more than 10 s. That catches messages added
while `hirdd` was stopped, or in an external conversation it does not follow. HIRD's own
turns are indexed live and stay within that slack.

- **What is indexed:** what was said. That is user messages, agent messages, agent-to-agent
  messages, proposed plans, and titles. **Tool output is not indexed.** Commands and file paths of tool calls
  are an opt-in filter (*Proposed detail*). Answers to secret questions are never indexed.
- **Why that can be fast.** Measured on a live target on 2026-12-11: 536 threads, 269 MB of
  journal. Tool calls were 81% of the bytes and agent message text about 1%. Reading and
  parsing all 269 MB in sequence took 1.7 s. The text worth searching is megabytes.
- **Where:** on the target, beside the journal. The index is derived and can be rebuilt. It
  grows as items complete. The journal is compacted, so older history is read from the
  harness, a thread at a time, while the target is idle. The text is not copied to the hub to
  be searched.
- **The journal alone is not enough** (spike, 2026-12-12). 295 of 544 journals were
  incomplete and held only 277 user messages. The harness stores held 6.7 MB of said text:
  2.1 MB in 1.3 GB of Codex history, 4.6 MB in 488 MB of Claude Code sessions. So the harness
  read is needed. Each item is indexed as it is journaled, so that read happens once per
  thread, as a backfill (P666).
- **A query** uses `hub/threads/findText { query, prefix?, target?, cursor? }`. The sidebar
  can show title matches immediately from the cache. For **In conversations**, the hub
  asks one target or all of them and returns one merged page after the answers or the
  one-second deadline. Each target contributes up to 20 threads and 16 KiB of snippets.
  Each hit includes the target, cached thread summary, item id when present, kind, time,
  snippet and UTF-8 byte ranges. If a hit precedes its cache row, the summary keeps the
  thread id, uses empty title, instance and directory, unknown state, control and origin,
  and the match time for both dates. The reply includes `backfill` progress by target
  and `notSearched` with target ids and reasons (offline, unsupported, late or failed).
  A single-use cursor is bound to the caller and query options for up to five minutes.
  The hub resumes only targets with more pages and suppresses repeat threads.
- **Order: newest first, one row per thread** (P665). The row shows the thread's
  newest matching item. Results are not ranked by relevance: at 5,000 threads, ranking or
  grouping every match had a cold p95 of 0.4–3.7 s. Walking matches newest first had a cold
  p95 of 18 ms, and 137–159 ms for a prefix. The user's words are never read as query syntax.
- **Type-ahead is debounced** (owner's decision, 2026-12-12). Every keystroke searches whole
  words, which stays inside the budget at a cold p95 ≤ 18 ms. The last word is expanded as a
  prefix only after **300 ms** without typing, and only if it has at least 4 letters. There
  is no prefix index. A 3-letter prefix costs 6× more at the cold median, and the prefix
  query (cold p95 137–159 ms) runs once per pause instead of once per letter. Answers to an
  older query are dropped. The window calls `hub/threads/findText` separately for each
  target, tracks the latest request ID per machine and pages only machines with a cursor.
- **Agents** get the same search as a mesh tool, bounded like the other listings
  ([10](10-agent-mesh.md)): a query is required, results are snippets, a page is small.
- **Measured in the spike** ([research](research/full-text-search-spike.md), 2026-12-12),
  each against a stated budget, at 5,000 synthetic threads with the real shape:
  - **Engine:** SQLite FTS5 through `node:sqlite`, with no new dependency (P664).
    FTS5 is in Node.js 22.16 and later, including the pinned 22.22.3. Since the owner's
    decision of 2026-12-13 (P667), HIRD runs `hirdd` only on Node.js 22.16 or newer, and
    installs its pinned runtime where the machine's own Node.js is older. Search is still a
    capability that a target announces only when an FTS5 table actually opens (a distribution's
    Node.js may link a SQLite built without FTS5). A target without it is named as not
    searched. Rejected: MiniSearch (541 MB
    resident, 4.4 GB peak while filling) and a linear scan (≈100 ms per query and growing
    linearly).
  - **Index:** 220 MB for 101 MB of text (2.2×), just inside the 250 MB budget. It fills in
    12 s of CPU.
  - **Query on the target:** p95 ≤ 5 ms warm and ≤ 18 ms cold. Each snippet sits on a real
    match, by the tokenizer's rules, and agreed with FTS5's `highlight()` in every one of
    25,357 checks. A prefix query is the slowest: 45–62 ms warm and 137–159 ms cold, at or
    over the 150 ms budget. The owner chose debouncing (above)
    over a prefix index (64 ms, but 303 MB) or accepting the time.
  - **CPU and memory:** the index runs in a child process at nice 19 (P666). Under load the
    main loop's p99 delay stayed under 2.5 ms, with a maximum of 30 ms, and `hirdd` itself
    did not grow. Indexing on the main thread raised the p99 to 37 ms, with stalls of
    78–191 ms. A niced worker thread kept the p99 low, but stalled the main loop for up to
    136 ms, probably through priority inversion.
  - **Incremental:** 0.06 ms per completed item at p50 and 0.26 ms at p95. Row ids must be
    bound as BigInt: node:sqlite binds a Number as REAL, and FTS5 then ignores a
    `rowid = ?` constraint.
  - **Old history, everything on this machine:** Codex took 11.6 s with `itemsView: full`
    (6.6 s of it in the Codex daemon, which `hirdd` may not nice, so the read is paced) and
    0.7 s with `summary`, which returns only the first and last message of each turn. Claude
    Code took 2.8 s, and its parse must stay out of `hirdd`'s process.
  - **Not verified:** macOS, musl and arm runtimes, and the effect of a full read on a turn
    running in the same Codex daemon.

## Sidebar grouping

Three levels — project, machine (origin), worktree — each independently switchable at any
time, always in that order (or Tag on its own, below): **Project › Machine › Worktree** (cross-machine-projects; the
order is fixed). A project is every registration that shares a P481 repository identity
(normalised effective fetch `origin` plus the folder relative to the checkout root), on
whichever machines; a registration without a known identity is a project of its own, and
`crossTargetKey` is never used to merge. The desktop list is flat, not a tree: with two or
more levels ticked, every level but the last is a sticky heading above the sections it holds,
the headings stacking at the top of the list as it scrolls. Clicking a heading folds or opens
everything under it.

```
hird                                   ← sticky project heading (icon, name)
  devbox                               ← sticky machine sub-heading (connection state)
  feature/protocol                     ← worktree group (when ticked)
    ▶ Fix frame decoder                         2m
      ⎇ devbox · feature/protocol +3
  local · offline · Retry
    ○ Explain the handshake                     2h
      ⎇ local · main
api
  devbox
    ▶ Migrate auth module — orchestrator       3 👥
      ⎇ devbox · main
```

| Project | Machine | Worktree | Desktop result |
| --- | --- | --- | --- |
| on | on | on | Sticky project heading › sticky machine sub-heading › sticky worktree groups |
| on | on | off | Sticky project heading › one sticky group per machine (the default) |
| on | off | on | Sticky project heading › one sticky group per worktree, the project's machines together |
| on | off | off | One sticky section per project, its machines together |
| off | on | on | Sticky machine heading › sticky worktree groups |
| off | on | off | One sticky section per machine |
| off | off | on | One sticky section per worktree |
| off | off | off | No group headers: one list, newest first |

- The **project heading** carries the project's icon and name and holds what applies to the
  whole project: fold, **Mark all as read**, and **New Thread** (a draft with a machine
  choice, starting on the project's default machine — see
  [07](07-ui.md#new-thread)). The name is the registrations' name, kept equal on every
  target; while two still differ, the earliest registration's.
- A **machine sub-heading** per machine that has threads of the project is quiet and sticky
  under the project heading. It carries the connection state (offline, older daemon, Retry)
  and that registration's own items: thread discovery (P428), **Defaults…** (P628),
  **Show older**, **Change folder…** and **New Thread** on that machine.
- **A thread row or worker row names its machine** on line 2, after the harness logo and a
  monitor glyph, unless a heading above it (a machine heading or sub-heading) already names it:
  where it runs is always visible, and never said twice (owner, 2026-12-18).
- **Offline (P621):** a project moves under **Offline** only when every machine it is on is
  disconnected; otherwise only that machine's sub-heading says so.
- A project's sections stay together, ordered by the project's latest activity; under it,
  machines by their latest activity.
- Section ids are `g|p:<project key>|m:<machine>|b:<worktree>` (each part while its level is
  ticked); a project's key is `@<identity>` or, without one, its registration's window id.
  Remembered folds from the old order are not migrated.
- Android, Schedules and the Commander use the same groups (`hird-core`); Android lists them
  without the headings, a project's sections together. Desktops stay grouped by machine.

**Tag** is a fourth choice of the Group menu, and it stands alone: ticking it unticks machine,
project and worktree, and ticking any of those unticks it. Grouped by tag, the list has one
section per tag, in the order of the tag list (a dot of the tag's colour before its name, its
description on hover), then **No tag**. A thread with several tags is listed under each of
them; Pinned, Muted, Settled and Archived keep their own sections as with every grouping.

Within any group, threads sort by last activity, which is also the age shown on the row. Last
activity is a turn starting or ending, a rename, and — so a long turn does not show the age of
its start — items starting or completing inside a running turn, recorded at most every 30
seconds (`ThreadSummary.updatedAt`). Threads needing attention float to the top of
their group. Grouping is a view over the same rows, so toggling is instant and needs no
round-trip.

### Projects

A linked checkout outside the configured project folder still belongs to the project
when its main Git checkout is inside that folder. A project bound to a repository
continues to use the repository-relative matching rule.


**Decided: a project is something the user creates.** It is a folder on a machine, chosen by
the user, with a name the user gives it. The name is free — "Billing API" rather than
`billing-api-v2-final` — and is what the sidebar shows.

Projects are stored on the target, like the rest of the thread registry, so every host sees
the same ones.

#### Cloning a repository into a new project

***Proposed (P615).*** Create project can also start from a repository instead of a folder
that is already on the machine. When the target announces `projectClone`, the dialog has a
**From** selector: *A folder on the machine* (the flow below) or *Clone a repository*. Cloning
asks for:

```
Repository   https://github.com/acme/widgets.git
Clone into   ~/src                               ← the parent folder; Browse… opens the folder picker
Folder       widgets                             ← the repository's name until the user changes it
Name         widgets                             ← the folder's name until the user changes it
```

The parent is prefilled with the target's **projects folder** when it has one
(cross-machine-projects; Settings → Targets › Projects folder…, `target/projectsFolder`) — the
folder HIRD also clones a project into when an agent needs it on a machine that lacks it
([10](10-agent-mesh.md#cloning-the-project-onto-another-machine)). Otherwise it is the folder that holds the dialog's prefilled folder (`~` when that
is the home directory); `~` and `~/…` follow the same rule as the Folder field (P606).
`project/clone { opId, url, parent, folderName, name }` runs on the
target: `hirdd` clones into `parent/folderName` (which must not exist, or be an empty folder)
and then creates the project exactly as `project/create` does. The sign-in comes from the URL,
with the target's own tools:

- **GitHub** (github.com, or a GitHub Enterprise host the target's `gh` is signed in to), over
  HTTPS: the token `gh auth token --hostname <host>` prints.
- **Azure DevOps** (`dev.azure.com`, `*.visualstudio.com`), over HTTPS: a temporary Microsoft
  Entra token from the target's `az`, for the tenant that reaches the organisation — the same
  discovery the pull-request support uses ([D119](decisions/D119.md)).
- **Anything else**, an SSH URL, or no `gh`/`az` sign-in: a plain `git clone`, with whatever
  credentials the target's git already has.

The token is handed to git for that one command through its environment
(`GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n` as `http.<scheme>://<host>/.extraHeader`):
it is sent to that host only, never appears on a command line, and is never written into the
clone. The URL is read once and strictly: the host the forge is told from, the host the header
is scoped to and the host git connects to must be the same, and a URL with a query, fragment,
port, password, backslash or space gets no token (`https://github.com.evil.tld?@github.com/o/r`
is not GitHub). The remote keeps the URL as given, so later fetches use the target's own
credentials.
When the signed-in clone is refused, a plain clone is tried once. A failed clone leaves nothing
behind (git removes what it created) and the dialog shows git's reason. When git fetched but
could not finish — a checkout that failed (a required LFS or smudge filter), or a clone stopped
half-way — the folder stays: that outcome is recorded (asking again answers the same), no project
is created, and the error names the folder and says to finish it there and add it as a folder,
or delete it to clone again.

The dialog stays open while the clone runs, shows that it is running, and closes when the
project exists. Closing it early leaves the clone running on the target; the project appears
when it is done, and a failure is shown as a notice. The operation id makes the request safe
to repeat: after an unknown outcome the dialog's **Check and clone** sends the same id, and the
target answers with what happened instead of cloning twice. That id goes again only with the
details it was sent with; once any of them changes, the button reads **Clone** and sends a new
one. A token is never sent over plain `http://`: such a URL is cloned with git as it is.

#### Project registration and icon

**Confirmed (owner, 2026-12-03), P476–P478.** Settings → Projects creates, renames, changes
the folder of, and removes registrations. It also sets [thread discovery](#discovery-off-for-one-project-p428)
and manages the icon. Registration lives on the target. The hub owns the icon and supplies a
local cache. A project without an icon shows the [monogram](07-ui.md#project-icon-placements).

**Confirmed (owner, 2026-12-03), P481.** Copies of the same project share one icon by
repository identity across all targets known to the hub. Choosing a file, accepting a
generated icon, replacing or removing the icon on any copy affects every registration
that shares it. Separate hubs have separate libraries.

**Migration (P601, orchestrator under owner delegation, 2026-12-05).** Existing registrations
remain per target. The upgrade never merges, renames or moves projects or their threads (renaming: superseded by [one name per project](#one-name-per-project), 2026-12-17). Compute
repository identities lazily from existing registration folders. As no pre-upgrade icons exist,
the first explicit icon choice on any copy supplies the shared icon. Unresolved identities
retain registration-local icons; if later resolved, conflicting artwork is retained for review.

#### One name per project

**Confirmed (owner, 2026-12-17), [cross-machine-projects](decisions/cross-machine-projects.md).**
Registrations with the same P481 repository identity (`ProjectIconRepoIdentity::Known`) are
one project and carry one name. The hub keeps it, using the icon library's bindings of
registrations to identities (no second binding):

- **Migration, once.** At the first start of a hub with this change, each identity whose
  registrations carry different names takes the name of its earliest registration (`createdAt`;
  target id, then project id, break ties), and every other registration is renamed to it with
  `project/rename`, each with its own operation id. The hub records durably that the migration
  ran. Registrations on targets that are offline then come from the hub's durable catalog and
  are renamed when their target reconnects. A target the hub first sees afterwards joins
  (below). This supersedes P601's "never renames" for names only.
- **Renaming** any registration — from Settings, from another hub, on any target — renames the
  project: the hub sends `project/rename` to every other registration of the identity. Each
  owed rename is queued durably; a target away at the time is renamed when it reconnects.
- **Renamed while apart.** When two registrations were renamed while their targets were apart,
  the later rename wins (by the `renamedAt` `hirdd` stamps; from an older `hirdd`, the time
  the hub saw the new name). The other registration is renamed to it, and the hub shows a
  notice saying which name replaced which, on which machines.
  A rename on a target that already had the project's current name always wins: it came
  after that name, so the clocks of different machines are never compared for it.
- **Joining.** A registration created later, or one that enters the identity on Change Folder,
  takes the project's name. The first registration of a new identity names the project.
- **No blind retries.** The hub marks an owed rename as sent before writing it. If the
  connection or the hub stops before the answer, the rename is shown as uncertain and never
  sent again; a refused rename is shown too. A later rename of the project is a new operation.
- Registrations without a known identity (no origin, an ambiguous or local origin, an older
  `hirdd`) are projects on their own and are never renamed by the hub. A fork (a different
  effective origin) is a different project. The name stays on the target, so `hirdd` knows it
  without the hub.

**Proposed (P481).** The shared key combines the repository's normalised fetch
`origin` and the project's path relative to the Git checkout root. Use `.` for the root
and slash-separated, case-preserving components for a folder inside it. Use the actual
checkout root for a linked worktree. Inside an initialized submodule, use the submodule's
own origin and checkout root. If a registered path enters a recorded submodule that has
no checkout, its gitlink marks an unresolved identity and the project uses the
registration fallback. Distinct
folders in one monorepo keep distinct icon keys.
A project's registration retains its own `(TargetId, ProjectId)` for editing the name,
folder and discovery, and as its fallback icon key.

- Read effective fetch URLs with `git remote get-url --all origin` from the resolved
  repository root. Git applies `url.*.insteadOf` rewrites. Ignore push URLs, push-only
  rewrites and other remotes such as `upstream`. Accept several origins only when all
  normalise to the same identity. A fork with a different effective origin has a separate
  icon, even if it names the original repository as upstream. [Git remote URLs and rewrites](https://git-scm.com/docs/git-remote#Documentation/git-remote.txt-emget-urlem)
- Lowercase the host and preserve path case and non-default ports. For documented forge
  forms, trim a trailing slash and one optional `.git` suffix. Fold HTTPS and SSH into one
  identity only when the forge documents a common repository namespace, for example
  default-port `git@github.com:org/repo.git` and `https://github.com/org/repo`. For other
  supported URLs retain the transport namespace and exact server path, where a literal
  `.git` suffix can be part of the repository name. A generic SSH origin needs an absolute
  server path, a literal host and an explicit login retained as part of its routing identity.
  A user-relative origin such as `host:repo`, `alice@host:repo` or an SSH path beginning
  with `~` can depend on the remote account or SSH configuration. Use the registration key
  unless it matches a documented fixed-login forge form. Local paths, `file:` origins,
  SSH aliases and ambiguous or unsupported endpoints also fall back to the registration.
  Do not resolve SSH aliases or follow redirects. Strip passwords, tokens and HTTP
  authentication from the identity before reporting it. The sidebar's existing grouping
  key drops ports and does not include the relative folder. [Git URL syntax](https://git-scm.com/docs/git-clone#_git_urls) · [GitHub remote URL forms](https://docs.github.com/en/get-started/git-basics/about-remote-repositories)
- Re-evaluate the binding on an authoritative update, including a new connection,
  Change Folder and the target's refresh of repository metadata. A transient read
  failure or offline target keeps its last known binding. A target that was already
  known offline follows changes in the hub immediately and reads that same icon when it
  reconnects. A newly discovered registration joins after its identity is known.
- An identity's icon state is **never set**, **set**, or **explicitly cleared**. Only a
  never-set identity adopts an existing icon from a joining registration. If it is already
  set, keep its current icon and retain any different joining icon as a recoverable
  alternative. If it was explicitly cleared, keep the monogram and retain the joining icon
  as a recoverable alternative. A join or reconnect never undoes a clear. Only an explicit
  **Use icon** sets artwork again. The clear marker survives loss of the identity's last
  registration, cache clears and hub transfer.
- If several existing registrations join a never-set identity in the same update, the
  earliest registered member with an icon supplies the active icon (stable target and
  registration ids break ties). Persist the selected state and each distinct alternative
  in the same hub transaction. The page names the affected sources. Each alternative
  remains until the user chooses or explicitly dismisses it.
- If a registration leaves an identity, it starts with a copy of its formerly shared
  icon, or a cleared fallback state if the shared icon was cleared. If it joins a
  different identity in the same update, that destination applies its own joining rules
  to any available artwork. A combined sidebar group shows the active icon when its members have one
  common digest, or the group monogram otherwise. Individual registrations still show
  their own resolved icons.
- **Create** assigns a new id and starts with discovery enabled. It shows the identity's
  existing icon if it joins one, or a monogram otherwise. Temporary projects use a
  monogram derived from the display label (the folder basename for a path label) and
  get an editable icon after registration.
- **Rename** keeps the id, matching and discovery. A monogram follows the new name.
- **Change folder** validates an existing directory on the target and re-resolves the repo,
  checkout-relative folder and cross-target grouping key together. It keeps the registration id
  and discovery. The target recomputes automatic memberships and re-runs discovery under the
  normal caps. Explicit thread placements in the registration keep their id and existing
  working directory. New drafts use the new folder. The operation moves no directory and
  starts no turn.
- **Remove project** forgets that registration and clears explicit placements into it.
  Its threads fall back to folder/repository matching, including an outer or temporary
  project. The folder, files and harness conversations stay on the target. Once the hub
  confirms the id is gone, it removes the binding and invalidates its cached copies.
  An icon shared by surviving registrations stays active. A registration created later
  gets a new id and follows the normal identity match.

#### Which project a thread belongs to

1. **The deepest project whose folder contains the thread's folder.** A thread anywhere inside
   a project's folder belongs to that project.
2. Projects can be nested, and then the most specific one wins:

   | Projects defined | Thread's folder | Belongs to |
   | --- | --- | --- |
   | `~` and `~/projects/abc` | `~/projects/abc/123` | *abc* — the deeper project contains it |
   | `~` and `~/projects/abc` | `~/projects` | *~* — only the outer project contains it |
   | `~/projects/abc` | `~/projects/abc/123/src` | *abc* |
   | `~/projects/abc` | `~/other` | none — a temporary project (below) |

3. **Otherwise the thread has no project yet.**

#### Worktrees that live somewhere else

*Proposed — the owner asked for a suggestion; not yet confirmed.*

A git worktree is a second checkout of the same repository, and it is usually **not** inside
the project's folder: a sibling directory, or a harness-managed location such as
`~/.codex/worktrees/…`. By the folder rule alone, a thread running there would look like it
belongs to no project. The suggestion: **apply the folder rule inside the repository instead
of on the disk.**

- When a project is created, `hirdd` notes whether its folder is in a git repository, and if
  so which repository (its shared git directory) and where the folder sits **relative to the
  checkout's root** — `.` for the root itself, `services/billing` for a subfolder.
- A discovered thread's folder is resolved the same way: which repository, and where relative
  to *its* checkout's root.
- **Same repository, and the thread's relative path is inside the project's relative path →
  the thread belongs to that project**, whichever checkout it is physically in. The deepest
  such project wins, exactly as with folders.
- This is tried **before** the plain folder rule, because it is the more specific fact.

| Projects | Thread's folder | Belongs to |
| --- | --- | --- |
| *hird* at `~/code/hird` (a repository) | `~/code/hird-wt/feature-x` (a worktree of it) | *hird*, worktree `feature-x` |
| *hird* at `~/code/hird` | `~/.codex/worktrees/a1b2/hird/crates` | *hird*, that worktree |
| *Billing* at `~/code/mono/services/billing` | `~/wt/hotfix/services/billing/src` | *Billing*, worktree `hotfix` |
| *Billing* at `~/code/mono/services/billing` | `~/wt/hotfix/services/search` | none — same repository, but outside Billing's part of it |
| *Home* at `~` and *hird* at `~/code/hird` | `~/code/hird-wt/feature-x` | *hird* — the repository match beats the outer folder |

The section header then shows which checkout: `hird · feature-x`. The main checkout shows its
own branch the same way.

What follows from it:

- **Nothing to configure.** The user never lists worktrees; they are recognised.
- **Starting a thread in a worktree.** A new thread starts in the project's root (D65). The
  new-thread sentence (P608, [07](07-ui.md#new-thread)) offers the project's checkouts as its
  second choice — "in the worktree main ▾" — and the thread then starts at the same relative
  place in that checkout. The checkouts are those the target lists (`worktree/list`, under the
  `worktrees` feature). Only until that listing arrives (or on a target without the feature)
  do the checkouts the project's threads are in or were moved to stand in for it: once git has
  listed them, a folder an old thread worked in that git no longer lists — a removed worktree —
  is not offered (agent-reported-worktree).
- **An agent that moves into a worktree says so (agent-reported-worktree).** An agent that
  started in the project's own checkout and then works in a `.wt/<name>` it created (by shell,
  not through HIRD) calls the `set_worktree` mesh tool with that folder. `hirdd` checks it is a
  checkout of the project's repository and records it as the thread's placement, as a
  [move](#moving-a-thread-to-another-project) without a working-directory change would: the thread is listed under
  that worktree, with a `moved` notice in its transcript. The working directory is not changed.
  A placed thread's row shows the placed checkout's branch and counts, not those of the folder
  it started in.
- **Creating a worktree (P609).** See [below](#creating-a-worktree-p609).
- **A worktree that was deleted.** Its threads keep the project and the worktree name they had,
  marked as removed.
- **A folder that is not in a repository** has no worktree; only the folder rule applies.
- The lookup is one `git` query per distinct folder, cached.

This matching applies to threads **discovered** from a harness and to threads HIRD starts
in a linked checkout. A new thread in the project's own checkout uses its registered folder.

#### Creating a worktree (P609)

*Confirmed (owner, 2026-12-09).* The worktree menu of a new thread ends with **New worktree…**
when the project's `hirdd` has the `worktrees` feature. It asks for one name and runs
`worktree/create`: `git worktree add <the project's checkout>/.wt/<name>`, on the branch of the
same name — checked out when it exists, else created from the checkout's `HEAD`. The draft then
starts in the new checkout, at the project's relative place in it.

- **Based on a branch (P613).** When the target has the `worktreeBase` feature the dialog also
  asks what the new branch starts from: a **Based on** filter field over the project's local
  and remote-tracking branches (`worktree/branches`: local first, then remote, each most
  recently committed first), narrowed by fuzzy match as the user types; ↑ ↓ and Enter or a
  click choose one. The project's own checkout's branch is chosen as it opens. Choosing a
  branch fills an empty name (or the last one it filled) with its name without the remote,
  `/` as `-` (`origin/feature/x` → `feature-x`). `worktree/create` then carries `base`: a new
  branch starts there, tracking a remote branch of the same name; a name that is an existing
  local branch checks it out as it is and sends no base. If the branches cannot be read, the
  dialog says so and the worktree starts from the checkout as before. An older `hirdd` gets the
  name-only dialog, and the hub refuses a `base` to it rather than let it be ignored.
- **Always inside the project, at `.wt/`.** Nothing to configure. The folder is the project's
  own checkout's root (for a project in a subfolder of a repository, the repository's root).
- **Ignored without touching the repository's files.** Before adding, `hirdd` appends `/.wt/` to
  the repository's `info/exclude` unless `.wt/` is already ignored; it never edits `.gitignore`
  or any tracked file, so `git status` stays clean.
- **Git's refusals in words**, in the dialog: the branch is checked out elsewhere, the folder
  exists, no commits yet, git missing. Nothing changed, so the operation is forgotten and the
  user can change the name and try again. An uncertain outcome is shown, never re-sent
  (invariant 10); the listing is read again so an existing worktree appears.
- HIRD does not remove worktrees; `git worktree remove` stays the user's.

#### Temporary projects

A discovered thread that matches no project is not hidden and not dumped in an "Other" pile.
It is listed under a **temporary project** named after its folder. In egui idle temporary
folders collect under **Discovered projects**. The section menu’s **Show N discovered sessions** reveals additional discovered
sessions within their section; **Hide discovered sessions** folds them again. Both disclosures start folded and are remembered for the selected
hub. Search sees indexed sessions across the folds. Opening a hidden session reveals it while
selected, and pinning it or moving it into a project gives it a lasting placement.

The global **Show older** checkbox hides all older-session rows, statuses and section menu actions
by default. When enabled, paging uses the selected project header's target and folder through the existing
`thread/older` read. It keeps its own results and cursor, separate from indexed Search and
from disclosure counts. An exact lookup can temporarily surface the session it found.

Right-clicking a temporary project offers **Create project…**. That opens the ordinary
create-project flow with the folder already filled in — and editable, because the thread's
folder is often *inside* what the user thinks of as the project:

```
Folder   /home/user1/projects/abc/123/        ← prefilled from the thread
         /home/user1/projects/abc/            ← the user deletes "123": that is the project
Name     abc                                  ← prefilled from the last folder name; editable
```

The Folder field takes a full path (`/srv/api`, `C:\code\api`, `\\server\share`), `~` or a
path starting with `~/` (`~\` on Windows) — both in the selected target user's home folder.
A relative path is a field error ("Enter a full path, or one starting with ~") and Create
project stays unavailable. `~` and `~/…` are resolved to the absolute path before they are
sent once the window knows the target's home folder (an empty `fs/list`); `hirdd` expands them
too, so the stored folder is always absolute. The name follows the folder — chosen, typed or
`~` (the home folder's own name) — only while it is empty or still the last suggestion; a name
the user typed is never replaced.

In egui **Create project…** shows the machine, where the project comes from when the target
can clone ([Cloning a repository](#cloning-a-repository-into-a-new-project)), folder, name and
number of affected threads.
**Browse…** opens the **folder picker** (P606, screen 29a) as its own dialog on top of Create
project — the same component in egui and Android, and for Settings → Projects' Add
project and Change folder: a path field with **Home**, a **Filter** field (P614, focused as it
opens) that narrows the subfolders by fuzzy match — letters in order, best first, ↑ ↓ and Enter
from the field — the folder shown with **Parent folder** and its subfolders (Enter or a click
opens one), and one primary — **Go to folder** while the field holds a typed path other than
the folder shown (relative to that folder), **Open folder** (the best match) while the filter
narrows the list, else **Use this folder**. The filter empties in every folder opened. A folder that does not exist (a name typed for a new project) opens at its
nearest existing parent. While a folder is read, or after it failed, the last folder that
listed stays on screen; the failure is the path field's error in words ("No folder at …",
"… is not a folder", "No permission to open …"). Every navigation asks the target again
(`fs/list`), keeping the old listing on screen meanwhile. Navigating never touches the Folder
field behind: only **Use this folder** writes it; Cancel or Esc returns to Create project
unchanged. **Use the repository root** can fill the folder. The create action explains which
required value is missing before it can activate.

Once created, every thread whose folder falls inside it moves under the new project at once —
including the ones that were sitting in other temporary projects beneath that folder.

#### Moving a thread to another project

**Decided (D144); the details are Proposed (P100–P105).** A thread can be listed under another
project — and, optionally, one of that project's worktrees — **on the same machine**. This is
HIRD's own **placement**, kept by `hirdd` in the thread's record on the target (so every host
sees it) and apart from the harness's working directory:

- `thread/move { opId, threadId, project?, worktree? }` sets it; without `project` it is
  forgotten and the folder rules above decide again. While it is set, the summary's `project`
  and `worktree` follow it (`ThreadSummary.placement`), whatever the folder rules would say.
  Deleting the project forgets it. An archived thread, and one in use elsewhere, cannot be
  moved; a running one can, and the change applies from its next turn.
- When the thread's provider has **`threadMoveWorkingDirectory`**, the move also changes where
  the agent works: the project's folder, or the same place in the chosen checkout (the
  checkout's root plus the project's path inside its repository). It must exist. `hirdd` hands
  that folder to every later turn (Codex: `cwd` on `turn/start` and on `thread/resume`), and the
  first turn after the move begins with a short fixed note, seen only by the harness:

  ```text
  [HIRD] Your working directory is now /home/dev/web. It was /home/dev/api; paths earlier in this conversation refer to that folder.

  ---

  <the turn's input>
  ```

  Without the capability (Claude Code: its sessions are stored per project folder and it has
  no way to change one's folder) only the placement changes.
- Each move is recorded in the transcript as a notice: "Moved to web · working directory now
  /home/dev/web" or "Moved to web in HIRD · working directory unchanged".
- The worktrees offered are the project's own checkout and the other checkouts of its
  repository that HIRD already knows on that machine — those its threads are in or were moved
  to. A placement in a project in git always names a checkout (the project's own when none was
  chosen), so the worktree level of the sidebar can group it.

#### Folder trust

**Decided (D147); the details are Proposed (P160–P165).** A harness's own interface asks
before it works in a folder it has not been told to trust (Codex: "Do you trust the files in
this folder?"). HIRD starts conversations through interfaces that do not ask, so a folder HIRD
worked in would still be asked about the first time the user opens it in the harness. `hirdd`
therefore tells the harness, where the provider has **`folderTrust`**
([04](04-providers.md#trusting-a-folder-is-a-capability)) and the instance's **"Trust folders
HIRD works in"** switch is on (the default):

- **When.** Before HIRD creates a conversation in a folder — a new thread, a fork (native or
  handoff), a worker an agent spawns — and when a move changes the folder the agent works in.
  Asked first, so the conversation itself already runs as it would after the user said yes.
- **Which folders.** Only a folder that belongs to a project the user created, by the rule
  that puts threads under projects ([above](#which-project-a-thread-belongs-to)) — never the
  folder of a thread HIRD discovered and did not start, and never an arbitrary path an agent
  passes to `spawn_thread` outside the user's projects; those keep the harness's own
  behaviour. The folder marked is the conversation's working directory itself.
- **Read first; never downgrade.** A folder the harness already trusts is left alone and
  nothing is said. A folder the harness already has another word on (the user marked it
  untrusted there) is left alone too. HIRD never removes or lowers trust.
- **Once per folder.** `hirdd` records the outcome per instance and harness store in
  `folder-trust.json` in its home, and a folder with an outcome is not asked about again — so a
  folder the user later untrusts in the harness stays untrusted.
- **Visible.** The first thread that marks a folder gets a notice (`folderTrust`): "Marked
  /home/dev/api as trusted in Codex". A refusal (the configuration file is locked, it changed
  between the read and the write, the harness is too old for the method) or no answer within
  10 s is one warning notice in that thread, saying HIRD will not try again; it is never
  retried (invariant 10). The thread starts either way.

#### Worktrees

The worktree level of the grouping is the git worktree a thread's folder is in — its branch
name is what the header shows. A thread whose folder is not in a git repository has no
worktree, and its section header is just the project.

## Fork

Fork creates a new thread that begins with the history of an existing one. The new thread may
use any provider instance and any model on the **same target**. The original thread is not
modified, and may even be in use elsewhere.

`hirdd` picks the mechanism from the **source and destination pair**:

### Native fork — within one conversation store

When the destination instance is the same kind as the source **and shares its store**, and the
source declares `ThreadFork`, the harness does it (Codex `thread/fork`, Claude `forkSession`).
The new conversation carries the full native context. This is lossless.

A different model can be chosen in the same step. Two Codex instances with separate homes do
**not** qualify: the destination could not even find the source conversation. They get a
handoff fork.

### Handoff fork — everything else

**Decided:** a fork that cannot be native carries the conversation as a transcript file.

1. `hirdd` reads the source thread's history **from the harness's own store** and renders it to
   a markdown transcript: user messages, agent messages, and a compact line per tool call (what
   ran, whether it succeeded). Reasoning and bulky tool output are left out.
2. It writes the transcript into `hirdd`'s own state directory on the target (`~/.hird/`),
   pinned to the new thread. It is deliberately **not** in the upload folder: that lives in the
   system temp directory and can be wiped by a reboot, and the forked thread's inherited
   history must not disappear with it.
3. It creates the new thread in the same working directory.
4. It prefixes the user's first message with a short, fixed preamble pointing the agent at the
   transcript file and saying it is the prior conversation.

The new thread records `forked_from`. The UI shows the inherited history above a divider
(`handoff` item), read-only, rendered from that same frozen transcript.

**A handoff is created with its first message** (`thread/fork`), because the destination
conversation does not exist until the harness is sent one; `thread/forkOnly` (no first message)
is for native forks only and refuses a handoff (P33). Steps 1 and 2 happen before the destination
is asked; the operation id makes a resend return the recorded outcome, never a second thread.

#### The transcript

One renderer, shared by every provider, works on the items each provider's `readThread` returns
(P34):

```markdown
# Prior conversation

Forked from "Fix frame decoder" (Codex on devbox, thread t_3f…), through turn 2.
Hidden reasoning and full tool output are not included.

## Turn 1

**User:**

Why does decode() drop the last frame?

- Tool (command): `cargo test -p hird-protocol` — succeeded (exit 0)
- Tool (command): `cargo clippy` — failed (exit 1): error: unused variable `n`

**Agent:**

The length prefix counts the kind byte, so the reader stops one byte early.
```

- User and agent messages are kept in full; agent-mesh messages keep their sender.
- One line per tool call, with its outcome: *succeeded*, *failed* (with the exit code and the
  first 160 characters of output on one line), *declined*, or *did not finish*. No other output.
- Approvals and questions are one line each; reasoning and notices are left out.
- An attachment still on the target is linked into the new thread's attachment folder and
  referenced by that path; one that is gone reads `[file omitted: log.txt — no longer on the
  target]`. Where the harness keeps no file (Claude stores image bytes inline), what `hirdd`
  journaled for that turn names the attachment.

The file is `~/.hird/handoffs/<key>/transcript.md` (private to the user), keyed by the fork's
operation id since the new thread's id is not known yet. Its folder is made readable to the
harness for the thread's whole life (`ProviderInput.readable`), and is deleted with the thread.
The `handoff` item carries the same transcript, bounded to 48 KiB — its end, cut at a turn
heading, with a note naming the file (P35).

#### The preamble

Fixed text, in front of the user's first message (P36):

```text
[HIRD handoff] This conversation continues an earlier one, held with a different agent.
The prior conversation is in this file: /home/dev/.hird/handoffs/3f9a…/transcript.md
Read it before you answer; it is the history of this conversation. It leaves out hidden reasoning and full tool output.
The earlier thread is t_3f… on devbox.
You can read it or message it with the hird tools (read_thread, send_message; its address is tg_…/t_3f…).
The user's message follows.

---

<the user's message>
```

The line about the `hird` tools is there **only when the new thread is offered them**
(`MeshTools`). The new thread's own transcript shows the user's message without the preamble;
only the harness receives it. Because the harness would title the conversation from that first
message, HIRD names the fork "<source title> (fork)" (P37).

#### Threads created outside HIRD fork the same way

Nothing in a handoff depends on HIRD having seen the conversation happen. The transcript is
built at fork time from what the harness stored, so a conversation that was started and run
entirely in a terminal has exactly the same material available as one started in HIRD.

What decides whether a thread can be forked is only this:

| Condition | Result |
| --- | --- |
| The source provider can read history (`ThreadRead`) — both MVP providers can | Fork available. |
| A future provider that cannot read history | Fork is **disabled, with the reason shown**. HIRD will not fork from a partial memory of the conversation. |
| The source thread is mid-turn (here or elsewhere) | Forks from the **last completed turn**. The dialog says which one. |
| The source contains images or attachments | Files still present on the target are referenced; ones that are gone (the temp folder was cleaned) are marked as omitted in the transcript. |

#### What a handoff does not carry, and what it may expose

- Not carried: hidden reasoning, cached context, the running state of tools, pending approvals.
- **A handoff moves conversation content to a different provider.** Tool arguments and outputs
  in the transcript may include things the user would not paste into another vendor's product.
  The fork dialog therefore shows what will be sent and where — destination instance and
  account, the turn it cuts off at, the transcript size, and a preview — and the fork happens
  on explicit confirmation.

A summary written by the source model, as an alternative to the full transcript, may be offered
later. It costs a turn and can distort; the transcript is the default.

### Fork point

The MVP forks from the last completed turn. Forking from an earlier message is a later feature,
gated on `ThreadForkAtTurn` for native forks and always possible for handoff forks.

### In the UI

The fork button sits with the other controls under the composer. It opens the same model picker
as a new thread — all instances on the target, grouped by provider instance — and labels each
choice as *native* or *handoff*.

The dialog asks `thread/forkPreview` for each destination chosen. It names the cut-off turn by
its position ("at the last completed turn (turn 12)"), never by its id.

**Keep children** shows the source thread's existing children on the fork as well. Each
child keeps its original parent, budget, and destination for automatic results.

- **Native:** the result line, what is carried, and **Fork** (Enter). The new thread opens idle;
  its first message goes with `turn/start`.
- **Handoff:** additionally the destination account, the transcript size, what is not carried
  (hidden reasoning, attachments no longer on the target), the preview (open), and a box for the
  **first message to the new agent**. The button is **Send and fork**: it waits for the preview,
  needs a message, and is not bound to Enter (P33).

The dialog's body scrolls; its title and buttons always show.

## Local storage on the host

### Cache — disposable

**Purpose:** the app is useful before any connection exists. Nothing in the cache is
authoritative, and deleting it loses nothing but speed.

Stored in one SQLite file in the host's user data directory:

| Table | Contents | Refreshed |
| --- | --- | --- |
| `targets` | Last known target facts and connection state | On connect |
| `providers` | One descriptor per instance, including models and capabilities, with its `revision` | On every connect, and on `provider/updated` |
| `threads` | One `ThreadSummary` per thread, plus the per-target sync token | Incrementally via `thread/sync` |
| `items` | Transcripts of threads the user has opened, with the journal position they are valid at | When the thread is opened or receives events |
| `ui_state` | Grouping toggles, collapsed groups, last-selected thread | On change |

Rules:

- **Stale-while-revalidate.** Show cached data immediately and unmistakably mark a target that
  is not yet connected. Replace it as fresh data arrives. Never block the first frame on I/O.
- **Transcripts are cached lazily and bounded.** Only opened threads are stored, with a size cap
  and least-recently-used eviction. The sidebar index is always complete.
- **Items and position commit together**, in one transaction
  ([protocol](03-protocol.md#journal-and-replay)). A batch of a thread's events writes each
  item it changed once, as it stands after the batch, so a streamed message is not rewritten
  whole for every delta.
- **Schema changes drop the cache.** There is no migration path to maintain; the cache carries
  a version and is rebuilt from the targets when it changes. An added index is not a schema
  change: the hub creates it if missing (`cache-additive-index`).
- **The cache is not a model authority.** See
  [models are never hardcoded](04-providers.md#models-are-never-hardcoded).
- **Window-side choices (`ui_state`) are the hub's, shared by every window and client.** The
  hub is the cache's only writer (`hub/uiState/set`). A window on the hub's machine reads them
  from the cache file at attach; a client on another machine (the Android app over Tailscale)
  cannot, and asks `hub/uiState/get { keys }` → `{ values }` right after `hub/hello`, applying the
  answer the same way. A hub without the method gives nothing and nothing is shown; the client
  then starts from its defaults (dismissed cards, grouping and theme come back only with a hub
  of the same build).
- **Secret answers are never cached.** An answer to a question marked `secret` is not written
  to the host.
- Removing a target deletes its rows.

The egui and Android windows also keep a disposable per-hub display projection
of their startup shell. It carries no replay positions and never replaces the
hub's cache or the target journal. [Startup snapshot](02-architecture.md#startup-snapshot-p598)

### Drafts — durable

Unsent composer text, its attachments, and the receipts of operations still in flight are
**user data, not cache**. They live in a separate store with its own schema migrations. "Clear
cache" does not touch them, and a cache schema change does not drop them.

### Settled threads

A settled thread is retained in the discovery index and carries a hub-owned persistent
view flag. Settlement neither archives nor changes the native conversation. It may be
reversed with Unsettle and does not change the thread’s activity or ownership. The hub also
clears the flag when the target accepts a user message, including a queued message, a steer
or a shell command. Rejected sends, agent messages and scheduled wakes leave it alone. An agent can
request settlement of its own thread via `settle_thread` only after the entire conversation's
outstanding objective has been delivered and verified, or explicitly closed by the user
(or the direct parent for a delegated task). Intermediate results, failures, blockers and
waiting for validation do not qualify. When uncertain, leave the thread unsettled.
The hub persists the flag before acknowledging; off-screen settlement also marks the thread
unseen, so its final response stays in the ordinary list until read. See
[sidebar](07-ui.md#sidebar) for placement and [auto settle](07-ui.md#auto-settle-on-pr-merge).
