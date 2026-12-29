//! Orchestrator facade wiring `tgtrunk-model` ports and `tgtrunk-sync` planner.

mod coordinator;
mod engine;
pub mod mount_state;
pub mod snapshot_protocol;
mod subtree_filter;
pub mod writeback;

pub use coordinator::MultiBindingCoordinator;
pub use engine::{EngineConfig, EngineStatus, SyncSummary, TgTrunkEngine};
pub use subtree_filter::{SubtreeFilter, SubtreeMetadataStore};
