//! The "Tool layouts showcase" thread (`Scenario::ToolShowcase`): one realistic example of every
//! tool-call layout and its edge cases, for reviewing how tool calls read. Demo only.

use hird_protocol::{AgentCallKind as K, AgentCallOutcome as O, AgentRef, ItemBody, ItemStatus, ThreadEvent, ToolCallItem, ToolKind, TurnId};
use serde_json::{Value, json};

use super::build::*;
use super::fleet::{BILLING, Fleet, USERS, k};
use super::sidepane;
use crate::key::ThreadKey;

/// The showcase thread: a local Codex thread in the demo `api` project.
pub(crate) const SHOWCASE: (&str, &str) = ("local", "t-tool-showcase");

/// The title the thread is listed under.
pub(crate) const TITLE: &str = "Tool layouts showcase";

/// A tool call as `hirdd` reports it: only the fields a layout reads need to be given.
fn wire(v: Value) -> ItemBody {
    let mut base = json!({ "tool": "other", "title": "" });
    base.as_object_mut().expect("object").extend(v.as_object().expect("a JSON object").clone());
    ItemBody::ToolCall(serde_json::from_value::<ToolCallItem>(base).expect("a tool call"))
}

/// `n` numbered lines, for an output of a known length.
fn lines(prefix: &str, n: usize) -> String {
    (1..=n).map(|i| format!("{prefix} {i}")).collect::<Vec<_>>().join("\n")
}

/// A unified diff of one modified file: `removed` lines replaced by `added`, with context.
fn edit_diff(path: &str, added: usize, removed: usize) -> String {
    let mut d = format!("diff --git a/{path} b/{path}\nindex 4e1a7c2..9b03d5f 100644\n--- a/{path}\n+++ b/{path}\n");
    d.push_str(&format!("@@ -20,{} +20,{} @@ impl Thread {{\n", 4 + removed, 4 + added));
    d.push_str("     fn rows(&self) -> usize {\n         let rows = self.items.len();\n");
    d.extend((0..removed).map(|i| format!("-        let old_{i} = self.layout_{i}();\n")));
    d.extend((0..added).map(|i| format!("+        let row_{i} = presentation::row(&self.items, {i});\n")));
    d.push_str("         rows\n     }\n");
    d
}

/// A unified diff that creates a file of `added` lines.
fn new_file_diff(path: &str, added: usize) -> String {
    let mut d = format!("diff --git a/{path} b/{path}\nnew file mode 100644\nindex 0000000..5b2a3c4\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{added} @@\n");
    d.extend((0..added).map(|i| if i == 0 { "+//! How a tool call reads: one place for every row.\n".to_owned() } else { format!("+pub const ROW_{i}: usize = {i};\n") }));
    d
}

/// An agent call as a tool call: the mesh tool's JSON name, its input and output, and the call.
fn mesh_call(name: &str, title: &str, input: Value, output: &str, call: hird_protocol::AgentCall) -> ItemBody {
    let mut input = input;
    input["name"] = json!(format!("mcp__hird__{name}"));
    let mut body = agent_tool(ToolKind::Mcp, title, input, output, call);
    if let ItemBody::ToolCall(t) = &mut body {
        t.name = Some(format!("hird.{name}"));
    }
    body
}

/// Mark an agent call's output as a self-contained acknowledgement.
fn redundant(mut body: ItemBody) -> ItemBody {
    if let ItemBody::ToolCall(t) = &mut body {
        t.output_redundant = true;
    }
    body
}

impl Fleet {
    /// The standard fleet plus the tool layouts showcase thread.
    pub(super) fn tool_showcase(base: i64) -> Self {
        let mut f = Fleet::standard(base);
        f.add_tool_showcase();
        f
    }

    fn add_tool_showcase(&mut self) {
        let key = k(SHOWCASE);
        self.add(&key, TITLE, "codex", "gpt-6.2-sol", ("api", "main"), hird_protocol::ThreadState::Running, -5);
        self.push_showcase_history(&key);
        self.push_showcase_turn(&key);
    }

