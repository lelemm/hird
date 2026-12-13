//! Full-text search of what was said in a target's threads (P631, P664–P666;
//! docs/05-threads.md#full-text-search-proposed-p631, docs/research/full-text-search-spike.md).
//!
//! The index lives on the target, beside the journal. A query is answered by `hirdd` from it:
//! newest matching item first, one hit per thread, each with a snippet cut around a real match.
//! A target announces [`super::Capability::TextSearch`] only when its runtime opened an FTS5
//! index; a host never sends `search/text` to a target that did not.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{ItemId, ThreadId, Timestamp};
use crate::macros::open_enum;

/// The longest query, in UTF-8 bytes. Longer queries are refused.
pub const TEXT_SEARCH_QUERY_MAX: usize = 256;
/// The default and the largest number of threads in one page.
pub const TEXT_SEARCH_THREADS_MAX: u32 = 20;
/// The default snippet budget of one page, in UTF-8 bytes.
pub const TEXT_SEARCH_BYTES_DEFAULT: u32 = 16 * 1024;
/// The largest snippet budget of one page, in UTF-8 bytes.
pub const TEXT_SEARCH_BYTES_MAX: u32 = 32 * 1024;
/// A prefix is expanded only for a last word of at least this many letters (owner, 2026-12-12).
pub const TEXT_SEARCH_PREFIX_MIN: usize = 4;
/// Clients send `prefix: true` only after this long without typing (owner, 2026-12-12).
pub const TEXT_SEARCH_DEBOUNCE_MS: u64 = 300;

/// `search/text` params.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TextSearchParams {
    /// The user's words, at most [`TEXT_SEARCH_QUERY_MAX`] bytes. Never read as query syntax:
    /// the target splits it into words, quotes each one and joins them with AND.
    pub query: String,
    /// Expand the last word as a prefix, when it has at least [`TEXT_SEARCH_PREFIX_MIN`]
    /// letters. Clients set it only after typing pauses for [`TEXT_SEARCH_DEBOUNCE_MS`].
    #[serde(default)]
    pub prefix: bool,
    /// The cursor of the previous page (opaque).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// At most this many threads (default and largest: [`TEXT_SEARCH_THREADS_MAX`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_threads: Option<u32>,
    /// At most this many bytes of snippets (default [`TEXT_SEARCH_BYTES_DEFAULT`], largest
    /// [`TEXT_SEARCH_BYTES_MAX`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u32>,
    /// Stop after this many milliseconds and answer with what was found (`complete: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u32>,
}

open_enum! {
    /// What kind of item matched.
    pub enum TextHitKind fallback Unknown {
        /// The thread's title.
        Title = "title",
        /// A message from the user.
        User = "user",
        /// A message from the agent of this thread.
        Agent = "agent",
        /// A message between agents (sent or received in this thread).
        AgentToAgent = "agentToAgent",
        /// A proposed plan.
        Plan = "plan",
    }
}

/// One hit: the newest matching item of one thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TextHit {
    /// The thread.
    pub thread: ThreadId,
    /// The matching item, when it is one (absent for a title).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<ItemId>,
    /// What matched.
    pub kind: TextHitKind,
    /// When the item was said.
    pub at: Timestamp,
    /// About 200 bytes of text around the first match, cut on character boundaries.
    pub snippet: String,
    /// The matched words in `snippet`.
    #[serde(default)]
    pub ranges: Vec<TextRange>,
}

/// A matched span of a snippet, in UTF-8 bytes: `start` inclusive, `end` exclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TextRange {
    /// First byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

/// How far the index has got through older history (the backfill, P666).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TextIndexProgress {
    /// Threads whose whole history is indexed.
    pub indexed: u32,
    /// Threads the target knows.
    pub threads: u32,
}

/// `search/text` result: one page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TextSearchResult {
    /// Newest first, at most one per thread.
    pub hits: Vec<TextHit>,
    /// The next page, when more may exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Every match was examined (no cursor, deadline not reached).
    #[serde(default)]
    pub complete: bool,
    /// Present while older history is still being indexed: results may be missing from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backfill: Option<TextIndexProgress>,
}
