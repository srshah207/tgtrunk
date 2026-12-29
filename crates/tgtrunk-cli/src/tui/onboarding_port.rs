//! Clean DIP boundary for Onboarding intents, delivery metadata, and explicit load states.

use std::path::PathBuf;

use tgtrunk_model::{ChannelId, DeletePolicy, DryRunPreview, RelPath, SyncMode};

/// Sign-in mode selectable on Onboarding Step 1 (Phone stays default live until `m25` merges).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMethod {
    #[default]
    Phone,
    QrPreview,
}

/// Explicit loading state for asynchronous channel hydration (no boolean flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewLoadState {
    #[default]
    Ready,
    Loading,
}

/// Delivery channel reported by `TDLib` `AuthorizationState::WaitCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodeDeliveryKind {
    #[default]
    TelegramMessage,
    Sms,
    Call,
    #[allow(dead_code)] // Emitted once TDLib WaitEmailCode flow is wired.
    Email,
    Unknown,
}

/// Structured resend & delivery info from `TDLib` `WaitCode` (never holds OTP values).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WaitCodeMeta {
    pub delivery: CodeDeliveryKind,
    pub next_delivery: Option<CodeDeliveryKind>,
    pub timeout_secs: u32,
    pub masked_target: Option<String>,
}

/// Draft for a single local folder ↔ private Telegram channel sync mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstSyncDraft {
    pub local_root: PathBuf,
    pub channel_id: ChannelId,
    pub channel_title: String,
    pub remote_prefix: Option<RelPath>,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
}

/// Read-only dry-run state displayed before committing a binding.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PreviewStatus {
    #[default]
    Incomplete,
    #[allow(dead_code)] // Set while live dry-run preview is running asynchronously.
    Computing,
    Blocked(String),
    Ready(DryRunPreview),
}

/// Typed user intents emitted by Screen 1 (`Onboarding`) without calling `TDLib` or SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingIntent {
    Quit,
    OpenExternal(String),
    CopyText(String),
    ConnectApi {
        api_id: String,
        api_hash: String,
        method: AuthMethod,
    },
    SubmitPhone(String),
    SubmitCode(String),
    SubmitPassword(String),
    ResendCode,
    SwitchAuthMethod(AuthMethod),
    OpenFolderPicker,
    CreateChannel {
        title: String,
    },
    PreviewChanged(FirstSyncDraft),
    Finish {
        mappings: Vec<FirstSyncDraft>,
        start_at_login: bool,
    },
    CancelBusy,
}

/// Deterministic render clock injected into `render()` so `insta` snapshots never flake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderClock {
    pub elapsed_ms: u64,
}
