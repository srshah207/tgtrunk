//! GOAL: Single source of truth for every `SyncMode` and `DeletePolicy` label across all TUI surfaces.
//! FLOW: Home cards, Inspector, Add Sync, Sync Settings, Step 3, Folders, and Settings read helpers here.
//! INVARIANT: `KeepRemote` pill is always `"Keep Backup"` (never collides with `OnDemand` wording).

use tgtrunk_model::{DeletePolicy, SyncMode};

pub const fn storage_mode_pill(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Mirror => "Keep on both",
        SyncMode::OnDemand => "Cloud only",
    }
}

pub const fn storage_mode_label(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Mirror => "Keep on this device & Telegram",
        SyncMode::OnDemand => "Keep in Telegram only (save disk space)",
    }
}

pub const fn storage_mode_short_label(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Mirror => "Keep on this device & Telegram",
        SyncMode::OnDemand => "Keep in Telegram only",
    }
}

pub const fn storage_mode_detail(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Mirror => "Full copies stay on your computer for offline access; two-way.",
        SyncMode::OnDemand => "Files live in Telegram and download only when you open them.",
    }
}

pub const fn delete_policy_pill(policy: DeletePolicy) -> &'static str {
    match policy {
        DeletePolicy::KeepRemote => "Keep Backup",
        DeletePolicy::Mirror => "Delete Both",
    }
}

pub const fn delete_policy_label(policy: DeletePolicy) -> &'static str {
    match policy {
        DeletePolicy::KeepRemote => "Keep backup in Telegram (Recommended)",
        DeletePolicy::Mirror => "Delete from both places",
    }
}

pub const fn delete_policy_short_label(policy: DeletePolicy) -> &'static str {
    match policy {
        DeletePolicy::KeepRemote => "Keep backup in Telegram",
        DeletePolicy::Mirror => "Delete from both places",
    }
}

pub const fn delete_policy_detail(policy: DeletePolicy) -> &'static str {
    match policy {
        DeletePolicy::KeepRemote => {
            "Deleting locally leaves the copy safe in your Telegram channel."
        }
        DeletePolicy::Mirror => "Deleting locally also removes it from Telegram. Cannot undo.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pills_and_labels_stay_distinct_and_non_empty() {
        assert_ne!(
            storage_mode_pill(SyncMode::OnDemand),
            delete_policy_pill(DeletePolicy::KeepRemote)
        );
        assert_eq!(delete_policy_pill(DeletePolicy::KeepRemote), "Keep Backup");
        assert_eq!(delete_policy_pill(DeletePolicy::Mirror), "Delete Both");
        assert_eq!(storage_mode_pill(SyncMode::Mirror), "Keep on both");
        assert_eq!(storage_mode_pill(SyncMode::OnDemand), "Cloud only");
        assert_ne!(delete_policy_detail(DeletePolicy::KeepRemote), "");
        assert_ne!(storage_mode_detail(SyncMode::OnDemand), "");
    }
}
