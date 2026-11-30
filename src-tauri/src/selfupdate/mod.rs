mod check;
mod fs;
mod stage;

pub use check::{available, is_untrustworthy, Available};
pub use fs::{cleanup_old, UPDATED_FLAG};
pub use stage::{fetch_verified, swap_in, Staged};
