//! `hird --demo --screenshots <dir>`: render the main-shell screens in both themes through
//! the real window (eframe's own viewport screenshot), one PNG each, then exit.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use egui::{self, ColorImage};
use hird_core::agents::PanelMode;
use hird_core::demo::{DemoHub, Scenario, Scene, threads};

use hird_core::demo::ssh::{ScriptedSsh, SshScript};
use hird_core::fork::ForkChoice;
use hird_core::mode_confirm::ModeTarget;
use hird_core::settings::Page;
use hird_core::ssh_setup::{Revoke, SetupRecord, SshConn, SshSetup};

use crate::app::{ForkDialog, Menu, STORY_NOW, HirdApp};
use crate::settings::{RevokePanel, SshPanel};
use crate::theme::ThemeChoice;

mod discovery;

/// Opt-in footer comparisons and native interaction proofs.
const OPT_IN_SCREENS: &[(&str, &str)] = &[
    ("conversation-search", "conversation-search"),
    ("updates-dialog", "updates-dialog"),
    ("updates-dialog-gist", "updates-dialog-gist"),
    ("conversation-search-partial", "conversation-search-partial"),
    ("project-icons-sidebar", "project-icons-sidebar"),
    ("project-icons-strip", "project-icons-strip"),
    ("project-icons-settings", "project-icons-settings"),
    ("project-icons-settings-browser","project-icons-settings-browser"),
    ("project-icons-settings-dialog","project-icons-settings-dialog"),
    ("project-icons-settings-narrow", "project-icons-settings-narrow"),
    ("project-icons-sidebar@2x", "project-icons-sidebar-2x"),
    ("project-icons-strip@2x", "project-icons-strip-2x"),
    ("project-icons-settings@2x", "project-icons-settings-2x"),
    ("project-icons-settings-narrow@2x", "project-icons-settings-narrow-2x"),
    ("orchestrate-draft", "orchestrate-draft"),
    ("script-group", "script-group"),
    ("todo-list", "todo-list"),
    ("todo-list-full", "todo-list-full"),
    ("todo-list-folded", "todo-list-folded"),
    ("tool-showcase-1", "tool-showcase-1"),
    ("tool-showcase-2", "tool-showcase-2"),
    ("tool-showcase-3", "tool-showcase-3"),
    ("tool-showcase-4", "tool-showcase-4"),
    ("tool-showcase-open-1", "tool-showcase-open-1"),
    ("tool-showcase-open-2", "tool-showcase-open-2"),
    ("tool-showcase-open-3", "tool-showcase-open-3"),
    ("tool-showcase-open-4", "tool-showcase-open-4"),
    ("tool-showcase-open-5", "tool-showcase-open-5"),
    ("tool-showcase-open-6", "tool-showcase-open-6"),
    ("tool-showcase-open-7", "tool-showcase-open-7"),
    ("tool-showcase-open-8", "tool-showcase-open-8"),
    ("tool-showcase-open-9", "tool-showcase-open-9"),
    ("tool-showcase-open-10", "tool-showcase-open-10"),
    ("target-browser-suggest", "target-browser-suggest"),
    ("schedules-list", "schedules-list"),
    ("schedules-draft", "schedules-draft"),
    ("schedule-proposal", "schedule-proposal"),
    ("schedule-run", "schedule-run"),
    ("schedules-strip", "schedules-strip"),
    ("target-browser-tab", "target-browser-tab"),
    ("target-browser-agent", "target-browser-agent"),
    ("target-browser-settings", "target-browser-settings"),
    ("tags-grouped", "tags-grouped"),
    ("tags-rows", "tags-rows"),
    ("tags-dialog", "tags-dialog"),
    ("tags-dialog-filter", "tags-dialog-filter"),
    ("tags-settings", "tags-settings"),
    ("browser-permission", "browser-permission"),
    ("dashboard", "dashboard"),
    ("dashboard-empty", "dashboard"),
    ("dashboard-settled", "dashboard"),
    ("dashboard-access", "dashboard"),
    ("clone-permission", "clone-permission"),
    ("clone-card", "clone-card"),
    ("clone-projects-folder", "clone-projects-folder"),
    ("wake-active", "wake-active"),
    ("wake-ended", "wake-ended"),
    ("wake-divider", "wake-divider"),
    ("wake-divider-ended", "wake-divider-ended"),
    ("wake-divider-static", "wake-divider-static"),
    ("timeline-bottom", "timeline"),
    ("timeline-middle", "timeline"),
    ("timeline-short", "timeline"),
    ("notice-legacy-stop", "footer-legacy-stop"),
    ("notice-offline", "footer-target-offline"),
    ("notice-recovered", "footer-target-recovered"),
    ("notice-result", "footer-capitalized-result"),
    ("commander-open-proof", "commander-open-proof"),
    ("commander-reopen-proof", "commander-reopen-proof"),
    ("commander-type-enter-proof", "commander-type-enter-proof"),
    ("commander-pointer-back-proof", "commander-pointer-back-proof"),
    ("d-inbox-edit-proof", "integrator-edit-proof"),
];

/// The screens, by brief number and file name.
pub(crate) const SCREENS: &[(&str, &str)] = &[
    ("narrow-720x1280-chat", "conversation-tall"),
    ("narrow-720x600-chat", "conversation"),
    ("narrow-864x600-files", "files-tab"),
    ("narrow-959x600-browser", "browser-tab"),
    ("narrow-960x600-browser", "browser-split"),
    ("narrow-720x600-terminal", "terminal-tab"),
    ("narrow-720x600-settings-pages", "settings-page-menu"),
    ("narrow-720x480-settings-keys", "settings-keyboard"),
    ("narrow-720x480-notices", "stopped-target-notices"),
    ("narrow-540x480-attachments", "attachment-reflow"),
    ("narrow-360x480-attachments", "attachment-reflow"),
    ("narrow-360x480-settings-targets", "settings-targets"),
    ("narrow-540x600-question", "question-card"),
    ("narrow-720x480-dialog", "dialog-reflow"),
    ("narrow-720x600-drawer", "sidebar-drawer"),
    ("narrow-720x600-browser-update", "browser-caption-update"),
    ("narrow-720x600-settings-update", "settings-caption-update"),
    ("narrow-720x600-many-tabs", "pane-tab-scroll"),
    ("narrow-720x600-takeover", "read-only"),
    ("narrow-720x600-providers", "settings-providers"),
    ("narrow-720x600-usage", "usage-popover"),
    ("narrow-720x600-usage-empty", "usage-empty"),
    ("narrow-720x600-usage-one", "usage-one"),
    ("narrow-720x600-commander", "commander"),
    ("narrow-540x600-large-paste", "attachment-paste"),
    ("narrow-360x600-budget", "budget-header"),
    ("narrow-360x600-details", "thread-details"),
    ("narrow-540x600-command", "command-output"),
    ("narrow-999-strip", "forced-strip"),
    ("narrow-999-drawer", "sidebar-drawer"),
    ("narrow-1000-inline", "inline-sidebar"),
    ("narrow-960-update", "caption-update"),
    ("narrow-960-progress", "caption-progress"),
    ("narrow-960-ready", "caption-restart"),
    ("narrow-960-settings-update", "settings-update"),
    ("narrow-960-welcome-update", "welcome-update"),
    ("narrow-720-update", "caption-update"),
    ("narrow-540-update", "caption-update"),
    ("narrow-360-update", "caption-update"),
    ("narrow-135-caption", "caption-wrap"),
    ("narrow-135x480-update", "caption-wrap-short"),
    ("narrow-240x600-update", "agents-strip"),
    ("narrow-256x600-update", "agents-caption"),
    ("narrow-135x480-agents", "agents-open"),
    ("narrow-135x480-attachments", "attachment-actions"),
    ("narrow-135x480-approval", "approval-actions"),
    ("feedback-1280-compaction", "context-compaction"),
    ("feedback-960-compaction", "context-compaction"),
    ("feedback-960-compaction@hover", "context-compaction"),
    ("feedback-960-compaction@steps", "context-compaction"),
    ("feedback-1280-send-ready", "composer-send-ready"),
    ("feedback-720-composer-fence", "composer-fence"),
    ("feedback-960-composer-fence", "composer-fence"),
    ("feedback-1280-composer-fence", "composer-fence"),
    ("feedback-1280-composer-fence-long", "composer-fence-scrolled"),
    ("feedback-1280-code-prose", "user-code-prose"),
    ("feedback-1280-code-languages", "agent-code-languages"),
    ("feedback-1280-glyphs", "transcript-symbols"),
    ("feedback-1280-spawn-from-claude", "spawn-from-claude"),
    ("feedback-1280-spawn-from-codex", "spawn-from-codex"),
    ("feedback-1280-spawn-unresolved", "spawn-unresolved"),
    ("feedback-1280-live-pill", "worker-states"),
    ("feedback-1920-request", "chat-width"),
    ("feedback-2560-request", "chat-width"),
    ("feedback-1920-markup", "chat-width"),
    ("feedback-2560-markup", "chat-width"),
    ("feedback-1920-jump", "chat-width"),
    ("feedback-2560-jump", "chat-width"),
    ("feedback-720-request", "chat-width"),
    ("feedback-960-request", "chat-width"),
    ("feedback-720-jump-reading", "jump-over-transcript"),
    ("feedback-960-jump-reading", "jump-over-transcript"),
    ("feedback-1280-jump-reading", "jump-over-transcript"),
    ("feedback-720-jump-running", "jump-with-running-commands"),
    ("feedback-960-jump-running", "jump-with-running-commands"),
    ("feedback-1280-jump-running", "jump-with-running-commands"),
    ("feedback-960-dock", "dock-divider"),
    ("feedback-1920-dock", "dock-divider"),
    ("feedback-720-pane", "pane-divider"),
    ("feedback-960-pane", "pane-divider"),
    ("feedback-1920-pane", "pane-divider"),
    ("05@elsewhere", "answered-elsewhere"),
    ("05@pending", "question-pending"),
    ("05@submitted", "question-submitted"),
    ("05@answered", "question-answered"),
    ("05@expired", "approval-expired"),
    ("05@unknown", "question-unknown"),
    ("05@choices", "question-choices"),
    ("05@choices@e-min", "question-choices"),
    ("05@choices@e-pane", "question-choices"),
    ("25@actions", "permission-actions"),
    ("25@actions@e-min", "permission-actions"),
    ("25@actions@e-pane", "permission-actions"),
    ("25@budget", "permission-budget"),
    ("25@budget@e-min", "permission-budget"),
    ("25@budget@e-pane", "permission-budget"),
    ("07@e-min", "first-run"),
    ("10@e-min", "in-use"),
    ("10@e-pane", "in-use"),
    ("19@e-min", "notices"),
    ("19@e-pane", "notices"),
    ("20@e-min", "budget"),
    ("20@e-pane", "budget"),
    ("74@e-min", "take-over-blocked"),
    ("74@e-pane", "take-over-blocked"),
    ("75@e-min", "taken-over"),
    ("75@e-pane", "taken-over"),
    ("01@e-min", "approval"),
    ("01@e-pane", "approval"),
    ("01e@e-min", "approval-expanded"),
    ("01e@e-pane", "approval-expanded"),
    ("02@compact", "compact-agents"),
    ("02@compact-open", "compact-agents-open"),
    ("02@fit-tabs", "conversation-tab-at-narrow-split"),
    ("73@e-min", "bulk-archive-report"),
    ("02@e-min", "orchestrator"),
    ("02@e-pane", "orchestrator"),
    ("02f@e-min", "orchestrator-card-focus"),
    ("02f@e-pane", "orchestrator-card-focus"),
    ("03@e-min", "worker-side"),
    ("03@e-pane", "worker-side"),
    ("04@e-min", "blocked-worker"),
    ("04@e-pane", "blocked-worker"),
    ("05@e-min", "request-states"),
    ("05@e-pane", "request-states"),
    ("23@e-min", "queued-arrives"),
    ("23@e-pane", "queued-arrives"),
    ("24@e-min", "destination"),
    ("24@e-pane", "destination"),
    ("25@e-min", "permission"),
    ("25@e-pane", "permission"),
    ("44@e-min", "unseen"),
    ("44@e-pane", "unseen"),
    ("05@elsewhere@e-min", "answered-elsewhere"),
    ("05@elsewhere@e-pane", "answered-elsewhere"),
    ("05@pending@e-min", "question-pending"),
    ("05@pending@e-pane", "question-pending"),
    ("05@submitted@e-min", "question-submitted"),
    ("05@submitted@e-pane", "question-submitted"),
    ("05@answered@e-min", "question-answered"),
    ("05@answered@e-pane", "question-answered"),
    ("05@expired@e-min", "approval-expired"),
    ("05@expired@e-pane", "approval-expired"),
    ("05@unknown@e-min", "question-unknown"),
    ("05@unknown@e-pane", "question-unknown"),
    ("01", "approval"),
    ("01e", "approval-expanded"),
    ("02", "orchestrator"),
    // 02 with one sidebar row hovered and another keyboard-focused (forced, as the state
    // sheets force them).
    ("02h", "orchestrator-states"),
    ("03@from", "worker-sender"),
    ("03", "worker-side"),
    ("04", "blocked-worker"),
    ("05", "request-states"),
    ("07", "first-run"),
    ("08", "new-thread"),
    ("09", "first-message"),
    ("10", "in-use"),
    ("11", "fork"),
    ("11n", "fork-native"),
    ("12", "forked-thread"),
    ("13", "settings-targets"),
    ("13d", "settings-wsl-add"),
    ("13d@menu", "settings-wsl-distros"),
    ("13td", "settings-target-defaults"),
    ("13tc", "settings-target-defaults-confirm"),
    ("13ts", "settings-target-defaults-saved"),
    ("13tn", "target-defaults-new-thread"),
    ("13d@hover", "settings-wsl-refresh-hover"),
    ("13h", "settings-navigation-hover"),
    ("13f", "settings-action-focus"),
    ("13r", "settings-disabled-reason"),
    ("13t", "settings-toggle-focus"),
    ("13i", "settings-distro-invalid"),
    ("13n", "settings-window-min"),
    ("13l", "settings-long-alias"),
    ("13l@min", "settings-long-alias-window-min"),
    ("13c", "settings-column-min"),
    ("14", "ssh-confirm"),
    ("15", "ssh-ready"),
    ("16", "ssh-fail-revoke"),
    ("16f", "ssh-setup-failed"),
    ("17", "settings-providers"),
    ("17@min", "settings-providers"),
    ("17@add", "settings-providers"),
    ("17@models", "settings-providers"),
    ("17@target", "settings-providers"),
    ("17@offline", "settings-providers"),
    ("19", "notices"),
    ("20", "budget"),
    ("21", "narrow"),
    ("22", "ssh-sign-in"),
    ("22k", "ssh-key-file"),
    ("23", "queued-arrives"),
    ("24", "destination"),
    ("25", "permission"),
    ("26", "mute-archive"),
    ("27", "agents-pill"),
    ("28", "agents-card"),
    ("29", "create-project"),
    ("29@browse", "create-project-browse"),
    ("29@filter", "create-project-browse-filter"),
    ("08@new-worktree", "new-worktree-based-on"),
    ("30", "bypass-confirm"),
    ("30a", "worker-mode-confirm"),
    ("31", "history-list"),
    ("32", "ssh-form"),
    ("32i", "ssh-form-invalid"),
    ("32p", "ssh-setup-progress"),
    ("33", "mute-dialog"),
    ("34", "wsl-stopped"),
    ("34s", "settings-wsl-off"),
    ("35", "sidebar-strip"),
    ("36", "sidebar-wide"),
    // cross-machine-projects: one repository on several machines is one project.
    ("projects-machines", "sidebar-project-machine"),
    ("projects-machines-worktrees", "sidebar-project-machine-worktree"),
    ("projects-strip", "sidebar-strip-projects"),
    ("projects-draft", "new-thread-machine"),
    ("36@usage-actions", "expanded-usage-actions"),
    ("discovery-baseline", "sidebar"),
    ("discovery-baseline@folders", "sidebar"),
    ("discovery-baseline@temp-actions", "sidebar"),
    ("discovery-baseline@paused", "sidebar"),
    ("discovery-baseline@legacy", "sidebar"),
    ("discovery-baseline@strip", "sidebar"),
    ("discovery-baseline@no-project", "sidebar"),
    ("discovery-baseline@min", "sidebar"),
    ("discovery-baseline@min-no-project", "sidebar"),
    ("discovery-baseline@control", "sidebar"),
    ("discovery-baseline@control-strip", "sidebar"),
    ("discovery-baseline@control-min", "sidebar"),
    ("discovery-baseline@control-no-project", "sidebar"),
    ("discovery", "sidebar"),
    ("discovery@projects", "sidebar"),
    ("discovery@sessions", "sidebar"),
    ("discovery@hover", "sidebar"),
    ("discovery@focus", "sidebar"),
    ("discovery@pressed", "sidebar"),
    ("discovery@more", "sidebar"),
    ("discovery@paused-menu", "sidebar"),
    ("discovery@one-of-forty", "sidebar"),
    ("discovery@long", "sidebar"),
    ("discovery@long-min-sidebar", "sidebar"),
    ("discovery@older", "sidebar"),
    ("discovery@older-error", "sidebar"),
    ("discovery@no-project", "sidebar"),
    ("discovery@ungrouped", "sidebar"),
    ("discovery@strip", "sidebar"),
    ("discovery@min", "sidebar"),
    ("discovery@min-aggregate-focus", "sidebar"),
    ("discovery@min-no-project", "sidebar"),
    ("37", "attach-uploading"),
    ("37@e-min", "attach-uploading"),
    ("37@e-pane", "attach-uploading"),
    ("38", "attach-unsupported"),
    ("38@attachment-scroll", "attachment-scroll"),
    ("38@e-min", "attach-unsupported"),
    ("38@e-pane", "attach-unsupported"),
    ("39", "attach-unknown"),
    ("39@large-paste", "attach-large-paste"),
    ("39@e-min", "attach-unknown"),
    ("39@e-pane", "attach-unknown"),
    ("40", "attach-drop"),
    ("40@e-min", "attach-drop"),
    ("40@e-pane", "attach-drop"),
    ("41", "context-menu"),
    ("41@keyboard", "context-menu-keyboard"),
    ("42", "delete-confirm"),
    ("43", "archive-confirm"),
    ("44", "unseen"),
    ("45", "ordering-menu"),
    ("46", "pill-relations"),
    ("47", "pill-workers"),
    ("48", "docked-narrow"),
    ("resources-card", "wsl-with-windows-host"),
    ("resources-pill", "wsl-with-windows-host"),
    ("resources-dock", "wsl-with-windows-host"),
    ("60", "pr-badges"),
    ("60@e-min", "pr-badges"),
    ("60@e-pane", "pr-badges"),
    ("61", "pr-more"),
    ("61@e-min", "pr-more"),
    ("61@e-pane", "pr-more"),
    ("62", "pr-menu"),
    ("62@e-min", "pr-menu"),
    ("62@e-pane", "pr-menu"),
    ("63", "pr-create"),
    ("49", "settings-window"),
    ("49@min", "settings-window"),
    ("49@hover", "settings-window"),
    ("49@focus", "settings-window"),
    ("49@language", "settings-window"),
    ("49@min-language", "settings-window"),
    ("49@fallback", "settings-window"),
    ("49@stale", "settings-window"),
    ("50", "fast-mode"),
    ("64", "commander"),
    ("64@min", "commander"),
    ("64@keyboard", "commander"),
    ("64@hover", "commander"),
    ("64@scrolled", "commander"),
    ("65", "commander-filtered"),
    ("65@empty", "commander-filtered"),
    ("66", "commander-model"),
    ("66@back-hover", "commander-model"),
    ("66@disabled", "commander-model"),
    ("67", "settings-keyboard"),
    ("67@min", "settings-keyboard"),
    ("67@column", "settings-keyboard"),
    ("67@capture", "settings-keyboard"),
    ("67@unbound", "settings-keyboard"),
    ("68", "settings-about"),
    ("68@min", "settings-about"),
    ("68@report", "settings-about"),
    ("68@offer", "settings-about"),
    ("68@ready", "settings-about"),
    ("68@retry", "settings-about"),
    ("68@pc-update", "settings-about"),
    ("68@diagnosis-error", "settings-about"),
    ("settings-skills", "settings-skills"),
    ("settings-skills@min", "settings-skills"),
    ("settings-skills@new", "settings-skills"),
    ("settings-skills@editor", "settings-skills"),
    ("settings-skills@long", "settings-skills"),
    ("settings-skills@remove", "settings-skills"),
    ("settings-skills@name-hover", "settings-skills"),
    ("settings-approvals", "settings-approvals"),
    ("settings-approvals@min", "settings-approvals"),
    ("settings-approvals@menu", "settings-approvals"),
    ("settings-approvals@focus", "settings-approvals"),
    ("settings-approvals@selected", "settings-approvals"),
    ("settings-approvals@stale", "settings-approvals"),
    ("settings-appearance", "settings-appearance"),
    ("settings-appearance@min", "settings-appearance"),
    ("settings-appearance@custom", "settings-appearance"),
    ("settings-appearance@theme-menu", "settings-appearance"),
    ("settings-appearance@font-menu", "settings-appearance"),
    ("settings-appearance@step-focus", "settings-appearance"),
    ("settings-appearance@limits", "settings-appearance"),
    ("settings-android", "settings-android"),
    ("settings-android@min", "settings-android"),
    ("settings-android@listening", "settings-android"),
    ("settings-android@focus", "settings-android"),
    ("settings-keyboard", "settings-keyboard-default"),
    ("settings-terminal", "settings-terminal"),
    ("settings-terminal@min", "settings-terminal"),
    ("settings-terminal@hover", "settings-terminal"),
    ("settings-terminal@focus", "settings-terminal"),
    ("settings-terminal@changed", "settings-terminal"),
    ("settings-notifications", "settings-notifications"),
    ("settings-notifications@min", "settings-notifications"),
    ("settings-notifications@hover", "settings-notifications"),
    ("settings-notifications@focus", "settings-notifications"),
    ("settings-notifications@menu", "settings-notifications"),
    ("settings-notifications@off", "settings-notifications"),
    ("settings-hubs", "settings-hubs"),
    ("settings-hubs@min", "settings-hubs"),
    ("settings-hubs@rename", "settings-hubs"),
    ("settings-hubs@remove", "settings-hubs"),
    ("settings-hubs@retire", "settings-hubs"),
    ("settings-hubs@retire-blocked", "settings-hubs"),
    ("settings-hubs@add", "settings-hubs"),
    ("settings-advanced", "settings-advanced"),
    ("settings-advanced@min", "settings-advanced"),
    ("settings-advanced@send", "settings-advanced"),
    ("settings-advanced@target", "settings-advanced"),
    ("settings-advanced@transfer", "settings-advanced"),
    ("settings-advanced@clear-cache", "settings-clear-cache"),
    ("settings-advanced@offer", "settings-advanced"),
    ("settings-advanced@ready", "settings-advanced"),
    ("settings-advanced@retry", "settings-advanced"),
    ("settings-advanced@wsl-error", "settings-advanced"),
    ("69", "rows-selected"),
    ("70", "selection-menu"),
    ("71", "bulk-archive-confirm"),
    // The window's own confirmations on the dialog host (stage 3 B).
    ("d-quit", "quit-confirm"),
    ("d-update-now", "update-now-confirm"),
    ("d-update-notice", "update-not-installed"),
    ("d-paste", "terminal-paste"),
    ("d-open-address", "open-in-browser"),
    ("d-ultrafast", "ultrafast-consent"),
    ("d-page-alert", "page-alert"),
    ("d-page-confirm", "page-confirm"),
    ("d-page-prompt", "page-prompt"),
    ("d-rename", "rename"),
    // An integrator's dialog from a target's inbox (docs/16): its layout on the dialog host.
    ("d-inbox-table", "integrator-table"),
    ("d-inbox-inputs", "integrator-inputs"),
    ("d-inbox-image", "integrator-image"),
    ("d-inbox-nested", "integrator-nested"),
    ("d-inbox-many", "integrator-many-actions"),
    ("d-inbox-many@min", "integrator-many-actions-min"),
    ("d-inbox-many28", "integrator-28-actions"),
    ("d-inbox-many28@min", "integrator-28-actions-min"),
    ("d-inbox-long", "integrator-long-label"),
    ("d-inbox-long@min", "integrator-long-label-min"),
    ("72", "group-header-menu"),
    ("73", "bulk-archive-report"),
    ("74", "take-over-blocked"),
    ("75", "taken-over"),
    ("76", "message-markup"),
    ("76@e-min", "message-markup"),
    ("76@e-pane", "message-markup"),
    ("77", "message-markup-open"),
    ("77@e-min", "message-markup-open"),
    ("77@e-pane", "message-markup-open"),
    ("78", "move-dialog"),
    ("79", "move-dialog-placement"),
    ("80", "move-drag-valid"),
    ("81", "move-drag-other-machine"),
    ("82", "move-undo"),
    ("82@e-min", "move-undo"),
    ("82@e-pane", "move-undo"),
    ("83", "markdown-table"),
    ("84", "tool-open"),
    ("85", "silent-reasoning"),
    ("86@agent-ref", "inline-agent-reference"),
    ("86", "markdown-parity"),
    ("86@link-hover", "markdown-link-hover"),
    ("86@link-keyboard", "markdown-link-keyboard"),
    ("90", "agent-calls"),
    ("91", "agent-calls-open"),
    ("92", "subagents"),
    ("93", "subagents-open"),
    ("95", "harness-subagents"),
    ("96", "subagent-open"),
    ("100", "timeline"),
    ("100@e-min", "timeline"),
    ("100@e-pane", "timeline"),
    ("100@keyboard", "timeline"),
    ("100@group", "timeline"),
    ("100@group@e-min", "timeline"),
    ("100@group@e-pane", "timeline"),
    ("101", "worked-collapsed"),
    ("102", "worked-expanded"),
    // Hover and keyboard focus in a real scene, forced through the sheets' Interaction:
    // 102 with one step hovered and one focused; 02 with the card's primary focused; 08 with
    // the project menu open (the draft's caption selectors).
    ("102h", "worked-expanded-hover-focus"),
    ("02f", "orchestrator-card-focus"),
    // Menus open (forced), with the client's ids: the id is the file name's prefix.
    ("08@project", "new-thread-project-menu"),
    ("08@effort", "new-thread-effort-menu"),
    ("08@mode", "new-thread-mode-menu"),
    ("101@agents", "worked-agents-menu"),
    ("02@dock-menu", "orchestrator-dock-menu"),
    ("28@card-menu", "agents-card-menu"),
    ("36@usage", "sidebar-wide-usage"),
    ("36@usage-hover", "sidebar-wide-usage-hover"),
    ("103", "message-time"),
    ("source-hover", "message-source-hover"),
    ("source-expanded", "message-source-expanded"),
    ("103@e-min", "message-time"),
    ("103@e-pane", "message-time"),
    ("104", "worked-failed"),
    ("110", "rate-limits"),
    ("111", "rate-limits-tooltip"),
    ("112", "rate-limits-strip"),
    ("112@usage-actions", "compact-usage-actions"),
    ("120", "running-queue"),
    ("120@e-min", "running-queue"),
    ("120@e-pane", "running-queue"),
    // `!command` in the composer and its block in the transcript (P344, P346).
    ("140", "bang-composer"),
    ("140@e-min", "bang-composer"),
    ("140@e-pane", "bang-composer"),
    ("141", "bang-composer-running"),
    ("141@e-min", "bang-composer-running"),
    ("141@e-pane", "bang-composer-running"),
    ("142", "bang-left"),
    ("142@e-min", "bang-left"),
    ("142@e-pane", "bang-left"),
    ("143", "bang-block-running"),
    ("143@e-min", "bang-block-running"),
    ("143@e-pane", "bang-block-running"),
    ("143@process", "running-process"),
    ("144", "bang-block-done"),
    ("144@e-min", "bang-block-done"),
    ("144@e-pane", "bang-block-done"),
    ("130", "many-agents-pill"),
    ("131", "many-agents-card"),
    ("132", "many-agents-docked"),
    // 132 with one dock row hovered (forced).
    ("131h", "many-agents-card-hover"),
    ("132h", "many-agents-docked-hover"),
    ("133", "many-agents-alive-overflow"),
    // The budget line (P351, P352): both limits, which ran out, the time-limit menu.
    ("150", "budget-unlimited"),
    ("150@e-min", "budget-unlimited"),
    ("150@e-pane", "budget-unlimited"),
    ("151", "budget-limited"),
    ("151@e-min", "budget-limited"),
    ("151@e-pane", "budget-limited"),
    ("152", "budget-out-of-time"),
    ("152@e-min", "budget-out-of-time"),
    ("152@e-pane", "budget-out-of-time"),
    ("153", "budget-out-of-turns"),
    ("153@e-min", "budget-out-of-turns"),
    ("153@e-pane", "budget-out-of-turns"),
    ("154", "budget-menu-extend"),
    ("154@e-min", "budget-menu-extend"),
    ("154@e-pane", "budget-menu-extend"),
    ("155", "budget-menu-set"),
    ("155@e-min", "budget-menu-set"),
    ("155@e-pane", "budget-menu-set"),
    ("156", "budget-docked-out-of-time"),
    ("156@e-min", "budget-docked-out-of-time"),
    ("156@e-pane", "budget-docked-out-of-time"),
    // The side pane (docs/12-files.md#visual-design-of-the-side-pane): written as <theme>-<width>-<scene>.png.
    ("pane-wide-browser", "pane"),
    ("pane-wide-browser@hover", "pane"),
    ("pane-wide-browser@keyboard", "pane"),
    ("pane-wide-servers", "pane"),
    ("pane-wide-servers@hover", "pane"),
    ("pane-wide-servers@add", "pane"),
    ("pane-narrow-browser@overflow", "pane"),
    ("pane-wide-empty", "pane"),
    ("pane-wide-files", "pane"),
    ("pane-wide-files@selected", "pane"),
    ("pane-wide-files@keyboard", "pane"),
    ("pane-wide-files@git-hover", "pane"),
    ("pane-wide-diff", "pane"),
    ("pane-wide-diff@fold", "pane"),
    ("pane-wide-diff@expanded", "pane"),
    ("pane-wide-diff@side", "pane"),
    ("pane-wide-diff@menu-empty", "pane"),
    ("pane-wide-diff@menu-selection", "pane"),
    ("pane-wide-many-tabs", "pane"),
    ("pane-wide-full-chat", "pane"),
    ("pane-wide-full-browser", "pane"),
    ("pane-narrow-browser", "pane"),
    ("pane-narrow-servers", "pane"),
    ("pane-narrow-empty", "pane"),
    ("pane-narrow-files", "pane"),
    ("pane-narrow-diff", "pane"),
    ("pane-narrow-many-tabs", "pane"),
    ("pane-narrow-many-tabs@scroll", "pane"),
    ("pane-narrow-many-tabs@scroll-hover", "pane"),
    ("pane-narrow-full-chat", "pane"),
    ("pane-narrow-full-browser", "pane"),
    ("pane-docked-split", "pane"),
    ("pane-docked-full-chat", "pane"),
    // Terminals (docs/13-terminal.md), from the recorded fixtures in crates/hird-term/fixtures
    // at 69 × 28 cells, in the side pane at the pane-wide ratio; written as <theme>-<scene>.png.
    ("term-bash-prompt", "term"),
    ("term-vim", "term"),
    ("term-htop", "term"),
    ("term-powershell-prompt", "term"),
    ("term-selection", "term"),
    ("term-search", "term"),
    ("term-exited", "term"),
    ("term-vim-full", "term"),
    ("term-htop-full", "term"),
    // The terminal panel under the composer (P338).
    ("term-panel-open", "term"),
    ("term-panel-open@hover", "term"),
    ("term-panel-open@search", "term"),
    ("term-panel-open@paste", "term"),
    ("term-panel-maximised", "term"),
    ("term-panel-fullchat", "term"),
    ("term-panel-rename", "term"),
    ("worker-folded", "unresolved-workers"),
    ("worker-unfolded", "unresolved-workers"),
    ("worker-protected", "pending-worker"),
    ("worker-legacy", "review-counts"),
    ("worker-archive-review", "family-archive"),
    ("worker-archive-blocked", "family-archive"),
    ("worker-archive-restore", "family-archive"),
    ("worker-archive-result", "family-archive"),
    ("worker-delete-review", "family-delete"),
    ("worker-delete-blocked", "family-delete"),
    ("worker-delete-partial", "family-delete"),
    ("worker-delete-orphans", "family-delete"),
    ("worker-delete-kept", "family-delete"),
    // The state sheets (the UX plan's `ux-states`): the fixture of hird_core::design::sheet
    // at 1280 × 800 points and 100 %, with anchors; written as ux-states-<page>-<theme>.png.
    ("ux-states-rows", "ux-states"),
    ("ux-states-dock", "ux-states"),
    ("ux-states-controls", "ux-states"),
    ("ux-states-disclosure", "ux-states"),
    ("ux-states-icons", "ux-states"),
    ("ux-states-dialog", "ux-states"),
];

