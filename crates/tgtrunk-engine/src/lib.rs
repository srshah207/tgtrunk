//! Orchestrator facade wiring `tgtrunk-model` ports and `tgtrunk-sync` planner.

pub mod engine;

pub use engine::{EngineConfig, EngineStatus, SyncSummary, TgTrunkEngine};
