//! The method catalogue: every request and notification of the HIRD protocol, in one place.
//!
//! * [`names`] has every method name as a constant.
//! * Each method has a marker type here implementing [`Method`] (requests) or
//!   [`Notification`], tying the name to its params and result types.
//! * [`REQUESTS`] and [`NOTIFICATIONS`] describe them all at run time (used by the schema and
//!   TypeScript generators).

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::schedule::Class;
use crate::types as t;

/// Who sends a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// The host (hub) sends it to `hirdd`.
    HostToDaemon,
    /// `hirdd` sends it to the host.
    DaemonToHost,
    /// A local integrator sends it on the channel connection.
    ChannelToDaemon,
    /// hirdd sends it to the local integrator.
    DaemonToChannel,
    /// Either side.
    Both,
}

impl Direction {
    /// Wire-style name, for generated code.
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::HostToDaemon => "hostToDaemon",
            Direction::DaemonToHost => "daemonToHost",
            Direction::ChannelToDaemon => "channelToDaemon",
            Direction::DaemonToChannel => "daemonToChannel",
            Direction::Both => "both",
        }
    }
}

/// A request method.
pub trait Method {
    /// The wire name.
    const NAME: &'static str;
    /// Params type.
    type Params: Serialize + DeserializeOwned + JsonSchema;
    /// Result type.
    type Result: Serialize + DeserializeOwned + JsonSchema;
    /// Static facts about the method.
    const INFO: MethodInfo;
}

/// A notification method.
pub trait Notification {
    /// The wire name.
    const NAME: &'static str;
    /// Params type.
    type Params: Serialize + DeserializeOwned + JsonSchema;
    /// Static facts about the notification.
    const INFO: NotificationInfo;
}

/// Static facts about a request method.
#[derive(Clone, Copy, Debug)]
pub struct MethodInfo {
    /// Wire name.
    pub name: &'static str,
    /// Who sends it.
    pub direction: Direction,
    /// Part of the frozen core: never changes, valid before (and after a failed) `initialize`
    /// where noted in [`allowed_before_initialize`].
    pub frozen: bool,
    /// Class of the request.
    pub request_class: Class,
    /// Class of the response (bulk for pages).
    pub response_class: Class,
    /// Whether the request changes state and so carries an `opId`.
    pub state_changing: bool,
    /// One-line purpose.
    pub doc: &'static str,
    /// Name of the params type in the schema.
    pub params_type: fn() -> String,
    /// Name of the result type in the schema.
    pub result_type: fn() -> String,
    /// Adds the params schema to a generator.
    pub params_schema: fn(&mut SchemaGenerator) -> Schema,
    /// Adds the result schema to a generator.
    pub result_schema: fn(&mut SchemaGenerator) -> Schema,
    /// Decodes and re-encodes params JSON (tests).
    #[doc(hidden)]
    pub roundtrip_params: fn(serde_json::Value) -> Result<serde_json::Value, String>,
    /// Decodes and re-encodes result JSON (tests).
    #[doc(hidden)]
    pub roundtrip_result: fn(serde_json::Value) -> Result<serde_json::Value, String>,
}

/// Static facts about a notification.
#[derive(Clone, Copy, Debug)]
pub struct NotificationInfo {
    /// Wire name.
    pub name: &'static str,
    /// Who sends it.
    pub direction: Direction,
    /// Class.
    pub class: Class,
    /// One-line purpose.
    pub doc: &'static str,
    /// Name of the params type in the schema.
    pub params_type: fn() -> String,
    /// Adds the params schema to a generator.
    pub params_schema: fn(&mut SchemaGenerator) -> Schema,
    /// Decodes and re-encodes params JSON (tests).
    #[doc(hidden)]
    pub roundtrip_params: fn(serde_json::Value) -> Result<serde_json::Value, String>,
}

fn roundtrip<T: Serialize + DeserializeOwned>(value: serde_json::Value) -> Result<serde_json::Value, String> {
    let typed: T = serde_json::from_value(value).map_err(|e| e.to_string())?;
    serde_json::to_value(&typed).map_err(|e| e.to_string())
}

fn schema_of<T: JsonSchema>(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<T>()
}

fn name_of<T: JsonSchema>() -> String {
    T::schema_name().into_owned()
}

