//! `tdlib-rs` client lifecycle, message mapping, and safe staging-cache cleanup.

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::collections::{BTreeMap, HashSet};
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::collections::{HashMap, VecDeque};
use std::fmt;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::fs;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::io::ErrorKind;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::sync::{Arc, Mutex};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::thread;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::time::{Duration, Instant};

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use async_trait::async_trait;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use base64::Engine as _;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tdlib_rs::enums::{
    AuthorizationState, Chat as ChatEnum, ChatList, ChatMemberStatus, ChatType, Chats as ChatsEnum,
    File as FileEnum, FileDownloadedPrefixSize as FileDownloadedPrefixSizeEnum, InputFile,
    InputMessageContent, LogStream, Message as MessageEnum, MessageContent, MessageSendingState,
    Messages as MessagesEnum, Supergroup as SupergroupEnum, Update, User as UserEnum,
};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tdlib_rs::functions;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tdlib_rs::types::{
    Error as TdError, FormattedText, InputFileLocal, InputMessageDocument, LogStreamFile, Message,
};
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use tempfile::TempDir;
use tgtrunk_model::TgTrunkError;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_model::{
    AccountInfo, CaptionV1, MessageId, PendingUploadInfo, RemoteMessage, TransferProgress,
    strip_verbatim_prefix,
};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tgtrunk_model::{ChannelId, ChannelSummary, RemoteUpdate, Transport};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tokio::sync::broadcast;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
use tokio::sync::{mpsc, oneshot, watch};

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
const TDLIB_DB_KEY_BYTES: usize = 32;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
const MAX_EARLY_SEND_OUTCOMES: usize = 256;
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
const RECEIVE_LOOP_CLOSED_MSG: &str = "TDLib receive loop closed before upload completed";
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const BROADCAST_CAPACITY: usize = 256;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const HISTORY_PAGE_LIMIT: i32 = 100;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const MAX_PENDING_UPLOAD_PAGES: usize = 5;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const MAX_CHAT_LOAD_BATCHES: usize = 50;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const MAX_CHATS_LIMIT: i32 = HISTORY_PAGE_LIMIT * (MAX_CHAT_LOAD_BATCHES as i32);
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const TDLIB_DOWNLOAD_PRIORITY_MAX: i32 = 32;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const TDLIB_NOT_FOUND_CODE: i32 = 404;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub const TDLIB_LOG_VERBOSITY_LEVEL: i32 = 1;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const TDLIB_LOG_MAX_BYTES: i64 = 10 * 1024 * 1024;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const LOG_OUT_CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
const PROGRESS_THROTTLE: Duration = Duration::from_millis(100);
// `tdlib-rs` deserializes 15 KiB `Update`/`Chat` enums with ~225 KiB debug frames; match Unix 8 MiB stack.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
const TDLIB_RECV_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Configuration needed to start a `TDLib` client session without embedding secrets in code.
#[derive(Clone, PartialEq, Eq)]
pub struct TdlibConfig {
    pub api_id: i32,
    pub api_hash: String,
    pub db_dir: PathBuf,
    pub files_dir: PathBuf,
    pub db_encryption_key_hex: String,
}

impl fmt::Debug for TdlibConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print `api_hash` or `db_encryption_key_hex` in logs or debug output.
        f.debug_struct("TdlibConfig")
            .field("api_id", &self.api_id)
            .field("db_dir", &self.db_dir)
            .field("files_dir", &self.files_dir)
            .finish_non_exhaustive()
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SendKey {
    chat_id: i64,
    message_id: i64,
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Default)]
struct PendingSendsState {
    closed: bool,
    closed_reason: Option<String>,
    waiters: HashMap<SendKey, oneshot::Sender<Result<RemoteMessage, TgTrunkError>>>,
    early_outcomes: VecDeque<(SendKey, Result<RemoteMessage, TgTrunkError>)>,
    early_deletes: VecDeque<SendKey>,
}

/// Correlates `TDLib` temporary local message IDs with their async send outcome without lagging.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Default)]
struct PendingSends {
    state: Mutex<PendingSendsState>,
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
impl PendingSends {
    fn ensure_open(&self) -> Result<(), TgTrunkError> {
        let state = self
            .state
            .lock()
            .map_err(|_| TgTrunkError::Transport("TDLib pending sends lock poisoned".to_owned()))?;
        if state.closed {
            return Err(closed_error(&state));
        }
        Ok(())
    }

    fn register(
        &self,
        key: SendKey,
    ) -> Result<oneshot::Receiver<Result<RemoteMessage, TgTrunkError>>, TgTrunkError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| TgTrunkError::Transport("TDLib pending sends lock poisoned".to_owned()))?;
        if state.closed {
            return Err(closed_error(&state));
        }

        let early_pos = state.early_outcomes.iter().position(|(k, _)| *k == key);
        if let Some((_, outcome)) = early_pos.and_then(|pos| state.early_outcomes.remove(pos)) {
            state.early_deletes.retain(|&k| k != key);
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(outcome);
            return Ok(rx);
        }

        if let Some(pos) = state.early_deletes.iter().position(|&k| k == key) {
            state.early_deletes.remove(pos);
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(Err(deleted_send_error(key)));
            return Ok(rx);
        }