    /// An earlier, finished turn: it reads as one "Worked for" line.
    fn push_showcase_history(&mut self, key: &ThreadKey) {
        let t = "ts-t1";
        self.push(key, done("ts-h1", t, user("What changed in the last release?", &[], &[])));
        self.push(key, done("ts-h2", t, reasoning("Compare the last two tags before answering.")));
        self.time_item(key, "ts-h2", -3_000, -2_996);
        self.push(key, done("ts-h3", t, wire(json!({
            "tool": "command", "title": "Ran git log --oneline v0.1.0..HEAD", "input": { "command": "git log --oneline v0.1.0..HEAD" },
            "cwd": "/home/dev/api", "output": "5854700e Fold consecutive scripts of one language into one line\na85e98ba Agy: rename, Todo list above the composer\n589a5d1a Add Antigravity harness provider", "exitCode": 0,
        }))));
        self.push(key, done("ts-h4", t, agent("Three changes: scripts of one language fold into one line, Agy got a Todo list, and Antigravity is a new provider.")));
        self.time_item(key, "ts-h1", -3_010, -3_010);
        self.time_item(key, "ts-h4", -2_990, -2_990);
        self.journal(key, ThreadEvent::TurnStarted(hird_protocol::TurnStartedEvent { turn_id: TurnId::new(t), origin: hird_protocol::TurnOrigin::User, at: None }));
        self.journal(key, ThreadEvent::TurnCompleted(hird_protocol::TurnCompletedEvent {
            turn_id: TurnId::new(t),
            status: hird_protocol::TurnStatus::Completed,
            usage: None,
            error: None,
            at: Some(self.ts(-2_990)),
        }));
    }

