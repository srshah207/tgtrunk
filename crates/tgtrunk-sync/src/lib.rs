//! Pure, deterministic 3-tree diff and sync policy planner. Zero I/O dependencies.

mod planner;

pub use planner::{
    LocalFileInput, LocalState, MAX_FILE_BYTES_FREE, MAX_FILE_BYTES_PREMIUM, PlanOptions,
    SyncAction, SyncPlan, conflict_path, plan_sync,
};
