//! scene-view re-exports the shared preview-update contract and adds the
//! GPU-apply result. See `protocol::preview_update`.
pub use protocol::preview_update::*;

/// Result of `apply_update`. Only `Applied` confirms; nothing is marked
/// applied on failure. `OutOfDate` retries from latest state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyResult {
    Applied { ids: AppliedIds },
    OutOfDate { reason: String, ids: AppliedIds },
    Error { reason: String },
}
