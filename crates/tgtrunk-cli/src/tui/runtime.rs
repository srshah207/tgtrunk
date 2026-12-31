//! Live TUI view bundle, screen rendering, hit-testing, and cached `local.db` loaders.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use ratatui::Frame;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use tgtrunk_model::{
    BindingId, BindingStatus, ChannelId, ChannelRecord, DeletePolicy, FileEntry, NodeId,
    QueueJobKind, RelPath, SyncMode, TransferDirection, WorkspaceStore,
};
use tgtrunk_store::SqliteWorkspaceStore;
use tgtrunk_transport_tdlib::TdlibTransport;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::actions::{Action, HitRegistry, HitTarget};
use super::activity;
use super::add_folder::{self, AddFolderState, ChannelOption};
use super::backend::{CliCoordinator, RuntimeMsg, dir_size_bytes};
use super::file_index::{LocalFileMeta, scan_local_folder_meta};
use super::files::{self, FilesViewState};
use super::folders::{self, FoldersViewState};
use super::onboarding::{self, OnboardingChannel, OnboardingState};
use super::onboarding_port::RenderClock;
use super::quick_look::{self, QuickLookContent, QuickLookHits};
use super::settings::{SettingsViewState, TechnicalPaths};
use super::settings_macos::{self, MacSettingsHits, MacSettingsTab};
use super::spotlight::{self, SpotlightHits};
use super::state::{ActiveScreen, AppState};
#[cfg(test)]
use super::state::{FileRow, FileStatusKind};
use super::theme::{ThemeTokens, detect_term_profile};
use super::transfers::{ActiveTransfer, TransferPhase};
use super::workspace::leaf_folder_name;
use super::workspace::{self, WorkspaceState};

pub struct UiViews {
    pub onboarding: OnboardingState,
    pub workspace: WorkspaceState,
    pub files: FilesViewState,
    pub folders: FoldersViewState,
    pub add_folder: AddFolderState,
    pub activity: activity::ActivityViewState,
    pub settings: SettingsViewState,
    pub mac_settings_tab: MacSettingsTab,
    pub mac_settings_hits: MacSettingsHits,
    pub quick_look: Option<(usize, QuickLookContent)>,
    pub quick_look_hits: QuickLookHits,
    pub spotlight_open: bool,
    pub spotlight_query: String,
    pub spotlight_sel: usize,
    pub spotlight_hits: SpotlightHits,
}