/// The state sheets' size and zoom.
const SHEET_SIZE: [f32; 2] = hird_core::design::sheet::SIZE;
const SHEET_ZOOM: f32 = 1.0;

/// Screen 21 is drawn at the smallest supported window: 960 × 720 points.
const NARROW_SIZE: [f32; 2] = [960.0, 720.0];

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small positive pixel sizes")]
fn crop(img: &ColorImage, w: f32, h: f32) -> ColorImage {
    let (w, h) = ((w as usize).min(img.size[0]), (h as usize).min(img.size[1]));
    let mut pixels = Vec::with_capacity(w * h);
    for y in 0..h {
        pixels.extend_from_slice(&img.pixels[y * img.size[0]..y * img.size[0] + w]);
    }
    ColorImage::new([w, h], pixels)
}

/// The side-pane scenes match the Android renderer's captures: 960 × 587 points at 150 %.
const PANE_SIZE: [f32; 2] = [960.0, 587.0];
const PANE_ZOOM: f32 = 1.5;
/// The docked Related agents panel needs a window wider than [`crate::shell::NARROW`].
const SETTINGS_NARROW_SIZE: [f32; 2] = [{
    use hird_core::design::{settings, shell, space};
    settings::NAV_WIDTH + 2.0 * space::XL + shell::COLUMN_MIN
}, 800.0];
const DOCKED_SIZE: [f32; 2] = [1280.0, 800.0];

const DEFAULT_ZOOM: f32 = 1.25;

/// Zero denotes an omitted `--zoom` so each fixture can retain its default scale.
static ZOOM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(crate) fn set_zoom(z: f32) {
    ZOOM.store(z.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

fn zoom_or(default: f32) -> f32 {
    match ZOOM.load(std::sync::atomic::Ordering::Relaxed) {
        0 => default,
        bits => f32::from_bits(bits),
    }
}

fn pane_fixture(id: &str) -> bool {
    (id.starts_with("pane-") && !id.starts_with("pane-docked")) || id.starts_with("term-")
}

fn scene_zoom(id: &str) -> f32 {
    if id.starts_with("project-icons-") {
        if id.ends_with("@2x") {2.0} else {1.0}
    } else if id.starts_with("ux-states-") {
        SHEET_ZOOM
    } else if pane_fixture(id) {
        zoom_or(PANE_ZOOM)
    } else {
        zoom_or(DEFAULT_ZOOM)
    }
}

fn shell_e_min(id: &str) -> bool {
    id.ends_with("@e-min") || id.ends_with("@e-pane")
}

pub(crate) fn scene_size(id: &str) -> Option<[f32; 2]> {
    if id.starts_with("project-icons-") {
        return Some(if id.contains("-strip") {[1200.,650.]} else if id.contains("-narrow") {[390.,800.]} else {[1200.,800.]});
    }
    if let Some(size) = id.strip_prefix("narrow-").and_then(|rest| rest.split('-').next()) {
        if let Some((width, height)) = size.split_once('x') {
            return Some([width.parse().ok()?, height.parse().ok()?]);
        }
        return Some([size.parse().ok()?, hird_core::design::shell::WINDOW_MIN_HEIGHT]);
    }
    if let Some((width, _)) = id.strip_prefix("feedback-").and_then(|id| id.split_once('-')) {
        let width: f32 = width.parse().ok()?;
        return Some([width, if width <= 960.0 { 600.0 } else { 900.0 }]);
    }
    if id.starts_with("tool-showcase") {
        return Some([1280.0, 800.0]);
    }
    if id.starts_with("ux-states-") {
        Some(SHEET_SIZE)
    } else if shell_e_min(id) || discovery::at_min(id) || id.ends_with("@min") || matches!(id, "49@min-language" | "13n" | "settings-skills@long") {
        Some(crate::DESKTOP_SPLIT_FIXTURE_SIZE)
    } else if matches!(id, "02@compact" | "02@compact-open" | "02@fit-tabs") {
        Some([crate::shell::NARROW, crate::DESKTOP_SPLIT_FIXTURE_SIZE[1]])
    } else if matches!(id, "13c" | "67@column") {
        Some(SETTINGS_NARROW_SIZE)
    } else if id == "21" {
        Some(NARROW_SIZE)
    } else if id.starts_with("pane-docked") {
        Some(DOCKED_SIZE)
    } else if pane_fixture(id) {
        Some(PANE_SIZE)
    } else {
        None
    }
}

fn waiting_for_diff(app: &HirdApp, id: &str) -> bool {
    // A dashboard waits for its page to load and draw the fixture (docs/19).
    if id.starts_with("dashboard") && id != "dashboard-access" && !crate::dashboard_ui::painted(app) {
        return true;
    }
    id.starts_with("pane-")
        && app.client.state.selected_thread()
            .and_then(|key| app.browsers.areas.get(key))
            .and_then(|area| area.tabs.iter().find(|tab| tab.id == area.active))
            .is_some_and(|tab| matches!(tab.work, Some(crate::file_pane::Work::Diff(_))))
}

/// The offscreen window's size in pixels: 1280 × 800 points at the shell's scale.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a small positive pixel size")]
pub(crate) fn window_px() -> [u32; 2] {
    let zoom = zoom_or(DEFAULT_ZOOM);
    [(DOCKED_SIZE[0] * zoom).round() as u32, (DOCKED_SIZE[1] * zoom).round() as u32]
}

const SETTLE_FRAMES: u32 = 14;

/// The run.
pub(crate) struct Shots {
    dir: PathBuf,
    jobs: Vec<(Cow<'static, str>, &'static str, bool)>,
    cur: usize,
    frame: u32,
    started: f64,
    waiting: bool,
    image: Arc<Mutex<Option<Arc<ColorImage>>>>,
    display_before_fixture: Option<crate::display::DisplayState>,
    theme: Option<hird_core::themes::Theme>,
    /// Files written.
    pub written: Vec<PathBuf>,
}

impl std::fmt::Debug for Shots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shots").field("cur", &self.cur).finish_non_exhaustive()
    }
}

impl Shots {
    pub(crate) fn new(dir: PathBuf, only: Option<&[String]>) -> Self {
        let mut jobs = Vec::new();
        let opt_in = if only.is_some() { OPT_IN_SCREENS } else { &[] };
        for (id, name) in SCREENS.iter().chain(opt_in) {
            if only.as_ref().is_some_and(|o| !o.iter().any(|x| x == id)) {
                continue;
            }
            jobs.push((Cow::Borrowed(*id), *name, true));
            jobs.push((Cow::Borrowed(*id), *name, false));
        }
        for id in only.into_iter().flatten() {
            if SCREENS.iter().any(|(known, _)| *known == id) {
                continue;
            }
            let base = id.strip_suffix("@e-min").or_else(|| id.strip_suffix("@e-pane")).or_else(|| id.strip_suffix("@e-wide-pane"));
            if let Some((_, name)) = base.and_then(|base| SCREENS.iter().find(|(known, _)| *known == base)) {
                jobs.push((Cow::Owned(id.clone()), *name, true));
                jobs.push((Cow::Owned(id.clone()), *name, false));
            }
        }
        crate::anchors::enable(true);
        Self { dir, jobs, cur: 0, frame: 0, started: 0.0, waiting: false, image: Arc::default(), display_before_fixture: None, theme: None, written: Vec::new() }
    }

    pub(crate) fn with_theme(mut self, theme: hird_core::themes::Theme) -> Self {
        self.jobs.retain(|(_, _, dark)| *dark);
        self.theme = Some(theme);
        self
    }

    #[cfg(feature = "wgpu")]
    pub(crate) fn offscreen_pixels(&self) -> [u32; 2] {
        let base = window_px();
        self.jobs.iter().filter(|(id, _, _)| id.starts_with("feedback-") || id.starts_with("narrow-") || id.starts_with("project-icons-"))
            .filter_map(|(id, _, _)| scene_size(id).map(|size| (id, size)))
            .fold(base, |target, (id, size)| {
                let scale = scene_zoom(id);
                [target[0].max((size[0] * scale).ceil() as u32), target[1].max((size[1] * scale).ceil() as u32)]
            })
    }

    #[cfg(feature = "wgpu")]
    pub(crate) fn viewport_override(&self) -> Option<egui::Vec2> {
        let id = self.jobs.get(self.cur)?.0.as_ref();
        (id.starts_with("pane-") || id.starts_with("term-") || id.starts_with("narrow-") || id.starts_with("feedback-") || id.starts_with("project-icons-") || matches!(id, "64@min" | "49@min-language" | "d-inbox-many@min" | "d-inbox-many28@min" | "d-inbox-long@min") || shell_e_min(id) || discovery::at_min(id))
            .then(|| scene_size(id).map(egui::Vec2::from)).flatten()
    }

    /// Advance; returns true when every screen is written.
    pub(crate) fn step(&mut self, app: &mut HirdApp, ctx: &egui::Context) -> bool {
        if self.cur >= self.jobs.len() {
            return true;
        }
        let (id, name, dark) = &self.jobs[self.cur];
        let (id, name, dark) = (id.as_ref(), *name, *dark);
        if self.waiting {
            let img = self.image.lock().ok().and_then(|mut g| g.take());
            if let Some(img) = img {
                let theme = if self.theme.is_some() { "custom" } else if dark { "dark" } else { "light" };
                let sheet = id.starts_with("ux-states-");
                let file = match id.strip_prefix("pane-").or_else(|| id.strip_prefix("term-")) {
                    Some(scene) => self.dir.join(format!("{theme}-{scene}.png")),
                    None if sheet => self.dir.join(format!("{id}-{theme}.png")),
                    None => self.dir.join(format!("{id}-{name}-{theme}.png")),
                };
                let img = if let Some([w, h]) = scene_size(id) {
                    let zoom = scene_zoom(id);
                    crop(&img, w * zoom, h * zoom)
                } else {
                    (*img).clone()
                };
                match write_png(&file, &img) {
                    Ok(()) => {
                        eprintln!("wrote {} ({}x{})", file.display(), img.size[0], img.size[1]);
                        self.written.push(file.clone());
                    }
                    Err(e) => eprintln!("could not write {}: {e}", file.display()),
                }
                // The anchors painted in the captured frame, beside the picture.
                let found = crate::anchors::snapshot(ctx);
                if !found.is_empty() {
                    let viewport = match app.ui.layout_size {
                        Some(sz) => [sz.x, sz.y],
                        None => [ctx.content_rect().width(), ctx.content_rect().height()],
                    };
                    let json = crate::anchors::to_json(id, theme, viewport, egui::Pos2::ZERO, &found, &crate::anchors::regions(ctx), &crate::anchors::foreground(ctx));
                    let path = file.with_extension("anchors.json");
                    match serde_json::to_string_pretty(&json).map_err(|e| e.to_string()).and_then(|t| std::fs::write(&path, t).map_err(|e| e.to_string())) {
                        Ok(()) => eprintln!("wrote {} ({} anchors)", path.display(), found.len()),
                        Err(e) => eprintln!("could not write {}: {e}", path.display()),
                    }
                }
                self.cur += 1;
                self.frame = 0;
                self.waiting = false;
            }
            ctx.request_repaint();
            return self.cur >= self.jobs.len();
        }
        if self.frame == 0 {
            if self.cur == 0 {
                eprintln!(
                    "native pixels per point {:?}, screen {:?}, monitor {:?}",
                    ctx.input(|i| i.viewport().native_pixels_per_point),
                    ctx.content_rect(),
                    ctx.input(|i| i.viewport().monitor_size)
                );
            }
            ctx.set_zoom_factor(scene_zoom(id));
            // Each screen starts from fresh widget memory (scroll positions from the screen
            // before must not carry over).
            ctx.data_mut(egui::util::IdTypeMap::clear);
            crate::anchors::clear(ctx);
            // Code blocks show their copy button as on hover.
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique(crate::markdown::FORCE_COPY_BUTTONS), true));
            // Scenes may depend on the theme (a terminal replays vim's light or dark colours).
            app.ui.theme = if dark { ThemeChoice::Dark } else { ThemeChoice::Light };
            if let Some(display) = self.display_before_fixture.take() {
                app.display = display;
            }
            if matches!(id, "49@fallback" | "49@stale") {
                self.display_before_fixture = Some(app.display.clone());
            }
            setup(app, id);
            // At 480 points only one decision row fits. Capture that row at the same
            // offset in both themes. The live keyboard fixtures let focus drive scrolling.
            if id == "narrow-720x480-notices" {
                app.ui.timeline.force_inset = Some(hird_core::history::Anchor { item: "f5".into(), offset: 258.0 });
            }
            // Forced hover and focus (scene variants) reach the painters through the context.
            let forced = app.ui.forced.clone();
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique(crate::ux::FORCED), forced));
            if matches!(id, "01e" | "01e@e-min" | "01e@e-pane") { ctx.data_mut(|d| d.insert_temp(egui::Id::unique(("approval-command", "f5")), true)); }
            if id == "todo-list-folded" { ctx.data_mut(|d| d.insert_temp(egui::Id::unique(("todo-list-collapsed", &threads::parser())), true)); }
            // This display cannot resize the window reliably, so screen 21 lays the shell out in
            // 960 × 720 points and the picture is cropped to it.
            app.ui.layout_size = scene_size(id).filter(|_| !matches!(id, "64@min" | "49@min-language" | "d-inbox-many@min" | "d-inbox-many28@min" | "d-inbox-long@min") && !shell_e_min(id) && !discovery::at_min(id)).map(egui::Vec2::from);
            app.ui.theme = scene_theme(id, if dark { ThemeChoice::Dark } else { ThemeChoice::Light });
            if let Some(theme) = &self.theme {
                let themes = Arc::make_mut(&mut app.ui.themes);
                themes.selected = theme.name.clone();
                themes.entries.insert(theme.name.clone(), theme.clone());
                app.ui.theme = ThemeChoice::Custom;
            }
            app.applied = None;
            self.started = ctx.input(|i| i.time);
        }
        self.frame += 1;
        // Wait for layout to settle and for popups and dialogs to finish fading in.
        if self.frame >= SETTLE_FRAMES && ctx.input(|i| i.time) - self.started > 0.6 && !waiting_for_diff(app, id) {
            let slot = self.image.clone();
            ctx.request_screenshot(move |img| {
                if let Ok(mut g) = slot.lock() {
                    *g = Some(img);
                }
            });
            self.waiting = true;
        }
        ctx.request_repaint();
        false
    }
}

/// Only the screenshot harness and headless window tests populate these workers.
pub(crate) fn worker_cascade_demo(app: &mut HirdApp, scene: &str) {
    use hird_core::ThreadKey;
    use hird_protocol::{Address, TargetId, ThreadState};

    let primary = threads::parser();
    let parent = threads::orchestrator();
    let legacy = [threads::users(), threads::billing(), threads::ci()];
    let pending = threads::index();
    let target = TargetId::new("devbox");
    let missing = Address::new(&target, &"old-parent".into());
    let group = hird_core::sidebar::unresolved_workers_id(Some(&target));
    app.ui.muted_open = false;
    app.ui.archived_open = false;
    app.ui.collapsed_groups.remove(&group);
    let state = &mut app.client.state;
    state.threads.retain(|key, _| key == &primary
        || (scene == "legacy" && key == &parent)
        || (scene != "legacy" && legacy.contains(key))
        || (scene == "protected" && key == &pending));
    if let Some(row) = state.threads.get_mut(&primary) {
        row.summary.spawned_by = None;
    }
    if scene == "legacy" {
        let template = state.summary(&parent).expect("the demo parent").clone();
        let archived = &mut state.threads.get_mut(&parent).expect("the demo parent").summary;
        archived.title = "Archived migration coordinator".into();
        archived.archived = true;
        archived.state = ThreadState::Idle;
        archived.turn_active = None;
        for (prefix, count, ancestry) in [
            ("Archived migration worker", 52, parent.address()),
            ("Imported maintenance worker", 25, missing),
        ] {
            for i in 1..=count {
                let id = format!("{prefix}-{i}").replace(' ', "-").to_lowercase();
                let key = ThreadKey::new(target.clone(), id.as_str());
                let mut summary = template.clone();
                summary.id = key.thread;
                summary.title = format!("{prefix} {i}");
                summary.spawned_by = Some(ancestry.clone());
                summary.state = ThreadState::Idle;
                summary.turn_active = None;
                summary.reports_to_parent = None;
                summary.children = 0;
                summary.archived = false;
                state.upsert_summary(&target, summary);
            }
        }
        app.ui.panel = PanelMode::Docked;
        app.open(&parent, None);
        return;
    }
    for (index, (key, title)) in legacy.iter().zip([
        "Update user settings",
        "Review billing retries",
        "Clean up the CI job",
    ]).enumerate() {
        let summary = &mut state.threads.get_mut(key).expect("demo worker").summary;
        summary.title = title.into();
        summary.spawned_by = Some(missing.clone());
        summary.state = ThreadState::Idle;
        summary.turn_active = None;
        summary.reports_to_parent = None;
        summary.archived = index == 2;
        state.hints.remove(key);
        let view = state.view.entry(key.clone()).or_default();
        view.muted = index == 1;
        view.dismissed = false;
    }
    if scene == "unfolded" {
        app.ui.collapsed_groups.insert(group);
    }
    if scene == "protected" {
        let summary = &mut state.threads.get_mut(&pending).expect("demo approval").summary;
        summary.spawned_by = Some(missing);
        summary.archived = true;
        state.view.entry(pending.clone()).or_default().muted = true;
        app.open(&pending, None);
    } else {
        app.open(&primary, None);
    }
}

