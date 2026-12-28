//! Machine-local SQLite persistence adapter (`local.db`) implementing `LocalStore` and `WorkspaceStore`.

pub mod migrations;
mod mount_store;
pub mod sqlite_store;
pub mod workspace_store;

pub use migrations::migrations;
pub use sqlite_store::SqliteLocalStore;
pub use workspace_store::{SqliteBindingStore, SqliteWorkspaceStore, paths_overlap};