impl UiViews {
    pub fn new(state: &AppState, tech: TechnicalPaths) -> Self {
        let mut settings_view = SettingsViewState::new();
        settings_view.tech = tech;
        Self {
            onboarding: OnboardingState::new(),
            workspace: WorkspaceState::new(),
            files: FilesViewState::default(),
            folders: FoldersViewState::new(),
            add_folder: AddFolderState::from_preferences(&state.preferences),
            activity: activity::ActivityViewState::new(),
            settings: settings_view,
            mac_settings_tab: MacSettingsTab::General,
            mac_settings_hits: MacSettingsHits::default(),
            quick_look: None,
            quick_look_hits: QuickLookHits::default(),
            spotlight_open: false,
            spotlight_query: String::new(),
            spotlight_sel: 0,
            spotlight_hits: SpotlightHits::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewInputKey {
    pub local_root: PathBuf,
    pub channel_id: ChannelId,
    pub remote_prefix: Option<RelPath>,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
}

pub struct CachedSnapshot {
    pub bindings: Vec<BindingStatus>,
    pub remote_files: HashMap<BindingId, Vec<FileEntry>>,
    pub os_skipped: HashMap<BindingId, HashSet<NodeId>>,
    pub local_dismissed: HashMap<BindingId, HashSet<NodeId>>,
    pub local_scans: HashMap<BindingId, Vec<(RelPath, LocalFileMeta)>>,
    pub pending_queue_items: Vec<ActiveTransfer>,
    pub dismissed_counts: HashMap<BindingId, usize>,
    pub paused_delete_files: HashMap<BindingId, Vec<String>>,
}

pub struct LiveContext {
    pub data_dir: PathBuf,
    pub ws: Arc<SqliteWorkspaceStore>,
    pub transport: Option<Arc<TdlibTransport>>,
    pub coordinator: Option<Arc<CliCoordinator>>,
    pub watch_cancel: Option<CancellationToken>,
    pub app_cancel: CancellationToken,
    pub msg_tx: mpsc::Sender<RuntimeMsg>,
    pub channels: Vec<ChannelOption>,
    pub theme: ThemeTokens,
    pub signing_out: bool,
    pub pending_add_after_channel: bool,
    pub preview_generation: u64,
    pub last_preview_key: Option<PreviewInputKey>,
    pub preview_cancel: Option<CancellationToken>,
    pub reload_in_flight: bool,
    pub reload_pending: bool,
    pub current_version: &'static str,
}

impl LiveContext {
    pub fn refresh_theme(&mut self, state: &AppState) {
        self.theme = ThemeTokens::from_preferences(&state.preferences, detect_term_profile());
    }

    pub fn cancel_add_folder_pending(&mut self) {
        self.pending_add_after_channel = false;
        self.last_preview_key = None;
        if let Some(cancel) = self.preview_cancel.take() {
            cancel.cancel();
        }
        self.preview_generation = self.preview_generation.wrapping_add(1);
    }

    pub fn reload_cached_sync(&self, state: &mut AppState, views: &mut UiViews) {
        if let Some(snap) = load_cached_snapshot_inner(&self.ws, self.coordinator.as_deref(), false)
        {
            for b in &snap.bindings {
                state.file_index.mark_scanning(b.binding.binding_id);
            }
            apply_cached_snapshot(snap, state, views);
        }
    }

    pub fn schedule_reload(&mut self) {
        if self.reload_in_flight {
            self.reload_pending = true;
            return;
        }
        self.reload_in_flight = true;
        self.reload_pending = false;
        let ws = Arc::clone(&self.ws);
        let coord = self.coordinator.clone();
        let tx = self.msg_tx.clone();
        tokio::task::spawn_blocking(move || {
            let snap = load_cached_snapshot(&ws, coord.as_deref()).map(Box::new);
            let _ = tx.blocking_send(RuntimeMsg::SnapshotLoaded(snap));
        });
    }

    pub fn schedule_cache_size_refresh(&self) {
        let files_dir = self.data_dir.join("tdlib").join("files");
        let tx = self.msg_tx.clone();
        tokio::task::spawn_blocking(move || {
            let _ = tx.blocking_send(RuntimeMsg::CacheSizeUpdated(dir_size_bytes(&files_dir)));
        });
    }

    pub fn sync_channel_lists(&self, views: &mut UiViews) {
        let chs = self
            .channels
            .iter()
            .map(|c| OnboardingChannel {
                channel_id: c.channel_id,
                title: c.title.clone(),
            })
            .collect();
        views.onboarding.set_channels(chs);
        views.add_folder.channels.clone_from(&self.channels);
        views
            .workspace
            .add_sync
            .sync_channels(self.channels.clone());
    }
}

pub fn load_cached_snapshot(
    ws: &SqliteWorkspaceStore,
    coordinator: Option<&CliCoordinator>,
) -> Option<CachedSnapshot> {
    load_cached_snapshot_inner(ws, coordinator, true)
}

fn load_cached_snapshot_inner(
    ws: &SqliteWorkspaceStore,
    coordinator: Option<&CliCoordinator>,
    scan_local_disk: bool,
) -> Option<CachedSnapshot> {
    let bindings = match coordinator {
        Some(coord) => coord.list_statuses().ok()?,
        None => load_statuses_from_store(ws).ok()?,
    };
    let mut paused_delete_files = HashMap::new();
    let mut remote_files = HashMap::new();
    let mut os_skipped = HashMap::new();
    let mut local_dismissed = HashMap::new();
    let mut local_scans = HashMap::new();
    let mut pending_queue_items = Vec::new();
    for st in &bindings {
        let bid = st.binding.binding_id;
        if let Some(coord) = coordinator {
            let files: Vec<String> = coord
                .list_blocked_delete_paths(bid)
                .into_iter()
                .map(|p| p.to_string())
                .collect();
            if !files.is_empty() {
                paused_delete_files.insert(bid, files);
            }
        }
        let bs = ws.binding_store(bid);
        let synced = bs.list_synced_files().unwrap_or_default();
        let remote_only = coordinator.map_or_else(Vec::new, |coord| coord.list_remote_files(bid));
        let merged_remote = merge_synced_and_remote_files(synced, remote_only);
        let skipped = bs.list_os_skipped().unwrap_or_default();
        let dismissed = bs.list_local_dismissed().unwrap_or_default();
        let folder_name = leaf_folder_name(st.binding.local_root.as_deref());
        let remote_subfolder = st
            .binding
            .remote_prefix
            .as_ref()
            .map_or_else(|| "/".to_owned(), |p| format!("/{p}"));
        if let Ok(jobs) = bs.list_pending_jobs() {
            for job in jobs {
                let direction = match job.kind {
                    QueueJobKind::Upload => TransferDirection::Upload,
                    QueueJobKind::Download => TransferDirection::Download,
                    _ => continue,
                };
                let local_path = st
                    .binding
                    .local_root
                    .as_ref()
                    .map_or_else(PathBuf::new, |r| r.join(job.rel_path.as_str()));
                let bytes_total = if direction == TransferDirection::Upload {
                    std::fs::metadata(&local_path).map_or(0, |m| m.len())
                } else {
                    merged_remote
                        .iter()
                        .find(|f| f.rel_path == job.rel_path)
                        .map_or(0, |f| f.size)
                };
                let file_name = job
                    .rel_path
                    .file_name()
                    .unwrap_or_else(|| job.rel_path.as_str())
                    .to_owned();
                pending_queue_items.push(ActiveTransfer {
                    id: ActiveTransfer::key(bid, job.rel_path.as_str()),
                    binding_id: bid,
                    file_name,
                    local_path,
                    folder_name: folder_name.clone(),
                    channel_title: st.channel_title.clone(),
                    remote_subfolder: remote_subfolder.clone(),
                    direction,
                    phase: TransferPhase::Queued,
                    bytes_done: 0,
                    bytes_total,
                    speed_bps: 0,
                    eta_secs: None,
                    error_reason: job.last_error,
                });
            }
        }
        remote_files.insert(bid, merged_remote);
        os_skipped.insert(bid, skipped);
        local_dismissed.insert(bid, dismissed);
        if scan_local_disk && let Some(root) = st.binding.local_root.as_deref() {
            local_scans.insert(bid, scan_local_folder_meta(root));
        }
    }
    let dismissed_counts = dismissed_counts(ws, &bindings);
    Some(CachedSnapshot {
        bindings,
        remote_files,
        os_skipped,
        local_dismissed,
        local_scans,
        pending_queue_items,
        dismissed_counts,
        paused_delete_files,
    })
}

pub fn apply_cached_snapshot(snap: CachedSnapshot, state: &mut AppState, views: &mut UiViews) {
    let in_flight: HashSet<BindingId> = snap
        .bindings
        .iter()
        .filter(|b| b.sync_in_flight)
        .map(|b| b.binding.binding_id)
        .collect();
    state.bindings = snap.bindings;
    state.file_index.remote_files = snap.remote_files;
    state.file_index.os_skipped = snap.os_skipped;
    state.file_index.local_dismissed = snap.local_dismissed;
    for (bid, entries) in snap.local_scans {
        state.file_index.set_local_scan(bid, entries);
    }
    state
        .transfers
        .reconcile_db_queue(snap.pending_queue_items, &in_flight);
    state.refresh_file_index_rows();
    state.sync_pending_local_transfers();
    views.folders.dismissed_counts = snap.dismissed_counts;
    views.activity.paused_delete_files = snap.paused_delete_files;
}

/// Merges local `synced_files` with live `LoroTree` entries so Cloud-only rows never vanish mid-switch.
pub(super) fn merge_synced_and_remote_files(
    mut synced: Vec<tgtrunk_model::FileEntry>,
    remote: Vec<tgtrunk_model::FileEntry>,
) -> Vec<tgtrunk_model::FileEntry> {
    for rem in remote {
        if !synced
            .iter()
            .any(|f| f.node_id == rem.node_id || f.rel_path == rem.rel_path)
        {
            synced.push(rem);
        }
    }
    synced
}

pub fn load_statuses_from_store(ws: &SqliteWorkspaceStore) -> anyhow::Result<Vec<BindingStatus>> {
    let channels: HashMap<ChannelId, ChannelRecord> = ws
        .list_channels()?
        .into_iter()
        .map(|c| (c.channel_id, c))
        .collect();
    let bindings = ws.list_bindings()?;
    let mut out = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let ch = channels.get(&binding.channel_id);
        let bs = ws.binding_store(binding.binding_id);
        let pending_jobs = bs.list_pending_jobs().map_or(0, |j| j.len());
        let synced_count = bs.list_synced_files().map_or(0, |f| f.len());
        out.push(BindingStatus {
            channel_title: ch.map_or_else(|| "Untitled channel".to_owned(), |c| c.title.clone()),
            checkpoint_msg_id: ch.and_then(|c| c.checkpoint_msg_id),
            pending_jobs,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count,
            sync_in_flight: false,
            flood_wait_secs: None,
            binding,
        });
    }
    Ok(out)
}

#[cfg(test)]
#[allow(dead_code)]
pub fn build_file_rows(ws: &SqliteWorkspaceStore, statuses: &[BindingStatus]) -> Vec<FileRow> {
    let mut rows = Vec::new();
    for st in statuses {
        let bs = ws.binding_store(st.binding.binding_id);
        let skipped = bs.list_os_skipped().unwrap_or_default();
        let Ok(files) = bs.list_synced_files() else {
            continue;
        };
        for f in files {
            let local_missing = st.binding.sync_mode == SyncMode::OnDemand
                && f.msg_id.is_some()
                && !st
                    .binding
                    .local_root
                    .as_ref()
                    .is_some_and(|root| root.join(f.rel_path.as_str()).exists());
            // INVARIANT: Never stamp aggregate binding pending_jobs ("24 left") onto file rows.
            let status = if skipped.contains(&f.node_id) {
                FileStatusKind::Skipped
            } else if local_missing {
                FileStatusKind::Cloud
            } else {
                FileStatusKind::Synced
            };
            let local_root = if status == FileStatusKind::Cloud {
                PathBuf::new()
            } else {
                st.binding.local_root.clone().unwrap_or_default()
            };
            rows.push(FileRow {
                node_id: f.node_id,
                binding_id: st.binding.binding_id,
                rel_path: f.rel_path,
                local_root,
                name: f.name,
                size: f.size,
                modified_unix: f.mtime,
                primary_channel_title: st.channel_title.clone(),
                channel_id: st.binding.channel_id,
                other_channels: Vec::new(),
                status,
                msg_id: f.msg_id,
                sha256: Some(f.sha256),
                checkpoint_msg_id: st.checkpoint_msg_id,
                skip_reason: skipped
                    .contains(&f.node_id)
                    .then(|| "OS filename rule".to_owned()),
            });
        }
    }
    rows
}

pub fn dismissed_counts(
    ws: &SqliteWorkspaceStore,
    statuses: &[BindingStatus],
) -> HashMap<BindingId, usize> {
    statuses
        .iter()
        .filter_map(|st| {
            let n = ws
                .binding_store(st.binding.binding_id)
                .list_local_dismissed()
                .ok()?
                .len();
            (n > 0).then_some((st.binding.binding_id, n))
        })
        .collect()
}

pub fn render_screen(
    frame: &mut Frame<'_>,
    state: &AppState,
    views: &mut UiViews,
    theme: &ThemeTokens,
    hits: &mut HitRegistry,
    now: i64,
    clock: RenderClock,
) {
    let area = frame.area();
    hits.clear();
    match state.screen {
        ActiveScreen::Onboarding => {
            onboarding::render(frame, area, &mut views.onboarding, theme, clock);
        }
        ActiveScreen::Files => {
            workspace::render(frame, area, state, &mut views.workspace, theme, now);
            let _ = files::render;
        }
        ActiveScreen::Folders => {
            folders::render(frame, area, state, &mut views.folders, theme, hits);
        }
        ActiveScreen::AddFolder => {
            add_folder::render(frame, area, state, &views.add_folder, theme, hits);
        }
        ActiveScreen::Activity => {
            activity::render(frame, area, state, &mut views.activity, theme, hits, now);
        }
        ActiveScreen::Settings => {
            settings_macos::render(
                frame,
                area,
                state,
                views.mac_settings_tab,
                &views.settings.tech,
                &mut views.mac_settings_hits,
                theme,
            );
            if let Some(sheet) = views.workspace.sync_settings.as_mut() {
                let bid = sheet.binding_id;
                let ch = super::sync_settings_sheet::render(
                    frame,
                    area,
                    sheet,
                    &state.bindings,
                    views
                        .workspace
                        .modals
                        .is_close_hovered(super::modal_host::ModalKind::SyncSettingsRow(bid)),
                    theme,
                );
                views
                    .workspace
                    .modals
                    .set_chrome(super::modal_host::ModalKind::SyncSettingsRow(bid), ch);
            } else if let super::workspace::WorkspaceOverlay::ConfirmRemove(bid) =
                views.workspace.overlay
            {
                let ch = super::workspace_overlays::render_confirm_remove(
                    frame,
                    area,
                    bid,
                    state,
                    &mut views.workspace.hitmap,
                    views
                        .workspace
                        .modals
                        .is_close_hovered(super::modal_host::ModalKind::ConfirmDialog(bid)),
                    theme,
                );
                views
                    .workspace
                    .modals
                    .set_chrome(super::modal_host::ModalKind::ConfirmDialog(bid), ch);
            }
            views.workspace.toasts.render(frame, area, theme);
        }
    }
    if let Some((idx, ref content)) = views.quick_look
        && let Some(row) = views.workspace.filtered_files(state).get(idx)
    {
        let total = views.workspace.filtered_files(state).len();
        quick_look::render(
            frame,
            area,
            row,
            content,
            idx,
            total,
            &mut views.quick_look_hits,
            theme,
        );
        views.workspace.modals.set_chrome(
            super::modal_host::ModalKind::QuickLook,
            views.quick_look_hits.chrome,
        );
    }
    if views.spotlight_open {
        let sp_hits = spotlight::search(state, &views.spotlight_query);
        spotlight::render(
            frame,
            area,
            &views.spotlight_query,
            &sp_hits,
            views.spotlight_sel.min(sp_hits.len().saturating_sub(1)),
            &mut views.spotlight_hits,
            views
                .workspace
                .modals
                .is_close_hovered(super::modal_host::ModalKind::Spotlight),
            now,
            theme,
        );
        views.workspace.modals.set_chrome(
            super::modal_host::ModalKind::Spotlight,
            views.spotlight_hits.chrome,
        );
    }
    if state.show_help {
        let w = area.width.saturating_sub(6).clamp(36, 58);
        let h = area.height.saturating_sub(4).clamp(9, 13);
        let pop = super::mac_sheet::centered_rect(area, w, h);
        let (inner, _) =
            super::mac_sheet::render_chrome(frame, pop, area, theme, "Shortcuts", false);
        let lines = vec![
            Line::styled(
                "Global: [q] Quit  [s] Sync all  [?] Help",
                theme.text_style(),
            ),
            Line::styled(
                "Nav: click left rail or [1] Files [2] Folders",
                theme.muted_style(),
            ),
            Line::styled(
                "     [3] Activity  [4] Settings  [a] Add folder",
                theme.muted_style(),
            ),
            Line::styled(
                "Files: [/] Search  [i] Technical info  [d] Download",
                theme.muted_style(),
            ),
            Line::styled(
                "Folders: [g] Group  [e] Rules  [p] Pause  [o] Open",
                theme.muted_style(),
            ),
            Line::styled("Press Esc or ? to close", theme.accent_style()),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}

pub fn handle_pointer_click(
    mouse: crossterm::event::MouseEvent,
    hits: &HitRegistry,
) -> Option<Action> {
    if !matches!(mouse.kind, crossterm::event::MouseEventKind::Down(_)) {
        return None;
    }
    match hits.hit_test(mouse.column, mouse.row)? {
        HitTarget::NavItem(screen) => Some(Action::Navigate(*screen)),
        HitTarget::SettingsItem(cat) => Some(Action::OpenSettings(*cat)),
        HitTarget::Action("add_folder_start") => Some(Action::SubmitAddFolder),
        _ => None,
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub fn handle_mouse_event(
    mouse: crossterm::event::MouseEvent,
    hits: &HitRegistry,
) -> Option<Action> {
    handle_pointer_click(mouse, hits)
}
