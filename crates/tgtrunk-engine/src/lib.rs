//! Orchestrator facade wiring `tgtrunk-model` ports and `tgtrunk-sync` planner.

mod engine;

pub use engine::{EngineConfig, EngineStatus, SyncSummary, TgTrunkEngine};
