//! Offline `FakeTransport` and `FakeClock` test doubles for `tgtrunk-engine` E2E tests.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use tempfile::TempDir;
use tgtrunk_model::{
    AccountInfo, ChannelId, ChannelSummary, Clock, MessageId, RemoteMessage, RemoteUpdate,
    TgTrunkError, TransferProgress, Transport,
};
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Clone)]
pub struct FakeClock {
    now_unix: Arc<AtomicI64>,
}

impl FakeClock {
    pub fn new(now_unix: i64) -> Self {
        Self {
            now_unix: Arc::new(AtomicI64::new(now_unix)),
        }
    }

    pub fn advance(&self, seconds: i64) {
        self.now_unix.fetch_add(seconds, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_unix(&self) -> i64 {
        self.now_unix.load(Ordering::SeqCst)
    }
}

struct StoredMessage {
    message: RemoteMessage,
}

struct FakeState {
    next_msg_id: i64,
    next_file_id: i64,
    channels: Vec<ChannelSummary>,
    messages: BTreeMap<(ChannelId, MessageId), StoredMessage>,
    files: HashMap<String, Vec<u8>>,
    pinned: HashMap<ChannelId, MessageId>,
    staging_dir: TempDir,
    upload_document_calls: Vec<(ChannelId, String)>,
    upload_bytes_count: usize,
    edit_media_count: usize,
    deleted_msg_ids: Vec<(ChannelId, MessageId)>,
    fail_next_upload_bytes_count: usize,
    fail_next_get_pinned_count: usize,
    fail_next_downloads_by_file_id: HashMap<String, usize>,
    download_calls: Vec<String>,
    get_pinned_calls: usize,
    list_messages_calls: usize,
    is_premium: bool,
    updates_tx: broadcast::Sender<RemoteUpdate>,
}

/// Shared, thread-safe in-memory Telegram transport cloneable across multiple fake devices.
#[derive(Clone)]
pub struct FakeTransport {
    state: Arc<Mutex<FakeState>>,
    clock: FakeClock,
}

impl FakeTransport {
    pub fn new(clock: FakeClock) -> Self {
        let staging_dir = TempDir::new().expect("create fake staging dir");
        let (updates_tx, _) = broadcast::channel(64);
        Self {
            state: Arc::new(Mutex::new(FakeState {
                next_msg_id: 1,
                next_file_id: 1,
                channels: Vec::new(),
                messages: BTreeMap::new(),
                files: HashMap::new(),
                pinned: HashMap::new(),
                staging_dir,
                upload_document_calls: Vec::new(),
                upload_bytes_count: 0,
                edit_media_count: 0,
                deleted_msg_ids: Vec::new(),
                fail_next_upload_bytes_count: 0,
                fail_next_get_pinned_count: 0,
                fail_next_downloads_by_file_id: HashMap::new(),
                download_calls: Vec::new(),
                get_pinned_calls: 0,
                list_messages_calls: 0,
                is_premium: false,
                updates_tx,
            })),
            clock,
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().expect("fake transport mutex poisoned")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.lock_state().staging_dir.path().to_path_buf()
    }

    pub fn staging_is_empty(&self) -> bool {
        let dir = self.staging_dir();
        fs::read_dir(dir)
            .expect("read staging dir")
            .next()
            .is_none()
    }

    pub fn upload_document_calls(&self) -> Vec<(ChannelId, String)> {
        self.lock_state().upload_document_calls.clone()
    }

    pub fn upload_bytes_count(&self) -> usize {
        self.lock_state().upload_bytes_count
    }

    pub fn edit_media_count(&self) -> usize {
        self.lock_state().edit_media_count
    }

    pub fn fail_next_upload_bytes(&self, count: usize) {
        self.lock_state().fail_next_upload_bytes_count = count;
    }

    pub fn fail_next_download_for(&self, remote_file_id: &str, count: usize) {
        self.lock_state()
            .fail_next_downloads_by_file_id
            .insert(remote_file_id.to_owned(), count);
    }

    pub fn fail_next_get_pinned(&self, count: usize) {
        self.lock_state().fail_next_get_pinned_count = count;
    }

    pub fn download_calls(&self) -> Vec<String> {
        self.lock_state().download_calls.clone()
    }

    pub fn deleted_msg_ids(&self) -> Vec<(ChannelId, MessageId)> {
        self.lock_state().deleted_msg_ids.clone()
    }

    pub fn get_pinned_calls(&self) -> usize {
        self.lock_state().get_pinned_calls
    }

    pub fn list_messages_calls(&self) -> usize {
        self.lock_state().list_messages_calls
    }

    pub fn delete_pinned_message(&self, channel_id: ChannelId) {
        let mut state = self.lock_state();
        if let Some(msg_id) = state.pinned.remove(&channel_id) {
            state.messages.remove(&(channel_id, msg_id));
        }
    }

    pub fn corrupt_pinned_snapshot(&self, channel_id: ChannelId) {
        let mut state = self.lock_state();
        let msg_id = *state
            .pinned
            .get(&channel_id)
            .expect("channel must have pinned snapshot");
        let file_id = state
            .messages
            .get(&(channel_id, msg_id))
            .expect("pinned message must exist")
            .message
            .remote_file_id
            .clone()
            .expect("pinned snapshot must have remote_file_id");
        state
            .files
            .insert(file_id, b"corrupt-not-valid-loro-snapshot".to_vec());
    }

    pub fn inject_remote_update(&self, update: RemoteUpdate) {
        let _ = self.lock_state().updates_tx.send(update);
    }

    pub fn messages_in_channel(&self, channel_id: ChannelId) -> Vec<RemoteMessage> {
        self.lock_state()
            .messages
            .iter()
            .filter(|((cid, _), _)| *cid == channel_id)
            .map(|(_, stored)| stored.message.clone())
            .collect()
    }
}

fn alloc_message(
    state: &mut FakeState,
    channel_id: ChannelId,
    bytes: Vec<u8>,
    file_name: &str,
    caption: &str,
    edit_date: i64,
) -> RemoteMessage {
    let msg_id = MessageId::new(state.next_msg_id);
    state.next_msg_id += 1;
    let file_id = format!("fake-file-{}", state.next_file_id);
    state.next_file_id += 1;
    let size = bytes.len() as u64;
    state.files.insert(file_id.clone(), bytes);
    let message = RemoteMessage {
        msg_id,
        caption: Some(caption.to_owned()),
        file_name: Some(file_name.to_owned()),
        file_size: size,
        remote_file_id: Some(file_id),
        date: edit_date,
        edit_date,
        is_pinned: false,
    };
    state.messages.insert(
        (channel_id, msg_id),
        StoredMessage {
            message: message.clone(),
        },
    );
    message
}

#[async_trait]
impl Transport for FakeTransport {
    async fn auth_login(&self) -> Result<(), TgTrunkError> {
        Ok(())
    }

    async fn list_channels(&self) -> Result<Vec<ChannelSummary>, TgTrunkError> {
        Ok(self.lock_state().channels.clone())
    }

    async fn create_private_channel(&self, title: &str) -> Result<ChannelSummary, TgTrunkError> {
        let mut state = self.lock_state();
        let next_idx = state.channels.len() as i64 + 1;
        let summary = ChannelSummary {
            id: ChannelId::new(-100_000_000 - next_idx),
            title: title.to_owned(),
        };
        state.channels.push(summary.clone());
        Ok(summary)
    }

    async fn get_pinned_message(
        &self,
        channel_id: ChannelId,
    ) -> Result<Option<RemoteMessage>, TgTrunkError> {
        let mut state = self.lock_state();
        state.get_pinned_calls += 1;
        if state.fail_next_get_pinned_count > 0 {
            state.fail_next_get_pinned_count -= 1;
            return Err(TgTrunkError::Transport(
                "injected get_pinned_message failure".to_owned(),
            ));
        }
        let Some(&msg_id) = state.pinned.get(&channel_id) else {
            return Ok(None);
        };
        Ok(state
            .messages
            .get(&(channel_id, msg_id))
            .map(|stored| stored.message.clone()))
    }

    async fn list_messages_after(
        &self,
        channel_id: ChannelId,
        after_msg_id: MessageId,
    ) -> Result<Vec<RemoteMessage>, TgTrunkError> {
        let mut state = self.lock_state();
        state.list_messages_calls += 1;
        Ok(state
            .messages
            .iter()
            .filter(|((cid, mid), _)| *cid == channel_id && *mid > after_msg_id)
            .map(|(_, stored)| stored.message.clone())
            .collect())
    }

    async fn upload_document(
        &self,
        channel_id: ChannelId,
        path: &Path,
        file_name: &str,
        caption: &str,
        progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<RemoteMessage, TgTrunkError> {
        let bytes = fs::read(path).map_err(|err| {
            TgTrunkError::Filesystem(format!("fake read '{}': {err}", path.display()))
        })?;
        if let Some(tx) = progress {
            let total = bytes.len() as u64;
            if total > 1 {
                let _ = tx.try_send(TransferProgress {
                    done: total / 2,
                    total,
                });
            }
            let _ = tx.try_send(TransferProgress { done: total, total });
        }
        let mut state = self.lock_state();
        state
            .upload_document_calls
            .push((channel_id, file_name.to_owned()));
        let msg = alloc_message(&mut state, channel_id, bytes, file_name, caption, 0);
        let _ = state.updates_tx.send(RemoteUpdate::NewMessage {
            channel_id,
            message: msg.clone(),
        });
        Ok(msg)
    }

    async fn upload_bytes(
        &self,
        channel_id: ChannelId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError> {
        let mut state = self.lock_state();
        if state.fail_next_upload_bytes_count > 0 {
            state.fail_next_upload_bytes_count -= 1;
            return Err(TgTrunkError::Transport(
                "injected upload_bytes failure".to_owned(),
            ));
        }
        state.upload_bytes_count += 1;
        let msg = alloc_message(
            &mut state,
            channel_id,
            bytes.to_vec(),
            file_name,
            caption,
            0,
        );
        let _ = state.updates_tx.send(RemoteUpdate::NewMessage {
            channel_id,
            message: msg.clone(),
        });
        Ok(msg)
    }

    async fn edit_message_media_bytes(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
        bytes: &[u8],
        file_name: &str,
        caption: &str,
    ) -> Result<RemoteMessage, TgTrunkError> {
        let mut state = self.lock_state();
        let edit_date = self.clock.now_unix();
        let file_id = format!("fake-file-{}", state.next_file_id);
        state.next_file_id += 1;
        state.edit_media_count += 1;
        state.files.insert(file_id.clone(), bytes.to_vec());

        let stored = state
            .messages
            .get_mut(&(channel_id, msg_id))
            .ok_or_else(|| TgTrunkError::NotFound(format!("message {msg_id}")))?;
        stored.message.caption = Some(caption.to_owned());
        stored.message.file_name = Some(file_name.to_owned());
        stored.message.file_size = bytes.len() as u64;
        stored.message.remote_file_id = Some(file_id);
        stored.message.edit_date = edit_date;
        let updated = stored.message.clone();
        let _ = state.updates_tx.send(RemoteUpdate::MessageEdited {
            channel_id,
            message: updated.clone(),
        });
        Ok(updated)
    }

    async fn download_to_staging(
        &self,
        remote_file_id: &str,
        _file_id: Option<i32>,
        progress: Option<mpsc::Sender<TransferProgress>>,
    ) -> Result<PathBuf, TgTrunkError> {
        let (bytes, staged_path) = {
            let mut state = self.lock_state();
            state.download_calls.push(remote_file_id.to_owned());
            if let Some(remaining) = state.fail_next_downloads_by_file_id.get_mut(remote_file_id)
                && *remaining > 0
            {
                *remaining -= 1;
                return Err(TgTrunkError::Transport(format!(
                    "injected download failure for {remote_file_id}"
                )));
            }
            let bytes =
                state.files.get(remote_file_id).cloned().ok_or_else(|| {
                    TgTrunkError::NotFound(format!("remote file {remote_file_id}"))
                })?;
            let path = state
                .staging_dir
                .path()
                .join(format!("{remote_file_id}.bin"));
            (bytes, path)
        };
        if let Some(tx) = progress {
            let total = bytes.len() as u64;
            if total > 1 {
                let _ = tx.try_send(TransferProgress {
                    done: total / 2,
                    total,
                });
            }
            let _ = tx.try_send(TransferProgress { done: total, total });
        }
        fs::write(&staged_path, bytes).map_err(|err| {
            TgTrunkError::Filesystem(format!(
                "fake stage write '{}': {err}",
                staged_path.display()
            ))
        })?;
        Ok(staged_path)
    }

    async fn remove_staged_file(&self, staged_path: &Path) -> Result<(), TgTrunkError> {
        let staging_root = self.staging_dir();
        let canonical_root = fs::canonicalize(&staging_root)
            .map_err(|err| TgTrunkError::Filesystem(format!("canonicalize staging root: {err}")))?;
        let canonical_target = fs::canonicalize(staged_path)
            .map_err(|err| TgTrunkError::Filesystem(format!("canonicalize staged path: {err}")))?;
        if !canonical_target.starts_with(&canonical_root) {
            return Err(TgTrunkError::UnsafeStagingPath {
                path: staged_path.display().to_string(),
            });
        }
        fs::remove_file(canonical_target).map_err(|err| {
            TgTrunkError::Filesystem(format!(
                "remove staged file '{}': {err}",
                staged_path.display()
            ))
        })
    }

    async fn delete_messages(
        &self,
        channel_id: ChannelId,
        msg_ids: &[MessageId],
    ) -> Result<(), TgTrunkError> {
        let mut state = self.lock_state();
        for &msg_id in msg_ids {
            state.messages.remove(&(channel_id, msg_id));
            if state.pinned.get(&channel_id) == Some(&msg_id) {
                state.pinned.remove(&channel_id);
            }
            state.deleted_msg_ids.push((channel_id, msg_id));
        }
        let _ = state.updates_tx.send(RemoteUpdate::MessagesDeleted {
            channel_id,
            msg_ids: msg_ids.to_vec(),
        });
        Ok(())
    }

    async fn pin_message(
        &self,
        channel_id: ChannelId,
        msg_id: MessageId,
    ) -> Result<(), TgTrunkError> {
        let mut state = self.lock_state();
        if let Some(&old_id) = state.pinned.get(&channel_id)
            && let Some(old_msg) = state.messages.get_mut(&(channel_id, old_id))
        {
            old_msg.message.is_pinned = false;
        }
        let stored = state
            .messages
            .get_mut(&(channel_id, msg_id))
            .ok_or_else(|| TgTrunkError::NotFound(format!("message {msg_id}")))?;
        stored.message.is_pinned = true;
        state.pinned.insert(channel_id, msg_id);
        Ok(())
    }

    async fn is_premium(&self) -> Result<bool, TgTrunkError> {
        Ok(self.lock_state().is_premium)
    }

    async fn account_info(&self) -> Result<AccountInfo, TgTrunkError> {
        Ok(AccountInfo {
            display_name: "Test User".to_owned(),
            phone_hint: Some("+1 •••• 0123".to_owned()),
            username: Some("testuser".to_owned()),
            is_premium: self.lock_state().is_premium,
        })
    }

    async fn log_out(&self) -> Result<(), TgTrunkError> {
        Ok(())
    }

    fn subscribe_updates(&self) -> broadcast::Receiver<RemoteUpdate> {
        self.lock_state().updates_tx.subscribe()
    }
}