fn compaction_fixture(app: &mut HirdApp, scene: &str) {
    use serde_json::json;
    use hird_protocol::{AgentMessageItem, InputPart, Item, ItemBody, ItemStatus, UserMessageItem};

    setup(app, "03");
    let key = threads::billing();
    let make = |id: &str, turn: &str, body| Item {
        id: id.into(), turn_id: turn.into(), status: ItemStatus::Completed,
        started_at: None, completed_at: None, body,
    };
    let user = |text| ItemBody::UserMessage(UserMessageItem { parts: vec![InputPart::text(text)], op_id: None, sent_from: None });
    let prose = |text: &str| ItemBody::AgentMessage(AgentMessageItem { text: text.into() });
    let wire = |value| serde_json::from_value(value).expect("fixture item body");
    let boundary = || wire(json!({"kind":"notice","noticeKind":"compaction","text":"Context compacted"}));
    let mut between = make("compact-between", "c1", boundary());
    between.completed_at = Some(hird_core::time::timestamp(STORY_NOW - 120));
    let mut items = vec![
        make("c-prompt-1", "c1", user("Check whether billing retries preserve the request ID.")),
        make("c-status", "c1", wire(json!({"kind":"notice","noticeKind":"info","text":"Switched to review mode"}))),
        make("c-empty", "c1", wire(json!({"kind":"toolCall","tool":"mcp","title":"Checked billing configuration"}))),
        make("c-answer-1", "c1", prose("The existing retry keeps the same request ID.")),
        between,
        make("c-prompt-2", "c2", user("Add a test that exercises the second attempt.")),
        make("c-output", "c2", wire(json!({"kind":"toolCall","tool":"command","title":"cargo test billing_retry","output":"1 passed"}))),
        make("compact-mid", "c2", boundary()),
        make("c-output-2", "c2", wire(json!({"kind":"toolCall","tool":"command","title":"cargo fmt --check","output":"Formatting is clean"}))),
        make("c-answer-2", "c2", prose("The test exercises both attempts and confirms the same request ID.")),
    ];
    if scene.ends_with("@steps") {
        items.truncate(5);
    }
    if scene.starts_with("feedback-1280") || scene.ends_with("@steps") {
        app.ui.worked.toggle(&key, &"c1".into());
    }
    let transcript = app.client.state.transcripts.get_mut(&key).expect("billing fixture");
    transcript.replace_all(items, transcript.revision + 1);
    transcript.prompts = None;
    for id in ["c-status", "c-empty", "compact-between", "compact-mid"] {
        app.ui.expansion.lines.insert((key.clone(), id.into()));
    }
    app.ui.scroll_to = None;
    app.ui.scroll_end = true;
    app.ui.layout_size = scene_size(scene).map(Into::into);
    app.ui.timeline.force_hover = scene.ends_with("@hover").then_some(1);
}

fn spawn_fixture(app: &mut HirdApp, id: &str) {
    use serde_json::json;
    setup(app, "90");
    let codex = threads::orchestrator();
    let claude = threads::billing();
    let (parent, child, wrapped) = if id.ends_with("from-codex") { (codex, claude, true) } else { (claude, threads::fix(), false) };
    app.open(&parent, None);
    let instance = app.client.state.summary(&child).unwrap().instance.as_str();
    let target = app.client.state.target_name(&child.target);
    let task = "Check the API migration and report what still needs review.";
    let title = "Review the migration";
    let mut args = json!({"title": title, "text": task, "target": target});
    if !id.ends_with("unresolved") {
        args["instance"] = json!(instance);
    }
    let input = if wrapped {
        json!({"server":"hird","tool":"spawn_thread","arguments":args})
    } else {
        args["name"] = json!("mcp__hird__spawn_thread");
        args
    };
    let item: hird_protocol::Item = serde_json::from_value(json!({
        "id":"feedback-spawn","turnId":"feedback-spawn","status":"inProgress","kind":"toolCall",
        "tool":"mcp","title":"Starting a thread","input":input,
        "agentCall":{"kind":"spawn","target":target,"title":title,"text":task},
    })).expect("live-shaped spawn call");
    let transcript = app.client.state.transcripts.get_mut(&parent).expect("parent fixture");
    transcript.replace_all(vec![item], transcript.revision + 1);
    transcript.prompts = None;
    app.ui.expansion.toggle_line(&parent, &"feedback-spawn".into());
    app.ui.scroll_to = None;
    app.ui.scroll_end = true;
    app.ui.layout_size = scene_size(id).map(Into::into);
}

pub(crate) fn scene_theme(id: &str, default: ThemeChoice) -> ThemeChoice {
    if id == "settings-appearance@custom" { ThemeChoice::Custom } else { default }
}

pub(crate) fn wake_schedule_item(state: &str, at: i64) -> hird_protocol::Item {
    serde_json::from_value(serde_json::json!({
        "id": "wake-schedule:fixture", "turnId": "wake-request", "status": "completed",
        "kind": "notice", "noticeKind": "info", "text": "Wake schedule",
        "startedAt": hird_core::time::timestamp(at),
        "details": { "type": "wakeSchedule", "scheduleId": "fixture", "state": state, "total": 3 },
    })).expect("wake schedule fixture")
}

pub(crate) fn wake_delivery_item(at: i64) -> hird_protocol::Item {
    serde_json::from_value(serde_json::json!({
        "id": "m_wake_fixture_3", "turnId": "wake-delivery", "status": "completed",
        "startedAt": hird_core::time::timestamp(at),
        "kind": "notice", "noticeKind": "wake", "text": "HIRD: Scheduled wake 1 of 3 requested by this thread.",
        "details": { "type": "wakeDelivery", "scheduleId": "fixture", "ordinal": 1, "total": 3 },
    })).expect("wake delivery fixture")
}

fn wake_fixture(app: &mut HirdApp, scene: &str) {
    use hird_core::time::{secs, timestamp};
    let key = app.client.state.selected_thread().cloned().expect("open demo thread");
    let due = secs(&"2026-11-20T16:42:00Z".into()).unwrap();
    app.zone = hird_core::time::Zone::new(0);
    app.clock = crate::app::Clock::Story { base: due - 600, frozen: true };
    let active = matches!(scene, "wake-active" | "wake-divider");
    app.client.state.hub.thread_wake = true;
    let summary = &mut app.client.state.threads.get_mut(&key).unwrap().summary;
    if let Some(commands) = &mut summary.running_commands {
        for command in commands {
            command.observed_at = timestamp(due - 618);
        }
    }
    summary.wake = active.then(|| hird_protocol::ThreadWake {
        id: "fixture".into(), remaining: if scene == "wake-divider" { 2 } else { 3 }, total: 3,
        queued: false, next_fire_at: (scene != "wake-divider").then(|| timestamp(due)), reason: None,
    });
    let item = |id, turn, body: serde_json::Value| {
        let mut item = serde_json::json!({
            "id": id, "turnId": turn, "status": "completed",
            "startedAt": timestamp(if turn == "wake-request" { due - 600 } else { due }),
        });
        item.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        serde_json::from_value(item).expect("wake screenshot transcript item")
    };
    let mut items = vec![
        item("wake-user", "wake-request", serde_json::json!({
            "kind": "userMessage", "parts": [{ "type": "text", "text": "Check the rollout every ten minutes. Three checks should be enough." }],
        })),
        item("wake-tool", "wake-request", serde_json::json!({
            "kind": "toolCall", "tool": "mcp", "title": "hird.wake_me_in",
            "input": { "duration": 600, "quantity": 3 },
            "output": "HIRD scheduled 3 wakes.\nWake schedule ID: fixture",
        })),
        wake_schedule_item(if active { "active" } else { "finished" }, due - 600),
        item("wake-reply", "wake-request", serde_json::json!({
            "kind": "agentMessage", "text": "I’ll check the deployment health and report any errors.",
        })),
    ];
    if scene.starts_with("wake-divider") {
        let mut delivery = wake_delivery_item(due);
        if scene == "wake-divider-static" {
            if let hird_protocol::ItemBody::Notice(notice) = &mut delivery.body {
                notice.details = None;
            }
            delivery.id = "m_wake_unavailable_3".into();
        }
        items.extend([
            delivery,
            item("wake-report", "wake-delivery", serde_json::json!({
                "kind": "agentMessage", "text": "The first check passed. All instances are healthy and the error rate is steady.",
            })),
        ]);
    }
    let transcript = app.client.state.transcripts.get_mut(&key).expect("demo transcript");
    transcript.replace_all(items, transcript.revision + 1);
    transcript.active_turn = None;
    app.ui.scroll_to = None;
    app.ui.scroll_end = true;
}

pub(crate) fn setup(app: &mut HirdApp, id: &str) {
    if let Some(variant) = id.strip_prefix("dashboard") {
        // docs/19: thread 03 as a dashboard thread showing the renderer's fixture.
        setup(app, "03");
        let key = app.client.state.selected_thread().expect("a thread").clone();
        if let Some(rec) = app.client.state.threads.get_mut(&key) {
            rec.summary.surface = Some(hird_protocol::ThreadSurface::Dashboard);
        }
        let mut view = hird_core::dashboards::DashboardView::loading(key.clone());
        #[cfg(feature = "preview")]
        {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
            let mut snapshot = crate::dashboard::fixture_snapshot(&key, now);
            match variant {
                "-empty" => { snapshot.spec = None; snapshot.values.clear(); }
                "-settled" => snapshot.published = false,
                _ => {}
            }
            view.apply_snapshot(snapshot);
        }
        app.client.state.dashboard = Some(view);
        #[cfg(feature = "preview")]
        { app.dashboards.page = None; }
        app.dashboards.set_mode(&app.client.state, &key, crate::dashboard::Mode::Dashboard);
        app.dashboards.panel = (variant == "-access").then_some(crate::dashboard::Panel::Access);
        return;
    }
    if matches!(id, "resources-card" | "resources-dock" | "resources-pill") {
        setup(app, match id { "resources-card" => "28", "resources-pill" => "27", _ => "48" });
        use hird_protocol::attach::{TargetTransport, WslTransport, WindowsInteropTransport};
        let key = app.client.state.selected_thread().expect("fleet thread").clone();
        let guest = app.client.state.targets.iter_mut().find(|t|t.entry.id == key.target).expect("fleet target");
        guest.entry.transport = TargetTransport::Wsl(WslTransport { distro: "Ubuntu".into(), user: None });
        guest.entry.name = "WSL · Ubuntu".into();
        let sample = |platform, kind, cpu, ram, path: &str, free| {
            let gib = 1u64 << 30;
            let mut volumes = vec![hird_protocol::TelemetryVolume {paths:vec![path.to_owned()], total:512*gib, available:free*gib}];
            if path == "/" {volumes.push(hird_protocol::TelemetryVolume {paths:vec!["/boot".into()],total:2*gib,available:gib});}
            Some((std::time::Instant::now(),hird_protocol::TargetTelemetry {
                platform:Some(String::from(platform)), sampled_at:0, cpu_kind:String::from(kind), cpu_pressure:Some(cpu),
                disk_pressure:Some(12.0), disk_kind:Some(if platform == "windows" { "busyEstimate" } else { "psi" }.into()),
                memory_total:Some(32*gib), memory_used:Some(ram*gib), volumes,
            }))
        };
        guest.telemetry = sample("wsl","psi",0.0,8,"/",35);
        let mut host = guest.entry.clone();
        host.id = "fixture-windows".into();
        host.name = "Windows · Host".into();
        host.transport = TargetTransport::WindowsInterop(WindowsInteropTransport {exe:"hird.exe".into()});
        let mut host = hird_core::state::TargetRecord::new(host);
        host.telemetry = sample("windows","queueEstimate",12.0,20,"C:",120);
        app.client.state.targets.push(host);
        return;
    }
    if let Some(icon_scene)=id.strip_prefix("project-icons-") {
        let scene=icon_scene.trim_end_matches("@2x");
        setup(app,if scene=="strip" {"35"} else {"03"});
        app.ui.strip_hover_key=None;
        if scene.starts_with("settings") {
            app.ui.settings=true;
            app.ui.settings_page=Page::Projects;
        }
        crate::project_icons::demo_fixture(app);
        if matches!(scene,"settings-browser"|"settings-dialog"){crate::settings::projects::demo_icon_dialog(app,scene=="settings-browser");}
        return;
    }
    if id == "schedule-run" {
        setup(app, "03");
        schedules_fixture(app, false);
        app.ui.sidebar_tab = hird_core::schedules::SidebarTab::Threads;
        // A listed thread; its machine keeps the same schedules, so its row names one.
        let k = threads::ci();
        if let Some(list) = app.client.state.schedules.values().next().cloned() {
            app.client.state.schedules.insert(k.target.clone(), list);
        }
        if let Some(h) = app.demo.clone() {
            h.schedule_run(&k, "sch-1", "Started by schedule · Weekdays 08:00");
            h.drain();
        }
        app.pump_demo();
        if let Some(r) = app.client.state.threads.get_mut(&k) {
            r.summary.schedule = Some(hird_protocol::ScheduleId::new("sch-1"));
        }
        app.open(&k, None);
        app.ui.scroll_end = true;
        return;
    }
    if id == "schedules-strip" {
        setup(app, "03");
        schedules_fixture(app, false);
        app.ui.sidebar.collapsed = true;
        return;
    }
    if id == "schedule-proposal" {
        setup(app, "03");
        proposal_fixture(app);
        return;
    }
    if matches!(id, "schedules-list" | "schedules-draft") {
        setup(app, "03");
        schedules_fixture(app, id == "schedules-draft");
        return;
    }
    if id == "target-browser-agent" {
        setup(app, "03");
        target_browser_fixture(app, false, "http://localhost:3000/customers?agent=1");
        // Show the cast itself: the agent band and the cursor the client draws (P735).
        let key = app.client.state.selected_thread().expect("a thread").clone();
        let tab = app.browsers.areas.get(&key).and_then(|a| a.tabs.iter().rev().find(|t| matches!(t.kind, crate::file_pane::TabKind::TargetBrowser(_))).map(|t| t.id));
        if let (Some(area), Some(tab)) = (app.browsers.areas.get_mut(&key), tab) {
            area.active = tab;
            area.chat = false;
        }
        app.browsers.fit_window(&key, true, crate::preview_controller::ViewFocus::Pane);
        return;
    }
    if id.starts_with("tags-") {
        // Thread tags: one list for the hub, put on a few fleet threads.
        setup(app, "03");
        tags_fixture(app);
        match id {
            "tags-grouped" => app.ui.grouping.set(hird_core::sidebar::Level::Tag, true),
            "tags-dialog" => app.ui.tags = hird_core::tags::TagsDialog::new(&app.client.state, &[threads::billing()]),
            "tags-dialog-filter" => {
                app.ui.tags = hird_core::tags::TagsDialog::new(&app.client.state, &[threads::billing()]).map(|mut d| {
                    d.query = "re".into();
                    d
                });
            }
            "tags-settings" => {
                app.ui.settings = true;
                app.ui.settings_page = Page::Tags;
            }
            _ => {}
        }
        return;
    }
    if matches!(id, "target-browser-tab" | "target-browser-settings") {
        setup(app, "03");
        target_browser_fixture(app, id == "target-browser-settings", "http://localhost:3000/customers");
        return;
    }
    if id == "target-browser-suggest" {
        // P737: the user typed "dev" in a new target tab's address field.
        setup(app, "03");
        target_browser_fixture(app, false, "http://localhost:3000/customers");
        let key = app.client.state.selected_thread().expect("a thread").clone();
        let tab = app.browsers.target_new_tab(&key);
        app.preview_ui.focus_address = Some(tab);
        app.preview_ui.target.type_address(tab, "dev");
        let now = std::time::Instant::now();
        app.client.target_suggest_edit(&key, "", "dev", now);
        app.client.target_suggest_poll(now + std::time::Duration::from_secs(1));
        for _ in 0..3 {
            if let Some(h) = &app.demo { h.drain(); }
            app.pump_demo();
        }
        return;
    }
    if id == "clone-permission" || id == "clone-card" {
        // cross-machine-projects: the permission prompt asks to clone hird onto gpu-box (no
        // projects folder there yet), and a clone onto devbox is being sent.
        setup(app, "03");
        if let Some(h) = app.demo.clone() {
            h.play(Scene::CloneOntoMachine);
            h.drain();
        }
        app.pump_demo();
        app.open(&threads::orchestrator(), None);
        app.ui.scroll_to = Some(if id == "clone-card" { "c3" } else { "request:r-clone" }.into());
        app.ui.scroll_end = false;
        return;
    }
    if id == "clone-projects-folder" {
        // Settings → Targets: each connected target's projects folder.
        setup(app, "03");
        app.ui.settings = true;
        app.ui.settings_page = Page::Targets;
        for t in &mut app.client.state.targets {
            let d = t.entry.state.daemon.get_or_insert_with(|| hird_protocol::attach::DaemonSummary {
                build: "demo".to_owned(), older: false, schema_hash_matches: true, can_update: false, port_forward: false,
                file_view: false, file_bytes: false, terminal: false, budget_time_limit: false, worktrees: true,
                target_browser: false, target_browser_suggest: false, worktree_base: true, schedules: false,
                schedule_forge_events: false, dashboards: false, remote_desktop: false, project_clone: true, projects_folder: true, tailnet_enroll: false,
                terminal_unavailable_reason: None,
            });
            d.projects_folder = true;
        }
        app.client.state.projects_folders.insert("devbox".into(), Some("~/src".into()));
        app.client.state.projects_folders.insert("local".into(), None);
        return;
    }
    if id == "browser-permission" {
        setup(app, "03");
        browser_permission_fixture(app);
        app.ui.scroll_to = Some("request:bp-demo".into());
        app.ui.scroll_end = false;
        return;
    }
    if matches!(id, "wake-active" | "wake-ended" | "wake-divider" | "wake-divider-ended" | "wake-divider-static") {
        setup(app, if id == "wake-active" { "143@process" } else { "03" });
        wake_fixture(app, id);
        return;
    }
    if matches!(id, "36@usage-actions" | "112@usage-actions") {
        let (base, _) = id.split_once('@').expect("footer action fixture");
        setup(app, base);
        if let Some(target) = app.client.state.targets.iter_mut().find(|target| target.entry.enabled && target.connected()) {
            target.entry.state.daemon = Some(hird_protocol::attach::DaemonSummary {
                build: "0.1.0+1".into(),
                older: true,
                schema_hash_matches: true,
                can_update: false,
                port_forward: false,
                file_view: false, file_bytes: false,
                terminal: false,
                budget_time_limit: false,
                project_clone: false, projects_folder: false,
                worktrees: false, target_browser: false, target_browser_suggest: false,
                worktree_base: false, schedules: false, schedule_forge_events: false, dashboards: false,
            remote_desktop: false, tailnet_enroll: false,
                terminal_unavailable_reason: None,
            });
        }
        app.ui.limits_tip_force = Some("usage".into());
        return;
    }
    if id.starts_with("feedback-1280-spawn-") {
        spawn_fixture(app, id);
        return;
    }
    if let Some((_, variant)) = id.strip_prefix("narrow-").and_then(|rest| rest.split_once('-')) {
        let base = match variant {
            "browser" | "browser-update" => "pane-wide-browser",
            "files" | "chat" => "pane-wide-files",
            "many-tabs" => "pane-narrow-many-tabs",
            "large-paste" => "39@large-paste",
            "approval" => "01",
            "takeover" => "74",
            "providers" => "17",
            "usage" | "usage-empty" | "usage-one" => "111@e-min",
            "commander" => "64",
            "budget" | "details" => "20",
            "command" => "144",
            "terminal" => "term-panel-open",
            "attachments" => "38@attachment-scroll",
            "notices" => "19",
            "question" => "05@choices",
            "dialog" => "d-inbox-long",
            "settings-keys" => "67",
            "settings-targets" => "13",
            "settings-pages" | "settings-update" => "49",
            "welcome-update" => "07",
            _ => "02",
        };
        setup(app, base);
        // Keep the same compact rail and hub, varying only its usage entries.
        match variant {
            "usage-empty" => app.client.state.rate_limits.accounts.clear(),
            "usage-one" => app.client.state.rate_limits.accounts.truncate(1),
            _ => {}
        }
        app.ui.layout_size = scene_size(id).map(Into::into);
        if variant == "settings-pages" {
            app.ui.menu = Some(Menu::SettingsPages);
        }
        if let Some(key) = app.client.state.selected_thread().cloned() {
            if variant == "agents" {
                app.ui.compact_agents_open = Some(key.clone());
            }
            let narrow = app.ui.layout_size.is_some_and(|size| hird_core::shell_layout::one_view(size.x));
            if matches!(variant, "browser" | "browser-update" | "files" | "many-tabs") {
                app.browsers.fit_window(&key, narrow, crate::preview_controller::ViewFocus::Pane);
            } else if matches!(variant, "budget" | "details") {
                if variant == "details" {
                    app.ui.forced.insert("thread.details".into(), hird_core::design::Interaction { open: true, ..Default::default() });
                }
                if let Some(budget) = app.client.state.budgets.get_mut(&key.address()) {
                    budget.held = Some(0);
                }
                if let Some(thread) = app.client.state.threads.get_mut(&key) {
                    thread.summary.worktree = None;
                    thread.summary.branch = Some("feature/orchestration-budget-review".into());
                }
            } else if variant == "terminal" && let Some(panel) = app.browsers.terms.panel(&key) {
                app.browsers.terms.focus = Some(panel.active);
            }
        }
        if id.ends_with("-drawer") {
            let ctx = app.ctx.clone();
            crate::sidebar::search(app, &ctx, None);
        } else if ["-update", "-progress", "-ready", "-caption"].iter().any(|suffix| id.ends_with(suffix)) {
            // An offered app update in these scenes is independent of the demo hub's build.
            app.client.state.hub.build = None;
            demo_update_caption(app, if id.ends_with("-ready") { "@ready" } else { "" });
            if id.ends_with("-progress")
                && let crate::updater::Phase::Available(found) = app.updater.phase.clone()
            {
                app.updater.phase = crate::updater::Phase::Downloading {
                    source: crate::updater::DownloadSource::Latest(found), done: 35, total: 100,
                };
            }
        }
        return;
    }
    if id == "03@from" {
        setup(app, "03");
        let worker = threads::billing();
        app.ui.expansion.toggle_file(&worker, &"b3".into(), 0);
        app.ui.scroll_to = Some("b1".into());
        app.ui.scroll_end = false;
        return;
    }

    if id == "86@agent-ref" {
        setup(app, "86");
        let worker = threads::billing();
        let named = hird_core::ThreadKey::new(worker.target.clone(), "hird-01234567-89ab-cdef-0123-456789abcdef");
        if let Some(mut summary) = app.client.state.summary(&worker).cloned() {
            summary.id = named.thread.clone();
            app.client.state.upsert_summary(&named.target, summary);
        }
        let item_id = hird_protocol::ItemId::from("u5");
        if let Some(transcript) = app.client.state.transcripts.get_mut(&threads::users())
            && let Some(mut item) = transcript.item(&item_id).cloned()
            && let hird_protocol::ItemBody::AgentMessage(message) = &mut item.body
        {
            message.text = format!("Check {} for the migration results.

{}", named.address(), message.text);
            transcript.upsert(item, transcript.revision + 1);
        }
        return;
    }

    if matches!(id, "feedback-1280-code-prose" | "feedback-1280-code-languages" | "feedback-1280-glyphs") {
        use hird_protocol::{AgentMessageItem, InputPart, Item, ItemBody, ItemStatus, UserMessageItem};
        setup(app, "03");
        let key = threads::billing();
        let body = if id.ends_with("prose") {
            ItemBody::UserMessage(UserMessageItem { parts: vec![InputPart::text(concat!(
                "```quote\nAções do aviso de budget (Edit budget, Review turn usage, padrão em Settings)\n",
                "Construção\nNão iniciou (spec aprovada)\nDesktop aceitar hub mais velho\n",
                "Construção\nNão iniciou (spec aprovada)\nÍcones de projeto + Settings → Projects\n",
                "Construção\nNão iniciou (spec aprovada)\nAba Housekeeping\nConstrução\nNão iniciou (spec aprovada)\n```",
            ))], op_id: None, sent_from: None })
        } else if id.ends_with("glyphs") {
            ItemBody::AgentMessage(AgentMessageItem { text: concat!(
                "| Stage | Status |\n| --- | --- |\n",
                "| **Review** | ✅ Approved · Cancel→Delete |\n",
                "| **Deploy** | ❌ Pending · Recheck↗ |\n\n",
                "**Bold checks ✓ ✗ ✅ ❌ · arrows ← ↑ → ↓ ↔ ↗**\n\n",
                "Math ≥ ≤ ≠ ± ∑ · ‘single’ and “double” · • ◦ ▪\n\n",
                "Emoji 🚀 🎉 😀 🤔 👍 📎 🧪 🔧 🤖 💡 🔥 ✨\n\n",
                "```text\n┌────┬────┐\n│ ✓  │ ✅ │\n└────┴────┘\nCancel→Delete ≥ ≤ ≠ ±\n```",
            ).into() })
        } else {
            ItemBody::AgentMessage(AgentMessageItem { text: concat!(
                "```rust\nlet Ações = \"construção\";\n```\n\n",
                "```ts\nconst Construção = 'Ações';\n```\n\n",
                "```bash\necho \"Não iniciou\" # revisão\n```\n\n",
                "```\nAções Construção Não\n```",
            ).into() })
        };
        let transcript = app.client.state.transcripts.get_mut(&key).expect("billing fixture");
        transcript.replace_all(vec![Item {
            id: "feedback-code".into(), turn_id: "feedback-code".into(), status: ItemStatus::Completed,
            started_at: None, completed_at: None, body,
        }], transcript.revision + 1);
        transcript.prompts = None;
        app.ui.scroll_to = None;
        app.ui.scroll_end = true;
        app.ui.layout_size = scene_size(id).map(Into::into);
        return;
    }
    if id.contains("-composer-fence") {
        setup(app, "03");
        let key = threads::billing();
        let text = if id.ends_with("-long") {
            "```txt\nOne\nTwo\nThree\nFour\nFive\nSix\nSeven\n```"
        } else {
            "```\n\nisso pode ficar para outra entrega"
        };
        app.client.state.drafts.entry(key).or_default().text = text.into();
        app.ui.focus_composer = true;
        app.ui.layout_size = scene_size(id).map(Into::into);
        return;
    }
    if id == "feedback-1280-send-ready" {
        setup(app, "03");
        let key = threads::billing();
        app.ui.scroll_to = None;
        app.ui.scroll_end = true;
        app.client.state.drafts.entry(key).or_default().text = "Run the billing integration tests.".into();
        app.ui.layout_size = scene_size(id).map(Into::into);
        return;
    }
    if id == "feedback-1280-live-pill" {
        setup(app, "02");
        live_pill_notifications(app);
        app.ui.layout_size = scene_size(id).map(Into::into);
        return;
    }
    if matches!(id, "feedback-960-compaction" | "feedback-1280-compaction" | "feedback-960-compaction@hover" | "feedback-960-compaction@steps") {
        compaction_fixture(app, id);
        return;
    }
    if let Some((_, case)) = id.strip_prefix("feedback-").and_then(|scene| scene.split_once('-')) {
        if matches!(case, "jump-reading" | "jump-running") {
            setup(app, if case == "jump-running" { "143@process" } else { "03" });
            let key = app.client.state.selected_thread().cloned().expect("jump fixture thread");
            let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
            let lines = (1..=120).map(|line| format!("{line:02}. Read the current integration notes before adding the next change.  \n")).collect::<String>();
            let item = hird_protocol::Item {
                id: "jump-prose".into(), turn_id: "jump-prose".into(), status: hird_protocol::ItemStatus::Completed,
                started_at: None, completed_at: None,
                body: hird_protocol::ItemBody::AgentMessage(hird_protocol::AgentMessageItem { text: lines }),
            };
            transcript.replace_all(vec![item], transcript.revision + 1);
            transcript.prompts = None;
            app.ui.scroll_to = None;
            app.ui.scroll_end = false;
            app.ui.timeline.force_inset = Some(hird_core::history::Anchor { item: "jump-prose".into(), offset: 137.0 });
            app.ui.layout_size = scene_size(id).map(Into::into);
            return;
        }
        let base = match case {
            "request" => "25@budget",
            "markup" => "76",
            "jump" => "90",
            "dock" => "02",
            "pane" => "02@e-pane",
            _ => unreachable!("feedback fixture {case}"),
        };
        setup(app, base);
        app.ui.layout_size = scene_size(id).map(Into::into);
        if case == "dock" {
            app.ui.panel = PanelMode::Docked;
        } else if case != "pane" {
            app.ui.panel = PanelMode::Pill;
            app.ui.chat_width = hird_core::shell_layout::ChatWidth::Full;
        }
        return;
    }
    let pane = id.ends_with("@e-pane") || id.ends_with("@e-wide-pane");
    let variant = id.strip_suffix("@e-min").or_else(|| id.strip_suffix("@e-pane")).or_else(|| id.strip_suffix("@e-wide-pane")).unwrap_or(id);
    let item = match variant {
        "05@elsewhere" => Some("f5"),
        "05@pending" => Some("q1"),
        "05@submitted" => Some("q2"),
        "05@answered" => Some("q3"),
        "05@expired" => Some("q4"),
        "05@unknown" => Some("q5"),
        "25@budget" | "25@actions" => Some("p2"),
        "05@choices" => Some("q1"),
        _ => None,
    };
    if id == "38@attachment-scroll" {
        setup(app, "38");
        let draft = app.client.state.drafts.get_mut(&threads::billing()).expect("attachment fixture");
        draft.attachments = (1..=6).map(|i| {
            let name = format!("build-cache-from-the-integration-run-{i}.tar");
            DemoHub::failed(i, &name, "The archive is larger than 512 MiB.")
        }).collect();
        return;
    }
    if id == "39@large-paste" {
        setup(app, "39");
        let draft = hird_core::attachments::DraftRef::Thread(threads::billing());
        app.files.large_paste = Some(crate::files::LargePaste { draft, target: None, text: "Log from the failing run.\n".repeat(500) });
        return;
    }
    if id == "143@process" {
        setup(app, "143");
        if let Some(key) = app.client.state.selected_thread().cloned() {
            if let Some(target) = app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target) {
                target.commands_current = true;
            }
            if let Some(record) = app.client.state.threads.get_mut(&key) {
                record.summary.running_commands = Some(vec![hird_protocol::RunningCommand {
                    id: "build-check".into(),
                    command: "cargo test -p users -- --nocapture".into(),
                    observed_at: hird_core::time::timestamp(app.demo.as_ref().unwrap().now() - 18),
                    can_stop: true,
                    controller: None,
                }]);
            }
        }
        return;
    }
    if matches!(id, "86@link-hover" | "86@link-keyboard") {
        setup(app, "86");
        let focused = id == "86@link-keyboard";
        app.ui.forced.insert("transcript.link.0".into(), hird_core::design::Interaction {
            hovered: !focused, focused, ..Default::default()
        });
        return;
    }
    if matches!(id, "02@compact" | "02@compact-open" | "02@fit-tabs") {
        setup(app, "02@e-pane");
        app.ui.sidebar.width = if id == "02@fit-tabs" { 380.0 } else { 280.0 };
        if id == "02@compact-open" {
            app.ui.compact_agents_open = Some(threads::orchestrator());
        }
        return;
    }
    if matches!(id, "100@keyboard" | "100@group") {
        setup(app, "100");
        app.ui.timeline.force_hover = None;
        if id == "100@keyboard" { app.ui.timeline.force_cursor = Some(9); }
        if id == "100@group" { app.ui.timeline.force_group = Some(9); }
        return;
    }
    if pane || item.is_some() || shell_e_min(id) {
        setup(app, if matches!(variant, "25@budget" | "25@actions") { "25" } else if item.is_some() { "05" } else { variant });
        if let Some(item) = item {
            if item == "f5" {
                app.ui.worked.toggle(&threads::fix(), &"f-t1".into());
            }
            if variant == "25@budget" {
                app.ui.scroll_to = Some(item.into());
                app.ui.focus_card = Some(item.into());
            } else if variant == "25@actions" {
                app.ui.timeline.force_inset = Some(hird_core::history::Anchor {
                    item: item.into(),
                    offset: hird_core::design::space::XL * 8.0,
                });
                app.ui.focus_card = Some(item.into());
            } else {
                app.ui.scroll_to = Some(item.into());
            }
            app.ui.scroll_end = false;
        }
        if variant == "05@choices" {
            let draft = app.ui.questions.entry((threads::fix(), "r-q1".into())).or_default();
            draft.selected.insert("approach".into(), ["Rewrite the reader".to_owned()].into_iter().collect());
            draft.selected.insert("scope".into(), ["hird-core".to_owned()].into_iter().collect());
            app.ui.focus_card = Some("q1".into());
            crate::ux_side::set_last_input_keys(&app.ctx, true);
        }
        if id == "25@e-wide-pane" {
            // The mirrored request's origin link, reached through the normal item jump.
            app.ui.scroll_to = Some(hird_core::copies::copy_id(&threads::index(), &"i3".into()));
            app.ui.focus_card = None;
            app.ui.scroll_end = false;
        }
        if pane && let Some(key) = app.client.state.selected_thread().cloned() {
            let b = &mut app.browsers;
            let id = b.insert(&key);
            if let Some(tab) = b.tab_mut(&key, id) {
                tab.url = "http://localhost:5173/".into();
                tab.title = hird_core::pane_view::BROWSER_DEMO_TITLE.into();
            }
            b.areas.get_mut(&key).expect("pane just inserted").ratio = 0.32;
            b.hold_requests(&app.client, &key);
            app.preview_ui.demo_page = true;
        }
        return;
    }
    let id = match id {
        "102h" => "102",
        "02f" => "02",
        "08@project" | "08@effort" | "08@mode" | "08@new-worktree" => "08",
        "101@agents" => "101",
        "02@dock-menu" => "02",
        "28@card-menu" => "28",
        "36@usage" | "36@usage-hover" => "36",
        "29@browse" | "29@filter" => "29",
        "131h" => "131",
        "41@keyboard" => "41",
        _ if id.starts_with("pane-") || id.starts_with("term-") => id.split_once('@').map_or(id, |(base, _)| base),
        other => other,
    };
    // Menus open as from the pointer, except where a scene says the keyboard opened them.
    crate::ux_side::set_last_input_keys(&app.ctx, variant == "41@keyboard");
    app.ui.forced.clear();
    setup_scene(app, id);
    // Every scene shows the pull requests the demo forge has for its threads, fetched here
    // before the first frame — the same data in every renderer, not what a renderer happens
    // to ask for while it draws.
    if app.ui.ux_sheet.is_none() {
        let keys: Vec<_> = app.client.state.threads.keys().cloned().collect();
        app.client.forge_visible(&keys, STORY_NOW);
        if let Some(h) = app.demo.clone() {
            h.drain();
        }
        app.pump_demo();
    }
    match variant {
        "102h" => {
            use hird_core::design::Interaction;
            app.ui.forced.insert("transcript.row.pl30-t1".into(), Interaction { hovered: true, ..Interaction::default() });
            app.ui.forced.insert("transcript.row.pl30-t2".into(), Interaction { focused: true, ..Interaction::default() });
        }
        "02f" => {
            // The worker's approval mirrored here: its first decision has the keyboard focus.
            let worker = threads::index();
            let item = app.client.state.transcripts.get(&worker).and_then(|t| {
                t.items().iter().find(|i| matches!(i.body, hird_protocol::ItemBody::Request(_))).map(|i| i.id.clone())
            });
            app.ui.focus_card = item.map(|i| hird_core::copies::copy_id(&worker, &i));
        }
        "08@project" => app.ui.menu = Some(Menu::Project),
        "08@effort" => app.ui.menu = Some(Menu::Effort),
        "08@mode" => app.ui.menu = Some(Menu::Mode),
        "101@agents" => app.ui.menu = Some(Menu::Agents),
        // CI integration's row menu in the docked panel and in the floating card.
        "02@dock-menu" | "28@card-menu" => {
            crate::ux_side::set_menu_owner(Some(if variant == "02@dock-menu" { "dock" } else { "card" }));
            app.ui.menu = Some(Menu::Context(threads::ci()));
        }
        // The Usage and hub popover open.
        "36@usage" => app.ui.limits_tip_force = Some("usage".into()),
        // Create project with the folder picker open over it at the home folder (P606).
        "29@browse" | "29@filter" => {
            if let Some(target) = app.ui.create_project.as_ref().map(|cp| cp.target.clone()) {
                crate::folder_picker::open(app, &target, "~", crate::folder_picker::PickerFor::CreateProject);
                for _ in 0..3 {
                    app.pump_demo();
                    crate::folder_picker::sync(app);
                }
                // P614: a few letters narrow the folders.
                if variant == "29@filter" && let Some(d) = app.ui.folder_picker.as_mut() {
                    d.picker.filter_edit("hrd");
                }
            }
        }
        // P613: New worktree, its branches read, the filter narrowed by a few letters.
        "08@new-worktree" => {
            app.ui.menu = None;
            for _ in 0..3 {
                app.pump_demo();
            }
            let local = hird_protocol::TargetId::new("local");
            if let Some(t) = app.client.state.targets.iter_mut().find(|t| t.entry.id == local) {
                let d = t.entry.state.daemon.get_or_insert_with(|| hird_protocol::attach::DaemonSummary {
                    build: "demo".into(), older: false, schema_hash_matches: true, can_update: false, port_forward: false, file_view: false,
                    file_bytes: false, terminal: false, budget_time_limit: false, project_clone: false, projects_folder: false, worktrees: true, target_browser: false, target_browser_suggest: false, worktree_base: true, schedules: false, schedule_forge_events: false, dashboards: false, remote_desktop: false, tailnet_enroll: false, terminal_unavailable_reason: None,
                });
                d.worktrees = true;
                d.worktree_base = true;
            }
            if let Some(id) = app.client.state.new_threads.first().map(|d| d.id) {
                app.client.open_new_worktree(id);
            }
            for _ in 0..3 {
                app.pump_demo();
            }
            if let Some(w) = app.client.state.new_worktree.as_mut() {
                w.edit_base("orig");
            }
        }
        // The same with a row under the pointer: the raised hover fill on the popover.
        "36@usage-hover" => {
            app.ui.limits_tip_force = Some("usage".into());
            crate::ux_side::set_forced(vec![("menu.item.shell.story".into(), hird_core::design::Interaction { hovered: true, ..Default::default() })]);
        }
        // The card with a row and Dock under the pointer: the raised hover fill on the card.
        "131h" => {
            let hover = hird_core::design::Interaction { hovered: true, ..Default::default() };
            crate::ux_side::set_forced(vec![(format!("agents.row.{}", threads::billing()), hover), ("agents.dock-button".into(), hover)]);
        }
        // The same row menu opened with Shift+F10: the cursor on its first row with the focus
        // ring as well as the fill.
        "41@keyboard" => {}
        "pane-wide-browser@hover" | "pane-wide-browser@keyboard" => {
            let key = threads::orchestrator();
            let tab = &app.browsers.areas[&key].tabs[1];
            let anchor = hird_core::pane_view::TabId::Tab(tab.id).anchor(hird_core::pane_view::TabScope::Pane);
            let hovered = variant.ends_with("@hover");
            let state = hird_core::design::Interaction { hovered, focused: !hovered, ..Default::default() };
            crate::ux_side::set_forced(vec![(anchor, state)]);
        }
        "pane-wide-servers@hover" | "pane-wide-servers@add" | "pane-narrow-browser@overflow" => {
            let open = !variant.ends_with("@hover");
            let anchor = if variant.ends_with("@add") { "pane.add".to_owned() } else if open { "pane.browser.more".to_owned() } else {
                let ports = &app.browsers.areas[&threads::orchestrator()].ports;
                hird_core::pane_view::ServerView::new(&ports[0], None).anchor()
            };
            let state = hird_core::design::Interaction { hovered: !open, open, ..Default::default() };
            crate::ux_side::set_forced(vec![(anchor, state)]);
        }
        "pane-wide-diff@menu-empty" | "pane-wide-diff@menu-selection" => {
            let state = hird_core::design::Interaction {
                open: true,
                selected: variant.ends_with("@menu-selection"),
                ..Default::default()
            };
            crate::ux_side::set_forced(vec![(hird_core::pane_view::DOCUMENT_MENU.to_owned(), state)]);
        }
        "pane-wide-diff@fold" | "pane-wide-diff@expanded" | "pane-wide-diff@side" => {
            let key = threads::orchestrator();
            let area = app.browsers.areas.get_mut(&key).unwrap();
            let tab = area.tabs.iter_mut().find(|t| t.id == area.active).unwrap();
            let head = "use crate::Session;\n\npub fn expires_in(session: &Session) -> u64 {\n    let timeout = 60;\n";
            let middle = (0..12).map(|i| format!("    let retry_{i} = timeout + {i};\n")).collect::<String>();
            let tail = "    let activity = \"waiting for the authentication service to finish startup\";\n    session.created_at + timeout\n}\n";
            let old = format!("{head}{middle}{tail}");
            let input = hird_code::DiffInput {
                path: "src/app.rs".into(), old_path: None, notice: None,
                new: Some(old.replace("= 60;", "= 300;").replace("waiting for", "connected to")), old: Some(old),
            };
            tab.work = hird_code::spawn_diff(input, || {}).ok().map(crate::file_pane::Work::Diff);
            tab.loading = true;
            app.browsers.side_by_side = variant.ends_with("@side");
            let fold = hird_core::pane_view::DiffFold {
                id: hird_core::pane_view::DiffFoldId { old_start: 4, new_start: 4 },
                count: 12, expanded: false,
            };
            let state = hird_core::design::Interaction { open: variant.ends_with("@expanded"), focused: !variant.ends_with("@side"), ..Default::default() };
            crate::ux_side::set_forced(vec![(fold.anchor(), state)]);
        }
        "pane-wide-files@selected" | "pane-wide-files@keyboard" | "pane-wide-files@git-hover" => {
            let anchor = match variant {
                "pane-wide-files@keyboard" => "pane.files.row.src",
                "pane-wide-files@git-hover" => "pane.files.row.src/app.rs.git",
                _ => "pane.files.row.src/app.rs",
            };
            let state = hird_core::design::Interaction {
                selected: variant.ends_with("@selected"),
                focused: variant.ends_with("@keyboard"),
                hovered: variant.ends_with("@git-hover"),
                ..Default::default()
            };
            crate::ux_side::set_forced(vec![(anchor.to_owned(), state)]);
        }
        "term-panel-open@paste" => {
            let key = threads::orchestrator();
            let id = app.browsers.terms.panels[&key].active;
            app.browsers.terms.get_mut(id).unwrap().paste_confirm = Some("one\ntwo\nthree".into());
        }
        "term-panel-open@search" => {
            let key = threads::orchestrator();
            let id = app.browsers.terms.panels[&key].active;
            if let Some(session) = app.browsers.terms.get_mut(id) {
                session.search = Some("cargo".into());
                session.term.search("cargo");
            }
        }
        "pane-narrow-many-tabs@scroll" | "pane-narrow-many-tabs@scroll-hover" | "term-panel-open@hover" => {
            let anchor = if variant.starts_with("pane-") { "pane.tabs.scroll" } else { "terminal.panel.add" };
            let state = hird_core::design::Interaction { hovered: variant.ends_with("hover"), selected: variant.ends_with("@scroll"), ..Default::default() };
            crate::ux_side::set_forced(vec![(anchor.to_owned(), state)]);
        }
        _ => {}
    }
}