macro_rules! catalogue {
    (
        requests {
            $(
                $(#[doc = $doc:literal])*
                $marker:ident = $wire:literal as $const:ident :
                    $params:ty => $result:ty, $dir:ident, request $rclass:ident, response $sclass:ident
                    $(, $flag:ident)* ;
            )+
        }
        notifications {
            $(
                $(#[doc = $ndoc:literal])*
                $nmarker:ident = $nwire:literal as $nconst:ident : $nparams:ty, $ndir:ident, $nclass:ident ;
            )+
        }
    ) => {
        /// Every method name.
        pub mod names {
            $(
                #[doc = concat!("`", $wire, "`")]
                pub const $const: &str = $wire;
            )+
            $(
                #[doc = concat!("`", $nwire, "`")]
                pub const $nconst: &str = $nwire;
            )+
        }

        $(
            $(#[doc = $doc])*
            #[derive(Clone, Copy, Debug)]
            pub struct $marker;

            impl Method for $marker {
                const NAME: &'static str = $wire;
                type Params = $params;
                type Result = $result;
                const INFO: MethodInfo = MethodInfo {
                    name: $wire,
                    direction: Direction::$dir,
                    frozen: catalogue!(@has frozen $($flag)*),
                    request_class: Class::$rclass,
                    response_class: Class::$sclass,
                    state_changing: catalogue!(@has op $($flag)*),
                    doc: crate::methods::first_line(concat!($($doc, "\n"),*)),
                    params_type: name_of::<$params>,
                    result_type: name_of::<$result>,
                    params_schema: schema_of::<$params>,
                    result_schema: schema_of::<$result>,
                    roundtrip_params: roundtrip::<$params>,
                    roundtrip_result: roundtrip::<$result>,
                };
            }
        )+

        $(
            $(#[doc = $ndoc])*
            #[derive(Clone, Copy, Debug)]
            pub struct $nmarker;

            impl Notification for $nmarker {
                const NAME: &'static str = $nwire;
                type Params = $nparams;
                const INFO: NotificationInfo = NotificationInfo {
                    name: $nwire,
                    direction: Direction::$ndir,
                    class: Class::$nclass,
                    doc: crate::methods::first_line(concat!($($ndoc, "\n"),*)),
                    params_type: name_of::<$nparams>,
                    params_schema: schema_of::<$nparams>,
                    roundtrip_params: roundtrip::<$nparams>,
                };
            }
        )+

        /// Every request method, in catalogue order.
        pub const REQUESTS: &[MethodInfo] = &[$(<$marker as Method>::INFO),+];
        /// Every notification, in catalogue order.
        pub const NOTIFICATIONS: &[NotificationInfo] = &[$(<$nmarker as Notification>::INFO),+];
    };
    (@has $want:ident) => { false };
    (@has frozen frozen $($rest:ident)*) => { true };
    (@has op op $($rest:ident)*) => { true };
    (@has $want:ident $other:ident $($rest:ident)*) => { catalogue!(@has $want $($rest)*) };
}

/// The first non-empty line of a doc string, trimmed (const, for `MethodInfo::doc`).
pub(crate) const fn first_line(doc: &'static str) -> &'static str {
    let bytes = doc.as_bytes();
    let mut start = 0;
    while start < bytes.len() && (bytes[start] == b' ' || bytes[start] == b'\n') {
        start += 1;
    }
    let mut end = start;
    while end < bytes.len() && bytes[end] != b'\n' {
        end += 1;
    }
    let (_, tail) = bytes.split_at(start);
    let (line, _) = tail.split_at(end - start);
    match std::str::from_utf8(line) {
        Ok(line) => line,
        Err(_) => "",
    }
}

catalogue! {
    requests {
        // ── Session ────────────────────────────────────────────────────────────────────
        /// Must be the first message: negotiate the protocol version; returns daemon and target facts.
        Initialize = "initialize" as INITIALIZE:
            t::InitializeParams => t::InitializeResult, HostToDaemon, request Control, response Control, frozen;
        /// Build, protocol range, state format, and what the daemon is busy with.
        DaemonStatus = "daemon/status" as DAEMON_STATUS:
            t::DaemonStatusParams => t::DaemonStatusResult, HostToDaemon, request Control, response Control, frozen;
        /// Ask the daemon to step aside for a newer build, when idle or now. Idempotent.
        DaemonHandover = "daemon/handover" as DAEMON_HANDOVER:
            t::DaemonHandoverParams => t::DaemonHandoverResult, HostToDaemon, request Control, response Control, frozen;
        /// Liveness and latency.
        Ping = "ping" as PING:
            t::PingParams => t::PingResult, HostToDaemon, request Control, response Control;
        /// Volatile machine resources, shared by all threads.
        TargetTelemetryGet = "target/telemetry" as TARGET_TELEMETRY:
            t::Empty => t::TargetTelemetry, HostToDaemon, request Control, response Control;
        /// Redacted daemon and provider diagnostics. Never message content.
        DiagnosticsGet = "diagnostics/get" as DIAGNOSTICS_GET:
            t::DiagnosticsGetParams => t::DiagnosticsGetResult, HostToDaemon, request Control, response Bulk;
        /// Prepare a developer report for an explicitly supplied symptom.
        DiagnosticsTroubleshoot = "diagnostics/troubleshoot" as DIAGNOSTICS_TROUBLESHOOT:
            t::TroubleshootParams => t::TroubleshootResult, HostToDaemon, request Control, response Bulk;

        // ── Hub transfer ───────────────────────────────────────────────────────────────
        /// Read the facts that determine whether this target can host the hub.
        HubHostProbe = "hubHost/probe" as HUB_HOST_PROBE:
            t::HubHostProbeParams => t::HubHostProbeResult, HostToDaemon, request Control, response Control;
        /// Check whether an SSH server presents the source's locally read host key.
        HubHostReachJump = "hubHost/reachJump" as HUB_HOST_REACH_JUMP:
            t::HubHostReachJumpParams => t::HubHostReachJumpResult, HostToDaemon, request Control, response Control;
        /// Check a proposed target route from the destination using staged credentials.
        HubHostCheckRoute = "hubHost/checkRoute" as HUB_HOST_CHECK_ROUTE:
            t::HubHostCheckRouteParams => t::HubHostCheckRouteResult, HostToDaemon, request Control, response Control;
        /// Download and verify the hub binary on the target.
        HubHostInstall = "hubHost/install" as HUB_HOST_INSTALL:
            t::HubHostInstallParams => t::HubHostInstallResult, HostToDaemon, request Control, response Control, op;
        /// Open a credited data stream for one staged transfer file.
        HubHostPut = "hubHost/put" as HUB_HOST_PUT:
            t::HubHostPutParams => t::HubHostPutResult, HostToDaemon, request Control, response Control, op;
        /// Validate staging and arm startup when the old hub's connection closes.
        HubHostStart = "hubHost/start" as HUB_HOST_START:
            t::HubHostStartParams => t::HubHostStartResult, HostToDaemon, request Control, response Control, op;
        /// Disarm startup and discard staging.
        HubHostAbort = "hubHost/abort" as HUB_HOST_ABORT:
            t::HubHostAbortParams => t::HubHostAbortResult, HostToDaemon, request Control, response Control, op;

        // ── Tailnet transport (docs/decisions/tailnet-transport.md) ───────────────────
        /// Serve this hub over Tailscale from now on: record it in `hubs.json` and run
        /// `hirdd listen` as a user service.
        TailnetEnroll = "tailnet/enroll" as TAILNET_ENROLL:
            t::TailnetEnrollParams => t::TailnetEnrollResult, HostToDaemon, request Control, response Control, op;
        /// Stop serving this hub over Tailscale (the target is removed from it).
        TailnetRelease = "tailnet/release" as TAILNET_RELEASE:
            t::TailnetReleaseParams => t::TailnetReleaseResult, HostToDaemon, request Control, response Control, op;
        /// Remove the SSH key HIRD installed for this user from `~/.ssh/authorized_keys` (after
        /// a switch to Tailscale has connected), and HIRD's record of it.
        SshKeyRemove = "sshKey/remove" as SSH_KEY_REMOVE:
            t::SshKeyRemoveParams => t::SshKeyRemoveResult, HostToDaemon, request Control, response Control, op;
        /// What moving this target to Tailscale would need, read only: nothing is written.
        TailnetProbe = "tailnet/probe" as TAILNET_PROBE:
            t::TailnetProbeParams => t::TailnetProbeResult, HostToDaemon, request Control, response Control;

        // ── Providers ──────────────────────────────────────────────────────────────────
        /// All provider instances on the target, each with a full descriptor.
        ProviderList = "provider/list" as PROVIDER_LIST:
            t::ProviderListParams => t::ProviderListResult, HostToDaemon, request Control, response Control;
        /// Force a re-probe of one instance or all.
        ProviderRefresh = "provider/refresh" as PROVIDER_REFRESH:
            t::ProviderRefreshParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Store or reset a user’s model recommendation override.
        ModelBestUseSet = "provider/modelBestUse/set" as PROVIDER_MODEL_BEST_USE_SET:
            t::ModelBestUseSetParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// The stored instance configurations, including implicit defaults.
        ProviderInstanceList = "providerInstance/list" as PROVIDER_INSTANCE_LIST:
            t::ProviderInstanceListParams => t::ProviderInstanceListResult, HostToDaemon, request Control, response Control;
        ProviderInstanceSetModelEnabled = "providerInstance/setModelEnabled" as PROVIDER_INSTANCE_SET_MODEL_ENABLED:
            t::ProviderInstanceSetModelEnabledParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Run a harness's own sign-in, updater or daemon restart, on the user's click only
        /// (P633, *Proposed*). Refused when it comes from an agent.
        ProviderInstanceMaintain = "providerInstance/maintain" as PROVIDER_INSTANCE_MAINTAIN:
            t::ProviderInstanceMaintainParams => t::ProviderInstanceMaintainResult, HostToDaemon, request Control, response Control, op;
        /// The code a sign-in page showed, for a sign-in that asked for one.
        ProviderInstanceSignInCode = "providerInstance/signInCode" as PROVIDER_INSTANCE_SIGN_IN_CODE:
            t::ProviderInstanceSignInCodeParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Add a provider instance.
        ProviderInstanceAdd = "providerInstance/add" as PROVIDER_INSTANCE_ADD:
            t::ProviderInstanceAddParams => t::ProviderInstanceResult, HostToDaemon, request Control, response Control, op;
        /// Change a provider instance (a patch).
        ProviderInstanceUpdate = "providerInstance/update" as PROVIDER_INSTANCE_UPDATE:
            t::ProviderInstanceUpdateParams => t::ProviderInstanceResult, HostToDaemon, request Control, response Control, op;
        /// Remove a provider instance.
        ProviderInstanceRemove = "providerInstance/remove" as PROVIDER_INSTANCE_REMOVE:
            t::ProviderInstanceRemoveParams => t::Empty, HostToDaemon, request Control, response Control, op;

        // ── Threads ────────────────────────────────────────────────────────────────────
        /// Incremental thread index.
        ThreadSync = "thread/sync" as THREAD_SYNC:
            t::ThreadSyncParams => t::ThreadSyncResult, HostToDaemon, request Control, response Bulk;
        /// Create a thread and send its first message, as one operation.
        ThreadStart = "thread/start" as THREAD_START:
            t::ThreadStartParams => t::ThreadStartResult, HostToDaemon, request Control, response Control, op;
        /// A page of items, newest first, with the journal position the snapshot is valid at.
        ThreadRead = "thread/read" as THREAD_READ:
            t::ThreadReadParams => t::ThreadReadResult, HostToDaemon, request Control, response Bulk;
        /// Start live events for a thread, replaying from a journal position.
        ThreadSubscribe = "thread/subscribe" as THREAD_SUBSCRIBE:
            t::ThreadSubscribeParams => t::ThreadSubscribeResult, HostToDaemon, request Control, response Control;
        /// Stop live events for a thread.
        ThreadUnsubscribe = "thread/unsubscribe" as THREAD_UNSUBSCRIBE:
            t::ThreadUnsubscribeParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Report how far this client has durably got in a thread's journal.
        ThreadAck = "thread/ack" as THREAD_ACK:
            t::ThreadAckParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Create a new thread from an existing one, with its first message.
        ThreadFork = "thread/fork" as THREAD_FORK:
            t::ThreadForkParams => t::ThreadForkResult, HostToDaemon, request Control, response Control, op;
        /// What a fork would send and where. Changes nothing.
        ThreadForkPreview = "thread/forkPreview" as THREAD_FORK_PREVIEW:
            t::ThreadForkPreviewParams => t::ThreadForkPreviewResult, HostToDaemon, request Control, response Bulk;
        /// Rename a thread (under `threadRename`).
        ThreadRename = "thread/rename" as THREAD_RENAME:
            t::ThreadRenameParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Archive a thread (under `threadArchive`).
        ThreadWakeStop = "thread/wakeStop" as THREAD_WAKE_STOP:
            t::ThreadWakeStopParams => t::Empty, HostToDaemon, request Control, response Control, op;
        ThreadArchive = "thread/archive" as THREAD_ARCHIVE:
            t::ThreadArchiveParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Read a target's verified branch for a family retention review.
        ThreadFamilyForecast = "thread/familyForecast" as THREAD_FAMILY_FORECAST:
            t::ThreadFamilyForecastParams => t::ThreadFamilyForecastResult, HostToDaemon, request Control, response Bulk;
        /// Durably reserve the verified target branches before the first mutation.
        HousekeepingReserve = "housekeeping/reserve" as HOUSEKEEPING_RESERVE:
            t::HousekeepingReserveParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Renew the same fenced lease.
        HousekeepingRenew = "housekeeping/renew" as HOUSEKEEPING_RENEW:
            t::HousekeepingRenewParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Release a settled or unused target reservation.
        HousekeepingRelease = "housekeeping/release" as HOUSEKEEPING_RELEASE:
            t::HousekeepingReleaseParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Apply one native scope of the reserved family.
        ThreadFamilyApply = "thread/familyApply" as THREAD_FAMILY_APPLY:
            t::ThreadFamilyApplyParams => t::ThreadFamilyApplyResult, HostToDaemon, request Control, response Bulk, op;
        /// Commit local HIRD removal after native read-back of the entire Delete operation.
        ThreadFamilyCommitDelete = "thread/familyCommitDelete" as THREAD_FAMILY_COMMIT_DELETE:
            t::ThreadFamilyCommitDeleteParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Read the outcome of an existing retention operation or command.
        HousekeepingStatus = "housekeeping/status" as HOUSEKEEPING_STATUS:
            t::HousekeepingStatusParams => t::HousekeepingStatusResult, HostToDaemon, request Control, response Bulk;
        /// Delete a thread (under `threadDelete`).
        ThreadDelete = "thread/delete" as THREAD_DELETE:
            t::ThreadDeleteParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Continue here a thread another program holds (under `threadTakeOver`, D140): the
        /// holder's evidence no longer makes it read-only, until a different holder appears.
        ThreadTakeOver = "thread/takeOver" as THREAD_TAKE_OVER:
            t::ThreadTakeOverParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Ask the harness again whether a thread is in use elsewhere (under
        /// `threadCheckControl`, P388). Changes nothing; the result is the thread's
        /// `controlChanged` event.
        ThreadCheckControl = "thread/checkControl" as THREAD_CHECK_CONTROL:
            t::ThreadCheckControlParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Open an ephemeral, read-only side conversation.
        BtwStart = "btw/start" as BTW_START:
            t::BtwStartParams => t::BtwSnapshot, HostToDaemon, request Control, response Control;
        BtwGet = "btw/get" as BTW_GET:
            t::BtwAccess => t::BtwSnapshot, HostToDaemon, request Control, response Control;
        BtwSend = "btw/send" as BTW_SEND:
            t::BtwSendParams => t::BtwSnapshot, HostToDaemon, request Control, response Control;
        BtwInterrupt = "btw/interrupt" as BTW_INTERRUPT:
            t::BtwAccess => t::BtwSnapshot, HostToDaemon, request Control, response Control;
        BtwClose = "btw/close" as BTW_CLOSE:
            t::BtwAccess => t::Empty, HostToDaemon, request Control, response Control;
        /// The only side-chat operation that creates a durable thread.
        BtwPromote = "btw/promote" as BTW_PROMOTE:
            t::BtwPromoteParams => t::BtwPromoteResult, HostToDaemon, request Control, response Control, op;
        /// Plan revisions and mode for a thread.
        ThreadPlansList = "thread/plan/list" as THREAD_PLANS_LIST:
            t::ThreadPlansListParams => t::ThreadPlansResult, HostToDaemon, request Control, response Control;
        /// Read one specific immutable revision.
        ThreadPlanRead = "thread/plan/read" as THREAD_PLAN_READ:
            t::ThreadPlanReadParams => t::ThreadPlanReadResult, HostToDaemon, request Control, response Control;
        /// Set native planning for this thread only.
        ThreadPlanSet = "thread/plan/set" as THREAD_PLAN_SET:
            t::ThreadPlanSetParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Act on the latest exact outstanding plan.
        ThreadPlanDecide = "thread/plan/decide" as THREAD_PLAN_DECIDE:
            t::ThreadPlanDecideParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Apply a confirmed permission mode to one recipient.
        ThreadSetMode = "thread/setMode" as THREAD_SET_MODE:
            t::ThreadSetModeParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Run the harness’s manual context compaction (under `compact`).
        ThreadCompact = "thread/compact" as THREAD_COMPACT:
            t::ThreadCompactParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// List a thread under another project or worktree on the same target (D144); with
        /// `threadMoveWorkingDirectory`, its working directory follows from the next turn.
        ThreadMove = "thread/move" as THREAD_MOVE:
            t::ThreadMoveParams => t::ThreadMoveResult, HostToDaemon, request Control, response Control, op;
        /// Set HIRD's own settings of a thread (the agents policy, a hold). A patch.
        ThreadUpdate = "thread/update" as THREAD_UPDATE:
            t::ThreadUpdateParams => t::ThreadUpdateResult, HostToDaemon, request Control, response Control, op;
        /// Create a new thread from an existing one without a first message.
        ThreadForkOnly = "thread/forkOnly" as THREAD_FORK_ONLY:
            t::ThreadForkOnlyParams => t::ThreadForkOnlyResult, HostToDaemon, request Control, response Control, op;
        /// A byte range of one item's full output (a tool call's output beyond its inline head).
        ItemRead = "item/read" as ITEM_READ:
            t::ItemReadParams => t::ItemReadResult, HostToDaemon, request Control, response Bulk;
        /// Unarchive a thread (under `threadArchive`), with the harness's own unarchive.
        ThreadUnarchive = "thread/unarchive" as THREAD_UNARCHIVE:
            t::ThreadArchiveParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// The threads the host keeps (pinned or muted there): never cut by the discovery caps.
        ThreadKeep = "thread/keep" as THREAD_KEEP:
            t::ThreadKeepParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Find a thread by id, asking the harness when the index does not have it.
        ThreadLookup = "thread/lookup" as THREAD_LOOKUP:
            t::ThreadLookupParams => t::ThreadLookupResult, HostToDaemon, request Control, response Control;
        /// A page of conversations beyond the discovery caps, newest first.
        ThreadOlder = "thread/older" as THREAD_OLDER:
            t::ThreadOlderParams => t::ThreadOlderResult, HostToDaemon, request Control, response Bulk;
        /// Read, and optionally change, the target's discovery caps.
        DiscoveryCapsMethod = "discovery/caps" as DISCOVERY_CAPS:
            t::DiscoveryCapsParams => t::DiscoveryCapsResult, HostToDaemon, request Control, response Control;

        /// Settle an operation whose answer was lost (P618): its recorded outcome, or, if it
        /// never arrived, a fence that makes a late copy fail instead of acting. Never runs it.
        OpSettle = "op/settle" as OP_SETTLE:
            t::OpSettleParams => t::OpSettleResult, HostToDaemon, request Control, response Control;

        // ── Turns ──────────────────────────────────────────────────────────────────────
        /// Send a user message to an existing thread.
        TurnStart = "turn/start" as TURN_START:
            t::TurnStartParams => t::TurnStartResult, HostToDaemon, request Control, response Control, op;
        /// Run a command the user typed as `!command` in the thread's composer, then let the agent
        /// answer it (P344, under `userShellCommand`). Only from a client, never from an agent.
        TurnShellCommand = "turn/shellCommand" as TURN_SHELL_COMMAND:
            t::TurnShellCommandParams => t::TurnStartResult, HostToDaemon, request Control, response Control, op;
        /// Stop a turn, by turn id.
        TurnInterrupt = "turn/interrupt" as TURN_INTERRUPT:
            t::TurnInterruptParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Add input to the running turn (under `steer`).
        TurnSteer = "turn/steer" as TURN_STEER:
            t::TurnSteerParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Replace a queued user message before it is delivered.
        TurnQueueEdit = "turn/queueEdit" as TURN_QUEUE_EDIT:
            t::TurnQueueEditParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Cancel a queued user message before it is delivered.
        CommandLogs = "command/logs" as COMMAND_LOGS:
            t::CommandLogsParams => t::CommandLogsResult, HostToDaemon, request Control, response Control;
        CommandStop = "command/stop" as COMMAND_STOP:
            t::CommandStopParams => t::Empty, HostToDaemon, request Control, response Control, op;
        WorkflowStop = "workflow/stop" as WORKFLOW_STOP:
            t::WorkflowStopParams => t::Empty, HostToDaemon, request Control, response Control, op;
        TurnQueueCancel = "turn/queueCancel" as TURN_QUEUE_CANCEL:
            t::TurnQueueCancelParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Send a queued user message now ("Send now"): out of the queue, with `now` mechanics.
        TurnQueuePromote = "turn/queuePromote" as TURN_QUEUE_PROMOTE:
            t::TurnQueueCancelParams => t::TurnStartResult, HostToDaemon, request Control, response Control, op;
        /// Explain a proposed tool action without changing the approval.
        ApprovalExplain = "approval/explain" as APPROVAL_EXPLAIN:
            t::ApprovalExplainParams => t::ApprovalExplainResult, HostToDaemon, request Control, response Control;
        /// Answer a pending approval, question, or form.
        RequestDismiss = "request/dismiss" as REQUEST_DISMISS:
            t::RequestDismissParams => t::Empty, HostToDaemon, request Control, response Control, op;
        RequestRespond = "request/respond" as REQUEST_RESPOND:
            t::RequestRespondParams => t::Empty, HostToDaemon, request Control, response Control, op;

        /// List the target-level dialog inbox and active channels.
        InboxList = "inbox/list" as INBOX_LIST:
            t::Empty => t::InboxListResult, HostToDaemon, request Control, response Control;
        /// Answer or dismiss a target-level inbox request.
        InboxRespond = "inbox/respond" as INBOX_RESPOND:
            t::InboxRespondParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Register the local integrator connection.
        ChannelRegister = "channel/register" as CHANNEL_REGISTER:
            t::ChannelRegisterParams => t::ChannelRegisterResult, ChannelToDaemon, request Control, response Control;
        /// Open a durable dialog, keyed by the integrator's request id.
        DialogOpen = "dialog/open" as DIALOG_OPEN:
            t::DialogOpenParams => t::DialogOpenResult, ChannelToDaemon, request Control, response Control;
        /// Read an integrator dialog's decision state after a disconnect.
        DialogStatus = "dialog/status" as DIALOG_STATUS:
            t::DialogStatusParams => t::DialogStatusResult, ChannelToDaemon, request Control, response Control;
        /// Withdraw the integrator's dialog.
        DialogClose = "dialog/close" as DIALOG_CLOSE:
            t::DialogCloseParams => t::Empty, ChannelToDaemon, request Control, response Control;

        // ── Previews and uploads ────────────────────────────────────────────────────────────────────
        /// Terminal shells.
        TerminalShells = "terminal/shells" as TERMINAL_SHELLS:
            t::Empty => t::TerminalShellsResult, HostToDaemon, request Control, response Control;
        /// Terminal open.
        TerminalOpen = "terminal/open" as TERMINAL_OPEN:
            t::TerminalOpenParams => t::TerminalOpenResult, HostToDaemon, request Control, response Control;
        /// Terminal attach.
        TerminalAttach = "terminal/attach" as TERMINAL_ATTACH:
            t::TerminalAttachParams => t::TerminalAttachResult, HostToDaemon, request Control, response Control;
        /// Terminal resize.
        TerminalResize = "terminal/resize" as TERMINAL_RESIZE:
            t::TerminalResizeParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Terminal close.
        TerminalClose = "terminal/close" as TERMINAL_CLOSE:
            t::TerminalCloseParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Terminal list.
        TerminalList = "terminal/list" as TERMINAL_LIST:
            t::Empty => t::TerminalListResult, HostToDaemon, request Control, response Control;
        /// Terminal rename: the user's name for a terminal (P343).
        TerminalRename = "terminal/rename" as TERMINAL_RENAME:
            t::TerminalRenameParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Voice start: one dictation for a thread through its harness's own speech-to-text
        /// (docs/plan/voice.md). Returns the audio stream, its credit, and the audio format.
        VoiceStart = "voice/start" as VOICE_START:
            t::VoiceStartParams => t::VoiceStartResult, HostToDaemon, request Control, response Control, op;
        /// Voice stop: no more audio; the final `voice/transcript` and `voice/ended` follow.
        VoiceStop = "voice/stop" as VOICE_STOP:
            t::VoiceStopParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Voice cancel: drop the dictation and its words; `voice/ended` follows.
        VoiceCancel = "voice/cancel" as VOICE_CANCEL:
            t::VoiceCancelParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Voice call start: a speech-to-speech call with a thread from the client's SDP offer
        /// (docs/plan/voice-call.md). Answered once the harness accepted; events follow.
        VoiceCallStart = "voiceCall/start" as VOICE_CALL_START:
            t::VoiceCallStartParams => t::VoiceCallStartResult, HostToDaemon, request Control, response Control, op;
        /// Voice call end: `voiceCall/state ended` follows.
        VoiceCallEnd = "voiceCall/end" as VOICE_CALL_END:
            t::VoiceCallEndParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Read the user's effective time zone for initial harness instructions.
        UserTimeZone = "mesh/userTimeZone" as USER_TIME_ZONE:
            t::Empty => t::UserTimeZoneResult, DaemonToHost, request Control, response Control;
        /// Read the hub's agent call policy (also controls MCP tool publication).
        AgentCallPolicy = "mesh/agentCallPolicy" as AGENT_CALL_POLICY:
            t::Empty => t::AgentCallPolicyResult, DaemonToHost, request Control, response Control;
        /// Request an incoming Android call, with hub-verified confirmation if required.
        AgentCall = "mesh/agentCall" as AGENT_CALL:
            t::AgentCallParams => t::AgentCallResult, DaemonToHost, request Control, response Control, op;
        AgentCallStatus = "mesh/agentCallStatus" as AGENT_CALL_STATUS:
            t::AgentCallStatusParams => t::AgentCallResult, DaemonToHost, request Control, response Control;
        /// Tell the realtime model whether the user is present.
        VoiceCallPresence = "voiceCall/presence" as VOICE_CALL_PRESENCE:
            t::VoiceCallPresenceParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Fetch HIRD's hub-owned skill metadata or a selected bundle.
        CatalogSkills = "catalog/skills" as CATALOG_SKILLS:
            t::CatalogSkillsParams => t::CatalogSkillsResult, DaemonToHost, request Control, response Bulk;
        /// Propose or commit a user-confirmed catalog mutation.
        CatalogSkillChange = "catalog/skill/change" as CATALOG_SKILL_CHANGE:
            t::CatalogSkillChangeParams => t::CatalogSkillChangeResult, DaemonToHost, request Control, response Control, op;
        /// Settle the calling agent's own thread in the hub's view preferences.
        MeshSettleThread = "mesh/settleThread" as MESH_SETTLE_THREAD:
            t::MeshSettleThreadParams => t::Empty, DaemonToHost, request Control, response Control, op;
        /// Manage window appearance.
        ThemeCall = "theme/call" as THEME_CALL:
            t::ThemeCallParams => t::ThemeCallResult, DaemonToHost, request Control, response Bulk;
        /// Inspect the calling thread’s browser.
        BrowserCall = "browser/call" as BROWSER_CALL:
            t::BrowserCallParams => t::BrowserCallResult, DaemonToHost, request Control, response Bulk;
        /// Connect a loopback preview socket and exchange initial receive windows.
        TunnelOpen = "tunnel/open" as TUNNEL_OPEN:
            t::TunnelOpenParams => t::TunnelOpenResult, HostToDaemon, request Control, response Control;
        /// Discover preview servers owned by the target user.
        PreviewPorts = "preview/ports" as PREVIEW_PORTS:
            t::Empty => t::PreviewPortsResult, HostToDaemon, request Control, response Bulk;
        /// The candidate RDP servers this target reaches, each probed (docs/18-desktop.md).
        DesktopEndpoints = "desktop/endpoints" as DESKTOP_ENDPOINTS:
            t::Empty => t::DesktopEndpointsResult, HostToDaemon, request Control, response Control;
        /// Ask an RDP server what it accepts, one method at a time, without signing in.
        DesktopProbe = "desktop/probe" as DESKTOP_PROBE:
            t::DesktopProbeParams => t::DesktopProbeResult, HostToDaemon, request Control, response Control;
        /// Host the Entra sign-in page on the target. Secret, never journaled or retried.
        DesktopEntraSignIn = "desktop/entraSignIn" as DESKTOP_ENTRA_SIGN_IN:
            t::DesktopEntraSignInParams => t::DesktopEntraSignInResult, HostToDaemon, request Control, response Control;
        /// Idempotently remove the per-user SDK and leftover WebView profiles.
        DesktopEntraSignInRemove = "desktop/entraSignInRemove" as DESKTOP_ENTRA_SIGN_IN_REMOVE:
            t::DesktopEntraSignInRemoveParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Declare an upload; returns its id and data stream, or that the content exists.
        UploadBegin = "upload/begin" as UPLOAD_BEGIN:
            t::UploadBeginParams => t::UploadBeginResult, HostToDaemon, request Control, response Control;
        /// All bytes sent: verify the hash.
        UploadEnd = "upload/end" as UPLOAD_END:
            t::UploadEndParams => t::UploadEndResult, HostToDaemon, request Control, response Control;
        /// Abort an upload; the partial file is removed.
        UploadCancel = "upload/cancel" as UPLOAD_CANCEL:
            t::UploadCancelParams => t::Empty, HostToDaemon, request Control, response Control;
        /// A bounded read of a stored attachment.
        UploadRead = "upload/read" as UPLOAD_READ:
            t::UploadReadParams => t::UploadReadResult, HostToDaemon, request Control, response Bulk;

        // ── Filesystem (read-only) ─────────────────────────────────────────────────────
        /// List a directory on the target.
        FsList = "fs/list" as FS_LIST:
            t::FsListParams => t::FsListResult, HostToDaemon, request Control, response Control;
        /// Find files under a working directory on the target.
        FsSearch = "fs/search" as FS_SEARCH:
            t::FsSearchParams => t::FsSearchResult, HostToDaemon, request Control, response Control;
        /// Search what was said in this target's threads (`textSearch`, P631).
        SearchText = "search/text" as SEARCH_TEXT:
            t::TextSearchParams => t::TextSearchResult, HostToDaemon, request Control, response Control;
        /// List a worktree directory with its git marks.
        FsTree = "fs/tree" as FS_TREE:
            t::FsTreeParams => t::FsTreeResult, HostToDaemon, request Control, response Control;
        /// Read a file inside a worktree.
        FsRead = "fs/read" as FS_READ:
            t::FsReadParams => t::FsReadResult, HostToDaemon, request Control, response Bulk;
        /// Read a bounded binary page inside a worktree.
        FsReadBytes = "fs/readBytes" as FS_READ_BYTES:
            t::FsReadBytesParams => t::FsReadBytesResult, HostToDaemon, request Control, response Bulk;
        /// Read both sides of a worktree file's diff against HEAD.
        GitFileDiff = "git/fileDiff" as GIT_FILE_DIFF:
            t::GitFileDiffParams => t::GitFileDiffResult, HostToDaemon, request Control, response Bulk;
        /// The git identity of a directory.
        ProjectResolve = "project/resolve" as PROJECT_RESOLVE:
            t::ProjectResolveParams => t::ProjectResolveResult, HostToDaemon, request Control, response Control;

        // ── Skills ─────────────────────────────────────────────────────────────────────
        /// The skills one instance offers for a working directory (under `skills`).
        SkillsList = "skills/list" as SKILLS_LIST:
            t::SkillsListParams => t::SkillsListResult, HostToDaemon, request Control, response Control;

        ProjectIconGenerate = "projectIcon/generate" as PROJECT_ICON_GENERATE:
            t::ProjectIconGenerateParams => t::ProjectIconOperation, HostToDaemon, request Control, response Control, op;
        ProjectIconStatus = "projectIcon/status" as PROJECT_ICON_STATUS:
            t::ProjectIconStatusParams => t::ProjectIconOperation, HostToDaemon, request Control, response Control;
        ProjectIconCancel = "projectIcon/cancel" as PROJECT_ICON_CANCEL:
            t::ProjectIconCancelParams => t::ProjectIconOperation, HostToDaemon, request Control, response Control, op;
        ProjectIconRelease = "projectIcon/release" as PROJECT_ICON_RELEASE:
            t::ProjectIconReleaseParams => t::Empty, HostToDaemon, request Control, response Control, op;
        ProjectIconResolve = "projectIcon/resolve" as PROJECT_ICON_RESOLVE:
            t::ProjectIconResolveParams => t::ProjectIconResolveResult, DaemonToHost, request Control, response Control;
        ProjectIconRead = "projectIcon/read" as PROJECT_ICON_READ:
            t::ProjectIconReadParams => t::ProjectIconReadResult, DaemonToHost, request Control, response Bulk;

        // ── Projects ───────────────────────────────────────────────────────────────────
        /// The projects the user created on this target.
        ProjectList = "project/list" as PROJECT_LIST:
            t::ProjectListParams => t::ProjectListResult, HostToDaemon, request Control, response Control;
        /// Create a project: a folder and a name. Moves every thread inside it under it.
        ProjectCreate = "project/create" as PROJECT_CREATE:
            t::ProjectCreateParams => t::ProjectResult, HostToDaemon, request Control, response Control, op;
        /// Clone a repository into a new folder and create a project there (`projectClone`).
        ProjectClone = "project/clone" as PROJECT_CLONE:
            t::ProjectCloneParams => t::ProjectResult, HostToDaemon, request Control, response Control, op;
        /// The target's projects folder (`projectsFolder`, cross-machine-projects).
        TargetProjectsFolder = "target/projectsFolder" as TARGET_PROJECTS_FOLDER:
            t::Empty => t::ProjectsFolderResult, HostToDaemon, request Control, response Control;
        /// Set or clear the target's projects folder (`projectsFolder`).
        TargetSetProjectsFolder = "target/setProjectsFolder" as TARGET_SET_PROJECTS_FOLDER:
            t::SetProjectsFolderParams => t::ProjectsFolderResult, HostToDaemon, request Control, response Control, op;
        /// Rename a project.
        ProjectRename = "project/rename" as PROJECT_RENAME:
            t::ProjectRenameParams => t::ProjectResult, HostToDaemon, request Control, response Control, op;
        /// Turn thread discovery off or on for one project (P428).
        ProjectChangeFolder = "project/changeFolder" as PROJECT_CHANGE_FOLDER:
            t::ProjectChangeFolderParams => t::ProjectResult, HostToDaemon, request Control, response Control, op;

        ProjectSetDiscovery = "project/setDiscovery" as PROJECT_SET_DISCOVERY:
            t::ProjectSetDiscoveryParams => t::ProjectResult, HostToDaemon, request Control, response Control, op;
        /// Set the permission tier a project's new threads start in (P628, `projectDefaultTier`).
        ProjectSetDefaultTier = "project/setDefaultTier" as PROJECT_SET_DEFAULT_TIER:
            t::ProjectSetDefaultTierParams => t::ProjectResult, HostToDaemon, request Control, response Control, op;
        /// Delete a project; its folder and threads are untouched.
        ProjectDelete = "project/delete" as PROJECT_DELETE:
            t::ProjectDeleteParams => t::Empty, HostToDaemon, request Control, response Control, op;

        // ── Worktrees (P609, under the `worktrees` feature) ──────────────────────────────
        /// The checkouts of a project's repository on the target.
        WorktreeList = "worktree/list" as WORKTREE_LIST:
            t::WorktreeListParams => t::WorktreeListResult, HostToDaemon, request Control, response Control;
        /// Add a linked worktree of a project's repository under `.wt/`.
        WorktreeCreate = "worktree/create" as WORKTREE_CREATE:
            t::WorktreeCreateParams => t::WorktreeCreateResult, HostToDaemon, request Control, response Control, op;
        /// The branches a new worktree can start from (P613, under `worktreeBase`).
        WorktreeBranches = "worktree/branches" as WORKTREE_BRANCHES:
            t::WorktreeBranchesParams => t::WorktreeBranchesResult, HostToDaemon, request Control, response Control;

        // ── Schedules (P627, under the `schedules` feature) ───────────────────────────────
        /// Every schedule stored on the target.
        ScheduleList = "schedule/list" as SCHEDULE_LIST:
            t::ScheduleListParams => t::ScheduleListResult, HostToDaemon, request Control, response Control;
        /// Save a new schedule or replace one's draft. Only from an attached client.
        ScheduleSave = "schedule/save" as SCHEDULE_SAVE:
            t::ScheduleSaveParams => t::ScheduleResult, HostToDaemon, request Control, response Control, op;
        /// **Pause** or **Resume** a schedule.
        ScheduleSetPaused = "schedule/setPaused" as SCHEDULE_SET_PAUSED:
            t::ScheduleSetPausedParams => t::ScheduleResult, HostToDaemon, request Control, response Control, op;
        /// **Run now**: a run outside the *when* (still skipped while the previous one runs).
        ScheduleRunNow = "schedule/runNow" as SCHEDULE_RUN_NOW:
            t::ScheduleIdParams => t::ScheduleResult, HostToDaemon, request Control, response Control, op;
        /// **Delete** a schedule. Its runs stay as ordinary threads.
        ScheduleDelete = "schedule/delete" as SCHEDULE_DELETE:
            t::ScheduleIdParams => t::Empty, HostToDaemon, request Control, response Control, op;
        // ── Dashboards (docs/19-dashboards.md, under the `dashboards` feature) ──────────
        /// Every dashboard of the target, published or not.
        DashboardList = "dashboard/list" as DASHBOARD_LIST:
            t::DashboardListParams => t::DashboardListResult, HostToDaemon, request Control, response Control;
        /// One dashboard's snapshot: spec, values, revision, published, access.
        DashboardGet = "dashboard/get" as DASHBOARD_GET:
            t::DashboardThreadParams => t::DashboardSnapshot, HostToDaemon, request Control, response Bulk;
        /// Start receiving a dashboard's changes in `dashboard/changed`; answers its snapshot.
        DashboardWatch = "dashboard/watch" as DASHBOARD_WATCH:
            t::DashboardThreadParams => t::DashboardSnapshot, HostToDaemon, request Control, response Bulk;
        /// Stop receiving a dashboard's changes.
        DashboardUnwatch = "dashboard/unwatch" as DASHBOARD_UNWATCH:
            t::DashboardThreadParams => t::Empty, HostToDaemon, request Control, response Control;
        /// A dashboard's last 200 accepted updates (**Activity**).
        DashboardActivity = "dashboard/activity" as DASHBOARD_ACTIVITY:
            t::DashboardThreadParams => t::DashboardActivityResult, HostToDaemon, request Control, response Control;
        /// The owner thread's **Settled** flag (hub-owned): settled unpublishes, unsettled publishes.
        DashboardSettled = "dashboard/settled" as DASHBOARD_SETTLED:
            t::DashboardSettledParams => t::Empty, HostToDaemon, request Control, response Control;
        /// The user changes a dashboard's **Access** list (revoke, or allow a thread).
        DashboardAccessAnswer = "dashboard/access/answer" as DASHBOARD_ACCESS_ANSWER:
            t::DashboardAccessAnswerParams => t::Empty, HostToDaemon, request Control, response Control, op;
        // ── Browser on the target (P638, under the `targetBrowser` feature) ─────────────
        /// The target's browsers and profiles, with the extension's state in each.
        TargetBrowserList = "targetBrowser/list" as TARGET_BROWSER_LIST:
            t::Empty => t::TargetBrowserListResult, HostToDaemon, request Control, response Control;
        /// Issue a one-time code for pairing a profile's extension.
        TargetBrowserPair = "targetBrowser/pair" as TARGET_BROWSER_PAIR:
            t::TargetBrowserPairParams => t::TargetBrowserPairResult, HostToDaemon, request Control, response Control, op;
        /// Forget a pairing.
        TargetBrowserUnpair = "targetBrowser/unpair" as TARGET_BROWSER_UNPAIR:
            t::TargetBrowserUnpairParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Take back a thread's permission to use a paired profile (P680).
        TargetBrowserRevoke = "targetBrowser/revoke" as TARGET_BROWSER_REVOKE:
            t::TargetBrowserRevokeParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Open a profile that is not running.
        TargetBrowserOpen = "targetBrowser/open" as TARGET_BROWSER_OPEN:
            t::TargetBrowserOpenParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// A thread's browser on the target: its profile and tabs.
        TargetBrowserTabs = "targetBrowser/tabs" as TARGET_BROWSER_TABS:
            t::TargetBrowserThreadParams => t::TargetBrowserThreadState, HostToDaemon, request Control, response Control;
        /// Make a thread use a paired profile for its browser, or stop.
        TargetBrowserUse = "targetBrowser/use" as TARGET_BROWSER_USE:
            t::TargetBrowserUseParams => t::TargetBrowserThreadState, HostToDaemon, request Control, response Control, op;
        /// The user opens, closes or navigates one of the thread's target tabs.
        TargetBrowserTab = "targetBrowser/tab" as TARGET_BROWSER_TAB:
            t::TargetBrowserTabParams => t::TargetBrowserThreadState, HostToDaemon, request Control, response Control, op;
        /// Start casting a tab to the calling client (the hub routes its frames to that client only).
        /// Address suggestions for a thread's target tab, from its profile (`targetBrowserSuggest`).
        TargetBrowserSuggest = "targetBrowser/suggest" as TARGET_BROWSER_SUGGEST:
            t::TargetBrowserSuggestParams => t::TargetBrowserSuggestResult, HostToDaemon, request Control, response Control;

        TargetBrowserCast = "targetBrowser/cast" as TARGET_BROWSER_CAST:
            t::TargetBrowserCastParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Stop a cast.
        TargetBrowserUncast = "targetBrowser/uncast" as TARGET_BROWSER_UNCAST:
            t::TargetBrowserCastRef => t::Empty, HostToDaemon, request Control, response Control;
        /// Hub → target: once the cast's page settles, send one lossless picture (`cast-lossless-at-rest`,
        /// `targetBrowserLossless`). The hub asks while it draws the cast as desktop pictures.
        TargetBrowserCastLossless = "targetBrowser/castLossless" as TARGET_BROWSER_CAST_LOSSLESS:
            t::TargetBrowserCastLosslessParams => t::Empty, HostToDaemon, request Control, response Control;
        /// The client drew a frame; the next may come.
        TargetBrowserFrameAck = "targetBrowser/frameAck" as TARGET_BROWSER_FRAME_ACK:
            t::TargetBrowserFrameAckParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Timed input for a cast tab.
        TargetBrowserInput = "targetBrowser/input" as TARGET_BROWSER_INPUT:
            t::TargetBrowserInputParams => t::Empty, HostToDaemon, request Control, response Control;
        /// The user takes a cast tab from its agent, or hands it back (P735).
        TargetBrowserAgentControl = "targetBrowser/agentControl" as TARGET_BROWSER_AGENT_CONTROL:
            t::TargetBrowserAgentControlParams => t::Empty, HostToDaemon, request Control, response Control;

        // ── Agent mesh ─────────────────────────────────────────────────────────────────
        /// Target → hub: carry a message to another target; answered once durably queued.
        MeshRelay = "mesh/relay" as MESH_RELAY:
            t::MeshRelayParams => t::MeshReceiptResult, DaemonToHost, request Control, response Control;
        /// Hub → target: put a message into a recipient's mailbox; answered once on disk.
        MeshDeliver = "mesh/deliver" as MESH_DELIVER:
            t::MeshDeliverParams => t::MeshReceiptResult, HostToDaemon, request Control, response Control;
        /// Hub → source target: a relayed message's receipt changed.
        MeshReceipt = "mesh/receipt" as MESH_RECEIPT:
            t::MeshReceiptParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Recipient target → hub: final harness handoff outcome for a relayed message.
        MeshDeliveryReceipt = "mesh/deliveryReceipt" as MESH_DELIVERY_RECEIPT:
            t::MeshReceiptParams => t::Empty, DaemonToHost, request Control, response Control;
        /// A tool call that needs another target, routed through the hub (both directions).
        MeshQuery = "mesh/query" as MESH_QUERY:
            t::MeshQueryParams => t::MeshQueryResult, Both, request Control, response Bulk;
        /// Hub → target: the target's own identity and the roster of targets.
        MeshRoster = "mesh/roster" as MESH_ROSTER:
            t::MeshRosterParams => t::Empty, HostToDaemon, request Control, response Control;
        /// Read, and optionally change, the mesh policy, limits, and budgets.
        MeshPolicyMethod = "mesh/policy" as MESH_POLICY:
            t::MeshPolicyParams => t::MeshPolicyResult, HostToDaemon, request Control, response Control;
        /// Read or continue an orchestration's budget.
        MeshBudgetMethod = "mesh/budget" as MESH_BUDGET:
            t::MeshBudgetParams => t::MeshBudgetResult, HostToDaemon, request Control, response Control, op;
        /// Cancel a clone for a worker (`meshClone` item, cross-machine-projects).
        MeshCloneCancel = "mesh/cloneCancel" as MESH_CLONE_CANCEL:
            t::MeshCloneCancelParams => t::Empty, HostToDaemon, request Control, response Control, op;
        /// Target → hub → the root's target: spending counted against a root on another target.
        MeshUsage = "mesh/usage" as MESH_USAGE:
            t::MeshUsageParams => t::MeshUsageResult, Both, request Control, response Control;

        // ── Pull requests (D119–D121) ──────────────────────────────────────────────────
        /// The pull requests whose head is a thread's branch, and what can be done with them.
        ForgePrs = "forge/prs" as FORGE_PRS:
            t::ForgePrsParams => t::ForgePrsResult, HostToDaemon, request Control, response Control;
        /// What the Create PR modal needs: default branch, branches, prefilled text, push state.
        ForgePrepare = "forge/prepare" as FORGE_PREPARE:
            t::ForgePrepareParams => t::ForgePrepareResult, HostToDaemon, request Control, response Control;
        /// Create a pull request from a thread's branch, pushing it first when needed.
        ForgePrCreate = "forge/pr/create" as FORGE_PR_CREATE:
            t::ForgePrCreateParams => t::ForgePrCreateResult, HostToDaemon, request Control, response Control, op;
        /// One pull request in full: description, reviewers, checks.
        ForgePrGet = "forge/pr/get" as FORGE_PR_GET:
            t::ForgePrGetParams => t::ForgePrGetResult, HostToDaemon, request Control, response Control;

        // ── Rate limits (D161) ─────────────────────────────────────────────────────────
        /// Each `rateLimits` instance's account and usage windows, as last reported; `refresh`
        /// reads the harness again (at most every five minutes per instance).
        ProviderRateLimits = "provider/rateLimits" as PROVIDER_RATE_LIMITS:
            t::ProviderRateLimitsParams => t::ProviderRateLimitsResult, HostToDaemon, request Control, response Control;
    }
    notifications {
        /// A dashboard changed (docs/19-dashboards.md).
        DashboardChanged = "dashboard/changed" as DASHBOARD_CHANGED:
            t::DashboardChangedParams, DaemonToHost, Control;
        /// An instance's descriptor changed.
        ProviderUpdated = "provider/updated" as PROVIDER_UPDATED:
            t::ProviderUpdatedParams, DaemonToHost, Control;
        /// A sign-in the user started has ended (P633, *Proposed*).
        ProviderInstanceMaintenance = "providerInstance/maintenance" as PROVIDER_INSTANCE_MAINTENANCE:
            t::ProviderInstanceMaintenanceParams, DaemonToHost, Control;
        /// A thread summary changed (including threads created outside HIRD).
        ThreadUpdated = "thread/updated" as THREAD_UPDATED:
            t::ThreadUpdatedParams, DaemonToHost, Control;
        /// One summary changed, as the fields that differ (P619, client feature `indexPatches`).
        ThreadPatched = "thread/patched" as THREAD_PATCHED:
            t::ThreadPatchedParams, DaemonToHost, Control;
        /// A thread was positively reported gone.
        ThreadRemoved = "thread/removed" as THREAD_REMOVED:
            t::ThreadRemovedParams, DaemonToHost, Control;
        /// One journaled thread event.
        ThreadEvent = "thread/event" as THREAD_EVENT:
            t::ThreadEventParams, DaemonToHost, Control;
        /// A target-level inbox request changed.
        InboxUpdated = "inbox/updated" as INBOX_UPDATED:
            t::InboxUpdatedParams, DaemonToHost, Control;
        /// An integrator channel registered.
        ChannelRegistered = "channel/registered" as CHANNEL_REGISTERED:
            t::ChannelRegisteredParams, DaemonToHost, Control;
        /// An integrator channel disconnected.
        ChannelClosed = "channel/closed" as CHANNEL_CLOSED:
            t::ChannelClosedParams, DaemonToHost, Control;
        /// Terminal result of an integrator dialog.
        DialogResult = "dialog/result" as DIALOG_RESULT:
            t::DialogResultParams, DaemonToChannel, Control;
        ProjectIconProgress = "projectIcon/progress" as PROJECT_ICON_PROGRESS:
            t::ProjectIconProgressParams, DaemonToHost, Control;
        /// The project list changed (created, renamed, deleted); carries every project.
        ProjectUpdated = "project/updated" as PROJECT_UPDATED:
            t::ProjectListResult, DaemonToHost, Control;
        /// The target's projects folder changed (`projectsFolder`). The hub relays it.
        TargetProjectsFolderChanged = "target/projectsFolderChanged" as TARGET_PROJECTS_FOLDER_CHANGED:
            t::ProjectsFolderResult, DaemonToHost, Control;
        /// A schedule was saved, ran, was paused or deleted (P627). The hub relays it.
        ScheduleChanged = "schedule/changed" as SCHEDULE_CHANGED:
            t::ScheduleChangedParams, DaemonToHost, Control;
        /// The target's browsers, profiles or pairings changed (P638); carries the whole list.
        TargetBrowserChanged = "targetBrowser/changed" as TARGET_BROWSER_CHANGED:
            t::TargetBrowserListResult, DaemonToHost, Control;
        /// A thread's target tabs or profile changed.
        TargetBrowserTabsChanged = "targetBrowser/tabsChanged" as TARGET_BROWSER_TABS_CHANGED:
            t::TargetBrowserThreadState, DaemonToHost, Control;
        /// A cast frame, for the casting client only.
        TargetBrowserFrameNote = "targetBrowser/frame" as TARGET_BROWSER_FRAME:
            t::TargetBrowserFrame, DaemonToHost, Bulk;
        /// Hub → `hirdd`: the window that cast this has gone; stop the cast.
        TargetBrowserCastClosed = "targetBrowser/castClosed" as TARGET_BROWSER_CAST_CLOSED:
            t::TargetBrowserCastRef, HostToDaemon, Control;
        /// A cast's page state, focus, stall or end, for the casting client only.
        TargetBrowserCastStateNote = "targetBrowser/castState" as TARGET_BROWSER_CAST_STATE:
            t::TargetBrowserCastState, DaemonToHost, Control;
        /// The discovery caps changed.
        DiscoveryUpdated = "discovery/updated" as DISCOVERY_UPDATED:
            t::DiscoveryCapsResult, DaemonToHost, Control;
        /// Release one terminal attachment.
        TerminalDetach = "terminal/detach" as TERMINAL_DETACH:
            t::TerminalDetachParams, HostToDaemon, Control;
        /// Terminal exited.
        TerminalExited = "terminal/exited" as TERMINAL_EXITED:
            t::TerminalExitedParams, DaemonToHost, Control;
        /// Terminal title.
        TerminalTitle = "terminal/title" as TERMINAL_TITLE:
            t::TerminalTitleParams, DaemonToHost, Control;
        /// Terminal renamed (P343), to every connection attached to it.
        TerminalRenamed = "terminal/renamed" as TERMINAL_RENAMED:
            t::TerminalRenamedParams, DaemonToHost, Control;
        /// Voice transcript: a dictation's whole text so far (replaces the previous one).
        VoiceTranscript = "voice/transcript" as VOICE_TRANSCRIPT:
            t::VoiceTranscriptParams, DaemonToHost, Control;
        /// Voice ended: a dictation is over and its stream closed; the last message for it.
        VoiceEnded = "voice/ended" as VOICE_ENDED:
            t::VoiceEndedParams, DaemonToHost, Control;
        /// Voice call answer: the service's SDP answer, once per call.
        VoiceCallAnswer = "voiceCall/answer" as VOICE_CALL_ANSWER:
            t::VoiceCallAnswerParams, DaemonToHost, Control;
        /// Voice call state: connecting, active, ended (always last).
        VoiceCallState = "voiceCall/state" as VOICE_CALL_STATE:
            t::VoiceCallStateParams, DaemonToHost, Control;
        /// Voice call transcript: the whole current utterance of one speaker.
        VoiceCallTranscript = "voiceCall/transcript" as VOICE_CALL_TRANSCRIPT:
            t::VoiceCallTranscriptParams, DaemonToHost, Control;
        /// Either peer closed its preview socket.
        TunnelClose = "tunnel/close" as TUNNEL_CLOSE:
            t::TunnelCloseParams, Both, Control;
        /// The receiver of a data stream grants more credit.
        StreamCredit = "stream/credit" as STREAM_CREDIT:
            t::StreamCreditParams, Both, Control;
        /// Progress of the target's hub binary download.
        HubHostProgress = "hubHost/progress" as HUB_HOST_PROGRESS:
            t::HubHostProgressParams, DaemonToHost, Control;
        /// One staged stream has finished, with its verification outcome.
        HubHostPutComplete = "hubHost/putComplete" as HUB_HOST_PUT_COMPLETE:
            t::HubHostPutCompleteParams, DaemonToHost, Control;
        /// A branch's pull requests changed (or were asked again after a push or commit).
        ForgePrsChanged = "forge/prs/changed" as FORGE_PRS_CHANGED:
            t::ForgePrsResult, DaemonToHost, Control;
        /// An instance's account or rate-limit windows changed (D161).
        ProviderRateLimitsUpdated = "provider/rateLimits/updated" as PROVIDER_RATE_LIMITS_UPDATED:
            t::InstanceRateLimits, DaemonToHost, Control;
        /// A root's budget ran out, was freed, or started or stopped holding messages back
        /// (D164). The hub relays it to every window.
        MeshBudgetChanged = "mesh/budget/changed" as MESH_BUDGET_CHANGED:
            t::MeshBudgetResult, DaemonToHost, Control;
    }
}

/// Whether a method may be sent before `initialize` has succeeded — `initialize` itself and
/// the two frozen daemon-management calls, which stay valid even after a failed negotiation.
pub fn allowed_before_initialize(method: &str) -> bool {
    matches!(method, names::INITIALIZE | names::DAEMON_STATUS | names::DAEMON_HANDOVER)
}

/// Looks up a request method by name.
pub fn request_info(method: &str) -> Option<&'static MethodInfo> {
    REQUESTS.iter().find(|m| m.name == method)
}

/// Looks up a notification by name.
pub fn notification_info(method: &str) -> Option<&'static NotificationInfo> {
    NOTIFICATIONS.iter().find(|m| m.name == method)
}
