//! # canopy-core
//!
//! The Git backend of Canopy. It knows nothing about the user interface: it turns a repository
//! into plain data ([`RepoSnapshot`], [`CommitDetails`], [`FileDiff`]) and performs operations on
//! it. Reads use libgit2 through the `git2` crate; every mutation and all network traffic run the
//! `git` executable (see [`cli`]) so that credential helpers, SSH configuration, hooks and the
//! index behave exactly as they do in a terminal. The one plain file write is saving a
//! hand-edited conflict resolution ([`conflict`]), which git then stages.
//!
//! Every function here may block on disk or network I/O. Callers with a user interface must run
//! them off the UI thread.

mod bisect;
pub mod blame;
pub mod cli;
mod commit_range;
pub mod config;
pub mod conflict;
pub mod diff;
mod error;
mod file_history;
pub mod flow;
pub mod forge;
mod gone;
pub mod graph;
mod history;
pub mod identity;
pub mod ignore;
mod ignore_overlay;
pub mod image_diff;
mod integration_approval;
pub mod leftovers;
pub mod lfs;
mod lines;
mod merged;
pub mod message;
mod metrics;
pub mod model;
pub mod ops;
pub mod options;
pub mod partial;
pub mod paths;
pub mod programs;
mod pull;
mod pull_preview;
mod rebase_plan;
mod rebase_preflight;
mod rebase_run;
mod reflog;
pub mod repo;
mod search_changes;
pub mod signature;
mod stale;
pub mod status;
pub mod submodule;
#[cfg(test)]
mod test_support;
pub mod tools;
pub mod undo;
pub mod update;
mod worktree;

pub use bisect::{
    BisectCandidate, BisectMark, BisectProgress, BisectReset, BisectResult, BisectSnapshot,
    BisectView,
};
pub use blame::{Blame, BlameCommit, BlameLine};
pub use commit_range::{
    COMMIT_REVIEW_LIMIT, CommitRange, MAX_REVIEW_MESSAGE_BYTES, RangeStart, RebaseReadiness,
    RebaseReadinessError, RebaseReadinessRequest, ReviewCommit, ReviewMessage, ReviewUpstream,
    supports_review_message_text,
};
pub use conflict::{
    Choice, ConflictFile, ConflictKind, ConflictRegion, Segment, Side, has_conflict_markers,
};
pub use diff::{DiffLine, DiffSource, FileDiff, Hunk, HunkKey, LineKind, Whitespace};
pub use error::{Error, Result};
pub use file_history::{FileHistory, FileHistoryEntry};
pub use flow::{
    FlowConfig, FlowFinish, FlowKind, flow_finish_requirement, flow_finish_unavailable,
};
pub use forge::{AuthorPage, Forge, ForgeKind};
pub use git2::Oid;
/// The digits of a full object ID, by the repository's hash.
pub(crate) const SHA1_HEX_LEN: usize = 40;
pub(crate) const SHA256_HEX_LEN: usize = 64;

/// The object ID `text` spells in hexadecimal, of the hash its length says: `Oid::from_str`
/// reads SHA-1 only.
pub(crate) fn parse_oid(text: &str) -> std::result::Result<Oid, git2::Error> {
    let format = if text.len() == SHA256_HEX_LEN {
        git2::ObjectFormat::Sha256
    } else {
        git2::ObjectFormat::Sha1
    };
    Oid::from_str_ext(text, format)
}

/// The short name of `branch`, `None` when it is not UTF-8. git2 calls that an error, which would
/// lose every other branch of a list.
pub(crate) fn branch_name(branch: &git2::Branch<'_>) -> Result<Option<String>> {
    let name = str::from_utf8(branch.name_bytes()?);
    Ok(name.ok().map(str::to_owned))
}

pub use gone::{GoneBranch, GoneRemoval};
pub use search_changes::{ChangeHit, ChangeSearch};
// `Segment` at the crate root is the conflict-file segment; the graph's is `GraphSegment`.
pub use graph::{GraphRow, LineEnd, Segment as GraphSegment};
pub use ignore::{
    IgnoreDestination, IgnoreMatch, IgnoreOutcome, IgnorePreview, IgnoreRule, IgnoreTarget,
    IgnoreTemplate, IgnoredPaths,
};
pub use ignore_overlay::{ExcludesOverlay, follow_git_excludes};
pub use integration_approval::IntegrationApproval;
pub use lfs::{LfsDiff, LfsFile, LfsLock, LfsOmitted, LfsPattern, LfsPointer, LfsSide};
pub use merged::{BranchBase, MergedBranch, MergedReason, MergedRemoval};
pub use metrics::{
    AuthorActivity, BranchMetrics, Divergence, MetricCommit, RepositoryMetrics, WeekActivity,
};
pub use model::*;
pub use ops::{
    HunkAction, MAX_PATCH_SERIES, MergeMode, PatchSeries, PullStrategy, PushTarget, ResetMode,
};
pub use options::{Cleanup, ConflictStyle, GitOptions, PushDefault};
pub use partial::{MissingObjects, convert_legacy_partial_clone};
pub use pull::{ConfigScope, ConfigSource, PullConfig, global_pull_config, pull_config_in};
pub use pull_preview::PullPreview;
pub use rebase_plan::{
    PlanAction, PlanError, PlanRow, PlanSummary, SquashMessageError, SquashMessageGroup,
    combine_squash_messages, squash_message_group, validate_rebase_plan,
};
pub use rebase_preflight::{
    PreparedRebasePlan, RebaseMessageDraft, RebaseMessageTarget, RebasePreparationError,
    prepare_rebase_plan,
};
pub use rebase_run::{
    PLAN_ENV as REBASE_PLAN_ENV, RebaseEditor, before_edit_ref, edit_rebase_file, set_rebase_editor,
};
pub use reflog::{Reflog, ReflogEntry};
pub use repo::Repo;
pub use signature::{SignatureStatus, Signer};
pub use submodule::{
    SUBMODULE_LOG_LIMIT, SubmoduleChange, SubmoduleCommit, SubmoduleInfo, SubmoduleLog,
    SubmoduleState, submodule_add_problem,
};
pub use tools::{MissingTool, ToolGuide, git_lfs_missing};
