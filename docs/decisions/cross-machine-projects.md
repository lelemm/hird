# cross-machine-projects

- **Status:** Confirmed (owner, 2026-12-17); details marked *Proposed* are not yet confirmed.

**One repository on several targets is one project, and the project is wider than the
machine.** The sidebar groups **Project › Machine › Worktree**, agents see the project on
every machine, and an agent may have HIRD clone the project onto a machine that lacks it.

## Identity

- Two registrations are the same project when they have the same **P481 repository identity**
  (normalised effective fetch `origin` plus the folder relative to the checkout root;
  `ProjectIconRepoIdentity::Known`). The icon, the sidebar and the mesh use this one rule.
  `crossTargetKey` (ports dropped, no relative folder) and the mesh's own `normaliseRemote` of
  the raw `remote.origin.url` are retired in its favour.
- A registration without a known identity (no origin, an ambiguous or local origin, a `hirdd`
  that does not report one) is a project on its own, as today. It never falls back to
  `crossTargetKey`, which would merge distinct folders of a monorepo.
- **A fork is a different project.** A different effective origin is a different identity;
  there is no manual linking.
- Registrations stay on their targets with their own `(TargetId, ProjectId)` (invariant 14).
  The project is the set of registrations sharing an identity; nothing is moved.

## One name per project

- **Migration (one-off, on upgrade).** Each identity whose registrations carry different names
  takes the name of its earliest registration (`createdAt`; target and project ids break
  ties), and every other registration of it is renamed to that name. After the migration
  there is one name, kept equal on every target; nothing chooses "the oldest" at run time.
  This supersedes P601's "never rename" for names only.
- **Renaming** any registration renames the project: the hub sends `project/rename` to every
  registration of the identity (each with its own operation id). A target offline at the time
  is renamed when it reconnects. When two targets were renamed while apart, the later rename
  wins and the hub shows that it replaced the other.
- A registration created later, or one that joins the identity on Change Folder, takes the
  project's name.
- The name stays on the target, so `hirdd` knows it without the hub (MCP, identity block).
- *Proposed (implementation, slice 1):* "later" is decided by a `renamedAt` that `hirdd` stamps
  on `project/rename` (optional on `Project`; from an older `hirdd`, the time the hub saw the
  new name). The migration runs over the registrations the hub knows at its first start with
  this change; a target it first sees afterwards joins and takes the project's name. A rename
  the hub sent whose answer never came is shown as uncertain and not sent again; notices
  (replaced, uncertain, refused) are kept until a window has shown them
  (`hub/projects/nameNotice`).

## Sidebar

- The grouping order is inverted to **Project › Machine › Worktree**, fixed (no choice of
  order). The three checkboxes stay.
- The project heading is sticky, carries the icon, folds the whole project and holds what
  applies to all of it: icon, Mark all as read, New Thread (draft with a machine choice).
- Under it, a quiet sticky **machine sub-heading** per machine that has threads of the project.
  It carries the connection state (offline, older daemon, Retry) and the per-registration
  items: thread discovery (P428), defaults (P628), Show older, Change folder, New Thread on
  that machine.
- **Every thread row and every worker row names its machine** on line 2, so where it runs is
  always visible — unless a heading above it already names the machine; then the row does not
  repeat it (owner, 2026-12-18).
- **Offline (P621):** a project moves under **Offline** only when every machine it is on is
  disconnected; otherwise only that machine's sub-heading shows it.
- **Moving a thread** into a project lands in the registration on the thread's own machine;
  when that machine has none, the drop is refused in words (a thread never changes target
  without a fork, invariant 2).
- Section ids change (`g|p:<identity>…`); remembered folds are not migrated.
- The collapsed strip has one button per project; its tooltip lists the machines.
- Desktops stay grouped by machine. Android, Schedules and the Commander follow `hird-core`.

## New thread: choosing the machine

- The draft's sentence gains a machine selector between project and worktree:
  *Create a thread for **‹project ▾›** on **‹machine ▾›** in the worktree **‹worktree ▾›***.
  The project menu lists projects (no longer by machine), then **New project…**.
- The machine menu lists the machines the project is on. A disconnected one is listed but
  disabled, with its reason. *Proposed:* below them, **Clone onto ‹machine›…** for each other
  connected machine — a user action: it runs the clone below (the projects folder asked for
  when unset) with no agents permission, and the draft starts there once it is done.
- *Proposed default:* the machine of the heading or thread New Thread came from; else the
  machine this project's last thread used; else the hub's machine when the project is there;
  else the first in the list.
- Changing the machine re-reads what depends on it: the worktree list (that machine's
  checkouts), the model picker (that target's instances — the same instance and model are kept
  when the machine has them, otherwise its default), modes and effort. The quiet line names
  the machine and folder, as today.
- A draft opened from a machine sub-heading starts on that machine; from the project heading,
  by the default above.

## Agents (MCP and prompts)

- `list_threads scope: "project"` lists the project's threads **on every machine** it is on,
  answered from the hub's index (no fan-out); without the hub, this machine only, saying the
  others were not searched. The empty-`related` fallback inherits it.
