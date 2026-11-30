mod fetch;
mod notes;
mod plan;
mod types;

#[cfg(test)]
pub use fetch::check;
pub use fetch::{manifest_of, merged_game_release, ratchet_installed};
pub use notes::{
    fetch_notes_history, launcher_notes_history, NotesCache, NotesEntry, NOTES_FILE_LAUNCHER,
    NOTES_FILE_SHIM,
};
pub use plan::{effective_selections, evaluate, plan, resolve};
pub(crate) use types::version_lt;
pub use types::{
    Action, Cancelled, CheckResult, FileStatus, GameRunning, OpProgress, Progress, MANIFEST_ASSET,
};