/// A connected target delivering its index changes and view state over the hub link.
/// Worker transcripts are deliberately absent, as they are when opening a live root.
pub(crate) fn live_pill_notifications(app: &mut HirdApp) {
    use std::collections::VecDeque;
    use hird_protocol::{Control, RunningCommand, SyncToken, ThreadState, ThreadUpdatedParams};
    use hird_protocol::attach::{RoutedNotification, names};
    use hird_protocol::rpc::Message;
    use hird_core::link::HubLink;
    use serde_json::json;

    struct Replay(VecDeque<Message>);
    impl HubLink for Replay {
        fn send(&mut self, _: Message) {}
        fn poll(&mut self) -> Option<Message> { self.0.pop_front() }
    }

    let root = threads::orchestrator();
    let parent = app.client.state.summary(&root).expect("live fixture parent").clone();
    let rows = [
        ("unseen", ThreadState::Done),
        ("approval", ThreadState::NeedsAttention),
        ("waiting", ThreadState::Waiting),
        ("background", ThreadState::Idle),
        ("running", ThreadState::Running),
        ("finished", ThreadState::Done),
    ];
    let time = hird_core::time::timestamp(app.now());
    let mut stream = VecDeque::new();
    for (label, state) in rows {
        let mut summary = parent.clone();
        summary.id = hird_protocol::ThreadId::new(format!("live-{label}"));
        summary.title = format!("Live {label} worker");
        summary.created_at = time.clone();
        summary.updated_at = time.clone();
        summary.control = Control::Mine;
        summary.spawned_by = Some(root.address());
        summary.root = Some(root.address());
        summary.linked_children = None;
        summary.children = 0;
        summary.peers = 0;
        summary.state = state;
        summary.turn_active = Some(label == "approval" || label == "running");
        summary.running_commands = (label == "background").then(|| vec![RunningCommand {
            id: "background-fixture".into(), command: "npm run dev".into(),
            observed_at: time.clone(), can_stop: true, controller: None,
        }]);
        let change = ThreadUpdatedParams { thread: summary, token: SyncToken::new(format!("live-{label}")), rev: None };
        let note = RoutedNotification {
            target: root.target.clone(),
            method: hird_protocol::methods::names::THREAD_UPDATED.to_owned(),
            params: serde_json::to_value(change).unwrap(),
        };
        stream.push_back(Message::notification(names::NOTIFICATION, serde_json::to_value(note).unwrap()));
    }
    stream.push_back(Message::notification(hird_core::client::hub_names::VIEW_CHANGED, json!({
        "threads": [{ "target": root.target, "threadId": "live-unseen", "unseen": true }]
    })));
    let mut state = std::mem::take(&mut app.client.state);
    state.threads.retain(|key, _| key == &root);
    state.transcripts.clear();
    state.hints.clear();
    state.view.clear();
    state.budgets.clear();
    if let Some(target) = state.targets.iter_mut().find(|target| target.entry.id == root.target) {
        // A live index refresh already completed on this connection.
        target.commands_current = true;
    }
    app.client = hird_core::client::Client::new(Box::new(Replay(stream)), crate::BUILD, hird_protocol::ClientId::new("live-pill-review"));
    app.client.state = state;
    app.pump_demo();
    app.ui.panel = PanelMode::Pill;
}

fn demo_update_offer(app: &mut HirdApp, id: &str) {
    let hub = app.demo.clone().unwrap();
    app.client = hird_core::client::Client::new(Box::new(hub), "0.1.0+1075", hird_protocol::ClientId::new("update-review"));
    app.pump_demo();
    demo_update_caption(app, id);
}

fn demo_update_caption(app: &mut HirdApp, id: &str) {
    use crate::updater::{DownloadSource, Found, Phase};
    use hird_core::update::{Manifest, Pending};
    let found = Found {
        manifest: Manifest { schema: 1, version: "0.1.0".into(), build: 1076,
            tag: String::new(), released_at: String::new(), artifacts: vec![] },
        installer_url: String::new(),
    };
    app.updater.phase = if id.ends_with("@ready") {
        Phase::Ready(Pending { build: 1076, version: "0.1.0+1076".into(), path: "unused".into(),
            sha256: String::new(), size: 0, attempted: false })
    } else if id.ends_with("@retry") {
        Phase::Failed { source: DownloadSource::Latest(found),
            message: "The update worker lost its connection while downloading.".into() }
    } else {
        Phase::Available(found)
    };
}

pub(crate) fn family_archive_demo(app: &mut HirdApp, blocked: bool) {
    use hird_protocol::{
        InstanceId, Sha256Hex, ThreadFamilyAction, ThreadFamilyBlocker, ThreadFamilyForecastParams,
        ThreadFamilyMember, attach::HubThreadFamilyForecastResult,
    };

    let root = threads::orchestrator();
    let selection = ThreadFamilyForecastParams { root: root.address(), action: ThreadFamilyAction::Archive };
    let label = "Migration coordinator";
    let mut members = Vec::new();
    for (key, name) in [(root.clone(), label), (threads::billing(), "Review billing retries"), (threads::ci(), "Clean up the CI job")] {
        let address = key.address();
        let blockers = if blocked && key == threads::billing() {
            vec![ThreadFamilyBlocker { address: address.clone(), code: "awaiting_user".into(),
                detail: "This worker has an approval waiting for you.".into() }]
        } else { Vec::new() };
        members.push(ThreadFamilyMember {
            parent: (key != root).then(|| root.address()),
            title: name.into(), instance: InstanceId::new("demo"), store_key: "demo".into(),
            native_id: key.thread.to_string(), incarnation: "demo".into(), revision: Sha256Hex::new("demo"),
            archived: key == threads::ci(), native_scope: address.clone(), address, blockers,
        });
    }
    app.open(&root, None);
    app.client.family_archive_review = Some(hird_core::family_archive::FamilyArchiveReview {
        request_id: 0, selection: selection.clone(), root_title: label.into(), bulk: false,
        result: Some(Ok(HubThreadFamilyForecastResult {
            selection, members, blockers: vec![], digest: (!blocked).then(|| Sha256Hex::new("demo")),
            windows_host_disk_unmeasured: (!blocked).then_some(true),
            legacy_write: None,
        })),
    });
}

