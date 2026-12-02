mod acquire;
mod base;
mod extras;
mod paths;
mod shim;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod testutil;
mod warm;

pub use acquire::WireIndex;
pub use base::{
    base_costs, base_paths, base_plan, base_plan_costs, base_plan_of, install_base, BaseAction,
    BaseStatus,
};
pub use extras::{delete_extras, scan_extras, ExtrasEnd};
pub use paths::{
    build_identity, foreign_entry_count, free_space, game_present, game_present_with_state,
    game_started, path_usable, pending_base_bytes, require_usable, subdir_issue, target_of,
    BuildIdentity, SubdirIssue, UnusablePath, DISK_MARGIN, GAME_SUBDIR,
};
pub use shim::{install, uninstall, InstallScope};
pub use warm::{cancel_warm, warm_cache_at, warm_epoch};
