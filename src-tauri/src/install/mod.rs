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
    base_cached, base_costs, base_costs_for, base_paths, base_plan, base_plan_of, base_target,
    install_base, BaseAction, BaseReport, BaseStatus,
};
pub use extras::{delete_extras, scan_extras, ExtraEntry, ExtrasEnd};
pub use paths::{
    build_identity, foreign_entry_count, free_space, game_present, game_started, path_usable,
    pending_base_bytes, require_usable, subdir_issue, target_of, BuildIdentity, SubdirIssue,
    UnusablePath, DISK_MARGIN, GAME_SUBDIR,
};
pub use shim::{install, uninstall, InstallReport, UninstallReport};
pub use warm::{cancel_warm, warm_cache};