    /// The running turn: every layout, a caption before each.
    #[allow(clippy::too_many_lines, reason = "one flat catalogue of examples")]
    fn push_showcase_turn(&mut self, key: &ThreadKey) {
        let t = "ts-t2";
        let (users, billing) = (k(USERS), k(BILLING));
        let addr = |key: &ThreadKey| AgentRef { address: Some(key.address()), ..AgentRef::default() };
        let n = std::cell::Cell::new(0_usize);
        let add = |this: &mut Fleet, status: ItemStatus, body: ItemBody| {
            n.set(n.get() + 1);
            this.push(key, item(&format!("ts-{:02}", n.get()), t, status, body));
        };
        let say = |this: &mut Fleet, text: &str| add(this, ItemStatus::Completed, agent(text));
        let ok = || ItemStatus::Completed;

        add(self, ok(), user("Walk me through every tool-call layout, one example each.", &[], &[]));
        say(self, "Here is the catalogue. Each caption says what to look for.");

        // 2. A command with nothing to add: not expandable.
        say(self, "**Command, empty output, the thread's own folder** — nothing to open.");
        add(self, ok(), wire(json!({
            "tool": "command", "title": "Ran cargo fmt --check", "name": "Bash", "input": { "command": "cargo fmt --check" },
            "cwd": "/home/dev/api", "output": "", "exitCode": 0,
        })));
        // 3. One line of output: a hover-only `Details`.
        say(self, "**One line of output** — `Details` only on hover, never `1 line`.");
        add(self, ok(), wire(json!({
            "tool": "command", "title": "Ran git rev-parse --short HEAD", "name": "Bash", "input": { "command": "git rev-parse --short HEAD" },
            "cwd": "/home/dev/api", "output": "5854700e", "exitCode": 0,
        })));
        // 4. A description for a title: the command is in the open body.
        say(self, "**A description as the title** — the command itself is in the open body.");
        add(self, ok(), wire(json!({
            "tool": "command", "title": "Inspect memory pressure", "name": "Bash",
            "input": { "command": "/bin/bash -lc 'free -h && cat /proc/pressure/memory && ps aux --sort=-%mem | head -5'", "description": "Inspect memory pressure" },
            "cwd": "/home/dev/api",
            "output": "               total        used        free      shared  buff/cache   available\nMem:            62Gi        21Gi        14Gi       1.2Gi        27Gi        40Gi\nSwap:          8.0Gi          0B       8.0Gi\nsome avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\nUSER   PID %CPU %MEM COMMAND\nleandro 4121 12.0 9.1 rust-analyzer\nleandro 3377 4.2 6.3 hird-app",
            "exitCode": 0,
        })));
        // 5. Failed (by status) and declined.
        say(self, "**A failed command** — red mark and the exit code; the status decides, not the exit.");
        add(self, ItemStatus::Failed, wire(json!({
            "tool": "command", "title": "Ran cargo test -p hird-core", "name": "Bash", "input": { "command": "cargo test -p hird-core" },
            "cwd": "/home/dev/api", "output": "running 2 tests\ntest activity::a ... ok\ntest activity::b ... FAILED\n\nfailures:\n    activity::b", "exitCode": 2,
        })));
        say(self, "**A declined command.**");
        add(self, ItemStatus::Declined, wire(json!({
            "tool": "command", "title": "Ran rm -rf target", "name": "Bash", "input": { "command": "rm -rf target" }, "cwd": "/home/dev/api",
        })));

        // 6. A thought splits a script group.
        say(self, "**Thoughts always split groups** — two groups of four scripts, the thought between them: its words after the brain mark, no title.");
        for (i, c) in ["ls crates", "git status --short", "git log --oneline -3", "cargo metadata --no-deps -q"].iter().enumerate() {
            add(self, ok(), wire(json!({ "tool": "command", "title": format!("Ran {c}"), "name": "Bash", "input": { "command": c }, "cwd": "/home/dev/api", "output": format!("out {i}"), "exitCode": 0 })));
        }
        add(self, ok(), reasoning("The status is clean, so the next four commands only read. I will check the lockfile, the toolchain, the target folder and the disk before building."));
        self.time_item(key, &format!("ts-{:02}", n.get()), -40, -35);
        for (i, c) in ["cat rust-toolchain.toml", "du -sh target", "df -h .", "nproc"].iter().enumerate() {
            add(self, ok(), wire(json!({ "tool": "command", "title": format!("Ran {c}"), "name": "Bash", "input": { "command": c }, "cwd": "/home/dev/api", "output": format!("out {i}"), "exitCode": 0 })));
        }

        // 7. A long mixed run folds; a thought in the middle splits the fold.
        say(self, "**A long mixed run folds into one line** — and a thought in the middle splits it.");
        for p in ["Cargo.toml", "crates/hird-core/Cargo.toml", "crates/hird-app/Cargo.toml", "crates/hird-protocol/Cargo.toml"] {
            add(self, ok(), wire(json!({ "tool": "other", "title": format!("Read {p}"), "name": "Read" })));
        }
        add(self, ok(), reasoning("The manifests agree on the edition. Next, the core crate's sources and the docs it follows."));
        self.time_item(key, &format!("ts-{:02}", n.get()), -30, -27);
        for (title, name) in [("Listed crates/hird-core/src", "LS"), ("Read crates/hird-core/src/lib.rs", "Read"), ("Read crates/hird-core/src/activity.rs", "Read"), ("Listed docs", "LS"), ("Read docs/README.md", "Read"), ("Read docs/decisions.md", "Read"), ("Read CLAUDE.md", "Read")] {
            add(self, ok(), wire(json!({ "tool": "other", "title": title, "name": name })));
        }

        // 8. A range read.
        say(self, "**Read a range** — the output lines are counted.");
        add(self, ok(), wire(json!({
            "tool": "other", "title": "Read crates/hird-app/src/thread.rs:2640–2720", "name": "Read", "output": lines("    let row = line_row(ui, item);  //", 80),
        })));

        // 9. File changes: a diff each, and the turn's summary at the end.
        say(self, "**File changes** — `+12 −3` and `+42` open as diffs.");
        add(self, ok(), wire(json!({ "tool": "fileChange", "title": "Edited src/thread.rs", "name": "Edit", "output": edit_diff("src/thread.rs", 12, 3) })));
        add(self, ok(), wire(json!({ "tool": "fileChange", "title": "Created src/presentation.rs", "name": "Write", "output": new_file_diff("src/presentation.rs", 42) })));

        // 10. Searches: structured labels; no matches is not a failure.
        say(self, "**Searches** — a structured label (`14 matches`, `8 files`); *no matches* is a result, not a failure.");
        add(self, ok(), wire(json!({
            "tool": "other", "title": "Searched \"line_row\" in crates/", "name": "Grep", "holdsLabel": "14 matches",
            "output": lines("crates/hird-app/src/thread.rs: line_row(", 14),
        })));
        add(self, ok(), wire(json!({ "tool": "other", "title": "Searched \"missing_sym\" · no matches", "name": "Grep", "output": "" })));
        add(self, ok(), wire(json!({
            "tool": "other", "title": "Found files matching **/*.rs", "name": "Glob", "holdsLabel": "8 files", "output": lines("crates/hird-core/src/file", 8),
        })));

        // 11. Waits and watches.
        say(self, "**Waits and watches** — a plain wait is not expandable; a watch keeps its captured output.");
        add(self, ok(), wire(json!({ "tool": "other", "title": "Waited 30s", "name": "Sleep" })));
        add(self, ok(), wire(json!({
            "tool": "other", "title": "Watched cargo test · expired", "name": "Monitor",
            "output": "   Compiling hird-core v0.1.0\n    Finished `test` profile\n     Running unittests src/lib.rs\ntest result: ok. 449 passed; 0 failed\n(watch expired after 120s)",
        })));
        add(self, ok(), wire(json!({ "tool": "other", "title": "Stopped cargo watch", "name": "TaskStop", "output": "Stopped cargo watch.", "outputRedundant": true })));

        // 12. The web.
        say(self, "**The web** — a search, and a fetched page whose summary is markdown.");
        add(self, ok(), wire(json!({
            "tool": "other", "title": "Searched web \"egui layout\"", "name": "WebSearch",
            "output": "1. Layout — egui docs\n   https://docs.rs/egui/latest/egui/struct.Layout.html\n2. Using egui layouts — emilk/egui wiki\n   https://github.com/emilk/egui/wiki",
        })));
        add(self, ok(), wire(json!({
            "tool": "other", "title": "Fetched docs.rs/egui", "name": "WebFetch", "outputFormat": "markdown",
            "output": "# egui\n\nAn **immediate mode** GUI library for Rust.\n\n- `Ui::horizontal` lays widgets left to right\n- `Ui::vertical` stacks them\n\nSee [`Layout`](https://docs.rs/egui/latest/egui/struct.Layout.html) for the full set.",
        })));

        // 13. Agent calls.
        say(self, "**Agent calls** — a worker started, a message delivered, and two that are self-contained.");
        let task = "Review the layout work in `crates/hird-core` and report which rows are still expandable without anything to show.";
        let mut spawn = call(K::Spawn, vec![addr(&users)]);
        spawn.text = Some(task.into());
        spawn.model = Some("gpt-6.2-sol".into());
        spawn.effort = Some("medium".into());
        spawn.outcome = Some(O::Started);
        add(self, ok(), mesh_call("spawn_thread", "Started users-service", json!({ "text": task, "model": "gpt-6.2-sol", "effort": "medium" }), "Started users-service · Codex · local.", spawn));
        let ask = "Check the refund race in `test_refund_race` before you touch the retry path: it fails one run in twenty on CI.";
        let mut send = call(K::Message, vec![addr(&billing)]);
        send.text = Some(ask.into());
        send.outcome = Some(O::Delivered);
        add(self, ok(), mesh_call("send_message", "Message to billing-service", json!({ "to": billing.address().to_string(), "text": ask }), "Delivered to billing-service.", send));
        let mut notify = call(K::Notify, vec![addr(&users)]);
        notify.outcome = Some(O::Registered);
        add(self, ok(), redundant(mesh_call("notify_when_done", "Will notify users-service when done", json!({ "to": users.address().to_string() }), "Registered.", notify)));
        let mut plan = call(K::Unknown("Approved plan for".into()), vec![addr(&users)]);
        plan.outcome = Some(O::Completed);
        add(self, ok(), redundant(mesh_call("decide_worker_plan", "Approved plan for users-service", json!({ "worker": users.address().to_string(), "decision": "approve" }), "Plan approved.", plan)));

        // 14. Pull requests: hirdd's own markdown.
        say(self, "**Pull requests** — outputs written by `hirdd` in markdown.");
        add(self, ok(), wire(json!({
            "tool": "mcp", "title": "Checked CI on #25 · 12 passed", "name": "hird.pr_checks", "outputFormat": "markdown",
            "output": "## CI on #25\n\n| Check | Result |\n|---|---|\n| build | ✅ passed |\n| test | ✅ passed |\n| clippy | ✅ passed |\n\n12 checks passed, none failed.",
        })));
        add(self, ok(), wire(json!({
            "tool": "mcp", "title": "Checked comments on #25 · 4 threads", "name": "hird.pr_comments", "outputFormat": "markdown",
            "output": "## 4 review threads\n\n1. **thread.rs:2650** — *open* — `line_row` should not allocate.\n2. **presentation.rs:12** — *resolved* — rename `ROW_1`.\n3. **activity.rs:540** — *open* — document the incidental case.\n4. **tests/activity.rs:281** — *resolved*",
        })));
        add(self, ok(), wire(json!({
            "tool": "mcp", "title": "Created PR #25 · Fix layouts", "name": "hird.pr_create", "outputFormat": "markdown",
            "output": "Created **#25** — [Fix layouts](https://github.com/example/hird/pull/25)\n\n`feat/tool-call-layouts` → `main`",
        })));

        // 15. The browser.
        say(self, "**The browser** — a frame a click returned is an ordinary step that folds with the run; a screenshot you asked for keeps its own line, even when the work is folded.");
        add(self, ok(), wire(json!({ "tool": "mcp", "title": "Opened 127.0.0.1:44749/ in browser", "name": "hird.browser_open", "output": "tab 3 · http://127.0.0.1:44749/ · 200" })));
        add(self, ok(), wire(json!({ "tool": "mcp", "title": "Clicked in browser", "name": "hird.browser_click", "output": "Clicked.", "outputRedundant": true })));
        add(self, ok(), wire(json!({
            "tool": "mcp", "title": "Clicked in browser", "name": "hird.browser_click", "outputRedundant": true,
            "images": [{ "uploadId": sidepane::LOGIN_UPLOAD, "name": "after-click.png", "incidental": true }],
        })));
        add(self, ok(), wire(json!({
            "tool": "mcp", "title": "Captured screenshot in browser", "name": "hird.browser_screenshot", "outputRedundant": true,
            "images": [{ "uploadId": sidepane::LOGIN_UPLOAD, "name": "login.png" }],
        })));

        // 16. An image the agent looked at.
        say(self, "**An image viewed** — keeps its own line, even when the work is folded; it opens to its preview.");
        add(self, ok(), wire(json!({
            "tool": "image", "title": "Viewed login.png", "name": "imageView",
            "images": [{ "uploadId": sidepane::LOGIN_UPLOAD, "name": "login.png" }],
        })));

        // 17. Acknowledgements and a call to the user.
        say(self, "**Acknowledgements** — nothing to open — and a call to you.");
        add(self, ok(), wire(json!({ "tool": "mcp", "title": "Settled thread", "name": "hird.settle_thread", "output": "Thread settled.", "outputRedundant": true })));
        add(self, ok(), wire(json!({
            "tool": "other", "title": "Skill loaded", "name": "Skill", "skill": { "name": "babysit-pr" }, "output": "Launching skill: babysit-pr", "outputRedundant": true,
        })));
        add(self, ok(), wire(json!({
            "tool": "mcp", "title": "Called you · \"Quick check\" · answered", "name": "hird.call_user",
            "output": "The user answered: yes, go ahead.",
        })));

        // 18. Quiet plumbing: hidden unless it failed.
        say(self, "**Quiet plumbing** — a tool search that worked leaves no line (there is one right after this caption); one that failed is shown.");
        add(self, ok(), wire(json!({ "tool": "other", "title": "ToolSearch select:Read,Edit", "name": "ToolSearch", "quiet": true })));
        add(self, ItemStatus::Failed, wire(json!({ "tool": "other", "title": "ToolSearch select:Nope", "name": "ToolSearch", "quiet": true, "output": "No tool matches \"Nope\"." })));

        // 19. A third-party MCP tool, by its own name.
        say(self, "**A third-party MCP tool** — read by its own title.");
        add(self, ok(), wire(json!({
            "tool": "mcp", "title": "GitHub · Fetch issue comments #42", "name": "mcp__github__get_issue_comments",
            "output": "3 comments\n- @a: reproduced on main\n- @b: bisected to 589a5d1a\n- @a: fixed in #25",
        })));

        // 1. Still running, last: the spinner and the running tense.
        say(self, "**A command still running** — the running tense, a spinner.");
        add(self, ItemStatus::InProgress, wire(json!({
            "tool": "command", "title": "Ran cargo check -p hird-core", "activeTitle": "Running cargo check -p hird-core", "name": "Bash",
            "input": { "command": "cargo check -p hird-core" }, "cwd": "/home/dev/api",
        })));
        self.journal(key, ThreadEvent::TurnStarted(hird_protocol::TurnStartedEvent { turn_id: TurnId::new(t), origin: hird_protocol::TurnOrigin::User, at: None }));
    }
}
