//! Capabilities: what an instance, a model, or a thread can do. On the wire a capability is a
//! plain string; one this build does not know is kept as [`Capability::Unknown`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::macros::open_enum;

open_enum! {
    /// A flag the UI checks before offering a feature. Branch on these, never on provider kind.
    pub enum Capability fallback Unknown {
        /// Target accepts integrator channels and exposes a dialog inbox.
        Channels = "channels",
        /// Dialog file inputs with request-scoped uploads.
        DialogFiles = "dialogFiles",
        ImageGeneration = "imageGeneration",
        ProjectIconGenerate = "projectIconGenerate",
        ProjectIconRead = "projectIconRead",
        /// The hub answers the mesh's cross-machine project questions (cross-machine-projects):
        /// `projectThreads`, `listTargets.project`, and the `project` filter of `findThreads`
        /// and `searchText`. Offered by the hub in `clientFeatures`.
        MeshProjects = "meshProjects",
        /// This target supports loopback web previews.
        PortForward = "portForward",
        /// This target's `hirdd` supports the `hubHost/*` hub transfer methods.
        HubHost = "hubHost",
        HubHostRoutes = "hubHostRoutes",
        /// This target's `hirdd` answers `tailnet/enroll` and `tailnet/release`
        /// (docs/decisions/tailnet-transport.md).
        TailnetEnroll = "tailnetEnroll",
        /// This target's `hirdd` answers `sshKey/remove`: it removes the SSH key HIRD installed
        /// for it from the user's own `authorized_keys`, over the live connection
        /// (docs/02-architecture.md#getting-a-machine-onto-tailscale).
        SshKeyRemove = "sshKeyRemove",
        /// This target's `hirdd` answers `tailnet/probe`: a read-only check of what moving it to
        /// Tailscale would need (docs/design/ssh-to-tailnet-wizard.md).
        TailnetProbe = "tailnetProbe",
        /// This target is a WSL distro with its own Tailscale node whose listener serves the
        /// header target `"windows"`: the PC's Windows HIRD (`hird.exe local-daemon`) through
        /// WSL interop (transport `tailnet` with `windows: {}`,
        /// docs/design/ssh-to-tailnet-wizard.md). Readiness (interop on, Windows HIRD
        /// installed) is checked on each connection.
        TailnetWindowsBridge = "tailnetWindowsBridge",
        /// This target supports interactive PTY sessions.
        Terminal = "terminal",
        /// `hirdd` answers `desktop/endpoints` and `desktop/probe`: where the graphical desktop of this machine (the
        /// Windows host of a WSL distro, or this machine itself) accepts RDP (docs/18-desktop.md).
        RemoteDesktop = "remoteDesktop",
        /// The target can host the Microsoft Entra sign-in page for RDP.
        EntraSignIn = "entraSignIn",
        /// Worktree file browser.
        FileView = "fileView",
        /// Bounded binary reads inside a worktree.
        FileBytes = "fileBytes",
        /// This target's `hirdd` can set or remove an orchestration's time limit
        /// (`mesh/budget` `setTimeLimit`, P352).
        BudgetTimeLimit = "budgetTimeLimit",
        /// Transcription (dictation, docs/plan/voice.md, P392). As a daemon feature: `hirdd`
        /// implements `voice/*` addressed to an instance. On an instance: it can turn recorded
        /// speech into text now (signed in, allowed, a voice surface present); the descriptor's
        /// `transcription` says what audio to send. Never a thread capability: dictation only
        /// fills a composer, so any ready instance on any connected target may serve any
        /// composer (the hub chooses, [`crate::transcription::choose`]).
        Transcription = "transcription",
        /// Voice call (docs/plan/voice-call.md). As a daemon feature: `hirdd` implements
        /// `voiceCall/*`. On an instance or in a thread's effective capabilities: the harness can
        /// hold a speech-to-speech call with the thread now, which can start and steer turns
        /// there. The client is the media peer; no audio format is involved.
        VoiceCall = "voiceCall",
        /// Voice call language. As a daemon feature: `voiceCall/start` takes `language`. On an
        /// instance or in a thread's effective capabilities: the harness can be told which
        /// language the call speaks (docs/plan/voice-call.md § Language).
        VoiceCallLanguage = "voiceCallLanguage",
        /// On an instance (P633, *Proposed*): `providerInstance/maintain` can run the
        /// harness's own sign-in on the user's click.
        HarnessSignIn = "harnessSignIn",
        /// On an instance: `providerInstance/maintain` can run the harness's own updater.
        HarnessUpdate = "harnessUpdate",
        /// On an instance: `providerInstance/maintain` can restart the harness's daemon, after
        /// a confirmation listing the turns it would interrupt.
        HarnessDaemonRestart = "harnessDaemonRestart",
        VoiceCallPresence = "voiceCallPresence",
        /// Permission mode can change during a running turn.
        ModeChangeLive = "modeChangeLive",
        // Thread lifecycle
        /// Can enumerate existing conversations on the target.
        ThreadList = "threadList",
        /// Can read a conversation's history back.
        ThreadRead = "threadRead",
        /// Can continue a conversation from an earlier run.
        ThreadResume = "threadResume",
        /// Native fork within this provider.
        ThreadFork = "threadFork",
        /// The daemon can retain links to the source thread's current children on a fork.
        ForkKeepChildren = "forkKeepChildren",
        /// Native fork from a chosen point, not only the end.
        ThreadForkAtTurn = "threadForkAtTurn",
        /// Can rename a thread.
        ThreadRename = "threadRename",
        /// Can archive a thread.
        ThreadArchive = "threadArchive",
        /// The hub and daemon can review and reserve a verified thread family together.
        MessageSource = "messageSource",
        ProjectChangeFolder = "projectChangeFolder",
        /// `hirdd` answers `project/clone`: it clones a repository on the target (with the
        /// target's own `gh` or `az` sign-in when the URL is theirs) and makes it a project.
        ProjectClone = "projectClone",
        /// As a daemon feature: `hirdd` keeps a projects folder (`target/projectsFolder`,
        /// `target/setProjectsFolder`, cross-machine-projects).
        ProjectsFolder = "projectsFolder",
        /// As a daemon feature: `hirdd` answers the mesh's clone queries (`cloneCheck`,
        /// `cloneStart`, `cloneChunk`, `cloneStatus`) and `mesh/cloneCancel`: it can clone a
        /// project for a worker of another machine (cross-machine-projects).
        MeshClone = "meshClone",
        /// `hirdd` answers `search/text` from a full-text index of what was said in its threads
        /// (P631, P664). Announced only when the runtime opened an SQLite FTS5 index.
        TextSearch = "textSearch",
        /// As a daemon feature: `hirdd` implements `worktree/list` and `worktree/create` (P609).
        Worktrees = "worktrees",
        /// As a daemon feature: `hirdd` implements `worktree/branches` and `worktree/create`'s
        /// `base` (P613).
        WorktreeBase = "worktreeBase",
        /// As a daemon feature: `hirdd` implements `targetBrowser/*` (P638): the user's own browsers
        /// on the target, through HIRD's extension, and agents' `browser_*` tools through them.
        TargetBrowser = "targetBrowser",
        /// As a daemon feature: `hirdd` answers `targetBrowser/suggest` (P737): address
        /// suggestions for the user's own address field, from the profile's history when its
        /// extension offers it, else from HIRD's own addresses and the profile's open tabs.
        TargetBrowserSuggest = "targetBrowserSuggest",
        /// As a daemon feature: `hirdd` answers `targetBrowser/castLossless` (decision `cast-lossless-at-rest`): once a cast's
        /// page settles it sends one lossless (PNG) picture, for a hub that draws the cast as
        /// desktop pictures.
        TargetBrowserLossless = "targetBrowserLossless",
        /// As a daemon feature: `hirdd` stores a project's default permission tier and answers
        /// `project/setDefaultTier` (P628, proposed).
        ProjectDefaultTier = "projectDefaultTier",
        ThreadWake = "threadWake",
        /// As a daemon feature: `hirdd` stores and fires schedules (`schedule/*`, P627).
        Schedules = "schedules",
        /// As a daemon feature: `hirdd` runs schedules on forge events (`ScheduleWhen::Forge`).
        ScheduleForgeEvents = "scheduleForgeEvents",
        /// As a daemon feature: `hirdd` keeps dashboards (`dashboard/*`, the `dashboard_*`
        /// mesh tools and the dashboard mesh queries, docs/19-dashboards.md).
        Dashboards = "dashboards",
        ThreadFamilyRetention = "threadFamilyRetention",
        /// The participant can close and reconcile native family Delete operations.
        ThreadFamilyDelete = "threadFamilyDelete",
        /// Explicit dismissal of user questions and forms.
        RequestDismiss = "requestDismiss",
        /// As a client feature (P619): `hirdd` sends a summary change of a thread it already
        /// sent on this connection as `thread/patched`, and coalesces changes of volatile
        /// fields for a few hundred milliseconds.
        IndexPatches = "indexPatches",
        /// The harness can delete its own sessions: `thread/delete` may be asked to delete the
        /// session there too (`alsoInHarness`, D110). Without it HIRD removes only its record.
        ThreadDelete = "threadDelete",
        /// A thread another program holds can be taken over (`thread/takeOver`, D140): HIRD
        /// continues it here without stopping the other program.
        ThreadTakeOver = "threadTakeOver",
        /// `thread/takeOver` may be asked to interrupt the holder's running turn first
        /// (`interrupt`, P387): the user's explicit "Interrupt and take over", after a
        /// confirmation naming what is interrupted. Absent: a busy holder blocks a takeover.
        ThreadTakeOverInterrupt = "threadTakeOverInterrupt",
        /// `hirdd` answers `thread/checkControl` (P388): ask the harness again, now, whether a
        /// thread is in use elsewhere. A `hirdd` capability, on every instance.
        ThreadCheckControl = "threadCheckControl",
        /// `hirdd` can list this instance's threads under another project or worktree on the
        /// same target (`thread/move`, D144). HIRD's own placement; says nothing about the
        /// harness.
        ThreadMove = "threadMove",
        /// The harness can change a conversation's working directory from its next turn: a
        /// `thread/move` then also moves where the agent works (Codex: `cwd` on `turn/start`
        /// and `thread/resume`). Without it a move changes only where HIRD lists the thread.
        ThreadMoveWorkingDirectory = "threadMoveWorkingDirectory",
        /// Can show live updates of a thread someone else is driving.
        FollowExternal = "followExternal",
        /// The harness can be told, through an interface it supports, that a folder is trusted
        /// (Codex: `projects."<folder>".trust_level` via its app-server's `config/value/write`).
        /// `hirdd` then marks the folders of the threads HIRD starts in a user's project, so the
        /// harness's own interface does not ask about them again (D147), unless the instance's
        /// `trustFolders` is off. Without it the harness keeps its own behaviour.
        FolderTrust = "folderTrust",
        /// The instance's harness home — where the harness keeps its configuration, sessions
        /// and sign-in — can be set (`ProviderInstanceConfig.home`, P300); `hirdd` maps it to
        /// the provider's own variable. Without it Settings does not offer the field.
        ConfigurableHome = "configurableHome",
        /// HIRD can show and edit guidance for models offered by this instance.
        ModelBestUse = "modelBestUse",
        /// Settings can turn models off for this provider instance.
        ModelAvailability = "modelAvailability",
        /// Settings can select a model for ephemeral command approval explanations.
        CommandExplanations = "commandExplanations",
        // Turn control
        /// Incremental agent text.
        StreamText = "streamText",
        /// Incremental reasoning text or summaries.
        StreamReasoning = "streamReasoning",
        /// Stop a running turn.
        Interrupt = "interrupt",
        /// Add input to a running turn.
        Steer = "steer",
        /// Manual context compaction.
        Compact = "compact",
        /// A `!command` from the composer (`turn/shellCommand`, P344): the command runs on the
        /// target in the thread's folder, is recorded in the conversation as the harness's own
        /// `!` records it, and the agent answers it. How (the harness runs it, or `hirdd` does
        /// and writes the harness's own markup) is the provider's business, not the UI's.
        UserShellCommand = "userShellCommand",
        /// Drop later turns from the conversation.
        RewindConversation = "rewindConversation",
        /// Restore files to an earlier point — a different act entirely.
        RewindFiles = "rewindFiles",
        // Asking the user
        /// Asks before running commands or changing files.
        Approvals = "approvals",
        /// Can ask the user structured questions.
        UserQuestions = "userQuestions",
        /// Can ask for typed fields (schema-driven forms).
        UserForms = "userForms",
        /// Offers selectable permission / approval / sandbox modes.
        Modes = "modes",
        // Mid-thread switching
        /// Change model within a thread.
        ModelSwitch = "modelSwitch",
        /// Change effort within a thread.
        EffortSwitch = "effortSwitch",
        // Input (model-level)
        /// The model can see images.
        ImageInput = "imageInput",
        /// The model accepts documents (PDF) as native input.
        DocumentInput = "documentInput",
        /// The harness can include files referenced with native `@path` syntax.
        NativeFileMentions = "nativeFileMentions",
        /// The model accepts audio input.
        AudioInput = "audioInput",
        // Reasoning (model-level)
        /// The model has selectable effort levels.
        Reasoning = "reasoning",
        /// Reasoning is visible to the user in some form.
        ReasoningSummary = "reasoningSummary",
        // Speed (model-level)
        /// Fast mode (D125): the harness can run this model's turns faster, at a higher cost.
        /// Reported per model from what the harness lists; a model without it, or with it
        /// unknown, is never offered fast mode. In a thread's effective capabilities: the
        /// thread's current model has it.
        FastMode = "fastMode",
        UltrafastMode = "ultrafastMode",
        // Reporting
        /// Reports token usage.
        TokenUsage = "tokenUsage",
        /// Reports how full the context window is.
        ContextUsage = "contextUsage",
        /// Reports rate limits.
        RateLimits = "rateLimits",
        /// The harness reports a turn that its account's usage limit ended, distinctly from
        /// other failures, and when that limit resets (Codex: `usageLimitExceeded` with the
        /// exhausted window's `resetsAt`; Claude Code: an assistant `error: "rate_limit"` with a
        /// `rejected` `rate_limit_event`). Settings then offers the instance's **When the limit
        /// is reached** (`ProviderInstanceConfig.onLimit`, P630).
        LimitReached = "limitReached",
        /// Can enumerate models.
        ModelList = "modelList",
        // Working with other agents
        /// Can be given the `hird` tools: message, spawn, and wait for other agents.
        MeshTools = "meshTools",
        /// Read-only one-shot troubleshooting over a temporary source checkout.
        Troubleshoot = "troubleshoot",
        // Agent features surfaced in the UI
        /// Task list updates.
        Plan = "plan",
        /// A native planning mode with separately reviewable proposals.
        PlanMode = "planMode",
        // Distinct from PlanMode so an older daemon cannot silently ignore the first-turn flag.
        PlanModeOnStart = "planModeOnStart",
        /// Read-only volatile side conversation.
        SideChat = "sideChat",
        /// Offers slash commands.
        SlashCommands = "slashCommands",
        /// Lists the skills available in a folder (`skills/list`) and runs one when the user
        /// names it: Claude Code with `/name` at the start of a message, Codex with `$name`.
        Skills = "skills",
        /// A skill can be named anywhere in a message (`$name`, with a structured `skill` input
        /// part), not only at its start. Codex; Claude Code has it only as a leading `/name`.
        InlineSkills = "inlineSkills",
        /// Runs sub-agents of its own.
        Subagents = "subagents",
        /// Lists the sub-agents it runs itself as threads of their own, each linked to the
        /// thread that started it (`ThreadSummary.subagent` and `spawnedBy`, D151): a Claude
        /// Code subagent, a Codex sub-agent.
        SubagentThreads = "subagentThreads",
        /// Inline workflow progress and its per-run Stop action.
        WorkflowCards = "workflowCards",
        /// Can search the web.
        WebSearch = "webSearch",
        /// Per-turn diff of file changes.
        FileDiffs = "fileDiffs",
    }
}

open_enum! {
    /// Three-valued support. `unknown` is a real answer — the harness gave no information —
    /// and is never treated as "yes".
    pub enum Support fallback Other {
        /// Known to work.
        Supported = "supported",
        /// Known not to work.
        Unsupported = "unsupported",
        /// The harness gave no information.
        Unknown = "unknown",
    }
}

impl Support {
    /// Whether this is a definite yes. A value this build does not know counts as unknown.
    pub fn is_supported(&self) -> bool {
        matches!(self, Support::Supported)
    }

    /// Whether the answer is unknown (including a value this build does not know).
    pub fn is_unknown(&self) -> bool {
        matches!(self, Support::Unknown | Support::Other(_))
    }
}

/// A model-level capability with its three-valued support.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapability {
    /// The capability.
    pub capability: Capability,
    /// Whether this model has it.
    pub support: Support,
}

/// Whether `capabilities` contains `wanted`.
pub fn has_capability(capabilities: &[Capability], wanted: &Capability) -> bool {
    capabilities.iter().any(|c| c == wanted)
}
