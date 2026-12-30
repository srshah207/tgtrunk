//! Orchestrator facade wiring `tgtrunk-model` ports and `tgtrunk-sync` planner.

pub mod concurrency;
mod coordinator;
mod engine;
pub mod eviction;
pub mod mount_state;
pub mod namespace;
pub mod snapshot_protocol;
mod subtree_filter;
pub mod writeback;

pub use concurrency::{
    DEFAULT_PARALLEL_TRANSFERS, MAX_PARALLEL_TRANSFERS, MIN_PARALLEL_TRANSFERS,
    TransferConcurrencyLimiter, clamp_parallel_transfers,
};
pub use coordinator::MultiBindingCoordinator;
pub use engine::{EngineConfig, EngineStatus, SyncSummary, TgTrunkEngine};
pub use namespace::{
    BindingNamespacePlan, RootPromotionPlan, disambiguate_leaf_prefix, extract_sanitized_leaf,
    plan_channel_binding, rename_subtree_in_meta, reparent_root_nodes_under_dir,
};
pub use subtree_filter::{SubtreeFilter, SubtreeMetadataStore};
