//! Machine-local SQLite persistence adapter (`local.db`) implementing `tgtrunk_model::LocalStore`.

pub mod migrations;
pub mod sqlite_store;

pub use migrations::migrations;
pub use sqlite_store::SqliteLocalStore;