- `spawn_thread` without `cwd` on another machine starts in **that machine's registration of
  the caller's project** (by identity; `.wt/*` checkouts no longer make it ambiguous). An
  optional `project` (name) spawns into another project. The query carries a new optional
  `projectIdentity` beside `projectKey`; an older destination keeps using `projectKey`.
- `list_targets` says, per machine, whether it has the caller's project and where.
- `whoami` adds the project's name and the machines it is on.
- `find_thread` and `search_threads` take an optional `project` (name); results name the
  project beside the machine.
- `read_project_icon`'s name selector resolves the identity; `{ target, id }` stays.
- `propose_schedule` and `set_worktree` stay on the caller's own registration.
- **Identity block** (fixed text, never lists the fleet):
  *You are running inside HIRD as a ‹provider› thread on ‹machine›, in project "‹name›"; …*
  *The same project can have checkouts on other machines: `list_targets` shows which,
  `list_threads` with scope "project" lists its threads on every machine, and `spawn_thread`
  on one of them starts in that machine's checkout.*
- **Server instructions:** the project scope covers every machine; worktrees go under `.wt/`
  inside the project's checkout **on the machine where the agent runs**.
- *Proposed:* a message from another project says so in its frame —
  `[Message from Claude agent "X" on devbox, project "api" — …]`; same project, unchanged.

## Cloning onto a machine that lacks the project

- **Projects folder per target.** Settings → Targets → **Projects folder**, stored on the
  target, empty by default. It prefills **Clone into** in Create project (P615). A project
  created by hand may live anywhere.
- **Permission rides on the existing agents prompt** (no new mechanism). The `meshPermission`
  request gains a toggle **Allow cloning this project onto other machines**. A spawn that
  needs a clone while it is off raises the prompt again for that clone; **Deny** returns a
  readable error. *Proposed:* the composer's **Agents: allow** covers clones too, within the
  same orchestration budget.
- When the target has no projects folder yet, the same prompt asks for it with the target's
  folder picker; the choice becomes that target's projects folder, and later clones there do
  not ask.
- **`spawn_thread` never blocks on it.** It returns at once ("Preparing HIRD on gpu-box …");
  the request is journaled and never times out (invariant 8); the worker starts when the
  project is there, and the caller is told through `wait` or a message, as with
  `propose_schedule`.
- **Where:** `<projects folder>/<repository name>`. An existing folder that is the same
  repository is registered without cloning; one that is not is asked about in the same
  request. In a monorepo the registration is `<clone>/<relative folder>`. The new
  registration takes the project's name and joins the identity.
- **How, in order:** (1) the target's `gh`/`az` sign-in (P615); (2) the target's own git
  credentials, never interactive (`GIT_TERMINAL_PROMPT=0`, SSH `BatchMode=yes`); (3) **the
  caller's machine as the source**: its `hirdd` runs `git bundle create`, the bytes travel as
  a data stream through the hub (no second connection, invariant 1), the destination clones
  the bundle and points `origin` back at the original URL so the identity matches.
- The spawn result says what the worker will not have: commits of the caller's branch that are
  not pushed (when cloned from the forge); no access to `origin` from that machine (when cloned
  from a bundle — the worker's task frame says so too, so it does not retry `git push`); LFS
  objects and submodules a bundle does not carry.
- Progress shows in the request and can be cancelled. An uncertain outcome is shown, never
  re-sent (invariant 10).
- This is a new trust boundary (an agent can make HIRD write a repository on another machine
  and move repository bytes between targets) and an exception to N16: HIRD copies the same
  repository; no agent chooses files. See [threat model](../threat-model.md).

### Built (slice 4), and the details chosen while building it

*Proposed* unless the owner confirms them:

- The prompt that asks for a clone is the same `meshPermission` request with a `clone` part; it
  holds no turn (spawn_thread has returned). Its **Deny** refuses that clone only — the
  orchestration stays allowed. The toggle is offered on every `meshPermission` prompt.
- A worker whose root is on another machine is asked in its own thread (its root's toggle is
  not known there).
- Only a project registered on the **caller's machine** is cloned (the bundle's source and the
  `origin` URL come from that checkout); otherwise the spawn is refused in words as before.
- The bundle travels as `mesh/query` `cloneChunk` requests of at most 96 KiB each, one at a
  time, acknowledged; a bundle over 32 GB is refused. LFS smudge is skipped when cloning it.
- A taken folder suggests `‹name›-2`.
- The window's **Clone onto ‹machine›…** (draft, slice 2) can call `Client::clone_onto_machine`
  (`hird-core`): `project/clone` into that machine's projects folder with its own sign-in. The
  bundle fallback needs a source-side job without a thread and is not wired for it yet.
- Android shows the projects folder on Settings › Targets; editing it there is desktop-only for
  now. The permission card on Android takes the folder as typed (no picker).

## Reasoning

The same repository checked out on several machines is one piece of work to the user; grouping
by machine first scattered it. The P481 identity already decides "the same project" for icons,
so one rule now serves the sidebar and the mesh. Cloning on demand lets an orchestration use a
machine the project has not reached yet, under the permission the user already gives agents.

## Docs

[03](../03-protocol.md#projects), [05](../05-threads.md#sidebar-grouping),
[07](../07-ui.md#sidebar), [10](../10-agent-mesh.md#the-tools),
[threat model](../threat-model.md)