fn setup_scene(app: &mut HirdApp, id: &str) {
    let scenario = if matches!(id, "07" | "08" | "09") {
        Scenario::Fresh
    } else if id.starts_with("tool-showcase") {
        Scenario::ToolShowcase
    } else {
        Scenario::Fleet
    };
    app.reset_demo(scenario);
    app.files.large_paste = None;
    app.files.notice = None;
    app.updater.phase = crate::updater::Phase::Idle;
    app.updater.notice = None;
    #[cfg(feature = "hub")]
    {
        app.desk_hubs = None;
    }
    app.troubleshoot = Default::default();
    app.ui.timeline = crate::timeline::TimelineUi::default();
    app.ui.worked = hird_core::turns::Opened::default();
    app.host_windows = false;
    let hub = app.demo.clone();
    let play = |app: &mut HirdApp, s: Scene| {
        if let Some(h) = &hub {
            h.play(s);
            h.drain();
        }
        app.pump_demo();
    };
    crate::ux_side::set_forced(Vec::new());
    crate::ux_side::set_menu_owner(None);
    app.ui.ux_sheet = id.strip_prefix("ux-states-").map(str::to_owned);
    if app.ui.ux_sheet.is_some() {
        return;
    }
    let docked = matches!(id, "02" | "02h" | "03" | "04" | "20" | "21" | "23" | "24" | "44" | "48" | "50" | "60" | "61" | "62" | "95");
    app.ui.panel = if docked { PanelMode::Docked } else { PanelMode::Pill };
    // Updates (updates-gist): the envelope's dialog on its first card.
    if matches!(id, "updates-dialog" | "updates-dialog-gist") {
        app.open(&threads::fix(), None);
        for key in [threads::orchestrator(), threads::notes(), threads::ci()] {
            app.client.state.view.entry(key).or_default().unseen = true;
        }
        // The first card is the thread waiting for the user; `-gist` starts on an unread one
        // with the agent's gist.
        app.ui.updates = Some(if id == "updates-dialog-gist" {
            crate::updates_ui::Session::starting_at(threads::orchestrator())
        } else {
            crate::updates_ui::Session::default()
        });
        return;
    }
    if id == "orchestrate-draft" {
        // Orchestrate these agents… chosen from the selection's menu (story 70): the new-thread
        // draft with its brief naming the three selected threads.
        app.open(&threads::fix(), None);
        app.apply(vec![crate::app::Action::Orchestrate(vec![threads::ci(), threads::fix(), threads::notes()])]);
        return;
    }
    if matches!(id, "conversation-search" | "conversation-search-partial") {
        app.open(&threads::users(), None);
        app.ui.search = "auth".into();
        crate::view_controller::sidebar_view::upkeep_search(app);
        if id == "conversation-search" {
            app.client.find_text_more();
            app.pump_demo();
            if let Some(search) = &mut app.client.state.text_find {
                search.deadline = None;
                search.targets.retain(|_, t| t.skipped.is_none());
                for t in search.targets.values_mut() { t.backfill = None; }
            }
        }
        return;
    }
    if let Some(scene) = id.strip_prefix("notice-") {
        use hird_core::client::ClientError;
        use hird_protocol::attach::ConnectionStatus;
        app.open(&threads::users(), None);
        if let Some(hub) = &hub {
            hub.set_target_connection("staging", ConnectionStatus::Connected);
            app.pump_demo();
            hub.set_target_connection("staging", ConnectionStatus::Offline);
            app.pump_demo();
            if scene != "offline" {
                hub.set_target_connection("staging", ConnectionStatus::Connected);
                app.pump_demo();
            }
        }
        match scene {
            "legacy-stop" => {
                let mut notice = ClientError::result(500, None, "no active turn to interrupt".into());
                // Reproduce the notice emitted by the previous client before normalization.
                notice.text = "no active turn to interrupt".into();
                app.client.errors.push(notice);
            }
            "result" => app.client.errors.push(ClientError::result(500, None, "permission denied for /srv/Builds/HIRD.log".into())),
            _ => {}
        }
        return;
    }
    if let Some(scene) = id.strip_prefix("pane-") {
        pane(app, scene);
        return;
    }
    if let Some(scene) = id.strip_prefix("term-") {
        terminal(app, scene);
        return;
    }
    if let Some(scene) = id.strip_prefix("worker-delete-") {
        use hird_protocol::{HousekeepingStatusResult, ThreadFamilyAction, ThreadFamilyDisposition,
            ThreadFamilyMemberResult, ThreadFamilyStatus};
        app.client.state.hub.thread_family_delete = true;
        if matches!(scene, "orphans" | "kept") {
            worker_cascade_demo(app, "unfolded");
            if scene == "orphans" {
                app.ui.list_sel.select_all(&[threads::users(), threads::billing(), threads::ci()]);
            } else {
                app.client.state.view.entry(threads::users()).or_default().kept_as_thread = true;
            }
        } else {
            worker_cascade_demo(app, "unfolded");
            family_archive_demo(app, scene == "blocked");
            let root = threads::parser();
            app.open(&root, None);
            let review = app.client.family_archive_review.as_mut().unwrap();
            review.root_title = "Try the new parser".into();
            review.selection.root = root.address();
            review.selection.action = ThreadFamilyAction::Delete;
            if let Some(Ok(result)) = review.result.as_mut() {
                result.selection = review.selection.clone();
                let member = &mut result.members[0];
                member.title = review.root_title.clone();
                member.address = root.address();
                member.native_scope = root.address();
                for worker in &mut result.members[1..] { worker.parent = Some(root.address()); }
            }
            if scene == "partial" {
                let review = app.client.family_archive_review.take().unwrap();
                let members = review.result.unwrap().unwrap().members;
                let results = members.iter().map(|member| {
                    let (disposition, reason) = if member.address == threads::billing().address() {
                        (ThreadFamilyDisposition::Deleted, None)
                    } else if member.address == threads::ci().address() {
                        (ThreadFamilyDisposition::Partial, Some("The native subagent files remain.".into()))
                    } else {
                        (ThreadFamilyDisposition::Blocked, Some("Delete stopped before this session.".into()))
                    };
                    ThreadFamilyMemberResult { address: member.address.clone(), disposition,
                        was_archived: member.archived, archived: None, native_archived: None, reason }
                }).collect();
                app.client.family_archive_report = Some(hird_core::family_archive::FamilyArchiveReport {
                    cleanup_id: "demo-family-delete".into(), members, error: None,
                    result: Some(HousekeepingStatusResult {
                        members: results,
                        stop_reason: Some("Delete stopped after a partial native removal. HIRD kept the reviewed histories.".into()),
                        ..HousekeepingStatusResult::new(ThreadFamilyStatus::NeedsReconciliation)
                    }),
                });
            }
        }
        return;
    }
    if let Some(scene) = id.strip_prefix("worker-archive-") {
        family_archive_demo(app, scene == "blocked");
        let root = threads::orchestrator();
        let root_address = root.address();
        app.pump_demo();
        let billing = threads::billing();
        let ci = threads::ci();
        for (key, row) in &mut app.client.state.threads {
            if row.summary.spawned_by.as_ref() == Some(&root_address) && key != &billing && key != &ci {
                row.summary.spawned_by = None;
            }
        }
        for (key, title) in [(&billing, "Review billing retries"), (&ci, "Clean up the CI job")] {
            if let Some(row) = app.client.state.threads.get_mut(key) {
                row.summary.title = title.into();
                row.summary.spawned_by = Some(root_address.clone());
                row.summary.state = if scene == "blocked" && key == &billing {
                    hird_protocol::ThreadState::NeedsAttention
                } else { hird_protocol::ThreadState::Idle };
                row.summary.archived = key == &ci || scene == "restore";
            }
            app.client.state.hints.remove(key);
        }
        if let Some(row) = app.client.state.threads.get_mut(&root) {
            row.summary.title = "Migration coordinator".into();
            row.summary.state = hird_protocol::ThreadState::Idle;
            row.summary.archived = matches!(scene, "restore" | "result");
            row.summary.children = 2;
        }
        if let Some(view) = app.client.state.transcripts.get_mut(&root) {
            view.active_turn = None;
            let settled = view.items().iter().filter(|item| matches!(item.body,
                hird_protocol::ItemBody::UserMessage(_) | hird_protocol::ItemBody::AgentMessage(_)))
                .take(2).cloned().map(|mut item| {
                    match &mut item.body {
                        hird_protocol::ItemBody::UserMessage(message) => message.parts = vec![
                            hird_protocol::InputPart::Text(hird_protocol::TextPart {
                                text: "Review billing retries and clean up the CI job.".into(),
                                role: None, label: None,
                            }),
                        ],
                        hird_protocol::ItemBody::AgentMessage(message) => {
                            message.text = if scene == "blocked" { "The billing review is waiting for approval." }
                                else { "Both workers have finished the migration checks." }.into();
                        }
                        _ => {}
                    }
                    item.status = hird_protocol::ItemStatus::Completed;
                    item
                }).collect();
            view.replace_all(settled, view.revision.saturating_add(1));
        }
        let review = app.client.family_archive_review.as_mut().expect("family review fixture");
        if scene == "restore" {
            review.selection.action = hird_protocol::ThreadFamilyAction::Restore;
            if let Some(Ok(reviewed)) = &mut review.result {
                reviewed.selection.action = hird_protocol::ThreadFamilyAction::Restore;
                for member in &mut reviewed.members { member.archived = true; }
            }
        } else if scene == "result" {
            use hird_protocol::{HousekeepingStatusResult, ThreadFamilyDisposition, ThreadFamilyMemberResult, ThreadFamilyStatus};
            let review = app.client.family_archive_review.take().expect("family review fixture");
            let reviewed = review.result.expect("fixture result").expect("valid fixture");
            let mut result = HousekeepingStatusResult::new(ThreadFamilyStatus::Stopped);
            result.windows_host_disk_unmeasured = Some(true);
            result.members = reviewed.members.iter().enumerate().map(|(i, member)| ThreadFamilyMemberResult {
                address: member.address.clone(), was_archived: member.archived,
                archived: if i == 1 { None } else { Some(true) },
                native_archived: None,
                disposition: [ThreadFamilyDisposition::Done, ThreadFamilyDisposition::Blocked, ThreadFamilyDisposition::Already][i].clone(),
                reason: (i == 1).then(|| "devbox disconnected before this worker was changed.".into()),
            }).collect();
            app.client.family_archive_report = Some(hird_core::family_archive::FamilyArchiveReport {
                cleanup_id: "fixture-family-report".into(), members: reviewed.members, result: Some(result), error: None,
            });
        }
        return;
    }
    if let Some(scene) = id.strip_prefix("worker-archive-") {
        family_archive_demo(app, scene == "blocked");
        let root = threads::orchestrator();
        let root_address = root.address();
        app.pump_demo();
        let billing = threads::billing();
        let ci = threads::ci();
        for (key, row) in &mut app.client.state.threads {
            if row.summary.spawned_by.as_ref() == Some(&root_address) && key != &billing && key != &ci {
                row.summary.spawned_by = None;
            }
        }
        for (key, title) in [(&billing, "Review billing retries"), (&ci, "Clean up the CI job")] {
            if let Some(row) = app.client.state.threads.get_mut(key) {
                row.summary.title = title.into();
                row.summary.spawned_by = Some(root_address.clone());
                row.summary.state = if scene == "blocked" && key == &billing {
                    hird_protocol::ThreadState::NeedsAttention
                } else { hird_protocol::ThreadState::Idle };
                row.summary.archived = key == &ci || scene == "restore";
            }
            app.client.state.hints.remove(key);
        }
        if let Some(row) = app.client.state.threads.get_mut(&root) {
            row.summary.title = "Migration coordinator".into();
            row.summary.state = hird_protocol::ThreadState::Idle;
            row.summary.archived = matches!(scene, "restore" | "result");
            row.summary.children = 2;
        }
        if let Some(view) = app.client.state.transcripts.get_mut(&root) {
            view.active_turn = None;
            let settled = view.items().iter().filter(|item| matches!(item.body,
                hird_protocol::ItemBody::UserMessage(_) | hird_protocol::ItemBody::AgentMessage(_)))
                .take(2).cloned().map(|mut item| {
                    match &mut item.body {
                        hird_protocol::ItemBody::UserMessage(message) => message.parts = vec![
                            hird_protocol::InputPart::Text(hird_protocol::TextPart {
                                text: "Review billing retries and clean up the CI job.".into(),
                                role: None, label: None,
                            }),
                        ],
                        hird_protocol::ItemBody::AgentMessage(message) => {
                            message.text = if scene == "blocked" { "The billing review is waiting for approval." }
                                else { "Both workers have finished the migration checks." }.into();
                        }
                        _ => {}
                    }
                    item.status = hird_protocol::ItemStatus::Completed;
                    item
                }).collect();
            view.replace_all(settled, view.revision.saturating_add(1));
        }
        let review = app.client.family_archive_review.as_mut().expect("family review fixture");
        if scene == "restore" {
            review.selection.action = hird_protocol::ThreadFamilyAction::Restore;
            if let Some(Ok(reviewed)) = &mut review.result {
                reviewed.selection.action = hird_protocol::ThreadFamilyAction::Restore;
                for member in &mut reviewed.members { member.archived = true; }
            }
        } else if scene == "result" {
            use hird_protocol::{HousekeepingStatusResult, ThreadFamilyDisposition, ThreadFamilyMemberResult, ThreadFamilyStatus};
            let review = app.client.family_archive_review.take().expect("family review fixture");
            let reviewed = review.result.expect("fixture result").expect("valid fixture");
            let mut result = HousekeepingStatusResult::new(ThreadFamilyStatus::Stopped);
            result.windows_host_disk_unmeasured = Some(true);
            result.members = reviewed.members.iter().enumerate().map(|(i, member)| ThreadFamilyMemberResult {
                address: member.address.clone(), was_archived: member.archived,
                archived: if i == 1 { None } else { Some(true) },
                native_archived: None,
                disposition: [ThreadFamilyDisposition::Done, ThreadFamilyDisposition::Blocked, ThreadFamilyDisposition::Already][i].clone(),
                reason: (i == 1).then(|| "devbox disconnected before this worker was changed.".into()),
            }).collect();
            app.client.family_archive_report = Some(hird_core::family_archive::FamilyArchiveReport {
                cleanup_id: "fixture-family-report".into(), members: reviewed.members, result: Some(result), error: None,
            });
        }
        return;
    }
    if let Some(scene) = id.strip_prefix("worker-") {
        worker_cascade_demo(app, scene);
        return;
    }
    match id {
        "01" | "01e" | "10" => {
            let k = if id != "10" { threads::fix() } else { threads::handshake() };
            app.open(&k, None);
        }
        "02" | "02h" | "27" | "28" => {
            let k = threads::orchestrator();
            // Came here from the frame decoder: Back is available, Forward is not.
            app.open(&threads::fix(), None);
            app.open(&k, None);
            if id == "02h" {
                use hird_core::design::Interaction;
                crate::ux_side::set_forced(vec![
                    (format!("sidebar.row.{}", threads::ci()), Interaction { hovered: true, ..Interaction::default() }),
                    (format!("sidebar.row.{}", threads::notes()), Interaction { focused: true, ..Interaction::default() }),
                ]);
            }
            if matches!(id, "02" | "02h") {
                // A three-line message being written: the composer has grown to three lines.
                app.client.state.drafts.entry(k.clone()).or_default().text =
                    "When search-service finishes:\n- merge it behind the flag\n- then tell CI to run the full suite".into();
                app.ui.expansion.toggle_line(&k, &"o4".into());
            }
            if id == "28" {
                app.ui.panel = PanelMode::Card;
            }
        }
        "source-hover" | "source-expanded" => {
            use hird_protocol::{ItemBody, ItemId};

            play(app, Scene::LongConversation);
            let key = threads::parser();
            app.open(&key, None);
            app.pump_demo();
            let state = &mut app.client.state;
            state.hub.message_source = true;
            let client_id = state.client_id.clone().unwrap();
            let transcript = state.transcripts.get_mut(&key).unwrap();
            let item_id = ItemId::new("pl31-u");
            let mut item = transcript.item(&item_id).unwrap().clone();
            if let ItemBody::UserMessage(message) = &mut item.body {
                message.sent_from = Some(hird_protocol::MessageSource::Device {
                    device: hird_protocol::MessageDevice {
                        hostname: "workstation".into(), kind: hird_protocol::MessageClientKind::Egui,
                    },
                    client_id,
                });
            }
            transcript.upsert(item, transcript.revision + 1);
            if id == "source-hover" {
                app.ui.timeline.force_stamp = Some(item_id);
            } else {
                app.ui.timeline.force_source = Some(item_id);
            }
        }
        "timeline-bottom" | "timeline-middle" | "timeline-short" => {
            let count = if id == "timeline-short" { 5 } else { 192 };
            play(app, Scene::TimelineWindow(count));
            let middle = (id == "timeline-middle").then(|| "pl82-u".into());
            app.open(&threads::parser(), middle);
        }
        "100" | "101" | "102" | "103" | "104" => {
            // Three weeks of prompts on Try the new parser (D153–D156).
            play(app, Scene::LongConversation);
            let k = threads::parser();
            app.open(&k, None);
            match id {
                // The timeline beside the thread, scrolled to the middle, a dash hovered.
                "100" => {
                    app.ui.timeline.go_to = Some("pl17-u".into());
                    app.ui.timeline.force_hover = Some(9);
                }
                // The newest turns, each folded into "Worked for …" and its answer.
                "101" => {}
                // One of them opened again.
                "102" => app.ui.worked.toggle(&k, &"p-long-30".into()),
                // A message hovered: its time under it.
                "103" => app.ui.timeline.force_stamp = Some("pl30-u".into()),
                // A failed turn: its error stays under the line.
                _ => app.ui.timeline.go_to = Some("pl11-u".into()),
            }
            if id != "101" && id != "102" && id != "103" {
                app.ui.scroll_end = false;
            }
        }
        "140" | "141" | "142" | "143" | "144" => bang(app, id, &play),
        "120" => {
            // Queue or send now (D166): billing-service (Claude Code) is working; two messages
            // wait in the strip above the composer, and a third is being typed. Queue is the
            // primary; Send now says it interrupts, since this harness cannot steer.
            play(app, Scene::QueueWhileRunning);
            let k = threads::billing();
            app.open(&k, None);
            app.client.state.drafts.entry(k).or_default().text = "And bump the crate's patch version.".into();
        }
        "84" => {
            // An open tool call (D158): the down chevron and faint fill on its line, the guide
            // down its body that closes it.
            let k = threads::users();
            app.open(&k, None);
            app.ui.expansion.toggle_line(&k, &"u4".into());
            // Its finished turn opened again (D156), so the line shows.
            app.ui.worked.toggle(&k, &"u-t1".into());
            app.ui.scroll_to = Some("u4".into());
            app.ui.scroll_end = false;
        }
        "83" => {
            // A markdown table in an agent's message: a grid with a bold header, not the cells
            // run together (the bug the owner saw).
            let k = threads::users();
            app.open(&k, None);
            app.ui.scroll_to = Some("u5".into());
            app.ui.scroll_end = false;
        }
        "86" => {
            // Keep a single reference transcript for comparing Markdown across renderers.
            let key = threads::users();
            app.open(&key, None);
            let id = hird_protocol::ItemId::from("u5");
            if let Some(transcript) = app.client.state.transcripts.get_mut(&key)
                && let Some(mut item) = transcript.item(&id).cloned()
                && let hird_protocol::ItemBody::AgentMessage(message) = &mut item.body
            {
                message.text = r#"## Session checks

**Claude history loads** from the configured directory. The *fallback* uses `~/.claude`.
Read the [provider notes](https://example.com/providers) for background.

- Read the project's sessions.
- Expand a command to see its result.
  - Click the image to inspect it.

> The preview opens fitted to the available space.

```sh
git status --short
git diff --check
```

| Check | Result |
| --- | --- |
| Build | **Passed** |
| Warnings | `0` |"#.to_owned();
                transcript.upsert(item, transcript.revision.saturating_add(1));
            }
            app.ui.scroll_to = Some(id);
            app.ui.scroll_end = false;
        }
        "todo-list" | "todo-list-full" | "todo-list-folded" => {
            // todo-beside-composer: the Todo list beside the composer; a full-width composer narrows for it, and
            // three columns of steps scroll sideways.
            use hird_protocol::{Item, ItemBody, ItemStatus, PlanItem, PlanStep, PlanStepState::*};
            let k = threads::parser();
            app.open(&k, None);
            let full = id == "todo-list-full";
            let texts = ["Create worktree from origin/main", "Add group span helper in hird-core", "Implement sticky headers in the egui thread view",
                "Implement sticky headers in the Android transcript", "Add tests and update docs", "Run test suites and verify",
                "Check the narrow window", "Record the decision", "Open the pull request", "Answer the review", "Merge and clean up the worktree"];
            let n = if full { 11 } else { 6 };
            let steps = texts[..n].iter().enumerate().map(|(i, t)| PlanStep {
                text: (*t).into(),
                state: if i < 2 { Completed } else if i == 2 { InProgress } else { Pending },
            }).collect();
            if let Some(t) = app.client.state.transcripts.get_mut(&k) {
                let mut items = t.items().to_vec();
                let turn = items.last().map(|i| i.turn_id.clone()).unwrap_or_else(|| "p-t1".into());
                items.push(Item { id: "todo-plan".into(), turn_id: turn, status: ItemStatus::Completed,
                    body: ItemBody::Plan(PlanItem { steps, explanation: None }), started_at: None, completed_at: None });
                t.replace_all(items, 99);
            }
            if full {
                app.ui.chat_width = hird_core::shell_layout::ChatWidth::Full;
            }
        }
        id if id.starts_with("tool-showcase") => {
            // Every tool-call layout (the unified presentation): pages of the showcase thread,
            // collapsed, or with every tool line open.
            let k = threads::tool_showcase();
            app.open(&k, None);
            let (open, page) = match id.strip_prefix("tool-showcase-open-") {
                Some(page) => (true, page),
                None => (false, id.trim_start_matches("tool-showcase-")),
            };
            app.ui.worked.toggle(&k, &"ts-t1".into());
            if open {
                let map = hird_core::attention::AttentionMap::compute(&app.client.state);
                hird_core::activity::expand_all(&app.client.state, &map, &k, &mut app.ui.expansion);
            }
            // Each page starts at a caption (a top-level row: an item inside a fold or a
            // script group is not a scroll target).
            const COLLAPSED: [&str; 4] = ["ts-03", "ts-23", "ts-49", "ts-66"];
            const OPEN: [&str; 10] = ["ts-03", "ts-13", "ts-23", "ts-36", "ts-41", "ts-45", "ts-52", "ts-61", "ts-68", "ts-72"];
            let pages: &[&str] = if open { &OPEN } else { &COLLAPSED };
            let n = page.parse::<usize>().unwrap_or(1).clamp(1, pages.len());
            app.ui.scroll_to = Some(pages[n - 1].into());
            app.ui.scroll_end = false;
        }
        "script-group" => {
            // P752: the turn's shell commands folded into one line, one of them failed.
            let k = threads::parser();
            app.open(&k, None);
            if let Some(t) = app.client.state.transcripts.get_mut(&k) {
                let mut items = t.items().to_vec();
                if let Some(item) = items.iter_mut().find(|item| item.id.as_str() == "parser-6") {
                    item.status = hird_protocol::ItemStatus::Failed;
                }
                t.replace_all(items, 99);
            }
            app.ui.worked.toggle(&k, &"p-t1".into());
        }
        "85" => {
            // A Codex turn whose hidden reasoning (empty summaries) sat between the commands:
            // no "Thought for 0s" lines, only the long pause and the reasoning with text (D148).
            let k = threads::parser();
            app.open(&k, None);
            app.ui.expansion.toggle_run(&k, &"parser-3".into());
            // The finished turn opened again (D156), so its run shows.
            app.ui.worked.toggle(&k, &"p-t1".into());
        }
        "03" => {
            // A file change: one diff expanded in place, the others collapsed, and the turn's
            // summary line at the end.
            let k = threads::billing();
            app.open(&k, None);
            app.ui.expansion.toggle_file(&k, &"b3".into(), 0);
            // The finished turn opened again (D156), so its work shows.
            app.ui.worked.toggle(&k, &"b-t1".into());
            app.ui.scroll_to = Some("b3".into());
            app.ui.scroll_end = false;
        }
        "04" => app.open(&threads::index(), None),
        "05" => {
            play(app, Scene::RequestStates);
            app.open(&threads::fix(), None);
        }
        "07" => {}
        "08" | "09" => {
            // The user made a project for their first thread ("New project…" in the picker).
            app.client.create_project(&"local".into(), "/home/dev/api", "api", None);
            app.pump_demo();
            app.start_first_thread();
            if let Some(d) = app.client.state.new_threads.first_mut() {
                d.draft.text = "# Investigate frame parsing\nReproduce the **last-frame** drop in `decode()`.".into();
            }
            app.ui.focus_composer = false;
            if id == "08" {
                app.ui.menu = Some(Menu::Model);
            } else {
                if let Some(id) = app.client.state.new_threads.first().map(|d| d.id) {
                    app.client.start_thread(id);
                }
                app.pump_demo();
                if let Some(h) = &hub {
                    for _ in 0..62 {
                        h.tick();
                        app.pump_demo();
                    }
                }
                if let Some(k) = app.client.state.selected_thread().cloned() {
                    app.open(&k, None);
                }
            }
        }
        "11" => {
            let fix = threads::fix();
            app.open(&fix, None);
            let dest = ForkChoice { instance: "claude".into(), model: None };
            app.client.fork_preview(&fix, &dest.instance);
            app.pump_demo();
            app.ui.fork = Some(ForkDialog { key: fix, choice: dest, preview_open: true, keep_children: false, message: "Carry on from here: add the regression test for the split frame.".into() });
        }
        "11n" => {
            let fix = threads::fix();
            app.open(&fix, None);
            let Some(dest) = hird_core::fork::default_choice(&app.client.state, &fix) else { return };
            app.client.fork_preview(&fix, &dest.instance);
            app.pump_demo();
            app.ui.fork = Some(ForkDialog { key: fix, choice: dest, preview_open: true, keep_children: false, message: String::new() });
        }
        "12" => {
            let fix = threads::fix();
            app.open(&fix, None);
            app.client.fork(&fix, &ForkChoice { instance: "claude".into(), model: None }, Some("Carry on from here: add the regression test for the split frame."), false);
            app.pump_demo();
            if let Some(k) = app.client.state.selected_thread().cloned() {
                app.open(&k, None);
            }
        }
        "13" | "13d" | "13d@menu" | "13d@hover" | "13h" | "13f" | "13r" | "13t" | "13i" | "13n" | "13c" | "13l" | "13l@min" | "34s" => {
            play(app, Scene::WslConnections);
            app.host_windows = true;
            app.client.state.wsl_on = id != "34s";
            app.ui.settings = true;
            app.ui.settings_page = Page::Targets;
            app.ui.set.wsl_add_open = matches!(id, "13d" | "13d@menu" | "13d@hover" | "13i");
            app.client.load_wsl_distros();
            app.pump_demo();
            if matches!(id, "13l" | "13l@min")
                && let Some(target) = app.client.state.targets.iter_mut().find(|t| t.entry.id.as_str() == "devbox")
            {
                target.entry.name = "build-cluster-west-".repeat(9).replace('-', "_").into();
            }
            if id == "13d@menu" {
                // The distro dropdown open: Ubuntu, the default, already has a connection, so
                // nothing is chosen.
                app.ui.menu = Some(Menu::WslDistro);
            }
            if id == "13i" {
                app.client.choose_wsl_distro(Some("Ubuntu".into()));
                app.ui.set.wsl_user = "deploy\0".into();
            }
            use hird_core::design::Interaction;
            let hovered = Interaction { hovered: true, ..Default::default() };
            let focused = Interaction { focused: true, ..Default::default() };
            let forced = match id {
                "13h" => vec![("settings.nav.providers", hovered)],
                "13d@hover" => vec![("settings.flow.addDistro.action.refresh", hovered)],
                "13f" => vec![("settings.row.ssh:devbox.action.revoke", hovered),
                              ("settings.row.ssh:staging.action.retry", focused)],
                "13r" => vec![("settings.row.ssh:gpu-box.action.revoke", focused)],
                "13t" => vec![("settings.row.ssh:devbox.toggle", focused)],
                _ => vec![],
            };
            crate::ux_side::set_forced(forced.into_iter().map(|(anchor, interaction)| (anchor.into(), interaction)).collect());
        }
        "13tn" => {
            // A new thread on a target whose default is Full access: its mode control shows it.
            app.pump_demo();
            let target = hird_protocol::TargetId::new("devbox");
            app.client.set_target_default_tier(&target, hird_protocol::attach::TargetDefaultTier::FullAccess);
            app.pump_demo();
            app.client.new_thread(target, Some("/home/dev/api".into()));
            if let Some(d) = app.client.state.new_threads.last_mut() {
                d.draft.text = "Clean up the build cache and rerun the suite.".into();
            }
            app.ui.focus_composer = false;
        }
        "13td" | "13tc" | "13ts" => {
            // A target's default tier (target-default-tier): the plate, its Full access
            // confirmation, and the row once saved.
            app.ui.settings = true;
            app.ui.settings_page = Page::Targets;
            app.pump_demo();
            let target = hird_protocol::TargetId::new("devbox");
            if id == "13ts" {
                app.client.set_target_default_tier(&target, hird_protocol::attach::TargetDefaultTier::FullAccess);
                app.pump_demo();
            } else if let Some(mut plate) = hird_core::target_defaults::Plate::open(&app.client.state, &target) {
                plate.key = "fullAccess";
                plate.confirming = id == "13tc";
                app.ui.set.target_defaults = Some(plate);
            }
        }
        "14" | "22" | "22k" | "15" => {
            app.ui.settings = true;
            app.ui.settings_page = Page::Targets;
            let mut panel = SshPanel::new(STORY_NOW, None);
            panel.name = "legacy".into();
            panel.host = "legacy.example.com".into();
            panel.user = "deploy".into();
            panel.existing = Some("legacy".into());
            panel.setup = SshSetup::new(SshConn { name: "legacy".into(), host: "legacy.example.com".into(), port: 22, user: "deploy".into() }, STORY_NOW);
            let b = app.ssh.as_mut();
            panel.setup.start(b);
            panel.setup.pump(b);
            if id != "14" {
                panel.setup.confirm_host(b);
                panel.setup.pump(b);
            }
            if id == "22" {
                for c in "correct horse".chars() {
                    panel.password.push(c);
                }
            }
            if id == "22k" {
                panel.method = hird_core::ssh_setup::SignInMethod::KeyFile;
            }
            if id == "15" {
                let mut secret = hird_core::ssh_setup::Secret::new();
                for c in "correct horse".chars() {
                    secret.push(c);
                }
                panel.setup.sign_in(b, hird_core::ssh_setup::Credential::Password(secret));
                panel.setup.pump(b);
            }
            app.ui.set.ssh = Some(panel);
            // Keep the legacy row (it is the server being set up) off the list's "Not set up".
        }
        "16" | "16f" => {
            app.ui.settings = true;
            app.ui.settings_page = Page::Targets;
            if id == "16f" {
                // "Could not finish": the server accepts passwords, not keys.
                app.ssh = Box::new(ScriptedSsh::new(SshScript::KeysRefused));
                let mut panel = SshPanel::new(STORY_NOW, None);
                panel.name = "legacy".into();
                panel.host = "legacy.example.com".into();
                panel.user = "deploy".into();
                panel.setup = SshSetup::new(SshConn { name: "legacy".into(), host: "legacy.example.com".into(), port: 22, user: "deploy".into() }, STORY_NOW);
                let b = app.ssh.as_mut();
                panel.setup.start(b);
                panel.setup.pump(b);
                panel.setup.confirm_host(b);
                panel.setup.pump(b);
                let mut secret = hird_core::ssh_setup::Secret::new();
                secret.push('x');
                panel.setup.sign_in(b, hird_core::ssh_setup::Credential::Password(secret));
                panel.setup.pump(b);
                app.ui.set.ssh = Some(panel);
                return;
            }
            // "Revoked": devbox's key was removed today.
            app.client.state.ssh_records.insert("devbox".into(), SetupRecord::Revoked { date: "2026-11-20".into() });
            // "Could not revoke": staging cannot be reached.
            app.ssh = Box::new(ScriptedSsh::new(SshScript::Unreachable));
            let key = hird_core::demo::ssh::demo_line("staging");
            let conn = SshConn { name: "staging".into(), host: "staging.example.com".into(), port: 22, user: "dev".into() };
            let mut revoke = Revoke::start(conn, key, STORY_NOW, app.ssh.as_mut());
            revoke.pump(app.ssh.as_mut());
            app.ui.set.revoke = Some(RevokePanel { target: "staging".into(), revoke });
        }
        "17" | "17@min" | "17@add" | "17@models" | "17@target" | "17@offline" => {
            use hird_core::settings::preferences::SettingId;
            play(app, Scene::LocalSignedOut);
            app.client.list_instances(&"devbox".into());
            app.pump_demo();
            app.ui.set.providers_target = Some("devbox".into());
            app.ui.settings = true;
            app.ui.settings_page = Page::Providers;
            match id {
                "17@add" => app.ui.set.providers_add_open = true,
                "17@models" => {
                    let target: hird_protocol::TargetId = "devbox".into();
                    if let Some(view) = hird_core::settings::providers_view(&app.client.state, &target)
                        && let Some(instance) = view.rows.into_iter().find(|row| !row.model_guidance.is_empty())
                    {
                        app.ui.set.model_guidance_panel = Some((target, instance.instance));
                    }
                }
                "17@target" => app.ui.menu = Some(crate::app::Menu::Preference(SettingId::ProviderTarget)),
                "17@offline" => app.ui.set.providers_target = Some("staging".into()),
                _ => {}
            }
        }
        "19" => {
            play(app, Scene::Notices);
            let fix = threads::fix();
            app.open(&fix, None);
            app.client.state.drafts.entry(fix).or_default().attachments = DemoHub::notice_attachments();
        }
        "20" => {
            play(app, Scene::BudgetReached);
            app.open(&threads::orchestrator(), None);
        }
        "21" => {
            app.open(&threads::orchestrator(), None);
        }
        "23" => {
            play(app, Scene::StagingReconnects);
            let k = threads::orchestrator();
            app.open(&k, None);
            app.ui.expansion.toggle_line(&k, &"o9".into());
        }
        "24" => {
            play(app, Scene::StagingReconnects);
            app.open(&threads::notes(), Some("n1".into()));
        }
        "25" => {
            play(app, Scene::Permission);
            app.open(&threads::orchestrator(), None);
        }
        "26" => {
            app.open(&threads::fix(), None);
            let (mute, unmute) = DemoHub::mute_scene();
            for k in mute {
                app.client.set_muted(&k, true);
            }
            for k in unmute {
                app.client.set_muted(&k, false);
            }
            app.ui.muted_open = true;
            // The end of the list: Muted open (a timed mute shows when it ends), Archived
            // collapsed to its header beneath it.
            app.ui.sidebar_to_end = true;
            app.ui.menu = Some(Menu::Context(threads::ci()));
        }
        "29" => {
            app.open(&threads::fix(), None);
            let cp = crate::sidebar::create_project_for(app, &"devbox".into(), "~/scratch/spike-7");
            app.ui.create_project = Some(cp);
        }
        "30a" => {
            play(app, Scene::ModeChange);
            let root = threads::orchestrator();
            app.open(&root, None);
            app.client.choose_mode(ModeTarget::Thread(root), "bypass".into());
        }
        "30" => {
            let fix = threads::fix();
            app.open(&fix, None);
            app.ui.focus_card = None;
            app.ui.menu = Some(Menu::Mode);
            app.client.choose_mode(ModeTarget::Thread(fix), "bypass".into());
        }
        id if id.starts_with("discovery") => discovery::setup(app, id),
        "35" => {
            // The sidebar collapsed to the strip, the card of one thread open as on hover.
            app.open(&threads::orchestrator(), None);
            app.ui.sidebar.collapsed = true;
            // CI integration: workers with a parent are not listed in the sidebar.
            app.ui.strip_hover_key = Some((threads::ci(), egui::Rect::NOTHING));
            // Release notes finished unseen (D114).
            app.client.set_view(&threads::notes(), hird_core::state::ViewPatch { unseen: Some(true), ..Default::default() });
            app.pump_demo();
        }
        "37" | "38" | "39" | "40" => {
            // Attachments in the composer of billing-service (devbox).
            let k = threads::billing();
            app.open(&k, None);
            let support = match id {
                "38" => hird_protocol::Support::Unsupported,
                "39" => hird_protocol::Support::Unknown,
                _ => hird_protocol::Support::Supported,
            };
            if let Some(e) = app.client.state.transcripts.get_mut(&k).and_then(|t| t.effective.as_mut()) {
                e.image_input = support;
            }
            let draft = app.client.state.drafts.entry(k.clone()).or_default();
            match id {
                "37" => {
                    draft.text = "The trace from the failing run, and the latency plot.".into();
                    draft.attachments = vec![DemoHub::uploading(1, "trace.log", 0.62), DemoHub::chip(2, "plot.png", Some("image/png"), true)];
                }
                "38" => {
                    draft.text = "This is the flow I mean.".into();
                    draft.attachments = vec![
                        DemoHub::chip(2, "diagram.png", Some("image/png"), true),
                        DemoHub::failed(3, "build-cache.tar", "build-cache.tar is larger than 512 MiB."),
                    ];
                }
                "39" => {
                    draft.text = "Make the settings page look like this sketch.".into();
                    draft.attachments = vec![DemoHub::chip(4, "sketch.png", Some("image/png"), true), DemoHub::chip(5, "notes.md", Some("text/markdown"), true)];
                }
                _ => {
                    draft.text = "Compare these two logs.".into();
                    draft.attachments = vec![DemoHub::chip(5, "run-1.log", None, true)];
                    app.ui.drop_preview = true;
                }
            }
            for name in ["plot.png", "diagram.png", "sketch.png"] {
                app.files.set_thumb(crate::files::ThumbKey::Path(format!("/home/dev/Pictures/{name}")), Some(crate::files::demo_thumb()));
            }
            app.ui.focus_card = None;
        }
        "41" => {
            // A sidebar row's right-click menu (D109); the row keeps its hover colour (D108).
            app.open(&threads::fix(), None);
            app.ui.focus_card = None;
            app.ui.menu = Some(Menu::Context(threads::ci()));
        }
        "110" | "111" | "112" => {
            // The rate-limit panel (D161): one Claude account used on local and devbox (5h
            // used up, weekly at 55%) and one Codex account at 55% of its week. 111: the
            // Claude account's tooltip. 112: the collapsed strip's tiny form.
            app.open(&threads::orchestrator(), None);
            match id {
                "111" => app.ui.limits_tip_force = Some("claude:demo0001".into()),
                "112" => app.ui.sidebar.collapsed = true,
                _ => {}
            }
        }
        "projects-machines" | "projects-machines-worktrees" | "projects-strip" | "projects-draft" => {
            // api is checked out on local and devbox: unpinned, the orchestrator lists it on
            // local beside CI integration on devbox, under one project heading.
            app.client.state.view.entry(threads::orchestrator()).or_default().pinned = false;
            app.client.state.view.entry(threads::users()).or_default().unseen = true;
            app.open(&threads::ci(), None);
            app.ui.sidebar.width = 380.0;
            if id == "projects-machines-worktrees" {
                app.ui.grouping.worktree = true;
            }
            if id == "projects-strip" {
                app.ui.sidebar.collapsed = true;
            }
            if id == "projects-draft" {
                let local = hird_protocol::TargetId::new("local");
                let api = app.client.state.projects.iter().find(|p| p.target == local && p.name == "api").map(|p| p.id.clone());
                if let Some(api) = api {
                    let d = app.client.new_thread(local, None);
                    app.client.set_draft_project(d, &api);
                    app.ui.menu = Some(Menu::DraftMachine);
                }
                app.pump_demo();
            }
        }
        "36" => {
            // The sidebar dragged wider.
            app.open(&threads::orchestrator(), None);
            app.ui.sidebar.width = 440.0;
        }
        "34" => {
            // A thread on a stopped WSL distro (D96): readable from the cache; the composer and
            // control row give way to one line with Start it.
            play(app, Scene::Notices);
            let wsl = hird_protocol::TargetId::new("wsl-ubuntu");
            let key = hird_core::ThreadKey::new(wsl, hird_protocol::ThreadId::new("t-wsl-build"));
            let hs = threads::notes();
            app.open(&hs, None);
            if let Some(mut rec) = app.client.state.threads.get(&hs).cloned() {
                rec.summary.id = key.thread.clone();
                rec.summary.title = "Port the build script".into();
                app.client.state.threads.insert(key.clone(), rec);
            }
            if let Some(t) = app.client.state.transcripts.get(&hs).cloned() {
                app.client.state.transcripts.insert(key.clone(), t);
            }
            app.client.state.selection = hird_core::state::Selection::Thread(key);
        }
        "33" => {
            // Mute, with "Until" chosen and its calendar dropdown open (D112).
            app.open(&threads::fix(), None);
            app.ui.focus_card = None;
            app.apply(vec![crate::app::Action::OpenMute(threads::billing(), false)]);
            if let Some(d) = &mut app.ui.mute {
                d.choice = hird_core::mute::MuteChoice::Until;
                d.calendar_open = true;
            }
        }
        "42" => {
            app.open(&threads::fix(), None);
            app.ui.focus_card = None;
            app.apply(vec![crate::app::Action::OpenDelete(threads::billing())]);
        }
        "43" => {
            app.open(&threads::fix(), None);
            app.ui.focus_card = None;
            app.apply(vec![crate::app::Action::OpenArchive(threads::billing())]);
        }
        "44" | "46" => {
            // Turns that ended while nobody looked (D114): Release notes and Explain the
            // handshake, both listed in the sidebar (workers with a parent are not); Release
            // notes is also in the docked panel and the pill.
            app.open(&threads::orchestrator(), None);
            for k in [threads::notes(), threads::handshake()] {
                app.client.set_view(&k, hird_core::state::ViewPatch { unseen: Some(true), ..Default::default() });
            }
            app.pump_demo();
            if id == "46" {
                // A parent too, so the pill shows all three relations (D118).
                if let Some(r) = app.client.state.threads.get_mut(&threads::orchestrator()) {
                    r.summary.spawned_by = Some(threads::notes().address());
                }
            }
        }
        "45" => {
            // The ordering menu (D116) over a list whose groups float what needs the user
            // and what finished unseen to the top.
            app.open(&threads::orchestrator(), None);
            app.client.set_view(&threads::notes(), hird_core::state::ViewPatch { unseen: Some(true), ..Default::default() });
            app.pump_demo();
            app.ui.ordering.order = hird_core::sidebar::Order::AToZ;
            app.ui.menu = Some(Menu::Ordering);
        }
        "150" | "151" | "152" | "153" | "154" | "155" | "156" => {
            // The budget in the card (150–155) and the docked panel (156), P352: no time
            // limit (the default, P351), 12 hours, out of time, out of turns; the duration's
            // right-click menu extending a limit (154) and setting one (155).
            match id {
                "151" | "154" => play(app, Scene::BudgetTimeLimit),
                "152" | "156" => play(app, Scene::BudgetOutOfTime),
                "153" => play(app, Scene::BudgetReached),
                "155" => {
                    // This hirdd can set a limit; there is none yet.
                    play(app, Scene::BudgetTimeLimit);
                    let root = threads::orchestrator().address();
                    app.client.set_time_limit(&root, None);
                    app.pump_demo();
                }
                _ => {}
            }
            app.open(&threads::orchestrator(), None);
            app.ui.panel = if id == "156" { PanelMode::Docked } else { PanelMode::Card };
            app.ui.open_budget_menu = matches!(id, "154" | "155");
        }
        "130" | "131" | "132" | "132h" | "133" => {
            // An orchestrator with 30 related agents (D168), 7 of them alive. 130: the pill —
            // the alive ones, then "more (23)". 131: the card opened from "more", scrolled to
            // the hidden ones. 132: docked, the finished folded under "17 inactive". 133: two
            // more running than the pill has room for: "more (23 · 2 alive)".
            play(app, Scene::ManyAgents);
            app.open(&threads::orchestrator(), None);
            match id {
                "131" => {
                    app.ui.panel = PanelMode::Card;
                    app.ui.card_to_hidden = true;
                }
                "132" | "132h" => {
                    app.ui.panel = PanelMode::Docked;
                    app.ui.dock_to_fold = true;
                    if id == "132h" {
                        crate::ux_side::set_forced(vec![(format!("agents.row.{}", threads::search()), hird_core::design::Interaction { hovered: true, ..Default::default() })]);
                    }
                }
                "133" => {
                    for t in ["t-many-cx01", "t-many-cx02"] {
                        let key = hird_core::key::ThreadKey::new("local", t);
                        if let Some(r) = app.client.state.threads.get_mut(&key) {
                            r.summary.state = hird_protocol::ThreadState::Running;
                            r.summary.preview = "running cargo test -p auth".into();
                        }
                    }
                }
                _ => {}
            }
        }
        "95" | "96" => {
            // Claude Code's own subagents (D151): search-service, started by the user here,
            // has one HIRD worker (index-rebuild) and two subagents of its own. 95: its docked
            // panel lists all three as Workers; 96: one subagent opened, read-only.
            play(app, Scene::HarnessSubagents);
            if let Some(r) = app.client.state.threads.get_mut(&threads::search()) {
                r.summary.spawned_by = None;
            }
            if id == "95" {
                app.open(&threads::search(), None);
            } else {
                app.open(&threads::search(), None);
                app.open(&threads::subagent_explore(), None);
            }
        }
        "47" => {
            // A thread started by the user with one worker: the pill has one cluster.
            app.open(&threads::search(), None);
            if let Some(r) = app.client.state.threads.get_mut(&threads::search()) {
                r.summary.spawned_by = None;
            }
        }
        "60" | "61" | "62" | "63" => {
            // Pull requests (D119, D120): every badge state in the sidebar and the docked
            // panel — open with failing checks, a draft with +1, merged, create, and one whose
            // target's az is signed out — then the +1 list, the badge menu, and the modal.
            app.open(&threads::orchestrator(), None);
            let keys: Vec<_> = app.client.state.threads.keys().cloned().collect();
            app.client.forge_visible(&keys, STORY_NOW);
            if let Some(h) = &hub {
                h.drain();
            }
            app.pump_demo();
            match id {
                "61" => app.ui.pr_more_force = Some(threads::billing()),
                "62" => app.ui.menu = Some(Menu::PrBadge(threads::billing())),
                "63" => {
                    app.client.open_create_pr(&threads::fix());
                    if let Some(h) = &hub {
                        h.drain();
                    }
                    app.pump_demo();
                }
                _ => {}
            }
        }
        "69" | "70" => {
            // Several rows selected (D138): CI integration, Fix frame decoder and Release notes
            // (Ctrl+click, across three groups) with Fix frame decoder open; the bar under the
            // list. 70: the selection's menu, right-clicked on CI integration.
            use hird_core::bulk::Click;
            app.open(&threads::fix(), None);
            let order = crate::commander::sidebar_order(app);
            for k in [threads::ci(), threads::fix(), threads::notes()] {
                app.ui.list_sel.click(&order, &k, Click::Toggle, None);
            }
            app.ui.list_order = order;
            if id == "70" {
                app.ui.menu = Some(Menu::Selection(threads::ci()));
            }
        }
        "90" | "91" | "92" | "93" => {
            // Agents talking to agents (D150). 90: the orchestrator starts a worker, messages
            // billing-service, hears back, and waits — each a line with the other agent as a
            // pill. 91: the message and the reply opened. 92: users-service (Claude Code) and
            // its own subagents. 93: the SendMessage that resumed a subagent opened, with its
            // raw call (the JSON the owner saw) behind "Raw call".
            play(app, Scene::AgentCalls);
            let (k, first) = if matches!(id, "90" | "91") { (threads::orchestrator(), "ac1") } else { (threads::users(), "ua1") };
            app.open(&k, None);
            // users-service's turn is finished: opened again (D156) so its calls show.
            if matches!(id, "92" | "93") {
                app.ui.worked.toggle(&k, &"u-t4".into());
            }
            match id {
                "91" => {
                    app.ui.expansion.toggle_line(&k, &"ac4".into());
                    app.ui.expansion.toggle_line(&k, &"ac5".into());
                }
                "93" => {
                    app.ui.expansion.toggle_line(&k, &"ua3".into());
                    app.ui.expansion.toggle_raw(&k, &"ua3".into());
                }
                _ => {}
            }
            app.ui.scroll_to = Some(if id == "93" { "ua3" } else { first }.into());
            app.ui.scroll_end = false;
        }
        "76" | "77" => {
            // Claude Code's markup made readable (D141): a pasted log (collapsed), a slash
            // command chip, a reminder behind "Context", notices for a subagent's report and
            // background tasks. 75: the paste and the context opened, one notice expanded.
            play(app, Scene::HarnessMarkup);
            let k = threads::users();
            app.open(&k, None);
            // The notices are in a finished turn: opened again (D156) so they show.
            app.ui.worked.toggle(&k, &"u-t3".into());
            if id == "77" {
                app.ui.expansion.toggle_pasted(&k, &"um1".into(), 1);
                app.ui.expansion.toggle_context(&k, &"um1".into());
                app.ui.expansion.toggle_line(&k, &"um6".into());
            }
            app.ui.scroll_to = Some("um1".into());
            app.ui.scroll_end = false;
        }
        "d-paste" => {
            // The terminal panel open, a three-line paste waiting for the user.
            terminal(app, "panel-open");
            let key = app.client.state.selected_thread().cloned();
            if let Some(id) = key.and_then(|k| app.browsers.terms.panels.get(&k).map(|p| p.active))
                && let Some(s) = app.browsers.terms.get_mut(id)
            {
                s.paste_confirm = Some("cargo build\ncargo test -p auth\nrm -rf target/tmp\n".into());
            }
        }
        // Production descriptors whose triggers the demo lacks (an Ultrafast offer, a page's
        // engine), shown on the production host.
        "d-ultrafast" | "d-page-alert" | "d-page-confirm" | "d-page-prompt" => {
            app.open(&threads::fix(), None);
            let origin = "preview-1042.staging.internal.acme-platform.example.com:5173";
            app.ui.scene_dialog = Some(match id {
                "d-ultrafast" => hird_core::dialog_view::ultrafast_consent(),
                "d-page-alert" => hird_core::dialog_view::page_dialog(0, "localhost:5173", "Your changes were saved.", ""),
                "d-page-confirm" => hird_core::dialog_view::page_dialog(1, origin, "You have unsaved changes in the migration editor. Leave this page and discard them? The draft on the server is kept for 24 hours.", ""),
                _ => hird_core::dialog_view::page_dialog(2, origin, "Name the snapshot. It appears in the history panel and in the export file name.", "before-split-sessions"),
            });
        }
        "d-rename" => {
            app.open(&threads::fix(), None);
            app.ui.rename = Some((threads::parser(), "Try the new parser".into()));
        }
        "d-open-address" => {
            app.open(&threads::fix(), None);
            app.ui.open_address = Some((threads::fix(), "5173".into(), None));
        }
        "d-inbox-edit-proof" | "d-inbox-table" | "d-inbox-inputs" | "d-inbox-image" | "d-inbox-nested" | "d-inbox-many" | "d-inbox-many@min" | "d-inbox-many28" | "d-inbox-many28@min" | "d-inbox-long" | "d-inbox-long@min" => {
            app.open(&threads::fix(), None);
            let layout = match id {
                "d-inbox-table" => serde_json::json!({ "type": "column", "children": [
                    { "type": "text", "text": "Three migrations are waiting for staging." },
                    { "type": "table", "columns": ["Migration", "Tables", "Estimate"], "rows": [
                        ["0042_split_sessions", "sessions, tokens", "4 min"],
                        ["0043_drop_legacy_auth", "auth_legacy", "under a minute"],
                        ["0044_backfill_refresh_tokens", "tokens", "about 20 min on the full table"] ] },
                    { "type": "text", "text": "The backfill locks tokens while it runs.", "tone": "warning" },
                    { "type": "button", "id": "run", "label": "Run all three", "kind": "primary" },
                    { "type": "button", "id": "first", "label": "Run the first two" } ] }),
                "d-inbox-edit-proof" => serde_json::json!({ "type": "column", "children": [
                    { "type": "textInput", "id": "repo", "label": "Repository", "default": "example/source" },
                    { "type": "textInput", "id": "notes", "label": "Notes", "multiline": true },
                    { "type": "select", "id": "disabled", "label": "Unavailable selector", "disabled": true,
                      "default": "fixed", "options": [{ "value": "fixed", "label": "Fixed" }] },
                    { "type": "textInput", "id": "token", "label": "Token", "secret": true }
                ] }),
                "d-inbox-inputs" => serde_json::json!({ "type": "column", "children": [
                    { "type": "select", "id": "env", "label": "Environment", "required": true,
                      "options": [{ "value": "staging", "label": "Staging" }, { "value": "prod", "label": "Production" }] },
                    { "type": "number", "id": "replicas", "label": "Replicas", "default": 3, "help": "Between 1 and 12." },
                    { "type": "slider", "id": "canary", "label": "Canary share", "min": 0, "max": 100, "step": 5, "default": 10 },
                    { "type": "toggle", "id": "notify", "label": "Tell the release channel" },
                    { "type": "progress", "value": 0.4 },
                    { "type": "button", "id": "go", "label": "Deploy", "kind": "primary" } ] }),
                "d-inbox-image" => serde_json::json!({ "type": "column", "children": [
                    { "type": "text", "text": "The visual diff found one change on the login page." },
                    { "type": "image", "src": "https://ci.example.com/diffs/login-1042.png", "alt": "Login page · before and after" },
                    { "type": "radio", "id": "verdict", "label": "Is it intended?", "options": [
                        { "value": "yes", "label": "Yes, accept the new baseline" },
                        { "value": "no", "label": "No, fail the build", "detail": "The pull request is marked failing." } ] },
                    { "type": "button", "id": "send", "label": "Send", "kind": "primary" },
                    { "type": "button", "id": "reject", "label": "Fail the build", "kind": "danger" } ] }),
                "d-inbox-many28" | "d-inbox-many28@min" => {
                    let mut children = vec![serde_json::json!({ "type": "text", "text": "The release candidate passed staging. Choose how to roll it out." })];
                    for n in 1..=28 {
                        children.push(serde_json::json!({ "type": "button", "id": format!("a{n}"), "label": format!("Rollout plan {n}"), "kind": if n == 1 { "primary" } else { "normal" } }));
                    }
                    serde_json::json!({ "type": "column", "children": children })
                }
                "d-inbox-long" | "d-inbox-long@min" => serde_json::json!({ "type": "column", "children": [
                    { "type": "text", "text": "The release candidate passed staging. What next?" },
                    { "type": "button", "id": "ship", "kind": "primary",
                      "label": "Ship to production now, then announce it in every release channel and page the on-call owner for each affected service" },
                    { "type": "button", "id": "hold", "label": "Hold" } ] }),
                "d-inbox-many" | "d-inbox-many@min" => serde_json::json!({ "type": "column", "children": [
                    { "type": "text", "text": "The release candidate passed staging. What next?" },
                    { "type": "button", "id": "ship", "label": "Ship to production now", "kind": "primary" },
                    { "type": "button", "id": "canary", "label": "Start a 10% canary" },
                    { "type": "button", "id": "hold", "label": "Hold until tomorrow morning" },
                    { "type": "button", "id": "notes", "label": "Write the release notes first" },
                    { "type": "button", "id": "abort", "label": "Abort the release", "kind": "danger" } ] }),
                _ => serde_json::json!({ "type": "column", "children": [
                    { "type": "group", "label": "Source", "children": [
                        { "type": "textInput", "id": "repo", "label": "Repository", "default": "acme/platform" },
                        { "type": "row", "children": [
                            { "type": "checkbox", "id": "tags", "label": "Include tags" },
                            { "type": "checkbox", "id": "lfs", "label": "Fetch LFS objects" } ] } ] },
                    { "type": "group", "label": "Credentials", "children": [
                        { "type": "textInput", "id": "token", "label": "Token", "secret": true, "required": true },
                        { "type": "text", "text": "Kept only until the mirror is set up.", "style": "caption" } ] },
                    { "type": "multiSelect", "id": "branches", "label": "Branches", "options": [
                        { "value": "main", "label": "main" }, { "value": "release", "label": "release/*" } ] },
                    { "type": "button", "id": "mirror", "label": "Set up the mirror", "kind": "primary" } ] }),
            };
            let target = app.client.state.targets[0].entry.id.clone();
            let title = match id { "d-inbox-edit-proof" => "Inbox edit proof", "d-inbox-table" => "Run the staging migrations?", "d-inbox-inputs" => "Deploy billing-service", "d-inbox-image" => "Review a visual change", "d-inbox-many" | "d-inbox-many@min" | "d-inbox-many28" | "d-inbox-many28@min" | "d-inbox-long" | "d-inbox-long@min" => "Release 2.14", _ => "Mirror a repository" };
            let request_id = if id == "d-inbox-edit-proof" { "inbox-edit-proof" } else { "d1" };
            let request = serde_json::json!({ "requestId": request_id, "state": "pending", "requestKind": "dialog", "title": title,
                "source": { "channelId": "c1", "name": "deployer" }, "channelOpen": true, "layout": layout });
            if let Ok(inbox) = serde_json::from_value(serde_json::json!({ "target": target, "requests": [request], "channels": [{ "channelId": "c1", "name": "deployer", "connected": true }] })) {
                app.client.state.inbox.replace(inbox);
                app.ui.inbox_dialog = Some((target, request_id.into()));
            }
        }
        "d-quit" => {
            app.open(&threads::fix(), None);
            app.ui.quit_confirm = true;
        }
        "d-update-now" => {
            app.open(&threads::fix(), None);
            app.ui.update_now = Some(hird_core::components::UpdateNowDialog {
                target: threads::fix().target.clone(),
                title: "Update hirdd on devbox now?".into(),
                body: "2 turns running there are interrupted while it restarts; they continue when it is back.".into(),
            });
        }
        "d-update-notice" => {
            app.open(&threads::fix(), None);
            app.updater.notice = Some("The installer ran, but this is still build 1064. Run it again from Settings → About.".into());
        }
        "71" => {
            // The bulk Archive confirmation (D111, D138): five chosen, two can be archived;
            // two are running and one is in use in a terminal.
            app.open(&threads::fix(), None);
            let keys = [threads::users(), threads::billing(), threads::search(), threads::orchestrator(), threads::handshake()];
            app.ui.bulk_archive = Some(hird_core::bulk::BulkArchiveDialog::new(&app.client.state, &keys, STORY_NOW));
        }
        "72" => {
            // A group header's menu (D138): "api · devbox" (CI integration's), opened from its
            // dots.
            app.open(&threads::fix(), None);
            if let Some(id) = hird_core::sidebar::section_of(&app.client.state, app.ui.grouping, &threads::ci()) {
                app.ui.menu = Some(Menu::Header(id));
            }
        }
        "73" => {
            // After a bulk Archive: one report of what did not simply succeed (D138).
            use hird_core::bulk::Outcome;
            app.open(&threads::fix(), None);
            app.client.bulk_report = hird_core::bulk::archive_report(&[
                ("users-service".into(), Outcome::Ok),
                ("Release notes".into(), Outcome::Failed("staging is offline".into())),
                ("billing-service".into(), Outcome::Uncertain),
            ]);
        }
        "74" | "75" => {
            // D140: the holder will not let go (74), or the thread was just taken over (75).
            let k = threads::handshake();
            app.open(&k, None);
            app.pump_demo();
            if let Some(h) = &hub {
                if id == "74" {
                    h.block_take_over(&k, Some("Claude Code runs it as a background session; it cannot be continued elsewhere until that session is stopped there (claude stop 7f3a2c91)"));
                    h.drain();
                } else {
                    app.client.take_over(&k);
                }
            }
            app.pump_demo();
        }
        "78" | "79" => {
            // The Move dialog (D144). 78: Fix frame decoder, whose harness (Codex) moves its
            // folder too. 79: billing-service, whose harness (Claude Code) cannot: only where
            // HIRD lists it changes.
            app.open(&threads::fix(), None);
            let key = if id == "78" { threads::fix() } else { threads::billing() };
            app.ui.move_dialog = Some(hird_core::moving::MoveDialog::new(&app.client.state, &[key]));
        }
        "80" | "81" => {
            // A row dragged to another group (D144). 76: billing-service over "hird" on its own
            // machine (the group is outlined; "Move to hird"). 77: search-service (gpu-box) over
            // the same group: refused, "A thread cannot move to another machine".
            app.open(&threads::fix(), None);
            let key = if id == "80" { threads::billing() } else { threads::search() };
            let over = hird_core::sidebar::section_of(&app.client.state, app.ui.grouping, &threads::fix());
            app.ui.drag = Some(crate::app::DragRows { keys: vec![key], force_over: over });
        }
        "82" => {
            // After a move that needed no confirmation: the bar's notice with Undo (D144).
            app.open(&threads::fix(), None);
            let keys = [threads::billing(), threads::users()];
            app.client.move_notice = Some(hird_core::moving::notice(&app.client.state, &keys, "hird"));
        }
        "68" | "68@min" | "68@report" | "68@offer" | "68@ready" | "68@retry" | "68@pc-update" | "68@diagnosis-error" => {
            // Settings → About: version, build, links, components (D137).
            app.ui.settings = true;
            app.ui.settings_page = Page::About;
            match id {
                "68@offer" | "68@ready" | "68@retry" => demo_update_offer(app, id),
                "68@pc-update" => {
                    let hub = app.demo.clone().unwrap();
                    hub.set_hello_fixture("0.1.0+1074", "lab-hub", "Lab");
                    app.client = hird_core::client::Client::new(Box::new(hub), "0.1.0+1075", hird_protocol::ClientId::new("about-review"));
                    app.pump_demo();
                }
                "68@diagnosis-error" => {
                    app.troubleshoot.open = true;
                    app.troubleshoot.error = Some("The diagnosis timed out. Check the target connection and try again.".into());
                    crate::ux_side::request_scroll(&app.ctx, "settings.scroll", 470.0);
                }
                _ => {}
            }
            if id == "68@report" {
                app.troubleshoot.open = true;
                app.troubleshoot.symptom = "The target list continues to show an offline server.".into();
                app.troubleshoot.report = "Source revision demo

The target is offline. The hub retains its last provider list until the target reconnects.".into();
                crate::ux_side::request_scroll(&app.ctx, "settings.scroll", 470.0);
            }
        }
        "49" | "49@min" | "49@hover" | "49@focus" | "49@language" | "49@min-language" | "49@fallback" | "49@stale" => {
            use hird_core::design::Interaction;
            use hird_core::display::Renderer;
            use hird_core::settings::preferences::SettingId;
            app.ui.settings = true;
            app.ui.settings_page = Page::Window;
            match id {
                "49@hover" => crate::ux_side::set_forced(vec![(
                    "settings.row.voiceLanguage.choice".into(),
                    Interaction { hovered: true, ..Default::default() },
                )]),
                "49@focus" => crate::ux_side::set_forced(vec![(
                    "settings.row.tray.toggle".into(),
                    Interaction { focused: true, ..Default::default() },
                )]),
                "49@language" | "49@min-language" => app.ui.menu = Some(Menu::Preference(SettingId::VoiceLanguage)),
                "49@fallback" => {
                    app.display.file.renderer = Renderer::Vulkan;
                    app.display.started_with = Renderer::Vulkan;
                    app.display.file.crashed = Some(Renderer::Vulkan);
                    app.display.in_use.renderer = Renderer::Software;
                    app.display.in_use.software = true;
                    app.display.in_use.backend = Some("OpenGL".into());
                    app.display.in_use.fell_back = Some("Vulkan did not finish starting".into());
                }
                "49@stale" => {
                    app.ui.voice_language = "eo".into();
                }
                _ => {}
            }
        }
        "settings-keyboard" => {
            app.ui.settings = true;
            app.ui.settings_page = Page::Keyboard;
        }
        "settings-android" | "settings-android@min" | "settings-android@listening" | "settings-android@focus" => {
            app.ui.settings = true;
            app.ui.settings_page = Page::Android;
            if id != "settings-android" {
                app.client.state.hub.tailscale_attach = Some(true);
                app.client.state.hub.tailscale_status = Some("Listening on the PC’s Tailscale addresses.".into());
            }
            if id == "settings-android@focus" {
                crate::ux_side::set_forced(vec![(
                    "settings.row.tailscaleAttach.toggle".into(),
                    hird_core::design::Interaction { focused: true, ..Default::default() },
                )]);
            }
        }
        "settings-hubs" | "settings-hubs@min" | "settings-hubs@rename" | "settings-hubs@remove" | "settings-hubs@add" | "settings-hubs@retire" | "settings-hubs@retire-blocked" => {
            app.ui.settings = true;
            app.ui.settings_page = Page::Hubs;
            #[cfg(feature = "hub")]
            {
                use crate::app::{DeskHubs, hubs::{SavedHub, SavedHubs}};
                let remote = SavedHub {
                    address: Some("workstation.example.test:9876".into()),
                    label: Some("Workstation".into()),
                    host_name: Some("workstation".into()),
                    ..Default::default()
                };
                let key = remote.key();
                app.desk_hubs = Some(DeskHubs::for_test(SavedHubs::in_memory(vec![
                    SavedHub::default(),
                    remote,
                    SavedHub { address: Some("lab.example.test:9876".into()), label: Some("Lab".into()), ..Default::default() },
                ], 0)));
                app.ui.set.hub_add_open = id == "settings-hubs@add";
                app.ui.hub_remove_confirm = (id == "settings-hubs@remove").then(|| key.clone());
                app.ui.hub_rename = (id == "settings-hubs@rename").then(|| (key.clone(), "Workstation".into()));
                if matches!(id, "settings-hubs@retire" | "settings-hubs@retire-blocked") {
                    app.ui.remove_local = Some(crate::app::local_choice::RemoveLocal { switch_to: Some(1) });
                    app.ui.set.retire_hub_key = (id == "settings-hubs@retire-blocked").then(|| "missing.example.test:9876".into());
                }
            }
        }
        "settings-advanced" | "settings-advanced@min" | "settings-advanced@send"
        | "settings-advanced@target" | "settings-advanced@transfer" | "settings-advanced@clear-cache"
        | "settings-advanced@offer" | "settings-advanced@ready" | "settings-advanced@retry" | "settings-advanced@wsl-error" => {
            use hird_core::settings::preferences::SettingId;
            app.ui.settings = true;
            app.ui.settings_page = Page::Advanced;
            app.client.state.hub.always = Some(true);
            app.client.state.hub.transfer_candidates = Some(Ok(vec![
                hird_protocol::attach::HubTransferCandidate {
                    target_id: "devbox".into(), label: "devbox".into(), eligible: true, reason: None, warning: None,
                },
                hird_protocol::attach::HubTransferCandidate {
                    target_id: "staging".into(), label: "staging".into(), eligible: false, reason: Some("This target is offline.".into()), warning: None,
                },
            ]));
            app.ui.transfer_target = Some("devbox".into());
            match id {
                "settings-advanced@send" => app.ui.menu = Some(Menu::Preference(SettingId::SendKey)),
                "settings-advanced@target" => {
                    app.ui.menu = Some(Menu::Preference(SettingId::DiagnosticTarget));
                    crate::ux_side::request_scroll(&app.ctx, "settings.scroll", 405.0);
                }
                "settings-advanced@transfer" => app.ui.transfer_confirm = Some("devbox".into()),
                "settings-advanced@clear-cache" => app.ui.set.clear_cache_confirm = true,
                "settings-advanced@offer" | "settings-advanced@ready" | "settings-advanced@retry" => demo_update_offer(app, id),
                #[cfg(feature = "hub")]
                "settings-advanced@wsl-error" => app.demo_failed_wsl_update(),
                _ => {}
            }
        }
        "settings-skills" | "settings-skills@min" | "settings-skills@new" | "settings-skills@editor"
        | "settings-skills@remove" | "settings-skills@name-hover" | "settings-skills@long" => {
            use hird_core::design::Interaction;
            app.ui.settings = true;
            app.ui.settings_page = Page::Skills;
            crate::catalog_settings::seed_demo_catalog(app);
            match id {
                "settings-skills@new" => crate::catalog_settings::open_demo_editor(app, false, false),
                "settings-skills@editor" => crate::catalog_settings::open_demo_editor(app, true, false),
                "settings-skills@long" => {
                    crate::catalog_settings::open_demo_editor(app, true, false);
                    crate::catalog_settings::demo_long_editor(app);
                    crate::ux_side::request_scroll(&app.ctx, "settings.scroll", 395.0);
                }
                "settings-skills@remove" => crate::catalog_settings::open_demo_editor(app, true, true),
                "settings-skills@name-hover" => crate::ux_side::set_forced(vec![(
                    "settings.row.skill.hird.release-notes".into(),
                    Interaction { hovered: true, ..Default::default() },
                )]),
                _ => {}
            }
        }
        "settings-appearance" | "settings-appearance@min" | "settings-appearance@custom"
        | "settings-appearance@theme-menu" | "settings-appearance@font-menu"
        | "settings-appearance@step-focus" | "settings-appearance@limits" => {
            use hird_core::design::Interaction;
            use hird_core::settings::preferences::SettingId;
            app.ui.settings = true;
            app.ui.settings_page = Page::Appearance;
            let base = if app.ui.theme == ThemeChoice::Light { "light" } else { "dark" };
            let samples: &[(&str, &str, &str)] = if id == "settings-appearance@custom" {
                &[
                    ("Harbour Blue", "dark", "#5387C4"),
                    ("Harbour Mist", "light", "#3969A4"),
                ]
            } else {
                &[("Harbour Blue", base, "#5387C4")]
            };
            let catalog = std::sync::Arc::make_mut(&mut app.ui.themes);
            for &(name, theme_base, primary) in samples {
                let theme = serde_json::to_vec(&serde_json::json!({
                    "name": name, "base": theme_base, "colors": { "primary": primary }
                })).unwrap();
                catalog.import(hird_core::themes::Theme::parse(&theme).unwrap(), false).unwrap();
                if theme_base == base {
                    catalog.selected = name.into();
                }
            }
            match id {
                "settings-appearance@theme-menu" => app.ui.menu = Some(Menu::Preference(SettingId::ThemeMode)),
                "settings-appearance@font-menu" => app.ui.menu = Some(Menu::Preference(SettingId::NormalFont)),
                "settings-appearance@step-focus" => crate::ux_side::set_forced(vec![(
                    "settings.row.fontSize.action.larger".into(),
                    Interaction { focused: true, ..Default::default() },
                )]),
                "settings-appearance@limits" => {
                    app.ui.font_size = hird_core::settings::appearance::FONT_SIZE_MAX;
                    crate::ux_side::set_forced(vec![(
                        "settings.row.fontSize.action.larger".into(),
                        Interaction { focused: true, ..Default::default() },
                    )]);
                }
                _ => {}
            }
        }
        "settings-approvals" | "settings-approvals@min" | "settings-approvals@menu"
        | "settings-approvals@focus" | "settings-approvals@selected" | "settings-approvals@stale" => {
            use hird_core::design::Interaction;
            use hird_core::settings::{explanation_choices, preferences::SettingId};
            app.ui.settings = true;
            app.ui.settings_page = Page::Approvals;
            let connected: Vec<_> = app.client.state.targets.iter().filter(|target| target.connected())
                .map(|target| target.entry.id.clone()).collect();
            for target in &connected {
                app.client.list_instances(target);
            }
            app.pump_demo();
            let choices = explanation_choices(&app.client.state);
            match id {
                "settings-approvals@menu" => app.ui.menu = Some(Menu::Preference(SettingId::ApprovalMain)),
                "settings-approvals@focus" => crate::ux_side::set_forced(vec![(
                    "settings.row.approvalFallback.choice".into(),
                    Interaction { focused: true, ..Default::default() },
                )]),
                "settings-approvals@selected" | "settings-approvals@stale" => {
                    app.client.state.hub.explanations.main = choices.first().map(|(model, _)| model.clone());
                    app.client.state.hub.explanations.fallback = choices.get(1).map(|(model, _)| model.clone());
                    if id.ends_with("@stale") && let Some((chosen, _)) = choices.first() {
                        for provider in app.client.state.targets.iter_mut().flat_map(|target| &mut target.providers) {
                            if provider.instance == chosen.instance {
                                for model in &mut provider.models {
                                    if model.id == chosen.model { model.hidden = true; }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        "settings-notifications" | "settings-notifications@min" | "settings-notifications@hover"
        | "settings-notifications@focus" | "settings-notifications@menu" | "settings-notifications@off" => {
            use hird_core::design::Interaction;
            use hird_core::settings::preferences::SettingId;
            app.ui.settings = true;
            app.ui.settings_page = Page::Notifications;
            match id {
                "settings-notifications@hover" => crate::ux_side::set_forced(vec![(
                    "settings.row.notificationSound.choice".into(),
                    Interaction { hovered: true, ..Default::default() },
                )]),
                "settings-notifications@focus" => crate::ux_side::set_forced(vec![(
                    "settings.row.includeQuestions.toggle".into(),
                    Interaction { focused: true, ..Default::default() },
                )]),
                "settings-notifications@menu" => app.ui.menu = Some(Menu::Preference(SettingId::NotificationSound)),
                "settings-notifications@off" => app.client.state.hub.notifications.enabled = false,
                _ => {}
            }
        }
        "settings-terminal" | "settings-terminal@min" | "settings-terminal@hover"
        | "settings-terminal@focus" | "settings-terminal@changed" => {
            use hird_core::design::Interaction;
            app.ui.settings = true;
            app.ui.settings_page = Page::Terminal;
            match id {
                "settings-terminal@hover" => crate::ux_side::set_forced(vec![(
                    "settings.row.copyOnSelect.toggle".into(),
                    Interaction { hovered: true, ..Default::default() },
                )]),
                "settings-terminal@focus" => crate::ux_side::set_forced(vec![(
                    "settings.row.confirmMultilinePaste.toggle".into(),
                    Interaction { focused: true, ..Default::default() },
                )]),
                "settings-terminal@changed" => {
                    app.ui.terminal.copy_on_select = true;
                    app.ui.terminal.ctrl_v_to_shell = true;
                    app.ui.terminal.confirm_multiline_paste = false;
                }
                _ => {}
            }
        }
        "commander-open-proof" => {
            app.open(&threads::orchestrator(), None);
            app.ui.focus_composer = true;
        }
        "commander-reopen-proof" => {
            use hird_core::commands::Cmd;
            app.open(&threads::orchestrator(), None);
            let mut commander = crate::commander::CommanderUi::at(None, None);
            commander.query = "Commander".into();
            commander.scene_cursor(Cmd::Commander, true);
            app.ui.commander = Some(commander);
        }
        "commander-type-enter-proof" | "commander-pointer-back-proof" => {
            use hird_core::commands::Cmd;
            app.open(&threads::orchestrator(), None);
            let mut commander = crate::commander::CommanderUi::at(None, None);
            let cursor = if id == "commander-pointer-back-proof" { Cmd::Model } else { Cmd::Fork };
            commander.scene_cursor(cursor, true);
            app.ui.commander = Some(commander);
        }
        "64" | "64@min" | "64@keyboard" | "64@hover" | "64@scrolled" | "65" | "65@empty" | "66" | "66@back-hover" | "66@disabled" => {
            // The Commander (D130): over the orchestrator, every group (64); typed "agent" (65);
            // Change model… continuing inside it as the model list (66).
            use crate::commander::{self, CommanderUi, Row};
            use hird_core::commands::{COMMANDS, Cmd, Group, StepKind};
            use hird_core::design::{Interaction, menu, row};
            app.open(&threads::orchestrator(), None);
            let mut c = CommanderUi::at(id.starts_with("66").then_some((Cmd::Model, StepKind::Model)), None);
            if id.starts_with("64") {
                app.ui.recent = vec!["running-only".into(), "fork".into()];
            }
            match id {
                "64@keyboard" => c.scene_cursor(Cmd::Fork, true),
                "64@hover" => {
                    c.scene_cursor(Cmd::Fork, false);
                    crate::ux_side::set_forced(vec![("menu.item.fork".to_owned(), Interaction { hovered: true, ..Interaction::default() })]);
                }
                "64@scrolled" => {
                    c.scene_cursor(Cmd::Renderer, false);
                    let list_height = menu::HEADER * (Group::ALL.len() + 1) as f32 + row::TWO * COMMANDS.len() as f32;
                    crate::ux_side::request_scroll(&app.ctx, commander::SCROLL_ID, list_height);
                    crate::ux_side::set_forced(vec![(commander::SCROLL_ID.to_owned(), Interaction { hovered: true, ..Interaction::default() })]);
                }
                "65" => c.query = "agent".into(),
                "65@empty" => c.query = "zzzzxxxxx".into(),
                "66@back-hover" => {
                    crate::ux_side::set_forced(vec![("commander.back".to_owned(), Interaction { hovered: true, ..Interaction::default() })]);
                }
                "66@disabled" => {
                    c.query = commander::rows(app, &c).into_iter().find_map(|row| match row {
                        Row::Step(item) if item.reason.is_some() => Some(item.label),
                        _ => None,
                    }).expect("the demo model picker includes a disabled provider");
                    let rows = commander::rows(app, &c);
                    let view = hird_core::commander::view(Some(Cmd::Model), &rows, &app.ui.bindings, true);
                    if let Some(hird_core::commander::Entry::Item { id, .. }) = view.entries.first() {
                        crate::ux_side::set_forced(vec![(format!("menu.item.{id}"), Interaction { hovered: true, ..Interaction::default() })]);
                    }
                }
                _ => {}
            }
            app.ui.commander = Some(c);
        }
        "67" | "67@min" | "67@column" | "67@capture" | "67@unbound" => {
            use hird_core::commands::Cmd;
            use hird_core::keys::Chord;
            app.ui.settings = true;
            app.ui.settings_page = Page::Keyboard;
            match id {
                "67" => {
                    app.ui.bindings.assign(Cmd::Rename, Chord::key(false, false, false, "F6"), false);
                    app.ui.set.keys.conflict = Some((Cmd::Commander, Chord::key(true, false, false, "K"), Cmd::SearchThreads));
                }
                "67@capture" => app.ui.set.keys.recording = Some(Cmd::Commander),
                "67@unbound" => {
                    app.ui.bindings.clear(Cmd::Commander);
                    app.ui.bindings.set_in_terminal(Cmd::SearchThreads, true);
                }
                _ => {}
            }
        }
        "50" => {
            // Fast mode (D125): a worker running in it. The lightning toggle under the
            // composer is on; its spinner is yellow in the header, the sidebar and the panel.
            app.open(&threads::search(), None);
        }
        "48" => {
            // The docked panel at its narrowest: titles ellipsised, every mark kept (D115).
            app.open(&threads::orchestrator(), None);
            app.ui.agents_width = hird_core::prefs::AGENTS_MIN_WIDTH;
        }
        "32" | "32i" | "32p" => {
            // The Add SSH server form with realistic long values: every field usable.
            app.ui.settings = true;
            app.ui.settings_page = Page::Targets;
            let mut panel = SshPanel::new(STORY_NOW, None);
            panel.name = "build-cluster-west".into();
            panel.host = "build-runner-07.eu-west.example.org".into();
            panel.user = "deploy".into();
            panel.port = "2222".into();
            if id == "32i" {
                panel.port = "70000".into();
            } else if id == "32p" {
                let mut scripted = ScriptedSsh::new(SshScript::Happy);
                panel.setup = SshSetup::new(panel.conn(), STORY_NOW);
                panel.setup.start(&mut scripted);
                panel.setup.pump(&mut scripted);
                panel.setup.confirm_host(&mut scripted);
                // The probe is in flight. The demo app's backend has no queued response,
                // so this frame settles without progressing to the password step.
            }
            app.ui.set.ssh = Some(panel);
        }
        "31" => {
            // Several places visited; the back button's list is open.
            for k in [threads::billing(), threads::index(), threads::ci(), threads::fix()] {
                app.open(&k, None);
            }
            app.ui.settings_page = Page::Providers;
            app.ui.history.visit(hird_core::history::Place::Settings(Page::Providers), None);
            app.ui.history.visit(hird_core::history::Place::Thread(threads::orchestrator()), None);
            app.open(&threads::orchestrator(), None);
            app.ui.nav_menu = Some(false);
            app.ui.nav_sel = 0;
        }
        _ => {}
    }
}

/// `!command` (P346): the composer in `!` mode idle (140) and while a turn runs (141, with a
/// queued command in the strip), the normal composer after leaving it (142), and the command
/// block running (143) and finished with folded output, then the answer (144).
fn bang(app: &mut HirdApp, id: &str, play: &dyn Fn(&mut HirdApp, Scene)) {
    use hird_protocol::{Capability, InputPart, Item, ItemBody, ItemId, ItemStatus, TextPart, TextRole, ToolCallItem, ToolCallSource, ToolKind, TurnId, UserMessageItem};
    let running = id == "141";
    if running {
        play(app, Scene::QueueWhileRunning);
    }
    let k = if running { threads::billing() } else { threads::users() };
    app.open(&k, None);
    let Some(t) = app.client.state.transcripts.get_mut(&k) else { return };
    if let Some(e) = t.effective.as_mut()
        && !e.capabilities.contains(&Capability::UserShellCommand)
    {
        e.capabilities.push(Capability::UserShellCommand);
    }
    let at = |s: i64| Some(hird_core::time::timestamp(STORY_NOW - s));
    let mk = |id: &str, turn: &str, status: ItemStatus, body: ItemBody, ago: i64| Item { id: ItemId::new(id), turn_id: TurnId::new(turn), status, started_at: at(ago), completed_at: at(ago - 1), body };
    let bang_msg = |text: &str| ItemBody::UserMessage(UserMessageItem { parts: vec![InputPart::Text(TextPart { text: text.into(), role: Some(TextRole::Command), label: None })], op_id: None, sent_from: None });
    let call = |title: &str, output: &str, exit: Option<i32>, ms: Option<u64>| {
        ItemBody::ToolCall(ToolCallItem {
            tool: ToolKind::Command,
            title: title.into(),
            input: None,
            output: output.into(),
            output_truncated: false,
            output_bytes: None,
            exit_code: exit,
            cwd: Some(hird_protocol::TargetPath::new("/home/dev/users-service")),
            agent_call: None,
            workflow: None,
            skill: None,
            images: Vec::new(),
            source: Some(ToolCallSource::UserShell),
            duration_ms: ms,
            active_title: None,
            name: None,
            holds_label: None,
            quiet: false,
            output_format: None,
            output_redundant: false,
            wake_schedule_id: None,
        })
    };
    let mut rev = 1_000_000;
    let mut add = |t: &mut hird_core::transcript::Transcript, item: Item| {
        rev += 1;
        t.upsert(item, rev);
    };
    match id {
        "143" => {
            let out = "   Compiling users v0.4.2 (/home/dev/users-service)\n    Finished `test` profile [unoptimized + debuginfo] target(s) in 4.81s\n     Running unittests src/lib.rs\n\nrunning 38 tests\ntest auth::tests::rejects_expired_token ... ok\ntest auth::tests::refreshes_before_expiry ... ok\n";
            add(t, mk("bang-u", "bang-t", ItemStatus::Completed, bang_msg("!cargo test -p users"), 8));
            add(t, mk("bang-c", "bang-t", ItemStatus::InProgress, call("cargo test -p users", out, None, None), 7));
            t.active_turn = Some(TurnId::new("bang-t"));
        }
        "144" => {
            let mut out = String::from("   Compiling users v0.4.2 (/home/dev/users-service)\n    Finished `test` profile [unoptimized + debuginfo] target(s) in 4.81s\n     Running unittests src/lib.rs\n\nrunning 38 tests\n");
            for name in ["rejects_expired_token", "refreshes_before_expiry", "hashes_with_argon2", "locks_after_five_failures", "unlocks_after_cooldown", "keeps_session_on_refresh", "drops_session_on_logout", "normalises_email_case", "rejects_duplicate_email", "lists_users_paginated", "filters_by_role", "sorts_by_created_at", "exports_csv", "imports_csv_with_header", "rejects_csv_without_header", "audits_role_change", "audits_password_reset"] {
                out.push_str(&format!("test users::tests::{name} ... ok\n"));
            }
            out.push_str("test users::tests::sends_welcome_email ... FAILED\n\nfailures:\n    users::tests::sends_welcome_email\n\ntest result: FAILED. 37 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.42s\n");
            add(t, mk("bang-u", "bang-t", ItemStatus::Completed, bang_msg("!cargo test -p users"), 60));
            add(t, mk("bang-c", "bang-t", ItemStatus::Completed, call("cargo test -p users", &out, Some(101), Some(6_240)), 59));
            add(t, mk("bang-a", "bang-t", ItemStatus::Completed, ItemBody::AgentMessage(hird_protocol::AgentMessageItem { text: "One test fails: `sends_welcome_email` expects the mailer stub to be called once, but the signup path now queues the email instead of sending it. I can update the test to assert on the queue, or make signup send synchronously again — which do you prefer?".into() }), 50));
        }
        _ => {}
    }
    if running {
        let entry = hird_protocol::QueuedMessage { queue_id: "bang-q".into(), input: vec![InputPart::text("!cargo clippy -p billing")], queued_at: hird_core::time::timestamp(STORY_NOW - 5), model: None, effort: None, mode: None, fast: None, ultrafast: None, shell_command: Some("cargo clippy -p billing".into()) };
        t.queued.push(entry);
    }
    let draft = match id {
        "140" => "!cargo test -p users -- --nocapture",
        "141" => "!git status --short",
        "142" => "cargo test -p users -- --nocapture",
        _ => "",
    };
    app.client.state.drafts.entry(k).or_default().text = draft.into();
    if matches!(id, "140" | "141" | "142") {
        app.ui.focus_composer = true;
    }
}

/// The side pane on Migrate auth module · orchestrator: New tab, Files, the app.rs diff and
/// a page; `scene` is `<wide|narrow>-<browser|servers|empty|files|diff|many-tabs|full-chat|full-browser>`.
pub(crate) fn pane(app: &mut HirdApp, scene: &str) {
    use crate::file_pane::TabKind;
    use hird_protocol::{FsTreeEntry, FsTreeEntryKind, FsTreeResult, GitFileStatus, PreviewPort};
    let (width, name) = scene.split_once('-').unwrap_or((scene, ""));
    let key = threads::orchestrator();
    app.open(&key, None);
    if let Some(t) = app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target) {
        t.entry.state.daemon = Some(hird_protocol::attach::DaemonSummary {
            build: "demo".into(),
            older: false,
            schema_hash_matches: true,
            can_update: false,
            port_forward: true,
            file_view: true, file_bytes: true,
            terminal: false,
            budget_time_limit: false,
            project_clone: false, projects_folder: false,
            worktrees: false, target_browser: false, target_browser_suggest: false,
            worktree_base: false, schedules: false, schedule_forge_events: false, dashboards: false,
            remote_desktop: false, tailnet_enroll: false,
            terminal_unavailable_reason: None,
        });
    }
    app.preview_ui.demo_page = true;
    let b = &mut app.browsers;
    let many = name == "many-tabs";
    let new_tab = if many { None } else { Some(b.insert(&key)) };
    let files = b.insert(&key);
    let diff = b.insert(&key);
    let page = b.insert(&key);
    {
        let tab = b.tab_mut(&key, files).unwrap();
        tab.kind = TabKind::Files;
        tab.title = "Files".into();
        let tab = b.tab_mut(&key, diff).unwrap();
        tab.kind = TabKind::Diff("src/app.rs".into());
        tab.title = "app.rs".into();
        let old = "use crate::Session;\n\npub fn expires_in(session: &Session) -> u64 {\n    let timeout = 60;\n    session.created_at + timeout\n}\n";
        let input = hird_code::DiffInput {
            path: "src/app.rs".into(),
            old_path: None,
            old: Some(old.into()),
            new: Some(old.replace("= 60;", "= 300;")),
            notice: None,
        };
        tab.work = hird_code::spawn_diff(input, || {}).ok().map(crate::file_pane::Work::Diff);
        tab.loading = true;
        let tab = b.tab_mut(&key, page).unwrap();
        tab.url = "http://localhost:5173/".into();
        tab.title = hird_core::pane_view::BROWSER_DEMO_TITLE.into();
        tab.back = true;
    }
    let mut active = match name {
        "files" => files,
        "diff" => diff,
        "browser" | "full-browser" | "full-chat" => page,
        _ => new_tab.unwrap_or(page),
    };
    if many {
        for n in ["lib.rs", "client.rs", "session.rs", "auth.rs", "config.rs", "main.rs", "schema.rs"] {
            let id = b.insert(&key);
            let tab = b.tab_mut(&key, id).unwrap();
            tab.kind = TabKind::File(format!("src/{n}"));
            tab.title = n.into();
            tab.document = Some(std::sync::Arc::new(crate::file_pane::Document::Notice("Loading…".into())));
        }
        active = b.insert(&key);
    }
    let entry = |name: &str, dir: bool, git: Option<GitFileStatus>, changed: bool| FsTreeEntry {
        name: name.into(),
        kind: if dir { FsTreeEntryKind::Dir } else { FsTreeEntryKind::File },
        size: None,
        mtime: None,
        git,
        ignored: false,
        changed,
    };
    let area = b.areas.get_mut(&key).unwrap();
    area.tree.folders.insert(String::new(), FsTreeResult {
        entries: vec![
            entry("assets", true, None, false),
            entry("docs", true, None, false),
            entry("src", true, None, true),
            entry("tests", true, None, true),
            entry(".gitignore", false, None, false),
            entry("Cargo.toml", false, None, false),
            entry("README.md", false, None, false),
        ],
        repo: true,
        truncated: false,
    });
    area.tree.folders.insert("src".into(), FsTreeResult {
        entries: vec![
            entry("app.rs", false, Some(GitFileStatus::Modified), false),
            entry("auth.rs", false, Some(GitFileStatus::Added), false),
            entry("lib.rs", false, None, false),
            entry("main.rs", false, None, false),
        ],
        repo: true,
        truncated: false,
    });
    area.tree.expanded.insert("src".into());
    if name != "empty" {
        let folder = app.client.state.project_of(&key).map(|p| p.folder.as_str().to_owned()).unwrap_or_else(|| "/work/auth".into());
        area.ports = [(5173, "vite", format!("{folder}/web")), (8000, "python", folder), (9000, "node", "/opt/services/admin".into())]
            .into_iter()
            .map(|(port, command, cwd)| PreviewPort { port, host: "127.0.0.1".into(), pid: None, command: Some(command.into()), cwd: Some(cwd) })
            .collect();
    }
    area.ratio = match width {
        "wide" => 0.32,
        "docked" => 0.72,
        _ => 0.67,
    };
    if width == "docked" {
        app.ui.panel = PanelMode::Docked;
        if name == "split" {
            active = page;
        }
    }
    b.select(&key, active);
    if name.starts_with("full") {
        b.set_full_screen(&key, true);
        if name == "full-chat" {
            b.select_chat(&key);
        }
    }
    b.hold_requests(&app.client, &key);
}

/// A terminal scene replays a recorded hird-term fixture, pinned to the fixture's 69 × 28 grid.
pub(crate) fn terminal(app: &mut HirdApp, scene: &str) {
    use crate::terminal::SessionState;
    let key = threads::orchestrator();
    app.open(&key, None);
    if let Some(t) = app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target) {
        t.entry.state.daemon = Some(hird_protocol::attach::DaemonSummary {
            build: "demo".into(),
            older: false,
            schema_hash_matches: true,
            can_update: false,
            port_forward: true,
            file_view: true, file_bytes: true,
            terminal: true,
            budget_time_limit: false,
            project_clone: false, projects_folder: false,
            worktrees: false, target_browser: false, target_browser_suggest: false,
            worktree_base: false, schedules: false, schedule_forge_events: false, dashboards: false,
            remote_desktop: false, tailnet_enroll: false,
            terminal_unavailable_reason: None,
        });
    }
    let fixture = |name: &str| -> &'static [u8] {
        match name {
            "vim" => include_bytes!("../../hird-term/fixtures/vim.vt"),
            "vim-light" => include_bytes!("../../hird-term/fixtures/vim-light.vt"),
            "htop" => include_bytes!("../../hird-term/fixtures/htop.vt"),
            "powershell-prompt" => include_bytes!("../../hird-term/fixtures/powershell-prompt.vt"),
            "search" => include_bytes!("../../hird-term/fixtures/search.vt"),
            "exited" => include_bytes!("../../hird-term/fixtures/exited.vt"),
            _ => include_bytes!("../../hird-term/fixtures/bash-prompt.vt"),
        }
    };
    let base = scene.trim_end_matches("-full");
    let (stream, shell) = match base {
        "powershell-prompt" => ("powershell-prompt", ("pwsh", "PowerShell")),
        "selection" | "panel-open" | "panel-maximised" | "panel-fullchat" | "panel-rename" => ("bash-prompt", ("/bin/bash", "bash")),
        // vim chooses its colours for the background it is told (it asks the terminal, OSC 11).
        "vim" if app.ui.theme == crate::theme::ThemeChoice::Light => ("vim-light", ("/bin/bash", "bash")),
        other => (other, ("/bin/bash", "bash")),
    };
    let cwd = "/home/dev/work/auth".to_owned();
    let shell = Some(hird_protocol::TerminalShell { path: shell.0.into(), name: shell.1.into() });
    let terms = &mut app.browsers.terms;
    let id = terms.insert(&key, shell, cwd);
    terms.detach_demo(id);
    let panel = scene.starts_with("panel-");
    let s = terms.get_mut(id).expect("just inserted");
    if !panel {
        s.pinned = Some((69, 28));
        s.term.resize(69, 28);
    }
    s.term.feed(fixture(stream));
    while !s.term.idle() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    match scene {
        "selection" => {
            s.term.select_start(8, 0, hird_term::CellSide::Left, hird_term::SelectKind::Simple);
            s.term.select_to(14, 8, hird_term::CellSide::Right);
        }
        "search" => {
            s.term.search("denied");
            s.search = Some("denied".into());
        }
        "exited" => s.state = SessionState::Exited(3),
        _ => {}
    }
    if scene == "panel-rename" {
        // A second terminal, named; the first being renamed in place (P343).
        let other = terms.insert(&key, Some(hird_protocol::TerminalShell { path: "/usr/bin/zsh".into(), name: "zsh".into() }), "/home/dev/work/auth".into());
        terms.detach_demo(other);
        if let Some(o) = terms.get_mut(other) {
            o.name = Some("dev server".into());
        }
        terms.panels.entry(key.clone()).or_default().tabs.push(other);
    }
    if panel {
        let p = terms.panels.entry(key.clone()).or_default();
        p.tabs.push(id);
        p.active = id;
        p.open = true;
        p.maximised = scene == "panel-maximised";
        if scene == "panel-fullchat" {
            let b = &mut app.browsers;
            let tab = b.insert(&key);
            if let Some(t) = b.tab_mut(&key, tab) {
                t.url = "http://localhost:5173/".into();
                t.title = hird_core::pane_view::BROWSER_DEMO_TITLE.into();
            }
            b.set_full_screen(&key, true);
            b.select_chat(&key);
            app.preview_ui.demo_page = true;
            b.hold_requests(&app.client, &key);
        }
    } else {
        let b = &mut app.browsers;
        let tab = b.terminal_tab(&key, id);
        if let Some(area) = b.areas.get_mut(&key) {
            area.ratio = 0.32;
        }
        if scene.ends_with("-full") {
            b.set_full_screen(&key, true);
        }
        b.select(&key, tab);
        b.hold_requests(&app.client, &key);
    }
    app.browsers.terms.focus = Some(id);
    if let Some(s) = app.browsers.terms.get_mut(id) {
        s.shown_focused = true;
    }
    if scene == "panel-rename" {
        app.browsers.terms.begin_rename(id);
        if let Some(r) = app.browsers.terms.renaming.as_mut() {
            r.text = "build watch".into();
        }
    }
    // Opening the thread put the caret in its composer; the terminal has it here.
    app.ui.focus_composer = false;
}

pub(crate) fn write_png(path: &std::path::Path, img: &ColorImage) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let w = std::io::BufWriter::new(file);
    let [width, height] = img.size;
    let mut enc = png::Encoder::new(w, u32::try_from(width).map_err(|e| e.to_string())?, u32::try_from(height).map_err(|e| e.to_string())?);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
    writer.write_image_data(&bytes).map_err(|e| e.to_string())
}

/// The Schedules tab (P627): two schedules on the first connected target's first project, one
/// paused, and (for the draft) the first one open.
fn schedules_fixture(app: &mut HirdApp, open: bool) {
    use hird_protocol::{Schedule, ScheduleDraft, ScheduleId, ScheduleRun, ScheduleRunMode, ScheduleRunOutcome, ScheduleWhen, WeeklyWhen};
    let Some(target) = app.client.state.targets.iter().find(|t| t.connected()).map(|t| t.entry.id.clone()) else { return };
    if let Some(t) = app.client.state.targets.iter_mut().find(|t| t.entry.id == target)
        && let Some(d) = t.entry.state.daemon.as_mut()
    {
        d.schedules = true;
    }
    if let Some(t) = app.client.state.targets.iter_mut().find(|t| t.entry.id == target) && t.entry.state.daemon.is_none() {
        t.entry.state.daemon = serde_json::from_value(serde_json::json!({ "build": "demo", "older": false, "schemaHashMatches": true, "schedules": true })).ok();
    }
    app.client.state.hub.effective_time_zone = Some("America/Sao_Paulo".into());
    let Some(project) = app.client.state.projects.iter().find(|p| p.target == target).cloned() else { return };
    let Some(instance) = app.client.state.target(&target).and_then(|t| t.providers.first()).map(|p| p.instance.clone()) else { return };
    let at = |secs: i64| hird_core::time::timestamp(STORY_NOW + secs);
    let make = |id: &str, title: &str, days: Vec<u8>, hour: u8, prompt: &str, paused: bool, runs: Vec<ScheduleRun>| Schedule {
        id: ScheduleId::new(id),
        draft: ScheduleDraft {
            title: title.into(),
            when: ScheduleWhen::Weekly(WeeklyWhen { days, hour, minute: 0, time_zone: "America/Sao_Paulo".into() }),
            instance: instance.clone(),
            project: Some(hird_protocol::ProjectId::new(project.wire_id.clone())),
            cwd: hird_protocol::TargetPath::new(&project.folder),
            model: None, effort: None, mode: None,
            prompt: prompt.into(),
            run_mode: ScheduleRunMode::NewThread,
        },
        paused,
        next_run_at: (!paused).then(|| at(3 * 3600)),
        thread_id: None,
        runs,
        created_at: at(-86_400 * 7),
        proposal: None,
    };
    let skipped = ScheduleRun { at: at(-3600), outcome: ScheduleRunOutcome::Skipped, thread_id: None,
        message: Some("The previous run was still running.".into()), manual: false };
    app.client.state.schedules.insert(target.clone(), vec![
        make("sch-1", "Morning triage", vec![1, 2, 3, 4, 5], 8, "Look at the checks that failed on main overnight and open a fix for each.", false, vec![skipped]),
        make("sch-2", "Weekly dependency bump", vec![1], 9, "Update the dependencies and open a pull request.", true, vec![]),
    ]);
    app.ui.sidebar_tab = hird_core::schedules::SidebarTab::Schedules;
    if open {
        let key = hird_core::schedules::ScheduleKey { target, id: ScheduleId::new("sch-1") };
        if let Some(id) = app.client.open_schedule(&key) {
            app.ui.settings = false;
            app.ui.history.visit(hird_core::history::Place::Draft(id), None);
        }
    }
}

/// An agent's schedule proposal (P627) in the billing thread, pending.
fn proposal_fixture(app: &mut HirdApp) {
    use hird_protocol::{ScheduleDraft, ScheduleRunMode, ScheduleWhen, WeeklyWhen};
    let k = threads::billing();
    let Some(project) = app.client.state.projects.iter().find(|p| p.target == k.target).cloned() else { return };
    let Some(instance) = app.client.state.target(&k.target).and_then(|t| t.providers.first()).map(|p| p.instance.clone()) else { return };
    let draft = ScheduleDraft {
        title: "Nightly flaky-test sweep".into(),
        when: ScheduleWhen::Weekly(WeeklyWhen { days: vec![1, 2, 3, 4, 5], hour: 7, minute: 30, time_zone: "America/Sao_Paulo".into() }),
        instance, project: Some(hird_protocol::ProjectId::new(project.wire_id.clone())), cwd: hird_protocol::TargetPath::new(&project.folder),
        model: None, effort: None, mode: None,
        prompt: "Re-run the tests that failed last night.\nQuarantine the ones that still fail, open one pull request with the changes, and list them in its description.".into(),
        run_mode: ScheduleRunMode::NewThread,
    };
    if let Some(h) = app.demo.clone() {
        h.propose_schedule(&k, draft);
        h.drain();
    }
    app.pump_demo();
    app.open(&k, None);
    app.ui.scroll_end = true;
}

/// The browser on the target (P638) against the demo hub: the open thread uses the paired "Work"
/// profile of Edge on its machine and has one tab there, cast with the demo page; or Settings →
/// Browsers for that machine.
fn tags_fixture(app: &mut HirdApp) {
    use hird_core::tags::Tag;
    let tag = |id: &str, name: &str, color: &str, description: &str| Tag {
        id: id.into(), name: name.into(), color: color.into(), description: description.into(),
    };
    app.client.state.tags = vec![
        tag("review", "Review", "#3e63dd", "Ready for me to read the diff"),
        tag("blocked", "Blocked", "#e5484d", "Waiting on someone or something outside the thread"),
        tag("later", "Later", "#ffc53d", "Not now; come back this week"),
        tag("infra", "Infra", "#12a594", "Builds, CI and machines"),
    ];
    let put = |app: &mut HirdApp, key: hird_core::ThreadKey, tags: &[&str]| {
        app.client.state.view.entry(key).or_default().tags = tags.iter().map(|t| (*t).to_owned()).collect();
    };
    put(app, threads::billing(), &["review", "later"]);
    put(app, threads::users(), &["review"]);
    put(app, threads::ci(), &["infra", "blocked"]);
    put(app, threads::index(), &["infra"]);
    put(app, threads::parser(), &["later"]);
    put(app, threads::fix(), &["review", "blocked"]);
    put(app, threads::notes(), &["later"]);
}

fn target_browser_fixture(app: &mut HirdApp, settings: bool, url: &str) {
    let key = app.client.state.selected_thread().expect("a thread").clone();
    if let Some(t) = app.client.state.targets.iter_mut().find(|t| t.entry.id == key.target) {
        let mut d = t.entry.state.daemon.clone().unwrap_or_else(|| serde_json::from_value(serde_json::json!({
            "build": "demo", "older": false, "schemaHashMatches": true })).expect("summary"));
        d.target_browser = true;
        d.target_browser_suggest = true;
        t.entry.state.daemon = Some(d);
    }
    app.client.target_browser_refresh(&key.target);
    if settings {
        app.ui.settings = true;
        app.ui.settings_page = Page::Browsers;
        app.client.target_browser_pair(&key.target);
        return;
    }
    app.client.target_browser_use(&key, Some("p-demo-work"));
    app.client.target_tab_open(&key, url);
    app.browsers.target_new_tab(&key);
    // The offscreen renderer does not run `logic()`, where the window mirrors the thread's tabs.
    for _ in 0..3 {
        if let Some(h) = &app.demo { h.drain(); }
        app.pump_demo();
    }
    let state = app.client.state.target_browser.threads.get(&key).cloned();
    app.browsers.sync_target(&key, state.as_ref());
}

/// P680: an agent asks to use a paired browser profile on the thread's machine.
pub(crate) fn browser_permission_fixture(app: &mut HirdApp) -> hird_protocol::RequestId {
    use hird_protocol::{BrowserPermissionRequest, Item, ItemBody, ItemId, ItemStatus, RequestBody, RequestId, RequestItem, RequestState};
    let key = app.client.state.selected_thread().expect("a thread").clone();
    let t = app.client.state.transcripts.get_mut(&key).expect("its transcript");
    let turn = t.items().last().map(|i| i.turn_id.clone()).expect("a turn");
    let request_id = RequestId::new("bp-demo");
    t.upsert(Item {
        id: ItemId::new("request:bp-demo"), turn_id: turn, status: ItemStatus::InProgress, started_at: None, completed_at: None,
        body: ItemBody::Request(RequestItem {
            dismiss_stops_turn: None, dismissible: None, request_id: request_id.clone(), blocking: false,
            state: RequestState::Pending, resolution: None,
            body: RequestBody::BrowserPermission(BrowserPermissionRequest {
                pairing: "p-demo-work".into(), browser: "Microsoft Edge".into(), profile: "Work".into(),
                summary: "Open https://crm.contoso.example/customers in a new window".into(),
            }),
        }),
    }, u64::MAX / 2);
    request_id
}