        let (tx, rx) = oneshot::channel();
        state.waiters.insert(key, tx);
        Ok(rx)
    }

    fn resolve(&self, key: SendKey, outcome: Result<RemoteMessage, TgTrunkError>) {
        let Ok(mut state) = self.state.lock() else {
            tracing::warn!("TDLib pending sends lock poisoned");
            return;
        };
        if let Some(waiter) = state.waiters.remove(&key) {
            let _ = waiter.send(outcome);
            return;
        }
        if state.closed || state.early_outcomes.iter().any(|(k, _)| *k == key) {
            return;
        }
        if state.early_outcomes.len() >= MAX_EARLY_SEND_OUTCOMES {
            state.early_outcomes.pop_front();
        }
        state.early_outcomes.push_back((key, outcome));
    }

    fn resolve_deleted(&self, chat_id: i64, message_ids: &[i64]) {
        if message_ids.is_empty() {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            tracing::warn!("TDLib pending sends lock poisoned");
            return;
        };
        for &message_id in message_ids {
            let key = SendKey {
                chat_id,
                message_id,
            };
            if let Some(waiter) = state.waiters.remove(&key) {
                let _ = waiter.send(Err(deleted_send_error(key)));
                continue;
            }
            if state.closed
                || state.early_outcomes.iter().any(|(k, _)| *k == key)
                || state.early_deletes.contains(&key)
            {
                continue;
            }
            // Track deletes separately so bulk unrelated deletes cannot evict early send results.
            if state.early_deletes.len() >= MAX_EARLY_SEND_OUTCOMES {
                state.early_deletes.pop_front();
            }
            state.early_deletes.push_back(key);
        }
    }

    fn close(&self, reason: &str) {
        let Ok(mut state) = self.state.lock() else {
            tracing::warn!("TDLib pending sends lock poisoned");
            return;
        };
        if state.closed {
            return;
        }
        state.closed = true;
        state.closed_reason = Some(reason.to_owned());
        state.early_outcomes.clear();
        state.early_deletes.clear();
        for (_, waiter) in state.waiters.drain() {
            let _ = waiter.send(Err(TgTrunkError::Transport(reason.to_owned())));
        }
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn closed_error(state: &PendingSendsState) -> TgTrunkError {
    let reason = state
        .closed_reason
        .as_deref()
        .unwrap_or(RECEIVE_LOOP_CLOSED_MSG);
    TgTrunkError::Transport(reason.to_owned())
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn deleted_send_error(key: SendKey) -> TgTrunkError {
    TgTrunkError::Transport(format!(
        "pending upload message {} in chat {} was deleted before send completed",
        key.message_id, key.chat_id
    ))
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReleaseAction {
    StillInUse,
    Remove { file_id: Option<i32> },
}

/// Refcounts concurrent staging handles per canonical path so one release never unlinks another.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Default)]
struct StagedFileRegistry {
    entries: Mutex<HashMap<PathBuf, (i32, usize)>>,
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
struct ProgressEntry {
    token: u64,
    tx: mpsc::Sender<TransferProgress>,
    file_id: Option<i32>,
    last_emit: Option<Instant>,
    completed_sent: bool,
    first_tick_logged: bool,
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Default)]
struct TransferProgressState {
    next_token: u64,
    uploads: HashMap<PathBuf, ProgressEntry>,
    uploads_by_file_id: HashMap<i32, PathBuf>,
    downloads: HashMap<String, ProgressEntry>,
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
enum ProgressKey {
    Upload(PathBuf),
    Download(String),
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
struct ProgressGuard {
    registry: Arc<TransferProgressRegistry>,
    key: ProgressKey,
    token: u64,
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
impl ProgressGuard {
    fn bind_file_id(&self, file_id: i32) {
        if let ProgressKey::Upload(path) = &self.key {
            self.registry.bind_upload_file_id(path, self.token, file_id);
        }
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
impl Drop for ProgressGuard {
    fn drop(&mut self) {
        self.registry.remove(&self.key, self.token);
    }
}

/// Maps active uploads (by local path) and downloads (by `remote_file_id`) to non-blocking progress senders.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Default)]
struct TransferProgressRegistry {
    state: Mutex<TransferProgressState>,
    first_update_logged: AtomicBool,
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
impl TransferProgressRegistry {
    fn register_upload(
        self: &Arc<Self>,
        path: &Path,
        tx: mpsc::Sender<TransferProgress>,
    ) -> ProgressGuard {
        let key = normalize_progress_path(path);
        let token = match self.state.lock() {
            Ok(mut state) => {
                let token = state.next_token;
                state.next_token += 1;
                state.uploads.insert(
                    key.clone(),
                    ProgressEntry {
                        token,
                        tx,
                        file_id: None,
                        last_emit: None,
                        completed_sent: false,
                        first_tick_logged: false,
                    },
                );
                token
            }
            Err(_) => {
                tracing::warn!("TDLib transfer progress registry lock poisoned");
                0
            }
        };
        ProgressGuard {
            registry: Arc::clone(self),
            key: ProgressKey::Upload(key),
            token,
        }
    }

    fn register_download(
        self: &Arc<Self>,
        remote_file_id: &str,
        tx: mpsc::Sender<TransferProgress>,
    ) -> ProgressGuard {
        let key = remote_file_id.to_owned();
        let token = match self.state.lock() {
            Ok(mut state) => {
                let token = state.next_token;
                state.next_token += 1;
                state.downloads.insert(
                    key.clone(),
                    ProgressEntry {
                        token,
                        tx,
                        file_id: None,
                        last_emit: None,
                        completed_sent: false,
                        first_tick_logged: false,
                    },
                );
                token
            }
            Err(_) => {
                tracing::warn!("TDLib transfer progress registry lock poisoned");
                0
            }
        };
        ProgressGuard {
            registry: Arc::clone(self),
            key: ProgressKey::Download(key),
            token,
        }
    }

    fn bind_upload_file_id(&self, path: &Path, token: u64, file_id: i32) {
        if file_id <= 0 {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if let Some(entry) = state.uploads.get_mut(path)
            && entry.token == token
        {
            entry.file_id = Some(file_id);
            state.uploads_by_file_id.insert(file_id, path.to_path_buf());
            tracing::info!(file_id, "bound TDLib upload file_id for progress tracking");
        }
    }

    fn remove(&self, key: &ProgressKey, token: u64) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        match key {
            ProgressKey::Upload(path) => {
                if let Some(entry) = state.uploads.get(path)
                    && entry.token == token
                {
                    let fid = entry.file_id;
                    state.uploads.remove(path);
                    if let Some(id) = fid {
                        state.uploads_by_file_id.remove(&id);
                    }
                }
            }
            ProgressKey::Download(remote_id) => {
                if state
                    .downloads
                    .get(remote_id)
                    .is_some_and(|e| e.token == token)
                {
                    state.downloads.remove(remote_id);
                }
            }
        }
    }

    fn record_upload_progress(
        &self,
        local_path: &Path,
        file_id: i32,
        done: u64,
        total: u64,
        is_completed: bool,
        now: Instant,
    ) {
        // Match by TDLib `file_id` first (immune to Windows drive casing, slashes, or cache copies).
        {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            let state = &mut *state;
            if state.uploads.is_empty() {
                return;
            }
            if let Some(bound_path) = state.uploads_by_file_id.get(&file_id).cloned()
                && let Some(entry) = state.uploads.get_mut(&bound_path)
            {
                if !entry.first_tick_logged && done > 0 {
                    entry.first_tick_logged = true;
                    tracing::info!(
                        file_id,
                        done,
                        total,
                        "matched TDLib upload progress by file_id"
                    );
                }
                if !maybe_emit_progress(entry, file_id, done, total, is_completed, now) {
                    state.uploads.remove(&bound_path);
                    state.uploads_by_file_id.remove(&file_id);
                }
                return;
            }
            if !local_path.as_os_str().is_empty() {
                let normalized = normalize_progress_path(local_path);
                if try_emit_upload(
                    &mut state.uploads,
                    &mut state.uploads_by_file_id,
                    &normalized,
                    local_path,
                    file_id,
                    done,
                    total,
                    is_completed,
                    now,
                ) {
                    return;
                }
            }
        }
        if local_path.as_os_str().is_empty() {
            return;
        }
        // Canonicalize only on lookup miss so normal updates incur zero disk I/O or lock contention.
        let Ok(canon) = fs::canonicalize(local_path) else {
            return;
        };
        let canon_normalized = normalize_progress_path(&canon);
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let state = &mut *state;
        if !try_emit_upload(
            &mut state.uploads,
            &mut state.uploads_by_file_id,
            &canon_normalized,
            &canon,
            file_id,
            done,
            total,
            is_completed,
            now,
        ) {
            tracing::debug!(
                file_id,
                done,
                total,
                "unmatched TDLib upload Update::File while uploads active"
            );
        }
    }

    fn record_download_progress(
        &self,
        remote_file_id: &str,
        file_id: i32,
        done: u64,
        total: u64,
        is_completed: bool,
        now: Instant,
    ) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if let Some(entry) = state.downloads.get_mut(remote_file_id)
            && !maybe_emit_progress(entry, file_id, done, total, is_completed, now)
        {
            state.downloads.remove(remote_file_id);
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    fn on_file_update(&self, file: &tdlib_rs::types::File) {
        let total_raw = if file.size > 0 {
            file.size
        } else {
            file.expected_size
        };
        let total = u64::try_from(total_raw.max(0)).unwrap_or(0);
        let now = Instant::now();

        if file.remote.is_uploading_active
            || file.remote.is_uploading_completed
            || file.remote.uploaded_size > 0
        {
            if !self.first_update_logged.swap(true, Ordering::AcqRel) {
                tracing::info!(
                    file_id = file.id,
                    size = file.size,
                    expected_size = file.expected_size,
                    uploaded = file.remote.uploaded_size,
                    active = file.remote.is_uploading_active,
                    completed = file.remote.is_uploading_completed,
                    local_empty = file.local.path.is_empty(),
                    "first TDLib upload File status observed"
                );
            }
            let uploaded = u64::try_from(file.remote.uploaded_size.max(0)).unwrap_or(0);
            self.record_upload_progress(
                Path::new(&file.local.path),
                file.id,
                uploaded,
                total,
                file.remote.is_uploading_completed,
                now,
            );
        }

        if !file.remote.id.is_empty()
            && (file.local.is_downloading_active
                || file.local.is_downloading_completed
                || file.local.downloaded_size > 0)
        {
            let downloaded = u64::try_from(file.local.downloaded_size.max(0)).unwrap_or(0);
            self.record_download_progress(
                &file.remote.id,
                file.id,
                downloaded,
                total,
                file.local.is_downloading_completed,
                now,
            );
        }
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
fn try_emit_upload(
    uploads: &mut HashMap<PathBuf, ProgressEntry>,
    uploads_by_file_id: &mut HashMap<i32, PathBuf>,
    normalized: &Path,
    raw: &Path,
    file_id: i32,
    done: u64,
    total: u64,
    is_completed: bool,
    now: Instant,
) -> bool {
    let matched_key = if uploads.contains_key(normalized) {
        normalized.to_path_buf()
    } else if normalized != raw && uploads.contains_key(raw) {
        raw.to_path_buf()
    } else {
        return false;
    };
    if let Some(entry) = uploads.get_mut(&matched_key) {
        if file_id > 0 && entry.file_id.is_none() {
            entry.file_id = Some(file_id);
            uploads_by_file_id.insert(file_id, matched_key.clone());
        }
        if !entry.first_tick_logged && done > 0 {
            entry.first_tick_logged = true;
            tracing::info!(
                file_id,
                done,
                total,
                "matched TDLib upload progress by path"
            );
        }
        if !maybe_emit_progress(entry, file_id, done, total, is_completed, now) {
            uploads.remove(&matched_key);
            if file_id > 0 {
                uploads_by_file_id.remove(&file_id);
            }
        }
    }
    true
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn normalize_progress_path(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let stripped = strip_verbatim_prefix(abs);
    // Windows filesystem paths are case-insensitive; normalize case & slash direction for lookup.
    #[cfg(target_os = "windows")]
    {
        PathBuf::from(
            stripped
                .to_string_lossy()
                .replace('/', "\\")
                .to_ascii_lowercase(),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        stripped
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn maybe_emit_progress(
    entry: &mut ProgressEntry,
    file_id: i32,
    done: u64,
    total: u64,
    is_completed: bool,
    now: Instant,
) -> bool {
    let effective_done = if is_completed && total > 0 {
        total
    } else {
        done
    };
    if total == 0 && effective_done == 0 {
        return true;
    }
    let is_final = is_completed || (total > 0 && effective_done >= total);
    if is_final && entry.completed_sent {
        return true;
    }
    // Throttle intermediate ticks per file_id so high-rate TDLib updates never starve the recv loop.
    if !is_final
        && entry.file_id == Some(file_id)
        && entry
            .last_emit
            .is_some_and(|prev| now.saturating_duration_since(prev) < PROGRESS_THROTTLE)
    {
        return true;
    }
    match entry.tx.try_send(TransferProgress {
        done: effective_done,
        total,
    }) {
        Ok(()) => {
            entry.file_id = Some(file_id);
            entry.last_emit = Some(now);
            if is_final {
                entry.completed_sent = true;
            }
            true
        }
        Err(mpsc::error::TrySendError::Full(_)) => true,
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
impl StagedFileRegistry {
    fn register(&self, path: PathBuf, file_id: i32) {
        let Ok(mut guard) = self.entries.lock() else {
            tracing::warn!("TDLib staged file registry lock poisoned");
            return;
        };
        guard
            .entry(path)
            .and_modify(|(id, count)| {
                *id = file_id;
                *count += 1;
            })
            .or_insert((file_id, 1));
    }

    fn release(&self, path: &Path) -> ReleaseAction {
        let Ok(mut guard) = self.entries.lock() else {
            tracing::warn!("TDLib staged file registry lock poisoned");
            return ReleaseAction::Remove { file_id: None };
        };
        match guard.get_mut(path) {
            Some((_, count)) if *count > 1 => {
                *count -= 1;
                ReleaseAction::StillInUse
            }
            Some(_) => {
                let file_id = guard.remove(path).map(|(id, _)| id);
                ReleaseAction::Remove { file_id }
            }
            None => ReleaseAction::Remove { file_id: None },
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
type ActiveRecvThread = (Arc<AtomicBool>, thread::JoinHandle<()>);

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
static ACTIVE_RECV_THREAD: Mutex<Option<ActiveRecvThread>> = Mutex::new(None);

/// TDLib-backed [`Transport`] adapter; run at most one instance per process because `tdlib_rs::receive` is global.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub struct TdlibTransport {
    client_id: i32,
    files_dir: PathBuf,
    run_flag: Arc<AtomicBool>,
    updates_tx: broadcast::Sender<RemoteUpdate>,
    auth_tx: broadcast::Sender<AuthorizationState>,
    pending_sends: Arc<PendingSends>,
    current_auth: Arc<Mutex<Option<AuthorizationState>>>,
    staged_files: StagedFileRegistry,
    progress: Arc<TransferProgressRegistry>,
    file_notifiers: crate::hydration_broker::FileNotifiers,
}

/// Unsupported-OS placeholder for targets without a prebuilt `libtdjson` yet.
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub struct TdlibTransport {
    _private: (),
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
impl Drop for TdlibTransport {
    fn drop(&mut self) {
        // Signal loop exit without blocking drop on `td_receive`'s 2s poll timeout.
        self.run_flag.store(false, Ordering::Release);
    }
}

impl TdlibTransport {
    /// Starts `TDLib`, spawns its dedicated receive thread, and applies `WaitTdlibParameters`.
    pub async fn start(cfg: TdlibConfig) -> Result<Self, TgTrunkError> {
        #[cfg(target_os = "windows")]
        {
            Self::start_desktop(cfg, "Windows").await
        }

        #[cfg(target_os = "macos")]
        {
            Self::start_desktop(cfg, "macOS").await
        }

        #[cfg(target_os = "linux")]
        {
            Self::start_desktop(cfg, "Linux").await
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            // M4+: Android NDK / iOS Xcode prebuilt libtdjson.
            let _ = cfg;
            Err(TgTrunkError::UnsupportedOs {
                os: std::env::consts::OS,
                feature: "TDLib native transport",
            })
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
impl TdlibTransport {
    async fn start_desktop(cfg: TdlibConfig, device_model: &str) -> Result<Self, TgTrunkError> {
        let db_encryption_key_b64 = db_encryption_key_to_base64(&cfg.db_encryption_key_hex)?;

        fs::create_dir_all(&cfg.db_dir).map_err(|err| {
            TgTrunkError::Filesystem(format!(
                "failed to create TDLib db_dir '{}': {err}",
                cfg.db_dir.display()
            ))
        })?;
        fs::create_dir_all(&cfg.files_dir).map_err(|err| {
            TgTrunkError::Filesystem(format!(
                "failed to create TDLib files_dir '{}': {err}",
                cfg.files_dir.display()
            ))
        })?;

        // Stop and join any prior receive thread so two threads never race on global `tdlib_rs::receive()`.
        stop_active_recv_thread();

        let client_id = tdlib_rs::create_client();
        let run_flag = Arc::new(AtomicBool::new(true));
        let (updates_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (auth_tx, _) = broadcast::channel(32);
        let pending_sends = Arc::new(PendingSends::default());
        let current_auth = Arc::new(Mutex::new(None));
        let progress = Arc::new(TransferProgressRegistry::default());
        let file_notifiers = crate::hydration_broker::FileNotifiers::default();

        let recv_handle = match spawn_receive_thread(
            client_id,
            Arc::clone(&run_flag),
            ReceiveLoopContext {
                updates_tx: updates_tx.clone(),
                auth_tx: auth_tx.clone(),
                pending_sends: Arc::clone(&pending_sends),
                current_auth: Arc::clone(&current_auth),
                progress: Arc::clone(&progress),
                file_notifiers: file_notifiers.clone(),
            },
        ) {
            Ok(handle) => handle,
            Err(err) => {
                // Do not call `functions::close(...).await`: without a receive thread it cannot complete.
                tracing::warn!(client_id, error = %err, "TDLib receive thread spawn failed; skipping close await");
                return Err(err);
            }
        };
        store_active_recv_thread(Arc::clone(&run_flag), recv_handle);

        let transport = Self {
            client_id,
            files_dir: cfg.files_dir.clone(),
            run_flag,
            updates_tx,
            auth_tx,
            pending_sends,
            current_auth,
            staged_files: StagedFileRegistry::default(),
            progress,
            file_notifiers,
        };

        let init_res = initialize_client(
            client_id,
            &transport.current_auth,
            cfg,
            db_encryption_key_b64,
            device_model,
        )
        .await;
        if let Err(err) = init_res {
            if transport.run_flag.load(Ordering::Acquire) {
                let _ = functions::close(client_id).await;
            }
            return Err(err);
        }

        Ok(transport)
    }

    pub fn files_dir(&self) -> &Path {
        &self.files_dir
    }

    /// Returns a TDLib-backed `RangeFetcher` suitable for `TdlibHydrationBroker` (`synchronous = false`).
    pub fn range_fetcher(&self) -> Arc<dyn crate::hydration_broker::RangeFetcher> {
        Arc::new(TdlibRangeFetcher {
            client_id: self.client_id,
            files_dir: self.files_dir.clone(),
            file_notifiers: self.file_notifiers.clone(),
        })
    }

    pub fn authorization_state(&self) -> Option<AuthorizationState> {
        self.current_auth
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    pub fn subscribe_auth_states(&self) -> broadcast::Receiver<AuthorizationState> {
        self.auth_tx.subscribe()
    }

    pub async fn submit_phone(&self, phone_number: &str) -> Result<(), TgTrunkError> {
        functions::set_authentication_phone_number(phone_number.to_owned(), None, self.client_id)
            .await
            .map_err(|err| map_tdlib_error("set_authentication_phone_number", err))
    }

    pub async fn submit_code(&self, code: &str) -> Result<(), TgTrunkError> {
        functions::check_authentication_code(code.to_owned(), self.client_id)
            .await
            .map_err(|err| map_tdlib_error("check_authentication_code", err))
    }

    pub async fn submit_password(&self, password: &str) -> Result<(), TgTrunkError> {
        functions::check_authentication_password(password.to_owned(), self.client_id)
            .await
            .map_err(|err| map_tdlib_error("check_authentication_password", err))
    }

    pub async fn resend_code(&self) -> Result<(), TgTrunkError> {
        functions::resend_authentication_code(
            Some(tdlib_rs::enums::ResendCodeReason::UserRequest),
            self.client_id,
        )
        .await
        .map_err(|err| map_tdlib_error("resend_authentication_code", err))
    }

    pub async fn request_qr_code_auth(&self) -> Result<(), TgTrunkError> {
        functions::request_qr_code_authentication(Vec::new(), self.client_id)
            .await
            .map_err(|err| map_tdlib_error("request_qr_code_authentication", err))
    }

    pub async fn close(&self) -> Result<(), TgTrunkError> {
        functions::close(self.client_id)
            .await
            .map_err(|err| map_tdlib_error("close", err))
    }

    async fn send_document_and_wait(
        &self,
        channel_id: ChannelId,
        path: &Path,
        caption: &str,
        progress: Option<mpsc::Sender<TransferProgress>>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        self.pending_sends.ensure_open()?;
        // Re-attach to already-pending local TDLib uploads so restarts never duplicate or hide progress.
        if let Some(progress_tx) = progress {
            let pending = self
                .fetch_local_pending_uploads(channel_id)
                .await
                .unwrap_or_else(|err| {
                    tracing::warn!(
                        error = %err,
                        "failed to inspect local TDLib pending uploads; falling back to fresh send"
                    );
                    Vec::new()
                });
            let decision = select_pending_upload_match(&pending, path, caption);
            if !decision.duplicate_msg_ids.is_empty() {
                match self
                    .delete_messages(channel_id, &decision.duplicate_msg_ids)
                    .await
                {
                    Ok(()) => tracing::info!(
                        removed = decision.duplicate_msg_ids.len(),
                        "removed duplicate local TDLib pending uploads"
                    ),
                    Err(err) => tracing::warn!(
                        error = %err,
                        "failed to remove duplicate local TDLib pending uploads"
                    ),
                }
            }
            if let Some(keeper) = decision.keeper {
                let progress_guard = self.progress.register_upload(path, progress_tx);
                progress_guard.bind_file_id(keeper.file_id);
                if keeper.info.uploaded_bytes > 0 || keeper.info.size > 0 {
                    self.progress.record_upload_progress(
                        path,
                        keeper.file_id,
                        keeper.info.uploaded_bytes,
                        keeper.info.size,
                        false,
                        Instant::now(),
                    );
                }
                tracing::info!(
                    file_id = keeper.file_id,
                    uploaded = keeper.info.uploaded_bytes,
                    total = keeper.info.size,
                    "re-attached to existing TDLib pending upload"
                );
                let poll_guard = (keeper.file_id > 0).then(|| {
                    spawn_upload_poller(self.client_id, Arc::clone(&self.progress), keeper.file_id)
                });
                return self
                    .await_pending_send(channel_id, keeper.info.msg_id.get(), poll_guard, cancel)
                    .await;
            }
            return self
                .send_fresh_document(channel_id, path, caption, Some(progress_tx), cancel)
                .await;
        }
        self.send_fresh_document(channel_id, path, caption, None, cancel)
            .await
    }

    async fn send_fresh_document(
        &self,
        channel_id: ChannelId,
        path: &Path,
        caption: &str,
        progress: Option<mpsc::Sender<TransferProgress>>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        let progress_guard = progress.map(|tx| self.progress.register_upload(path, tx));
        let content = document_input_content(path, caption);
        tracing::info!(file = %path.file_name().unwrap_or_default().to_string_lossy(), "calling TDLib send_message");
        let MessageEnum::Message(sent) =
            functions::send_message(channel_id.get(), None, None, None, content, self.client_id)
                .await
                .map_err(|err| map_tdlib_error("send_message", err))?;

        let mut bound_file_id = None;
        if let Some(guard) = &progress_guard
            && let MessageContent::MessageDocument(doc) = &sent.content
        {
            let fid = doc.document.document.id;
            guard.bind_file_id(fid);
            if fid > 0 {
                bound_file_id = Some(fid);
            }
        }

        if sent.sending_state.is_none() {
            return Ok(map_message(&sent));
        }

        // Poll `get_file` every 500ms as an authoritative fallback when push `Update::File` stays silent.
        let poll_guard = bound_file_id
            .map(|fid| spawn_upload_poller(self.client_id, Arc::clone(&self.progress), fid));

        self.await_pending_send(channel_id, sent.id, poll_guard, cancel)
            .await
    }

    async fn await_pending_send(
        &self,
        channel_id: ChannelId,
        message_id: i64,
        poll_guard: Option<AbortOnDrop>,
        mut cancel: Option<watch::Receiver<bool>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        // Wait for TDLib to replace temp id; `PendingSends` buffers early updates across this gap.
        let key = SendKey {
            chat_id: channel_id.get(),
            message_id,
        };
        let rx = self.pending_sends.register(key)?;
        tokio::select! {
            res = rx => res.unwrap_or_else(|_| Err(TgTrunkError::Transport(RECEIVE_LOOP_CLOSED_MSG.to_owned()))),
            () = wait_for_abort_signal(cancel.as_mut()) => {
                drop(poll_guard);
                // Delete pending sendMessage because TDLib lacks native mid-send pause/resume; skipping leaks bandwidth.
                tracing::info!(message_id, "aborting TDLib pending upload on user request");
                if let Err(err) = self.delete_messages(channel_id, &[MessageId::new(message_id)]).await {
                    tracing::warn!(message_id, error = %err, "failed to delete aborted TDLib pending upload");
                }
                Err(TgTrunkError::Cancelled)
            }
        }
    }

    async fn fetch_local_pending_uploads(
        &self,
        channel_id: ChannelId,
    ) -> Result<Vec<PendingUploadRecord>, TgTrunkError> {
        let mut records = Vec::new();
        let mut from_message_id = 0_i64;
        for _ in 0..MAX_PENDING_UPLOAD_PAGES {
            let MessagesEnum::Messages(page) = functions::get_chat_history(
                channel_id.get(),
                from_message_id,
                0,
                HISTORY_PAGE_LIMIT,
                true,
                self.client_id,
            )
            .await
            .map_err(|err| map_tdlib_error("get_chat_history(only_local)", err))?;

            let (page_items, oldest, saw_sending) = extract_pending_uploads_page(page.messages);
            let mut orphaned_ids = Vec::new();
            for item in page_items {
                if is_orphaned_temp_upload(&item.info.local_path, item.info.local_path.exists()) {
                    orphaned_ids.push(item.info.msg_id);
                } else {
                    records.push(item);
                }
            }
            if !orphaned_ids.is_empty() {
                tracing::info!(
                    removed = orphaned_ids.len(),
                    "removing orphaned local TDLib temp metadata uploads"
                );
                let _ = self.delete_messages(channel_id, &orphaned_ids).await;
            }
            let Some(next_from_id) = oldest else {
                break;
            };
            if !saw_sending || (from_message_id != 0 && next_from_id >= from_message_id) {
                break;
            }
            from_message_id = next_from_id;
        }
        Ok(records)
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn is_orphaned_temp_upload(path: &Path, exists: bool) -> bool {
    !exists
        && path
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with("tgtrunk-tmp-"))
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn wait_for_abort_signal(cancel: Option<&mut watch::Receiver<bool>>) {
    let Some(rx) = cancel else {
        std::future::pending::<()>().await;
        return;
    };
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        // Dropped sender means caller stopped caring; do not abort an in-flight upload spuriously.
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

const STALL_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn should_log_stall(last_change_at: Instant, last_log_at: Option<Instant>, now: Instant) -> bool {
    now.saturating_duration_since(last_change_at) >= STALL_HEARTBEAT_INTERVAL
        && last_log_at
            .is_none_or(|prev| now.saturating_duration_since(prev) >= STALL_HEARTBEAT_INTERVAL)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn spawn_upload_poller(
    client_id: i32,
    progress: Arc<TransferProgressRegistry>,
    file_id: i32,
) -> AbortOnDrop {
    AbortOnDrop(tokio::spawn(async move {
        let mut logged_first = false;
        let mut logged_finalizing = false;
        let mut last_uploaded: i64 = -1;
        let mut last_change_at = Instant::now();
        let mut last_stall_log_at: Option<Instant> = None;
        let mut interval = tokio::time::interval(Duration::from_millis(500));
        interval.tick().await;
        loop {
            interval.tick().await;
            match functions::get_file(file_id, client_id).await {
                Ok(FileEnum::File(file)) => {
                    if !logged_first {
                        logged_first = true;
                        tracing::info!(
                            file_id,
                            size = file.size,
                            expected_size = file.expected_size,
                            uploaded = file.remote.uploaded_size,
                            active = file.remote.is_uploading_active,
                            completed = file.remote.is_uploading_completed,
                            local_empty = file.local.path.is_empty(),
                            "TDLib get_file upload snapshot"
                        );
                    }
                    let now = Instant::now();
                    if file.remote.uploaded_size != last_uploaded {
                        last_uploaded = file.remote.uploaded_size;
                        last_change_at = now;
                        last_stall_log_at = None;
                    }
                    let done = file.remote.is_uploading_completed;
                    if done && !logged_finalizing {
                        logged_finalizing = true;
                        tracing::info!(
                            file_id,
                            uploaded = file.remote.uploaded_size,
                            "TDLib upload bytes reached 100%; waiting for Telegram message commit"
                        );
                    }
                    if should_log_stall(last_change_at, last_stall_log_at, now) {
                        last_stall_log_at = Some(now);
                        tracing::warn!(
                            file_id,
                            uploaded = file.remote.uploaded_size,
                            size = file.size,
                            active = file.remote.is_uploading_active,
                            awaiting_commit = done,
                            stalled_secs = now.saturating_duration_since(last_change_at).as_secs(),
                            "TDLib upload stall heartbeat"
                        );
                    }
                    progress.on_file_update(&file);
                }
                Err(err) => {
                    tracing::warn!(
                        file_id,
                        code = err.code,
                        "TDLib get_file upload poll failed"
                    );
                    break;
                }
            }
        }
    }))
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
struct AbortOnDrop(tokio::task::JoinHandle<()>);

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
struct ClosePendingOnExit(Arc<PendingSends>);

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
impl Drop for ClosePendingOnExit {
    fn drop(&mut self) {
        self.0.close(RECEIVE_LOOP_CLOSED_MSG);
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
pub fn tdlib_log_path(db_dir: &Path) -> PathBuf {
    let parent = db_dir
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(db_dir);
    parent.join("tdlib.log")
}

/// Companion log capturing `TDLib` C++ startup stderr before `setLogStream` runs.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
pub fn tdlib_stderr_log_path(db_dir: &Path) -> PathBuf {
    let parent = db_dir
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(db_dir);
    parent.join("tdlib-stderr.log")
}

/// Ensures `TDLib`'s log directory exists and returns the `tdlib.log` file path.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
pub fn ensure_tdlib_log_dir(db_dir: &Path) -> Result<PathBuf, TgTrunkError> {
    let log_path = tdlib_log_path(db_dir);
    if let Some(parent) = log_path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|err| {
            TgTrunkError::Filesystem(format!(
                "failed to create TDLib log dir '{}': {err}",
                parent.display()
            ))
        })?;
    }
    Ok(log_path)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn initialize_client(
    client_id: i32,
    current_auth: &Arc<Mutex<Option<AuthorizationState>>>,
    cfg: TdlibConfig,
    db_encryption_key_b64: String,
    device_model: &str,
) -> Result<(), TgTrunkError> {
    // GOTCHA: `tdlib-rs 1.4.0` omits `td_execute` and workspace forbids `unsafe`, so the CLI
    // redirects OS `stderr` to `tdlib-stderr.log` before client creation; still switch TDLib's
    // own stream and verbosity immediately as the first requests on this client.
    let log_path = ensure_tdlib_log_dir(&cfg.db_dir)?;
    functions::set_log_stream(
        LogStream::File(LogStreamFile {
            path: log_path.to_string_lossy().into_owned(),
            max_file_size: TDLIB_LOG_MAX_BYTES,
            redirect_stderr: false,
        }),
        client_id,
    )
    .await
    .map_err(|err| map_tdlib_error("set_log_stream", err))?;

    // TDLib requires at least one request before emitting updates for a new client.
    functions::set_log_verbosity_level(TDLIB_LOG_VERBOSITY_LEVEL, client_id)
        .await
        .map_err(|err| map_tdlib_error("set_log_verbosity_level", err))?;

    let state = functions::get_authorization_state(client_id)
        .await
        .map_err(|err| map_tdlib_error("get_authorization_state", err))?;
    update_cached_auth(current_auth, state.clone());

    if matches!(state, AuthorizationState::WaitTdlibParameters) {
        functions::set_tdlib_parameters(
            false,
            cfg.db_dir.to_string_lossy().into_owned(),
            cfg.files_dir.to_string_lossy().into_owned(),
            db_encryption_key_b64,
            true,
            true,
            true,
            false,
            cfg.api_id,
            cfg.api_hash,
            "en".to_owned(),
            device_model.to_owned(),
            String::new(),
            env!("CARGO_PKG_VERSION").to_owned(),
            client_id,
        )
        .await
        .map_err(|err| map_tdlib_error("set_tdlib_parameters", err))?;
    }

    Ok(())
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn stop_active_recv_thread() {
    let previous = match ACTIVE_RECV_THREAD.lock() {
        Ok(mut guard) => guard.take(),
        Err(_) => {
            tracing::warn!("TDLib active receive thread lock poisoned");
            None
        }
    };
    if let Some((prev_flag, prev_handle)) = previous {
        prev_flag.store(false, Ordering::Release);
        if prev_handle.join().is_err() {
            tracing::warn!("previous TDLib receive thread panicked");
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn store_active_recv_thread(run_flag: Arc<AtomicBool>, handle: thread::JoinHandle<()>) {
    match ACTIVE_RECV_THREAD.lock() {
        Ok(mut guard) => *guard = Some((run_flag, handle)),
        Err(_) => tracing::warn!("TDLib active receive thread lock poisoned"),
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
struct ReceiveLoopContext {
    updates_tx: broadcast::Sender<RemoteUpdate>,
    auth_tx: broadcast::Sender<AuthorizationState>,
    pending_sends: Arc<PendingSends>,
    current_auth: Arc<Mutex<Option<AuthorizationState>>>,
    progress: Arc<TransferProgressRegistry>,
    file_notifiers: crate::hydration_broker::FileNotifiers,
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn spawn_receive_thread(
    client_id: i32,
    run_flag: Arc<AtomicBool>,
    ctx: ReceiveLoopContext,
) -> Result<thread::JoinHandle<()>, TgTrunkError> {
    let ReceiveLoopContext {
        updates_tx,
        auth_tx,
        pending_sends,
        current_auth,
        progress,
        file_notifiers,
    } = ctx;
    thread::Builder::new()
        .name("tgtrunk-tdlib-recv".to_owned())
        .stack_size(TDLIB_RECV_THREAD_STACK_BYTES)
        .spawn(move || {
            let close_pending = ClosePendingOnExit(pending_sends);
            while run_flag.load(Ordering::Acquire) {
                let Some((update, recv_client_id)) = tdlib_rs::receive() else {
                    continue;
                };
                if recv_client_id != client_id {
                    continue;
                }

                if let Some(mapped) = map_update(&update) {
                    let _ = updates_tx.send(mapped);
                }

                match update {
                    Update::AuthorizationState(auth_update) => {
                        let is_closed =
                            matches!(auth_update.authorization_state, AuthorizationState::Closed);
                        update_cached_auth(&current_auth, auth_update.authorization_state.clone());
                        let _ = auth_tx.send(auth_update.authorization_state);
                        if is_closed {
                            run_flag.store(false, Ordering::Release);
                            break;
                        }
                    }
                    Update::MessageSendSucceeded(ok) => {
                        tracing::info!(
                            old_msg_id = ok.old_message_id,
                            new_msg_id = ok.message.id,
                            "TDLib MessageSendSucceeded"
                        );
                        let key = SendKey {
                            chat_id: ok.message.chat_id,
                            message_id: ok.old_message_id,
                        };
                        close_pending.0.resolve(key, Ok(map_message(&ok.message)));
                    }
                    Update::MessageSendFailed(failed) => {
                        tracing::warn!(
                            old_msg_id = failed.old_message_id,
                            code = failed.error.code,
                            "TDLib MessageSendFailed"
                        );
                        let key = SendKey {
                            chat_id: failed.message.chat_id,
                            message_id: failed.old_message_id,
                        };
                        close_pending
                            .0
                            .resolve(key, Err(map_tdlib_error("send_message", failed.error)));
                    }
                    Update::DeleteMessages(deleted) if !deleted.from_cache => {
                        close_pending
                            .0
                            .resolve_deleted(deleted.chat_id, &deleted.message_ids);
                    }
                    Update::File(file_update) => {
                        progress.on_file_update(&file_update.file);
                        file_notifiers.signal(file_update.file.id);
                    }
                    _ => {}
                }
            }
            tracing::debug!(client_id, "TDLib receive thread exited");
        })
        .map_err(|err| {
            TgTrunkError::Transport(format!("failed to spawn TDLib receive thread: {err}"))
        })
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn update_cached_auth(slot: &Arc<Mutex<Option<AuthorizationState>>>, state: AuthorizationState) {
    match slot.lock() {
        Ok(mut guard) => *guard = Some(state),
        Err(_) => tracing::warn!("TDLib auth state lock poisoned"),
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
async fn wait_for_auth_closed(
    mut auth_rx: broadcast::Receiver<AuthorizationState>,
    current_auth: &Arc<Mutex<Option<AuthorizationState>>>,
    timeout: Duration,
) -> Result<(), TgTrunkError> {
    let is_cached_closed = || {
        current_auth
            .lock()
            .is_ok_and(|g| matches!(&*g, Some(AuthorizationState::Closed)))
    };
    if is_cached_closed() {
        return Ok(());
    }
    let wait = async {
        loop {
            match auth_rx.recv().await {
                Ok(AuthorizationState::Closed) | Err(broadcast::error::RecvError::Closed) => {
                    return Ok(());
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if is_cached_closed() {
                        return Ok(());
                    }
                }
            }
        }
    };
    tokio::time::timeout(timeout, wait).await.map_err(|_| {
        TgTrunkError::Transport(
            "timed out waiting for TDLib AuthorizationState::Closed after log_out".to_owned(),
        )
    })?
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
#[async_trait]
impl Transport for TdlibTransport {
    async fn auth_login(&self) -> Result<(), TgTrunkError> {
        let state = functions::get_authorization_state(self.client_id)
            .await
            .map_err(|err| map_tdlib_error("get_authorization_state", err))?;
        match state {
            AuthorizationState::Ready => Ok(()),
            AuthorizationState::WaitTdlibParameters => Err(TgTrunkError::InvalidState(
                "TDLib parameters have not been submitted".to_owned(),
            )),
            AuthorizationState::WaitPhoneNumber => Err(TgTrunkError::InvalidState(
                "Telegram authentication requires phone number via submit_phone".to_owned(),
            )),
            AuthorizationState::WaitCode(_) => Err(TgTrunkError::InvalidState(
                "Telegram authentication requires login code via submit_code".to_owned(),
            )),
            AuthorizationState::WaitPassword(_) => Err(TgTrunkError::InvalidState(
                "Telegram authentication requires 2FA password via submit_password".to_owned(),
            )),
            other => Err(TgTrunkError::InvalidState(format!(
                "Telegram authorization not ready: {other:?}"
            ))),
        }
    }

    async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
        for _ in 0..MAX_CHAT_LOAD_BATCHES {
            match functions::load_chats(Some(ChatList::Main), HISTORY_PAGE_LIMIT, self.client_id)
                .await
            {
                Ok(()) => {}
                Err(err) if err.code == TDLIB_NOT_FOUND_CODE => break,
                Err(err) => return Err(map_tdlib_error("load_chats", err)),
            }
        }

        let ChatsEnum::Chats(chats) =
            functions::get_chats(Some(ChatList::Main), MAX_CHATS_LIMIT, self.client_id)
                .await
                .map_err(|err| map_tdlib_error("get_chats", err))?;

        let mut channels = Vec::new();
        for chat_id in chats.chat_ids {
            let ChatEnum::Chat(chat) = functions::get_chat(chat_id, self.client_id)
                .await
                .map_err(|err| map_tdlib_error("get_chat", err))?;
            let ChatType::Supergroup(ref sg) = chat.r#type else {
                continue;
            };
            if !sg.is_channel {
                continue;
            }
            let Ok(SupergroupEnum::Supergroup(info)) =
                functions::get_supergroup(sg.supergroup_id, self.client_id).await
            else {
                // Skip inaccessible or deleted chats instead of failing the picker.
                continue;
            };
            if is_eligible_private_channel(&info) {
                channels.push(ChannelSummary {
                    id: ChannelId::new(chat.id),
                    title: chat.title,
                });
            }
        }
        channels.sort_by(|a, b| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
        });
        Ok(channels)
    }

    async fn create_private_channel(&self, title: &str) -> Result<ChannelSummary, TgTrunkError> {
        let valid_title = validate_channel_title(title)?;
        let ChatEnum::Chat(chat) = functions::create_new_supergroup_chat(
            valid_title,
            false,
            true,
            CHANNEL_DESCRIPTION.to_owned(),
            None,
            0,
            false,
            self.client_id,
        )
        .await
        .map_err(map_create_channel_error)?;

        Ok(ChannelSummary {
            id: ChannelId::new(chat.id),
            title: chat.title,
        })
    }

    async fn get_pinned_message(
        &self,
        channel_id: ChannelId,
    ) -> Result<Option<RemoteMessage>, TgTrunkError> {
        match functions::get_chat_pinned_message(channel_id.get(), self.client_id).await {
            Ok(MessageEnum::Message(msg)) => Ok(Some(map_message(&msg))),
            Err(err) if err.code == TDLIB_NOT_FOUND_CODE => Ok(None),
            Err(err) => Err(map_tdlib_error("get_chat_pinned_message", err)),
        }
    }

    async fn list_messages_after(
        &self,
        channel_id: ChannelId,
        after_msg_id: MessageId,
    ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
        let mut collected = BTreeMap::new();
        let mut from_message_id = 0_i64;

        loop {
            let MessagesEnum::Messages(page) = functions::get_chat_history(
                channel_id.get(),
                from_message_id,
                0,
                HISTORY_PAGE_LIMIT,
                false,
                self.client_id,
            )
            .await
            .map_err(|err| map_tdlib_error("get_chat_history", err))?;

            let Some(next_from_id) =
                process_history_page(page.messages, after_msg_id, from_message_id, &mut collected)
            else {
                break;
            };
            from_message_id = next_from_id;
        }

        Ok(collected.into_values().collect())
    }

    async fn list_pending_uploads(
        &self,
        channel_id: ChannelId,
    ) -> Result<Vec<PendingUploadInfo>, TgTrunkError> {
        let records = self.fetch_local_pending_uploads(channel_id).await?;
        Ok(records.into_iter().map(|r| r.info).collect())
    }

    async fn upload_document(
        &self,
        channel_id: ChannelId,
        path: &Path,
        // Ignored intentionally: TDLib preserves `path`'s basename for raw uploaded filenames.
        _file_name: &str,
        caption: &str,
        progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        // Pass user file directly via `InputFile::Local` so bytes are never copied or edited in place.
        self.send_document_and_wait(channel_id, path, caption, progress, None)
            .await
    }

    async fn upload_document_cancellable(
        &self,
        channel_id: ChannelId,
        path: &Path,
        _file_name: &str,
        caption: &str,
        progress: Option<mpsc::Sender<TransferProgress>>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        self.send_document_and_wait(channel_id, path, caption, progress, cancel)
            .await
    }

    async fn upload_bytes(
        &self,
        channel_id: ChannelId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError> {
        let (_temp_dir, temp_path) = stage_temp_bytes_in_dir(&self.files_dir, bytes, file_name)?;
        self.send_document_and_wait(channel_id, &temp_path, caption, None, None)
            .await
    }

    async fn edit_message_media_bytes(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError> {
        let (_temp_dir, temp_path) = stage_temp_bytes_in_dir(&self.files_dir, bytes, file_name)?;
        let content = document_input_content(&temp_path, caption);
        // TDLib waits for server completion before returning, so dropping `_temp_dir` afterward is safe.
        let MessageEnum::Message(edited) =
            functions::edit_message_media(channel_id.get(), msg_id.get(), content, self.client_id)
                .await
                .map_err(|err| map_tdlib_error("edit_message_media", err))?;
        Ok(map_message(&edited))
    }

    async fn download_to_staging(
        &self,
        remote_file_id: &str,
        file_id: Option<i32>,
        progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<PathBuf, TgTrunkError> {
        self.download_to_staging_cancellable(remote_file_id, file_id, progress, None)
            .await
    }

    async fn download_to_staging_cancellable(
        &self,
        remote_file_id: &str,
        file_id: Option<i32>,
        progress: Option<mpsc::Sender<TransferProgress>>,
        mut cancel: Option<watch::Receiver<bool>>,
    ) -> Result<PathBuf, TgTrunkError> {
        let _progress_guard =
            progress.map(|tx| self.progress.register_download(remote_file_id, tx));
        let resolved_file_id = match file_id {
            Some(id) => id,
            None => {
                let FileEnum::File(file) =
                    functions::get_remote_file(remote_file_id.to_owned(), None, self.client_id)
                        .await
                        .map_err(|err| map_tdlib_error("get_remote_file", err))?;
                file.id
            }
        };

        let dl_fut = functions::download_file(
            resolved_file_id,
            TDLIB_DOWNLOAD_PRIORITY_MAX,
            0,
            0,
            true,
            self.client_id,
        );
        let FileEnum::File(file) = tokio::select! {
            res = dl_fut => res.map_err(|err| map_tdlib_error("download_file", err))?,
            () = wait_for_abort_signal(cancel.as_mut()) => {
                tracing::info!(file_id = resolved_file_id, "cancelling TDLib download on user request");
                let _ = functions::cancel_download_file(resolved_file_id, false, self.client_id).await;
                return Err(TgTrunkError::Cancelled);
            }
        };

        if file.local.path.is_empty() || !file.local.is_downloading_completed {
            return Err(TgTrunkError::Transport(
                "TDLib download did not complete with a local path".to_owned(),
            ));
        }

        let staged_path = PathBuf::from(&file.local.path);
        match validate_staging_path(&staged_path, &self.files_dir) {
            Ok(canon_path) => {
                self.staged_files.register(canon_path, file.id);
                Ok(staged_path)
            }
            Err(err) => {
                tracing::warn!(
                    file_id = file.id,
                    error = %err,
                    "TDLib returned download path outside files_dir; deleting cached file"
                );
                if let Err(delete_err) = functions::delete_file(file.id, self.client_id).await {
                    let mapped = map_tdlib_error("delete_file", delete_err);
                    tracing::warn!(
                        file_id = file.id,
                        error = %mapped,
                        "best-effort TDLib delete_file failed after unsafe staging path"
                    );
                }
                Err(err)
            }
        }
    }

    async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
        let canon_staged = validate_staging_path(staged_path, &self.files_dir)?;
        let ReleaseAction::Remove { file_id } = self.staged_files.release(&canon_staged) else {
            return Ok(());
        };

        let tdlib_res = if let Some(id) = file_id {
            functions::delete_file(id, self.client_id)
                .await
                .map_err(|err| map_tdlib_error("delete_file", err))
        } else {
            Ok(())
        };

        // Always attempt local unlink even if TDLib `delete_file` failed so large caches shrink.
        let disk_res = remove_file_ignore_missing(&canon_staged);
        if let Err(err) = tdlib_res {
            if let Err(disk_err) = disk_res {
                tracing::warn!(
                    path = %canon_staged.display(),
                    error = %disk_err,
                    "fallback staged file unlink failed"
                );
            }
            return Err(err);
        }
        disk_res
    }

    async fn delete_messages(
        &self,
        channel_id: ChannelId,
        msg_ids: &[MessageId],
    ) -> Result<(), TgTrunkError> {
        if msg_ids.is_empty() {
            return Ok(());
        }
        let raw_ids = msg_ids.iter().map(|id| id.get()).collect();
        functions::delete_messages(channel_id.get(), raw_ids, true, self.client_id)
            .await
            .map_err(|err| map_tdlib_error("delete_messages", err))
    }

    async fn pin_message(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
    ) -> Result<(), TgTrunkError> {
        functions::pin_chat_message(channel_id.get(), msg_id.get(), true, false, self.client_id)
            .await
            .map_err(|err| map_tdlib_error("pin_chat_message", err))
    }

    async fn is_premium(&self) -> Result<bool, TgTrunkError> {
        let UserEnum::User(me) = functions::get_me(self.client_id)
            .await
            .map_err(|err| map_tdlib_error("get_me", err))?;
        Ok(me.is_premium)
    }

    async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
        let UserEnum::User(me) = functions::get_me(self.client_id)
            .await
            .map_err(|err| map_tdlib_error("get_me", err))?;
        Ok(format_account_info(
            &me.first_name,
            &me.last_name,
            primary_active_username(me.usernames.as_ref()),
            &me.phone_number,
            me.is_premium,
        ))
    }

    async fn log_out(&self) -> Result<(), TgTrunkError> {
        // Subscribe before calling log_out so AuthorizationState::Closed cannot race past us.
        let auth_rx = self.auth_tx.subscribe();
        if matches!(self.authorization_state(), Some(AuthorizationState::Closed)) {
            stop_active_recv_thread();
            return Ok(());
        }
        functions::log_out(self.client_id)
            .await
            .map_err(|err| map_tdlib_error("log_out", err))?;
        wait_for_auth_closed(auth_rx, &self.current_auth, LOG_OUT_CLOSE_TIMEOUT).await?;
        // Join the exited receive thread so reopening db_dir cannot collide with this instance.
        stop_active_recv_thread();
        Ok(())
    }

    fn subscribe_updates(&self) -> broadcast::Receiver<RemoteUpdate> {
        self.updates_tx.subscribe()
    }
}

/// Normalizes Telegram account fields and masks phone digits for UI display.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
pub(crate) fn format_account_info(
    first: &str,
    last: &str,
    username: Option<&str>,
    phone: &str,
    is_premium: bool,
) -> AccountInfo {
    let normalized_username = username
        .map(|raw| raw.trim().trim_start_matches('@').trim())
        .filter(|raw| !raw.is_empty())
        .map(str::to_owned);
    let display_name = match (first.trim(), last.trim()) {
        ("", "") => normalized_username
            .clone()
            .unwrap_or_else(|| "Telegram user".to_owned()),
        (f, "") => f.to_owned(),
        ("", l) => l.to_owned(),
        (f, l) => format!("{f} {l}"),
    };
    AccountInfo {
        display_name,
        phone_hint: mask_phone_number(phone),
        username: normalized_username,
        is_premium,
    }
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn mask_phone_number(phone: &str) -> Option<String> {
    let trimmed = phone.trim();
    let digits: Vec<char> = trimmed.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    if digits.len() <= 4 {
        return Some("••••".to_owned());
    }
    let tail: String = digits[digits.len() - 4..].iter().collect();
    // Preserve up to 3 country-code digits when longer than a 10-digit local number.
    let prefix_len = digits.len().saturating_sub(10).min(3);
    if prefix_len == 0 {
        return Some(format!("•••• {tail}"));
    }
    let prefix: String = digits[..prefix_len].iter().collect();
    let sign = if trimmed.starts_with('+') { "+" } else { "" };
    Some(format!("{sign}{prefix} •••• {tail}"))
}

/// Allows only private, writable, active broadcast channels (never public or read-only).
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub(crate) fn is_eligible_private_channel(sg: &tdlib_rs::types::Supergroup) -> bool {
    if !sg.is_channel || sg.is_forum || sg.is_direct_messages_group {
        return false;
    }
    if has_any_username(sg.usernames.as_ref()) {
        return false;
    }
    match &sg.status {
        ChatMemberStatus::Creator(c) => c.is_member,
        ChatMemberStatus::Administrator(a) => a.rights.can_post_messages,
        _ => false,
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn has_any_username(usernames: Option<&tdlib_rs::types::Usernames>) -> bool {
    let Some(u) = usernames else {
        return false;
    };
    u.active_usernames
        .iter()
        .chain(u.disabled_usernames.iter())
        .chain(u.collectible_usernames.iter())
        .any(|name| !name.trim().is_empty())
        || !u.editable_username.trim().is_empty()
}

/// Orders already-bound `TgTrunk` channels first (by title), then remaining channels alphabetically.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub fn sort_private_channels(channels: &mut [ChannelSummary], bound_ids: &HashSet<ChannelId>) {
    channels.sort_by(|a, b| {
        let a_bound = bound_ids.contains(&a.id);
        let b_bound = bound_ids.contains(&b.id);
        b_bound.cmp(&a_bound).then_with(|| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
        })
    });
}

// TDLib orders `active_usernames` with primary first; `editable_username` may be disabled.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn primary_active_username(usernames: Option<&tdlib_rs::types::Usernames>) -> Option<&str> {
    usernames?
        .active_usernames
        .iter()
        .map(String::as_str)
        .find(|name| !name.trim().is_empty())
}

/// Decodes a 32-byte hex database key into standard base64 for `TDLib` without echoing secrets.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
pub(crate) fn db_encryption_key_to_base64(key_hex: &str) -> Result<String, TgTrunkError> {
    let key_bytes = hex::decode(key_hex).map_err(|_| {
        TgTrunkError::InvalidState(
            "TDLib database encryption key must be valid 64-character hex".to_owned(),
        )
    })?;
    if key_bytes.len() != TDLIB_DB_KEY_BYTES {
        return Err(TgTrunkError::InvalidState(format!(
            "TDLib database encryption key must decode to {TDLIB_DB_KEY_BYTES} bytes, got {}",
            key_bytes.len()
        )));
    }
    Ok(BASE64_STANDARD.encode(key_bytes))
}

/// Canonicalizes both paths and refuses `files_dir` itself or any path outside it.
#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
pub(crate) fn validate_staging_path(
    staged_path: &Path,
    files_dir: &Path,
) -> Result<PathBuf, TgTrunkError> {
    let unsafe_err = || TgTrunkError::UnsafeStagingPath {
        path: staged_path.display().to_string(),
    };
    let canon_files = fs::canonicalize(files_dir).map_err(|_| unsafe_err())?;
    let canon_staged = fs::canonicalize(staged_path).map_err(|_| unsafe_err())?;
    // `Path::starts_with` compares path components, preventing `/files2` vs `/files` prefix bugs.
    if canon_staged == canon_files || !canon_staged.starts_with(&canon_files) {
        return Err(unsafe_err());
    }
    Ok(canon_staged)
}

/// Validates `staged_path` lies strictly inside `files_dir`, then removes it from disk.
#[cfg(test)]
pub(crate) fn remove_validated_staged_file(
    staged_path: &Path,
    files_dir: &Path,
) -> Result<PathBuf, TgTrunkError> {
    let canon_staged = validate_staging_path(staged_path, files_dir)?;
    remove_file_ignore_missing(&canon_staged)?;
    Ok(canon_staged)
}

/// Maps a `TDLib` [`Message`] into a domain [`RemoteMessage`], preserving pinned/edit metadata.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub(crate) fn map_message(msg: &Message) -> RemoteMessage {
    let (caption, file_name, file_size, remote_file_id) = map_document_fields(&msg.content);
    RemoteMessage {
        msg_id: MessageId::new(msg.id),
        caption,
        file_name,
        file_size,
        remote_file_id,
        date: i64::from(msg.date),
        edit_date: i64::from(msg.edit_date),
        is_pinned: msg.is_pinned,
    }
}

/// Maps relevant `TDLib` live updates into [`RemoteUpdate`], ignoring local cache evictions.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub(crate) fn map_update(update: &Update) -> Option<RemoteUpdate> {
    match update {
        Update::NewMessage(new_msg) => Some(RemoteUpdate::NewMessage {
            channel_id: ChannelId::new(new_msg.message.chat_id),
            message: map_message(&new_msg.message),
        }),
        // TDLib emits `updateMessageContent` for edited payloads; `updateMessageEdited` has no content.
        Update::MessageContent(edited) => {
            let (caption, file_name, file_size, remote_file_id) =
                map_document_fields(&edited.new_content);
            Some(RemoteUpdate::MessageEdited {
                channel_id: ChannelId::new(edited.chat_id),
                message: RemoteMessage {
                    msg_id: MessageId::new(edited.message_id),
                    caption,
                    file_name,
                    file_size,
                    remote_file_id,
                    date: 0,
                    edit_date: 0,
                    is_pinned: false,
                },
            })
        }
        Update::DeleteMessages(deleted) if !deleted.from_cache => {
            Some(RemoteUpdate::MessagesDeleted {
                channel_id: ChannelId::new(deleted.chat_id),
                msg_ids: deleted
                    .message_ids
                    .iter()
                    .copied()
                    .map(MessageId::new)
                    .collect(),
            })
        }
        _ => None,
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingUploadRecord {
    file_id: i32,
    info: PendingUploadInfo,
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
#[derive(Debug, Default, PartialEq, Eq)]
struct PendingUploadDecision {
    keeper: Option<PendingUploadRecord>,
    duplicate_msg_ids: Vec<MessageId>,
}

/// Extracts still-pending document uploads from one `get_chat_history(only_local=true)` page.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn extract_pending_uploads_page(
    page_messages: Vec<Option<Message>>,
) -> (Vec<PendingUploadRecord>, Option<i64>, bool) {
    let mut oldest_id: Option<i64> = None;
    let mut saw_sending = false;
    let mut items = Vec::new();
    for msg in page_messages.into_iter().flatten() {
        oldest_id = Some(oldest_id.map_or(msg.id, |prev| prev.min(msg.id)));
        if msg.sending_state.is_some() {
            saw_sending = true;
        }
        if !matches!(msg.sending_state, Some(MessageSendingState::Pending(_))) {
            continue;
        }
        let MessageContent::MessageDocument(doc) = msg.content else {
            continue;
        };
        let file = doc.document.document;
        let total_raw = if file.size > 0 {
            file.size
        } else {
            file.expected_size
        };
        items.push(PendingUploadRecord {
            file_id: file.id,
            info: PendingUploadInfo {
                msg_id: MessageId::new(msg.id),
                local_path: PathBuf::from(file.local.path),
                caption: non_empty(doc.caption.text.as_str()),
                size: u64::try_from(total_raw.max(0)).unwrap_or(0),
                uploaded_bytes: u64::try_from(file.remote.uploaded_size.max(0)).unwrap_or(0),
            },
        });
    }
    (items, oldest_id, saw_sending)
}

/// Picks highest-progress keeper (tie-break earliest msg) and marks remaining as duplicates.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn pick_keeper_and_dups(mut matches: Vec<PendingUploadRecord>) -> PendingUploadDecision {
    if matches.is_empty() {
        return PendingUploadDecision::default();
    }
    matches.sort_by(|a, b| {
        b.info
            .uploaded_bytes
            .cmp(&a.info.uploaded_bytes)
            .then_with(|| a.info.msg_id.cmp(&b.info.msg_id))
    });
    let keeper = matches.remove(0);
    let duplicate_msg_ids = matches.into_iter().map(|m| m.info.msg_id).collect();
    PendingUploadDecision {
        keeper: Some(keeper),
        duplicate_msg_ids,
    }
}

/// Matches identical pending uploads by path + size + SHA-256 (ignoring restarted `NodeId`).
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn select_pending_upload_match(
    pending: &[PendingUploadRecord],
    target_path: &Path,
    target_caption: &str,
) -> PendingUploadDecision {
    let Some(target_cap) = CaptionV1::decode(target_caption) else {
        return PendingUploadDecision::default();
    };
    let target_norm = normalize_progress_path(target_path);
    let matches = pending
        .iter()
        .filter(|cand| {
            let Some(cand_cap) = cand.info.caption.as_deref().and_then(CaptionV1::decode) else {
                return false;
            };
            if cand_cap.size != target_cap.size || cand_cap.sha256 != target_cap.sha256 {
                return false;
            }
            if cand.info.local_path.as_os_str().is_empty() {
                cand_cap.path.is_some() && cand_cap.path == target_cap.path
            } else {
                normalize_progress_path(&cand.info.local_path) == target_norm
            }
        })
        .cloned()
        .collect();
    pick_keeper_and_dups(matches)
}

/// Fast zero-hash restart match by path + size + mtime; flags edited-on-disk pending msgs stale.
#[cfg(test)]
fn find_resumable_pending_by_meta(
    pending: &[PendingUploadRecord],
    target_path: &Path,
    size: u64,
    mtime: i64,
) -> PendingUploadDecision {
    let target_norm = normalize_progress_path(target_path);
    let mut matching = Vec::new();
    let mut stale_ids = Vec::new();
    for cand in pending {
        if cand.info.local_path.as_os_str().is_empty()
            || normalize_progress_path(&cand.info.local_path) != target_norm
        {
            continue;
        }
        let matches_meta = cand
            .info
            .caption
            .as_deref()
            .and_then(CaptionV1::decode)
            .is_some_and(|cap| cap.size == size && cap.mtime == mtime);
        if matches_meta {
            matching.push(cand.clone());
        } else {
            stale_ids.push(cand.info.msg_id);
        }
    }
    let mut decision = pick_keeper_and_dups(matching);
    decision.duplicate_msg_ids.extend(stale_ids);
    decision
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn process_history_page(
    page_messages: Vec<Option<Message>>,
    after_msg_id: MessageId,
    from_message_id: i64,
    collected: &mut BTreeMap<MessageId, RemoteMessage>,
) -> Option<i64> {
    let mut oldest_id: Option<i64> = None;
    let mut reached_anchor = false;
    for msg in page_messages.into_iter().flatten() {
        oldest_id = Some(oldest_id.map_or(msg.id, |prev| prev.min(msg.id)));
        if msg.id <= after_msg_id.get() {
            reached_anchor = true;
            continue;
        }
        // Skip local pending uploads whose temporary IDs will be replaced once sent.
        if msg.sending_state.is_some() {
            continue;
        }
        let mapped = map_message(&msg);
        collected.insert(mapped.msg_id, mapped);
    }

    let next_from_id = oldest_id?;
    // TDLib `get_chat_history` with `offset = 0` excludes `from_message_id`; stop only on no progress.
    if reached_anchor || (from_message_id != 0 && next_from_id >= from_message_id) {
        return None;
    }
    Some(next_from_id)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn map_document_fields(
    content: &MessageContent,
) -> (Option<String>, Option<String>, u64, Option<String>) {
    match content {
        MessageContent::MessageDocument(doc) => (
            non_empty(doc.caption.text.as_str()),
            non_empty(doc.document.file_name.as_str()),
            u64::try_from(doc.document.document.size).unwrap_or(0),
            non_empty(doc.document.document.remote.id.as_str()),
        ),
        _ => (None, None, 0, None),
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn non_empty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn document_input_content(path: &Path, caption: &str) -> InputMessageContent {
    let caption = non_empty(caption).map(|text| FormattedText {
        text,
        entities: Vec::new(),
    });
    InputMessageContent::InputMessageDocument(InputMessageDocument {
        document: InputFile::Local(InputFileLocal {
            path: path.to_string_lossy().into_owned(),
        }),
        thumbnail: None,
        // Disable Telegram content-type sniffing so synced files always remain raw documents.
        disable_content_type_detection: true,
        caption,
    })
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn remove_file_ignore_missing(path: &Path) -> Result<(), TgTrunkError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(TgTrunkError::Filesystem(format!(
            "failed to remove staged file '{}': {err}",
            path.display()
        ))),
    }
}

const CHANNEL_DESCRIPTION: &str = "Private file sync channel managed by TgTrunk.";
const MAX_CHANNEL_TITLE_CHARS: usize = 128;

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn validate_channel_title(raw: &str) -> Result<String, TgTrunkError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TgTrunkError::InvalidState(
            "Enter a name for the new private channel".to_owned(),
        ));
    }
    if trimmed.chars().count() > MAX_CHANNEL_TITLE_CHARS {
        return Err(TgTrunkError::InvalidState(format!(
            "Channel name must be {MAX_CHANNEL_TITLE_CHARS} characters or fewer"
        )));
    }
    Ok(trimmed.to_owned())
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn parse_flood_wait_secs(message: &str) -> Option<u32> {
    let upper = message.to_ascii_uppercase();
    if let Some(rest) = upper.split("FLOOD_WAIT_").nth(1) {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        return digits.parse::<u32>().ok();
    }
    if let Some(rest) = upper.split("RETRY AFTER ").nth(1) {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        return digits.parse::<u32>().ok();
    }
    None
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn map_create_channel_error(err: TdError) -> TgTrunkError {
    if err.code == 406 {
        return TgTrunkError::Transport(
            "Telegram temporarily restricts new channel creation on this account. Use an existing channel or check @SpamBot in Telegram."
                .to_owned(),
        );
    }
    if err.message.contains("CHANNELS_TOO_MUCH") {
        return TgTrunkError::Transport(
            "Your Telegram account is at its channel limit. Pick an existing channel (and use a subfolder inside it) or leave an unused channel."
                .to_owned(),
        );
    }
    if let Some(secs) = parse_flood_wait_secs(&err.message) {
        return TgTrunkError::Transport(format!(
            "Telegram asked us to wait {secs}s before creating another channel. You can reuse an existing channel with a subfolder."
        ));
    }
    map_tdlib_error("create_new_supergroup_chat", err)
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
struct TdlibRangeFetcher {
    client_id: i32,
    files_dir: PathBuf,
    file_notifiers: crate::hydration_broker::FileNotifiers,
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
#[async_trait]
impl crate::hydration_broker::RangeFetcher for TdlibRangeFetcher {
    async fn resolve_file_id(&self, remote_file_id: &str) -> Result<i32, TgTrunkError> {
        let FileEnum::File(file) =
            functions::get_remote_file(remote_file_id.to_owned(), None, self.client_id)
                .await
                .map_err(|err| map_tdlib_error("get_remote_file", err))?;
        Ok(file.id)
    }

    async fn refresh_file_id(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
    ) -> Result<String, TgTrunkError> {
        let MessageEnum::Message(msg) =
            functions::get_message(channel_id.get(), msg_id.get(), self.client_id)
                .await
                .map_err(|err| map_tdlib_error("get_message", err))?;
        map_message(&msg)
            .remote_file_id
            .ok_or_else(|| TgTrunkError::NotFound("refreshed message has no document".to_owned()))
    }

    async fn download_range(
        &self,
        file_id: i32,
        offset: u64,
        limit: u64,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<PathBuf, TgTrunkError> {
        let offset_i64 = i64::try_from(offset)
            .map_err(|_| TgTrunkError::InvalidState("download offset exceeds i64".to_owned()))?;
        let limit_i64 = i64::try_from(limit)
            .map_err(|_| TgTrunkError::InvalidState("download limit exceeds i64".to_owned()))?;
        // Register Notify before download_file so an early Update::File cannot be missed.
        let (notify, _guard) = self.file_notifiers.register(file_id);
        // Never pass synchronous = true so downloads remain cancellable and reset on progress (tdlib/td#3017).
        let _ = functions::download_file(
            file_id,
            TDLIB_DOWNLOAD_PRIORITY_MAX,
            offset_i64,
            limit_i64,
            false,
            self.client_id,
        )
        .await
        .map_err(|err| map_tdlib_error("download_file", err))?;

        let latest_path = Arc::new(Mutex::new(None::<PathBuf>));
        let wait_res = crate::hydration_broker::poll_range_until_covered(
            limit,
            notify,
            cancel,
            crate::hydration_broker::DOWNLOAD_STALL_TIMEOUT,
            crate::hydration_broker::DOWNLOAD_POLL_FALLBACK,
            || {
                let latest_path = Arc::clone(&latest_path);
                let client_id = self.client_id;
                async move {
                    let FileDownloadedPrefixSizeEnum::FileDownloadedPrefixSize(prefix) =
                        functions::get_file_downloaded_prefix_size(file_id, offset_i64, client_id)
                            .await
                            .map_err(|err| {
                                map_tdlib_error("get_file_downloaded_prefix_size", err)
                            })?;
                    let FileEnum::File(file) = functions::get_file(file_id, client_id)
                        .await
                        .map_err(|err| map_tdlib_error("get_file", err))?;
                    let covered = prefix.size >= limit_i64 || file.local.is_downloading_completed;
                    if covered
                        && !file.local.path.is_empty()
                        && let Ok(mut slot) = latest_path.lock()
                    {
                        *slot = Some(PathBuf::from(&file.local.path));
                    }
                    let prefix_u64 = u64::try_from(prefix.size.max(0)).unwrap_or(0);
                    Ok((prefix_u64, covered))
                }
            },
        )
        .await;
        if let Err(err) = wait_res {
            let _ = functions::cancel_download_file(file_id, false, self.client_id).await;
            return Err(err);
        }
        let staged = latest_path
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .ok_or_else(|| {
                TgTrunkError::Transport("TDLib completed download with empty local path".to_owned())
            })?;
        validate_staging_path(&staged, &self.files_dir)?;
        Ok(staged)
    }

    async fn delete_cached_file(&self, file_id: i32) -> Result<(), TgTrunkError> {
        functions::delete_file(file_id, self.client_id)
            .await
            .map_err(|err| map_tdlib_error("delete_file", err))
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
#[expect(
    clippy::needless_pass_by_value,
    reason = "used directly in Result::map_err callbacks"
)]
fn map_tdlib_error(context: &str, err: TdError) -> TgTrunkError {
    // Per TDLib docs, error code 406 messages must not be processed or displayed.
    if err.code == 406 {
        return TgTrunkError::Transport(format!("{context}: TDLib error 406"));
    }
    TgTrunkError::Transport(format!(
        "{context}: TDLib error {}: {}",
        err.code, err.message
    ))
}

#[cfg(any(test, target_os = "windows", target_os = "macos", target_os = "linux"))]
fn stage_temp_bytes_in_dir(
    files_dir: &Path,
    bytes: &[u8],
    file_name: &str,
) -> Result<(TempDir, PathBuf), TgTrunkError> {
    if file_name.is_empty()
        || file_name == "."
        || file_name == ".."
        || file_name.contains(['/', '\\', '\0'])
    {
        return Err(TgTrunkError::InvalidPath {
            path: file_name.to_owned(),
            reason: "expected a single file name segment".to_owned(),
        });
    }

    let temp_dir = tempfile::Builder::new()
        .prefix("tgtrunk-tmp-")
        .tempdir_in(files_dir)
        .map_err(|err| {
            TgTrunkError::Filesystem(format!(
                "failed to create temp staging dir in '{}': {err}",
                files_dir.display()
            ))
        })?;
    let temp_path = temp_dir.path().join(file_name);
    // `fs::write` closes the handle before returning so TDLib can open it on Windows.
    fs::write(&temp_path, bytes).map_err(|err| {
        TgTrunkError::Filesystem(format!(
            "failed to write temp staged file '{}': {err}",
            temp_path.display()
        ))
    })?;
    Ok((temp_dir, temp_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn tdlib_transport_is_send_and_sync() {
        assert_send_sync::<TdlibTransport>();
    }

    #[test]
    fn remove_staged_file_refuses_path_outside_files_dir() {
        let root = TempDir::new().expect("temp root");
        let files_dir = root.path().join("files");
        let sibling_prefix = root.path().join("files2");
        let other_dir = root.path().join("other");
        fs::create_dir_all(files_dir.join("documents")).expect("create files_dir");
        fs::create_dir_all(&sibling_prefix).expect("create sibling_prefix");
        fs::create_dir_all(&other_dir).expect("create other_dir");

        let outside = other_dir.join("keep.bin");
        fs::write(&outside, b"outside").expect("write outside");

        let prefix_collision = sibling_prefix.join("keep.bin");
        fs::write(&prefix_collision, b"prefix").expect("write prefix collision");

        let traversal = files_dir.join("..").join("other").join("keep.bin");
        let missing = files_dir.join("documents").join("missing.bin");

        for unsafe_path in [
            outside.as_path(),
            prefix_collision.as_path(),
            traversal.as_path(),
            files_dir.as_path(),
            missing.as_path(),
        ] {
            let err = validate_staging_path(unsafe_path, &files_dir)
                .expect_err("path outside files_dir must be rejected");
            assert!(
                matches!(err, TgTrunkError::UnsafeStagingPath { .. }),
                "expected UnsafeStagingPath for {unsafe_path:?}, got {err:?}"
            );
            assert!(
                matches!(
                    remove_validated_staged_file(unsafe_path, &files_dir),
                    Err(TgTrunkError::UnsafeStagingPath { .. })
                ),
                "remove_validated_staged_file must refuse {unsafe_path:?}"
            );
        }

        assert!(outside.exists());
        assert!(prefix_collision.exists());
        assert!(files_dir.is_dir());

        let symlink_in_files = files_dir.join("escape-link.bin");
        #[cfg(target_os = "windows")]
        let symlink_created = match std::os::windows::fs::symlink_file(&outside, &symlink_in_files)
        {
            Ok(()) => true,
            Err(err) => {
                eprintln!("skipping Windows symlink assertion (privilege required): {err}");
                false
            }
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let symlink_created = {
            std::os::unix::fs::symlink(&outside, &symlink_in_files).expect("create symlink");
            true
        };
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        let symlink_created = false;

        if symlink_created {
            assert!(matches!(
                remove_validated_staged_file(&symlink_in_files, &files_dir),
                Err(TgTrunkError::UnsafeStagingPath { .. })
            ));
            assert!(outside.exists());
        }

        let inside = files_dir.join("documents").join("staged.bin");
        fs::write(&inside, b"payload").expect("write inside");
        let removed =
            remove_validated_staged_file(&inside, &files_dir).expect("inside file must be removed");
        assert!(removed.ends_with("staged.bin"));
        assert!(!inside.exists());
    }

    #[test]
    fn stage_temp_bytes_in_dir_writes_under_files_dir_and_cleans_up_on_drop() {
        let dir = TempDir::new().expect("temp dir");
        let files_dir = dir.path().join("files");
        fs::create_dir_all(&files_dir).expect("create files_dir");

        for invalid in [
            "",
            ".",
            "..",
            "../escape.loro",
            "sub/file.loro",
            r"a\b.loro",
        ] {
            assert!(
                matches!(
                    stage_temp_bytes_in_dir(&files_dir, b"abc", invalid),
                    Err(TgTrunkError::InvalidPath { .. })
                ),
                "expected InvalidPath for {invalid:?}"
            );
        }

        let (temp_guard, path) =
            stage_temp_bytes_in_dir(&files_dir, b"snapshot-bytes", "snapshot.loro")
                .expect("stage temp bytes");
        assert!(path.starts_with(&files_dir));
        assert_eq!(
            path.file_name().and_then(|s| s.to_str()),
            Some("snapshot.loro")
        );
        assert_eq!(fs::read(&path).expect("read staged"), b"snapshot-bytes");
        assert!(!is_orphaned_temp_upload(&path, true));

        drop(temp_guard);
        assert!(!path.exists());
        assert!(is_orphaned_temp_upload(&path, false));
        assert!(!is_orphaned_temp_upload(
            Path::new(r"D:\Courses\lecture.zip"),
            false
        ));
        let t0 = Instant::now();
        assert!(!should_log_stall(t0, None, t0 + Duration::from_secs(29)));
        assert!(should_log_stall(t0, None, t0 + Duration::from_secs(30)));
        assert!(!should_log_stall(
            t0,
            Some(t0 + Duration::from_secs(30)),
            t0 + Duration::from_secs(45)
        ));
        assert!(should_log_stall(
            t0,
            Some(t0 + Duration::from_secs(30)),
            t0 + Duration::from_secs(60)
        ));
    }

    #[test]
    fn tdlib_log_path_places_log_beside_db_dir() {
        assert_eq!(
            tdlib_log_path(Path::new("/app/tdlib/db")),
            PathBuf::from("/app/tdlib/tdlib.log")
        );
        assert_eq!(
            tdlib_stderr_log_path(Path::new("/app/tdlib/db")),
            PathBuf::from("/app/tdlib/tdlib-stderr.log")
        );
        assert_eq!(
            tdlib_log_path(Path::new("db")),
            PathBuf::from("db/tdlib.log")
        );
        const { assert!(TDLIB_LOG_VERBOSITY_LEVEL <= 1) };
    }

    #[test]
    fn tdlib_recv_thread_stack_size_handles_large_types() {
        const { assert!(TDLIB_RECV_THREAD_STACK_BYTES >= 8 * 1024 * 1024) };
        const { assert!(std::mem::size_of::<tdlib_rs::enums::Chat>() > 8 * 1024) };
        let handle = thread::Builder::new()
            .name("tgtrunk-tdlib-stack-check".to_owned())
            .stack_size(TDLIB_RECV_THREAD_STACK_BYTES)
            .spawn(|| {
                std::mem::size_of::<tdlib_rs::types::Chat>()
                    + std::mem::size_of::<tdlib_rs::types::Message>()
                    + std::mem::size_of::<tdlib_rs::enums::Update>()
            })
            .expect("spawn stack check thread");
        let combined = handle.join().expect("8 MiB thread must not overflow stack");
        assert!(combined > 16 * 1024);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn transfer_progress_registry_matches_windows_verbatim_and_plain_paths() {
        let registry = Arc::new(TransferProgressRegistry::default());
        let (tx, mut rx) = mpsc::channel(4);
        let verbatim = Path::new(r"\\?\D:\sync\video.mp4");
        let plain = Path::new(r"D:\sync\video.mp4");
        let _guard = registry.register_upload(verbatim, tx);

        registry.record_upload_progress(plain, 42, 512, 1024, false, Instant::now());
        assert_eq!(
            rx.try_recv()
                .expect("plain TDLib path must match verbatim sync_root"),
            TransferProgress {
                done: 512,
                total: 1024
            }
        );

        let verbatim_unc = Path::new(r"\\?\UNC\server\share\doc.pdf");
        let plain_unc = Path::new(r"\\server\share\doc.pdf");
        assert_eq!(
            normalize_progress_path(verbatim_unc),
            normalize_progress_path(plain_unc)
        );
    }

    #[test]
    fn transfer_progress_registry_matches_by_file_id_and_case_insensitive_windows_path() {
        let registry = Arc::new(TransferProgressRegistry::default());
        let (tx, mut rx) = mpsc::channel(4);
        let guard = registry.register_upload(Path::new(r"D:\Courses\Video.MP4"), tx);
        guard.bind_file_id(777);

        // Even with an empty path (or TDLib temp copy), bound file_id matches cleanly.
        registry.record_upload_progress(Path::new(""), 777, 250, 1000, false, Instant::now());
        assert_eq!(
            rx.try_recv().expect("matched by file_id"),
            TransferProgress {
                done: 250,
                total: 1000
            }
        );

        #[cfg(target_os = "windows")]
        {
            registry.record_upload_progress(
                Path::new(r"d:/courses/video.mp4"),
                778,
                500,
                1000,
                false,
                Instant::now() + Duration::from_millis(200),
            );
            assert_eq!(
                rx.try_recv().expect("matched case-insensitively"),
                TransferProgress {
                    done: 500,
                    total: 1000
                }
            );
        }
    }

    #[test]
    fn transfer_progress_registry_matches_paths_and_remote_ids_with_throttle_and_cleanup() {
        let registry = Arc::new(TransferProgressRegistry::default());
        let base = Instant::now();

        // Upload matching via normalized relative path, throttling, and completion flush.
        let (up_tx, mut up_rx) = mpsc::channel(8);
        let rel_upload = Path::new("sync-dir/video.mp4");
        let abs_upload = std::path::absolute(rel_upload).expect("absolute path");
        let up_guard = registry.register_upload(rel_upload, up_tx);

        registry.record_upload_progress(&abs_upload, 7, 100, 1000, false, base);
        registry.record_upload_progress(
            &abs_upload,
            7,
            200,
            1000,
            false,
            base + Duration::from_millis(40),
        );
        registry.record_upload_progress(
            &abs_upload,
            7,
            500,
            1000,
            false,
            base + Duration::from_millis(120),
        );
        // Completion flushes immediately even inside the 100ms throttle window.
        registry.record_upload_progress(
            &abs_upload,
            7,
            1000,
            1000,
            true,
            base + Duration::from_millis(130),
        );
        // Duplicate completion is suppressed.
        registry.record_upload_progress(
            &abs_upload,
            7,
            1000,
            1000,
            true,
            base + Duration::from_millis(250),
        );

        let mut up_events = Vec::new();
        while let Ok(ev) = up_rx.try_recv() {
            up_events.push(ev);
        }
        assert_eq!(
            up_events,
            vec![
                TransferProgress {
                    done: 100,
                    total: 1000
                },
                TransferProgress {
                    done: 500,
                    total: 1000
                },
                TransferProgress {
                    done: 1000,
                    total: 1000
                },
            ]
        );

        // RAII drop removes upload entry so future updates do not emit.
        drop(up_guard);
        registry.record_upload_progress(
            &abs_upload,
            8,
            100,
            1000,
            false,
            base + Duration::from_secs(1),
        );
        assert!(up_rx.try_recv().is_err());

        // Download matching by remote_file_id, throttling, completion flush, and RAII drop.
        let (dl_tx, mut dl_rx) = mpsc::channel(8);
        let dl_guard = registry.register_download("remote-xyz", dl_tx);
        registry.record_download_progress("other-id", 9, 50, 500, false, base);
        assert!(dl_rx.try_recv().is_err());

        registry.record_download_progress("remote-xyz", 9, 50, 500, false, base);
        registry.record_download_progress(
            "remote-xyz",
            9,
            250,
            500,
            false,
            base + Duration::from_millis(50),
        );
        registry.record_download_progress(
            "remote-xyz",
            9,
            500,
            500,
            false,
            base + Duration::from_millis(60),
        );
        let mut dl_events = Vec::new();
        while let Ok(ev) = dl_rx.try_recv() {
            dl_events.push(ev);
        }
        assert_eq!(
            dl_events,
            vec![
                TransferProgress {
                    done: 50,
                    total: 500
                },
                TransferProgress {
                    done: 500,
                    total: 500
                },
            ]
        );

        drop(dl_guard);
        registry.record_download_progress(
            "remote-xyz",
            10,
            100,
            500,
            false,
            base + Duration::from_secs(1),
        );
        assert!(dl_rx.try_recv().is_err());
    }

    #[test]
    fn tdlib_config_debug_redacts_secrets() {
        let cfg = TdlibConfig {
            api_id: 12345,
            api_hash: "super-secret-api-hash".to_owned(),
            db_dir: PathBuf::from("/tmp/db"),
            files_dir: PathBuf::from("/tmp/files"),
            db_encryption_key_hex: "deadbeef".repeat(8),
        };
        let rendered = format!("{cfg:?}");
        assert!(rendered.contains("12345"));
        assert!(!rendered.contains("super-secret-api-hash"));
        assert!(!rendered.contains(&"deadbeef".repeat(8)));
    }

    fn sample_remote_message(id: i64) -> RemoteMessage {
        RemoteMessage {
            msg_id: MessageId::new(id),
            caption: Some("tgtrunk:1".to_owned()),
            file_name: Some("doc.bin".to_owned()),
            file_size: 16,
            remote_file_id: Some("remote-1".to_owned()),
            date: 0,
            edit_date: 0,
            is_pinned: false,
        }
    }

    const TEST_CHAT_A: i64 = -100_001;
    const TEST_CHAT_B: i64 = -100_002;

    fn send_key(chat_id: i64, message_id: i64) -> SendKey {
        SendKey {
            chat_id,
            message_id,
        }
    }

    #[test]
    fn pending_sends_succeed_then_wait() {
        let pending = PendingSends::default();
        let expected = sample_remote_message(900);
        let key = send_key(TEST_CHAT_A, 42);
        pending.resolve(key, Ok(expected.clone()));

        let mut rx = pending.register(key).expect("register after early outcome");
        assert_eq!(rx.try_recv().expect("immediate outcome"), Ok(expected));
    }

    #[test]
    fn pending_sends_wait_then_succeed() {
        let pending = PendingSends::default();
        let key = send_key(TEST_CHAT_A, 42);
        let mut rx = pending.register(key).expect("register waiter");
        assert!(rx.try_recv().is_err());

        let expected = sample_remote_message(901);
        pending.resolve(key, Ok(expected.clone()));
        assert_eq!(rx.try_recv().expect("resolved outcome"), Ok(expected));
    }

    #[test]
    fn pending_sends_fail_resolves_err() {
        let pending = PendingSends::default();
        let key = send_key(TEST_CHAT_A, 7);
        let mut rx = pending.register(key).expect("register waiter");
        let err = TgTrunkError::Transport("send_message: TDLib error 400: bad".to_owned());
        pending.resolve(key, Err(err.clone()));
        assert_eq!(rx.try_recv().expect("failed outcome"), Err(err));

        let early_key = send_key(TEST_CHAT_A, 8);
        let early_err = TgTrunkError::Transport("send_message: TDLib error 500: oops".to_owned());
        pending.resolve(early_key, Err(early_err.clone()));
        let mut early_rx = pending
            .register(early_key)
            .expect("register after early failure");
        assert_eq!(
            early_rx.try_recv().expect("early failed outcome"),
            Err(early_err)
        );
    }

    #[test]
    fn pending_sends_permanent_delete_resolves_err() {
        let pending = PendingSends::default();
        let mut waiter_rx = pending
            .register(send_key(TEST_CHAT_A, 10))
            .expect("register waiter");
        let mut untouched_rx = pending
            .register(send_key(TEST_CHAT_A, 11))
            .expect("register untouched waiter");

        pending.resolve_deleted(TEST_CHAT_A, &[99, 10, 12]);
        assert!(matches!(
            waiter_rx.try_recv().expect("deleted waiter resolved"),
            Err(TgTrunkError::Transport(msg)) if msg.contains("10") && msg.contains("deleted")
        ));
        assert!(
            untouched_rx.try_recv().is_err(),
            "unrelated delete must not resolve other waiter"
        );

        let mut early_deleted_rx = pending
            .register(send_key(TEST_CHAT_A, 12))
            .expect("register after early delete");
        assert!(matches!(
            early_deleted_rx.try_recv().expect("early deleted outcome"),
            Err(TgTrunkError::Transport(msg)) if msg.contains("12") && msg.contains("deleted")
        ));
    }

    #[test]
    fn pending_sends_unrelated_deletes_do_not_evict_early_success() {
        let pending = PendingSends::default();
        let expected = sample_remote_message(777);
        let key = send_key(TEST_CHAT_A, 55);
        pending.resolve(key, Ok(expected.clone()));

        let unrelated: Vec<i64> = (1_000..1_400).collect();
        pending.resolve_deleted(TEST_CHAT_A, &unrelated);

        let mut rx = pending.register(key).expect("register after deletes");
        assert_eq!(
            rx.try_recv().expect("early success preserved"),
            Ok(expected)
        );
    }

    #[test]
    fn pending_sends_scopes_ids_by_chat_id() {
        let pending = PendingSends::default();
        let key_a = send_key(TEST_CHAT_A, 42);
        let key_b = send_key(TEST_CHAT_B, 42);

        let mut waiter_a = pending.register(key_a).expect("register waiter in chat A");
        pending.resolve_deleted(TEST_CHAT_B, &[42]);
        pending.resolve(key_b, Ok(sample_remote_message(500)));
        assert!(
            waiter_a.try_recv().is_err(),
            "chat B delete/completion must not resolve chat A waiter"
        );

        let expected_a = sample_remote_message(501);
        pending.resolve(key_a, Ok(expected_a.clone()));
        assert_eq!(
            waiter_a.try_recv().expect("chat A resolved"),
            Ok(expected_a)
        );

        let early_a = send_key(TEST_CHAT_A, 77);
        let early_b = send_key(TEST_CHAT_B, 77);
        let early_msg_a = sample_remote_message(701);
        pending.resolve(early_a, Ok(early_msg_a.clone()));

        let mut rx_b = pending.register(early_b).expect("register chat B waiter");
        assert!(
            rx_b.try_recv().is_err(),
            "chat A early outcome must not resolve chat B waiter"
        );
        let mut rx_a = pending.register(early_a).expect("register chat A waiter");
        assert_eq!(
            rx_a.try_recv().expect("chat A early outcome preserved"),
            Ok(early_msg_a)
        );

        let early_del_a = send_key(TEST_CHAT_A, 88);
        let early_del_b = send_key(TEST_CHAT_B, 88);
        pending.resolve_deleted(TEST_CHAT_A, &[88]);
        let mut del_rx_b = pending
            .register(early_del_b)
            .expect("register chat B waiter after chat A early delete");
        assert!(
            del_rx_b.try_recv().is_err(),
            "chat A early delete must not resolve chat B waiter"
        );
        let mut del_rx_a = pending
            .register(early_del_a)
            .expect("register chat A waiter after chat A early delete");
        assert!(matches!(
            del_rx_a.try_recv().expect("chat A early delete preserved"),
            Err(TgTrunkError::Transport(msg)) if msg.contains("88") && msg.contains("deleted")
        ));
    }

    #[test]
    fn staged_file_registry_refcounts_concurrent_holders() {
        let registry = StagedFileRegistry::default();
        let path = PathBuf::from("/tmp/files/documents/shared.bin");

        registry.register(path.clone(), 10);
        registry.register(path.clone(), 11);

        assert_eq!(registry.release(&path), ReleaseAction::StillInUse);
        assert_eq!(
            registry.release(&path),
            ReleaseAction::Remove { file_id: Some(11) }
        );
        assert_eq!(
            registry.release(&path),
            ReleaseAction::Remove { file_id: None }
        );
    }

    #[test]
    fn pending_sends_close_wakes_all_waiters_and_rejects_new() {
        let pending = PendingSends::default();
        pending.ensure_open().expect("open before close");
        let mut rx1 = pending
            .register(send_key(TEST_CHAT_A, 1))
            .expect("register waiter 1");
        let mut rx2 = pending
            .register(send_key(TEST_CHAT_B, 2))
            .expect("register waiter 2");

        pending.close("receive loop exited");

        for rx in [&mut rx1, &mut rx2] {
            assert_eq!(
                rx.try_recv().expect("waiter woken on close"),
                Err(TgTrunkError::Transport("receive loop exited".to_owned()))
            );
        }

        assert_eq!(
            pending.ensure_open(),
            Err(TgTrunkError::Transport("receive loop exited".to_owned()))
        );
        let err = pending
            .register(send_key(TEST_CHAT_A, 3))
            .expect_err("register after close must fail");
        assert_eq!(
            err,
            TgTrunkError::Transport("receive loop exited".to_owned())
        );
    }

    #[test]
    fn db_encryption_key_encodes_32_byte_hex_to_base64_and_rejects_invalid_without_leaking() {
        let raw_bytes: Vec<u8> = (0u8..32).collect();
        let key_hex = hex::encode(&raw_bytes);
        assert_eq!(key_hex.len(), 64);

        let encoded = db_encryption_key_to_base64(&key_hex).expect("valid 32-byte hex key");
        assert_eq!(encoded.len(), 44);
        assert_eq!(
            BASE64_STANDARD.decode(&encoded).expect("valid base64"),
            raw_bytes
        );

        let secret_bad_hex = "not-valid-secret-hex-sentinel";
        let err = db_encryption_key_to_base64(secret_bad_hex).expect_err("invalid hex must fail");
        assert!(matches!(err, TgTrunkError::InvalidState(_)));
        assert!(
            !err.to_string().contains(secret_bad_hex),
            "error must not leak key input: {err}"
        );

        let short_secret_hex = "aabbccdd";
        let short_err =
            db_encryption_key_to_base64(short_secret_hex).expect_err("short key must fail");
        assert!(matches!(short_err, TgTrunkError::InvalidState(_)));
        assert!(
            !short_err.to_string().contains(short_secret_hex),
            "error must not leak short key input: {short_err}"
        );

        let empty_err = db_encryption_key_to_base64("").expect_err("empty key must fail");
        assert!(matches!(empty_err, TgTrunkError::InvalidState(_)));
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    mod tdlib_tests {
        use tdlib_rs::types::{
            Document, File, FormattedText, LocalFile, MessageDocument, MessageSenderUser,
            MessageText, RemoteFile, UpdateDeleteMessages, UpdateMessageContent, UpdateNewMessage,
        };

        use super::*;

        fn sample_message(
            id: i64,
            edit_date: i32,
            is_pinned: bool,
            content: MessageContent,
        ) -> Message {
            Message {
                id,
                sender_id: tdlib_rs::enums::MessageSender::User(MessageSenderUser { user_id: 1 }),
                chat_id: -100_123_456,
                sending_state: None,
                scheduling_state: None,
                is_outgoing: true,
                is_pinned,
                is_from_offline: false,
                can_be_saved: true,
                has_timestamped_media: false,
                is_channel_post: true,
                is_paid_star_suggested_post: false,
                is_paid_ton_suggested_post: false,
                contains_unread_mention: false,
                date: 1_700_000_000,
                edit_date,
                forward_info: None,
                import_info: None,
                interaction_info: None,
                unread_reactions: Vec::new(),
                fact_check: None,
                suggested_post_info: None,
                reply_to: None,
                topic_id: None,
                self_destruct_type: None,
                self_destruct_in: 0.0,
                auto_delete_in: 0.0,
                via_bot_user_id: 0,
                sender_business_bot_user_id: 0,
                sender_boost_count: 0,
                paid_message_star_count: 0,
                author_signature: String::new(),
                media_album_id: 0,
                effect_id: 0,
                restriction_info: None,
                summary_language_code: String::new(),
                content,
                reply_markup: None,
            }
        }

        fn sample_document_content(
            file_name: &str,
            size: i64,
            remote_id: &str,
            caption: &str,
        ) -> MessageContent {
            MessageContent::MessageDocument(MessageDocument {
                document: Document {
                    file_name: file_name.to_owned(),
                    mime_type: "application/octet-stream".to_owned(),
                    minithumbnail: None,
                    thumbnail: None,
                    document: File {
                        id: 77,
                        size,
                        expected_size: size,
                        local: LocalFile::default(),
                        remote: RemoteFile {
                            id: remote_id.to_owned(),
                            unique_id: "uniq-1".to_owned(),
                            is_uploading_active: false,
                            is_uploading_completed: true,
                            uploaded_size: size,
                        },
                    },
                },
                caption: FormattedText {
                    text: caption.to_owned(),
                    entities: Vec::new(),
                },
            })
        }

        #[test]
        fn message_mapper_extracts_document_caption_and_pinned_flag() {
            let msg = sample_message(
                42,
                1_700_000_123,
                true,
                sample_document_content("snapshot.loro", 2048, "BQACAgEAAxkBAA", "tgtrunk:1"),
            );

            let mapped = map_message(&msg);
            assert_eq!(
                mapped,
                RemoteMessage {
                    msg_id: MessageId::new(42),
                    caption: Some("tgtrunk:1".to_owned()),
                    file_name: Some("snapshot.loro".to_owned()),
                    file_size: 2048,
                    remote_file_id: Some("BQACAgEAAxkBAA".to_owned()),
                    date: 1_700_000_000,
                    edit_date: 1_700_000_123,
                    is_pinned: true,
                }
            );
        }

        #[test]
        fn message_mapper_handles_non_document_and_missing_file_fields() {
            let text_msg = sample_message(
                9,
                500,
                false,
                MessageContent::MessageText(MessageText {
                    text: FormattedText {
                        text: "hello".to_owned(),
                        entities: Vec::new(),
                    },
                    link_preview: None,
                    link_preview_options: None,
                }),
            );
            assert_eq!(
                map_message(&text_msg),
                RemoteMessage {
                    msg_id: MessageId::new(9),
                    caption: None,
                    file_name: None,
                    file_size: 0,
                    remote_file_id: None,
                    date: 1_700_000_000,
                    edit_date: 500,
                    is_pinned: false,
                }
            );

            let empty_doc = sample_message(10, 0, true, sample_document_content("", -5, "", ""));
            assert_eq!(
                map_message(&empty_doc),
                RemoteMessage {
                    msg_id: MessageId::new(10),
                    caption: None,
                    file_name: None,
                    file_size: 0,
                    remote_file_id: None,
                    date: 1_700_000_000,
                    edit_date: 0,
                    is_pinned: true,
                }
            );
        }

        #[test]
        fn update_mapper_handles_new_content_and_non_cache_deletes() {
            let expected_channel = ChannelId::new(-100_123_456);
            let new_msg = Update::NewMessage(UpdateNewMessage {
                message: sample_message(
                    100,
                    0,
                    false,
                    sample_document_content("a.txt", 12, "remote-a", "cap"),
                ),
            });
            let mapped_new = map_update(&new_msg).expect("new message mapped");
            assert_eq!(mapped_new.channel_id(), expected_channel);
            assert!(matches!(
                mapped_new,
                RemoteUpdate::NewMessage { channel_id, message }
                    if channel_id == expected_channel
                        && message.msg_id == MessageId::new(100)
                        && message.file_size == 12
            ));

            let edited = Update::MessageContent(UpdateMessageContent {
                chat_id: -100_123_456,
                message_id: 101,
                new_content: sample_document_content("b.txt", 34, "remote-b", "cap-b"),
            });
            let mapped_edit = map_update(&edited).expect("edited message mapped");
            assert_eq!(mapped_edit.channel_id(), expected_channel);
            assert!(matches!(
                mapped_edit,
                RemoteUpdate::MessageEdited { channel_id, message }
                    if channel_id == expected_channel
                        && message.msg_id == MessageId::new(101)
                        && message.file_name.as_deref() == Some("b.txt")
                        && message.remote_file_id.as_deref() == Some("remote-b")
            ));

            let cache_evict = Update::DeleteMessages(UpdateDeleteMessages {
                chat_id: -100_123_456,
                message_ids: vec![1, 2],
                is_permanent: false,
                from_cache: true,
            });
            assert_eq!(map_update(&cache_evict), None);

            let remote_delete = Update::DeleteMessages(UpdateDeleteMessages {
                chat_id: -100_123_456,
                message_ids: vec![3, 4],
                is_permanent: true,
                from_cache: false,
            });
            assert_eq!(
                map_update(&remote_delete),
                Some(RemoteUpdate::MessagesDeleted {
                    channel_id: expected_channel,
                    msg_ids: vec![MessageId::new(3), MessageId::new(4)],
                })
            );
        }

        #[test]
        fn history_page_skips_pending_uploads_and_stops_at_anchor_or_boundary() {
            let mut pending_msg = sample_message(
                200,
                0,
                false,
                sample_document_content("pending.bin", 1, "r-p", "cap"),
            );
            pending_msg.sending_state = Some(tdlib_rs::enums::MessageSendingState::Pending(
                tdlib_rs::types::MessageSendingStatePending { sending_id: 1 },
            ));
            let sent_180 = sample_message(
                180,
                0,
                false,
                sample_document_content("180.bin", 2, "r-180", "cap"),
            );
            let sent_150 = sample_message(
                150,
                0,
                false,
                sample_document_content("150.bin", 3, "r-150", "cap"),
            );
            let mut collected = BTreeMap::new();

            let next = process_history_page(
                vec![Some(pending_msg), Some(sent_180), None, Some(sent_150)],
                MessageId::new(100),
                0,
                &mut collected,
            );
            assert_eq!(next, Some(150));
            assert_eq!(
                collected.keys().copied().collect::<Vec<_>>(),
                vec![MessageId::new(150), MessageId::new(180)]
            );

            let sent_120 = sample_message(
                120,
                0,
                false,
                sample_document_content("120.bin", 4, "r-120", "cap"),
            );
            let anchor_100 = sample_message(
                100,
                0,
                false,
                sample_document_content("100.bin", 5, "r-100", "cap"),
            );
            let older_90 = sample_message(
                90,
                0,
                false,
                sample_document_content("90.bin", 6, "r-90", "cap"),
            );
            assert_eq!(
                process_history_page(
                    vec![Some(sent_120), Some(anchor_100), Some(older_90)],
                    MessageId::new(100),
                    150,
                    &mut collected,
                ),
                None
            );
            assert_eq!(
                collected.keys().copied().collect::<Vec<_>>(),
                vec![
                    MessageId::new(120),
                    MessageId::new(150),
                    MessageId::new(180)
                ]
            );

            assert_eq!(
                process_history_page(Vec::new(), MessageId::new(100), 150, &mut collected),
                None
            );

            let boundary_150 = sample_message(
                150,
                0,
                false,
                sample_document_content("150.bin", 3, "r-150", "cap"),
            );
            assert_eq!(
                process_history_page(
                    vec![Some(boundary_150)],
                    MessageId::new(100),
                    150,
                    &mut collected
                ),
                None
            );
        }

        #[test]
        fn tdlib_error_mapping_hides_406_message() {
            let err_406 = map_tdlib_error(
                "get_me",
                TdError {
                    code: 406,
                    message: "must-not-expose".to_owned(),
                },
            );
            assert_eq!(
                err_406,
                TgTrunkError::Transport("get_me: TDLib error 406".to_owned())
            );

            let err_500 = map_tdlib_error(
                "get_me",
                TdError {
                    code: 500,
                    message: "internal".to_owned(),
                },
            );
            assert_eq!(
                err_500,
                TgTrunkError::Transport("get_me: TDLib error 500: internal".to_owned())
            );
        }

        #[test]
        fn primary_active_username_ignores_disabled_editable_username() {
            let usernames = tdlib_rs::types::Usernames {
                active_usernames: vec![String::new(), "  ".to_owned(), "primary_handle".to_owned()],
                disabled_usernames: vec!["old_handle".to_owned()],
                editable_username: "old_handle".to_owned(),
                collectible_usernames: Vec::new(),
            };
            assert_eq!(
                primary_active_username(Some(&usernames)),
                Some("primary_handle")
            );
            assert_eq!(primary_active_username(None), None);

            let disabled_only = tdlib_rs::types::Usernames {
                active_usernames: Vec::new(),
                disabled_usernames: vec!["old_handle".to_owned()],
                editable_username: "old_handle".to_owned(),
                collectible_usernames: Vec::new(),
            };
            assert_eq!(primary_active_username(Some(&disabled_only)), None);
        }

        #[test]
        fn tdlib_private_channel_filter_excludes_public_and_readonly_channels() {
            use tdlib_rs::enums::ChatMemberStatus as S;
            use tdlib_rs::types::{
                ChatAdministratorRights, ChatMemberStatusAdministrator, ChatMemberStatusCreator,
                ChatMemberStatusMember, Supergroup, Usernames,
            };

            let base = || Supergroup {
                id: 1,
                usernames: None,
                date: 0,
                status: S::Creator(ChatMemberStatusCreator {
                    is_member: true,
                    ..Default::default()
                }),
                member_count: 1,
                boost_level: 0,
                has_automatic_translation: false,
                has_linked_chat: false,
                has_location: false,
                sign_messages: false,
                show_message_sender: false,
                join_to_send_messages: false,
                join_by_request: false,
                is_slow_mode_enabled: false,
                is_channel: true,
                is_broadcast_group: false,
                is_forum: false,
                is_direct_messages_group: false,
                is_administered_direct_messages_group: false,
                verification_status: None,
                has_direct_messages_group: false,
                has_forum_tabs: false,
                restriction_info: None,
                paid_message_star_count: 0,
                active_story_state: None,
            };

            // 1. Public channel with username -> EXCLUDED
            let mut public_ch = base();
            public_ch.usernames = Some(Usernames {
                active_usernames: vec!["cheapdeals".to_owned()],
                ..Default::default()
            });
            assert!(!is_eligible_private_channel(&public_ch));

            // 2. Subscribed read-only channel (# CHEAP DEALS) -> EXCLUDED
            let mut readonly_member = base();
            readonly_member.status = S::Member(ChatMemberStatusMember::default());
            assert!(!is_eligible_private_channel(&readonly_member));

            // 3. Admin without can_post_messages -> EXCLUDED
            let mut readonly_admin = base();
            readonly_admin.status = S::Administrator(ChatMemberStatusAdministrator {
                rights: ChatAdministratorRights {
                    can_post_messages: false,
                    ..Default::default()
                },
                ..Default::default()
            });
            assert!(!is_eligible_private_channel(&readonly_admin));

            // 4. Left / non-member creator / non-channel supergroup / forum -> EXCLUDED
            let mut left = base();
            left.status = S::Left;
            assert!(!is_eligible_private_channel(&left));
            let mut non_member_creator = base();
            non_member_creator.status = S::Creator(ChatMemberStatusCreator {
                is_member: false,
                ..Default::default()
            });
            assert!(!is_eligible_private_channel(&non_member_creator));
            let mut group = base();
            group.is_channel = false;
            assert!(!is_eligible_private_channel(&group));

            // 5. Private channel as Creator -> INCLUDED
            assert!(is_eligible_private_channel(&base()));

            // 6. Private channel as Admin with can_post_messages -> INCLUDED
            let mut writer_admin = base();
            writer_admin.status = S::Administrator(ChatMemberStatusAdministrator {
                rights: ChatAdministratorRights {
                    can_post_messages: true,
                    ..Default::default()
                },
                ..Default::default()
            });
            assert!(is_eligible_private_channel(&writer_admin));

            // Deterministic ordering: bound first, then alphabetical.
            let mut list = vec![
                ChannelSummary {
                    id: ChannelId::new(-1_003),
                    title: "Zeta".to_owned(),
                },
                ChannelSummary {
                    id: ChannelId::new(-1_002),
                    title: "Alpha".to_owned(),
                },
                ChannelSummary {
                    id: ChannelId::new(-1_001),
                    title: "Vault".to_owned(),
                },
            ];
            let bound = HashSet::from([ChannelId::new(-1_001)]);
            sort_private_channels(&mut list, &bound);
            let titles: Vec<&str> = list.iter().map(|c| c.title.as_str()).collect();
            assert_eq!(titles, vec!["Vault", "Alpha", "Zeta"]);
        }

        #[test]
        fn extract_pending_uploads_page_keeps_only_pending_documents_and_tracks_sending_state() {
            let mut pending_doc = sample_message(
                1001,
                0,
                false,
                sample_document_content("java2.zip", 1_620, "", "tgtrunk: 1"),
            );
            pending_doc.sending_state = Some(tdlib_rs::enums::MessageSendingState::Pending(
                tdlib_rs::types::MessageSendingStatePending { sending_id: 7 },
            ));
            if let MessageContent::MessageDocument(ref mut doc) = pending_doc.content {
                doc.document.document.id = 26;
                doc.document.document.local.path = r"D:\Courses\java2.zip".to_owned();
                doc.document.document.remote.uploaded_size = 952;
                doc.document.document.remote.is_uploading_active = true;
                doc.document.document.remote.is_uploading_completed = false;
            }

            let mut failed_doc = sample_message(
                1000,
                0,
                false,
                sample_document_content("bad.zip", 100, "", "tgtrunk: 1"),
            );
            failed_doc.sending_state = Some(tdlib_rs::enums::MessageSendingState::Failed(
                tdlib_rs::types::MessageSendingStateFailed {
                    error: TdError {
                        code: 500,
                        message: "net".to_owned(),
                    },
                    can_retry: true,
                    need_another_sender: false,
                    need_another_reply_quote: false,
                    need_drop_reply: false,
                    required_paid_message_star_count: 0,
                    retry_after: 0.0,
                },
            ));

            let sent_doc = sample_message(
                900,
                0,
                false,
                sample_document_content("done.zip", 50, "r-1", "tgtrunk: 1"),
            );

            let (items, oldest, saw_sending) = extract_pending_uploads_page(vec![
                Some(pending_doc),
                Some(failed_doc),
                Some(sent_doc),
            ]);
            assert!(saw_sending);
            assert_eq!(oldest, Some(900));
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].file_id, 26);
            assert_eq!(items[0].info.msg_id, MessageId::new(1001));
            assert_eq!(
                items[0].info.local_path,
                PathBuf::from(r"D:\Courses\java2.zip")
            );
            assert_eq!(items[0].info.size, 1_620);
            assert_eq!(items[0].info.uploaded_bytes, 952);
        }

        #[test]
        fn select_pending_upload_match_picks_highest_uploaded_and_marks_duplicates() {
            let sha_same = tgtrunk_model::Sha256Hex::parse(&"a".repeat(64)).expect("sha");
            let sha_diff = tgtrunk_model::Sha256Hex::parse(&"b".repeat(64)).expect("sha");
            let dev = tgtrunk_model::DeviceId::new();
            let old_cap = tgtrunk_model::CaptionV1 {
                node_id: tgtrunk_model::NodeId::new(),
                name: "java2.zip".to_owned(),
                size: 1_620,
                sha256: sha_same.clone(),
                mtime: 10,
                device_id: dev,
                path: Some(tgtrunk_model::RelPath::parse("Java/java2.zip").expect("rel")),
            }
            .encode();
            let restart_cap = tgtrunk_model::CaptionV1 {
                // Fresh NodeId minted on restart for uncommitted UploadNew must still match.
                node_id: tgtrunk_model::NodeId::new(),
                name: "java2.zip".to_owned(),
                size: 1_620,
                sha256: sha_same,
                mtime: 10,
                device_id: dev,
                path: Some(tgtrunk_model::RelPath::parse("Java/java2.zip").expect("rel")),
            }
            .encode();
            let modified_cap = tgtrunk_model::CaptionV1 {
                node_id: tgtrunk_model::NodeId::new(),
                name: "java2.zip".to_owned(),
                size: 1_620,
                sha256: sha_diff,
                mtime: 11,
                device_id: dev,
                path: Some(tgtrunk_model::RelPath::parse("Java/java2.zip").expect("rel")),
            }
            .encode();

            let pending = vec![
                PendingUploadRecord {
                    file_id: 26,
                    info: tgtrunk_model::PendingUploadInfo {
                        msg_id: MessageId::new(1001),
                        local_path: PathBuf::from(r"D:\Courses\java2.zip"),
                        caption: Some(old_cap.clone()),
                        size: 1_620,
                        uploaded_bytes: 952,
                    },
                },
                PendingUploadRecord {
                    file_id: 31,
                    info: tgtrunk_model::PendingUploadInfo {
                        msg_id: MessageId::new(1002),
                        local_path: PathBuf::from(r"d:/courses/java2.zip"),
                        caption: Some(old_cap),
                        size: 1_620,
                        uploaded_bytes: 0,
                    },
                },
                PendingUploadRecord {
                    file_id: 32,
                    info: tgtrunk_model::PendingUploadInfo {
                        msg_id: MessageId::new(1003),
                        local_path: PathBuf::from(r"D:\Courses\java2.zip"),
                        caption: Some(modified_cap),
                        size: 1_620,
                        uploaded_bytes: 1_500,
                    },
                },
            ];

            let decision = select_pending_upload_match(
                &pending,
                Path::new(r"D:\Courses\java2.zip"),
                &restart_cap,
            );
            assert_eq!(decision.keeper.expect("keeper").file_id, 26);
            assert_eq!(decision.duplicate_msg_ids, vec![MessageId::new(1002)]);
            assert!(
                select_pending_upload_match(&pending, Path::new(r"D:\Courses\java2.zip"), "plain")
                    .keeper
                    .is_none()
            );
        }

        #[test]
        fn find_resumable_pending_by_meta_matches_size_and_mtime_and_flags_stale() {
            let sha = tgtrunk_model::Sha256Hex::parse(&"c".repeat(64)).expect("sha");
            let dev = tgtrunk_model::DeviceId::new();
            let make_cap = |size: u64, mtime: i64| {
                tgtrunk_model::CaptionV1 {
                    node_id: tgtrunk_model::NodeId::new(),
                    name: "algo.zip".to_owned(),
                    size,
                    sha256: sha.clone(),
                    mtime,
                    device_id: dev,
                    path: Some(tgtrunk_model::RelPath::parse("Algo/algo.zip").expect("rel")),
                }
                .encode()
            };
            let pending = vec![
                PendingUploadRecord {
                    file_id: 40,
                    info: tgtrunk_model::PendingUploadInfo {
                        msg_id: MessageId::new(2001),
                        local_path: PathBuf::from(r"D:\Courses\algo.zip"),
                        caption: Some(make_cap(1_000, 500)),
                        size: 1_000,
                        uploaded_bytes: 800,
                    },
                },
                PendingUploadRecord {
                    file_id: 41,
                    info: tgtrunk_model::PendingUploadInfo {
                        msg_id: MessageId::new(2002),
                        local_path: PathBuf::from(r"D:\Courses\algo.zip"),
                        caption: Some(make_cap(1_000, 500)),
                        size: 1_000,
                        uploaded_bytes: 100,
                    },
                },
            ];
            let hit = find_resumable_pending_by_meta(
                &pending,
                Path::new(r"D:\Courses\algo.zip"),
                1_000,
                500,
            );
            assert_eq!(hit.keeper.expect("keeper").file_id, 40);
            assert_eq!(hit.duplicate_msg_ids, vec![MessageId::new(2002)]);

            // Edited mtime must discard BOTH stale pending uploads instead of attaching.
            let stale = find_resumable_pending_by_meta(
                &pending,
                Path::new(r"D:\Courses\algo.zip"),
                1_000,
                501,
            );
            assert!(stale.keeper.is_none());
            assert_eq!(
                stale.duplicate_msg_ids,
                vec![MessageId::new(2001), MessageId::new(2002)]
            );
        }

        #[test]
        fn wait_for_abort_signal_returns_only_on_true() {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("rt");
            rt.block_on(async {
                let (tx, mut rx) = tokio::sync::watch::channel(false);
                let sender = tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    let _ = tx.send(false);
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    let _ = tx.send(true);
                });
                tokio::time::timeout(
                    Duration::from_millis(200),
                    wait_for_abort_signal(Some(&mut rx)),
                )
                .await
                .expect("must wake on true");
                let _ = sender.await;
            });
        }
    }

    #[test]
    fn account_info_formats_name_and_masks_phone() {
        assert_eq!(
            format_account_info(
                " Ada ",
                " Lovelace ",
                Some("@adalovelace"),
                "+15551234567",
                true
            ),
            AccountInfo {
                display_name: "Ada Lovelace".to_owned(),
                phone_hint: Some("+1 •••• 4567".to_owned()),
                username: Some("adalovelace".to_owned()),
                is_premium: true,
            }
        );

        assert_eq!(
            format_account_info("Ada", "  ", None, "+447700900123", false),
            AccountInfo {
                display_name: "Ada".to_owned(),
                phone_hint: Some("+44 •••• 0123".to_owned()),
                username: None,
                is_premium: false,
            }
        );

        assert_eq!(
            format_account_info("  ", "Lovelace", Some(" @ "), "15551234567", false),
            AccountInfo {
                display_name: "Lovelace".to_owned(),
                phone_hint: Some("1 •••• 4567".to_owned()),
                username: None,
                is_premium: false,
            }
        );

        assert_eq!(
            format_account_info("", "", Some("handle"), "", false),
            AccountInfo {
                display_name: "handle".to_owned(),
                phone_hint: None,
                username: Some("handle".to_owned()),
                is_premium: false,
            }
        );

        assert_eq!(
            format_account_info("  ", "  ", Some("   "), "   ", false),
            AccountInfo {
                display_name: "Telegram user".to_owned(),
                phone_hint: None,
                username: None,
                is_premium: false,
            }
        );

        // Short, long, symbol-only, and multi-byte inputs never panic on slice boundaries.
        assert_eq!(
            format_account_info("A", "", None, "+", false).phone_hint,
            None
        );
        assert_eq!(
            format_account_info("A", "", None, "1234", false)
                .phone_hint
                .as_deref(),
            Some("••••")
        );
        assert_eq!(
            format_account_info("A", "", None, "+12345", false)
                .phone_hint
                .as_deref(),
            Some("•••• 2345")
        );
        assert_eq!(
            format_account_info("A", "", None, "+123456", false)
                .phone_hint
                .as_deref(),
            Some("•••• 3456")
        );
        assert_eq!(
            format_account_info("A", "", None, "+1 (555) 123-4567", false)
                .phone_hint
                .as_deref(),
            Some("+1 •••• 4567")
        );
        assert_eq!(
            format_account_info("A", "", None, "+12345678901234", false)
                .phone_hint
                .as_deref(),
            Some("+123 •••• 1234")
        );
        assert_eq!(
            format_account_info("A", "", None, "é+1٥٥٥1234567", false)
                .phone_hint
                .as_deref(),
            Some("•••• 4567")
        );
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    #[test]
    fn wait_for_auth_closed_handles_closed_lagged_and_timeout() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("rt");
        rt.block_on(async {
            let (tx, rx) = broadcast::channel::<AuthorizationState>(4);
            let cached = Arc::new(Mutex::new(None));
            let tx_send = tx.clone();
            tokio::spawn(async move {
                let _ = tx_send.send(AuthorizationState::Closing);
                let _ = tx_send.send(AuthorizationState::Closed);
            });
            wait_for_auth_closed(rx, &cached, Duration::from_millis(200))
                .await
                .expect("should observe Closed");

            let (_tx2, rx2) = broadcast::channel::<AuthorizationState>(4);
            let err = wait_for_auth_closed(rx2, &cached, Duration::from_millis(30))
                .await
                .expect_err("should time out when Closed never arrives");
            assert!(err.to_string().contains("timed out"));

            // Lagged receiver still completes when cached state recorded Closed.
            let (tx3, rx3) = broadcast::channel::<AuthorizationState>(1);
            let cached_closed = Arc::new(Mutex::new(Some(AuthorizationState::Closed)));
            let _ = tx3.send(AuthorizationState::Closing);
            let _ = tx3.send(AuthorizationState::Closed);
            wait_for_auth_closed(rx3, &cached_closed, Duration::from_millis(200))
                .await
                .expect("should observe cached Closed after lag");

            // Dropped sender ends wait cleanly because the receive loop exited.
            let (tx4, rx4) = broadcast::channel::<AuthorizationState>(1);
            drop(tx4);
            wait_for_auth_closed(rx4, &cached, Duration::from_millis(200))
                .await
                .expect("closed channel should resolve");
        });
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    #[test]
    fn create_channel_validation_and_error_mapping() {
        assert!(validate_channel_title("   ").is_err());
        assert!(validate_channel_title(&"a".repeat(129)).is_err());
        assert_eq!(
            validate_channel_title("  Work Vault  ").unwrap(),
            "Work Vault"
        );
        assert_eq!(parse_flood_wait_secs("FLOOD_WAIT_42"), Some(42));
        assert_eq!(
            parse_flood_wait_secs("Too Many Requests: retry after 17"),
            Some(17)
        );
        assert_eq!(parse_flood_wait_secs("CHAT_TITLE_EMPTY"), None);

        let too_many = map_create_channel_error(TdError {
            code: 400,
            message: "CHANNELS_TOO_MUCH".to_owned(),
        })
        .to_string();
        assert!(too_many.contains("channel limit") && too_many.contains("subfolder"));

        let flood = map_create_channel_error(TdError {
            code: 420,
            message: "FLOOD_WAIT_42".to_owned(),
        })
        .to_string();
        assert!(flood.contains("42s"));

        let restricted = map_create_channel_error(TdError {
            code: 406,
            message: "SECRET_INTERNAL_406_TEXT".to_owned(),
        })
        .to_string();
        assert!(
            restricted.contains("restricts") && !restricted.contains("SECRET_INTERNAL_406_TEXT")
        );
    }
}
