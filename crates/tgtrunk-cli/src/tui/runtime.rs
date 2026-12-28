//! Live TUI view bundle, screen rendering, hit-testing, and cached `local.db` loaders.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Clear, Paragraph, Wrap};
use tgtrunk_model::{BindingId, BindingStatus, ChannelId, ChannelRecord, SyncMode, WorkspaceStore};
use tgtrunk_store::SqliteWorkspaceStore;
use tgtrunk_transport_tdlib::TdlibTransport;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::actions::{Action, HitRegistry, HitTarget};
use super::activity;
use super::add_folder::{self, AddFolderState, ChannelOption};
use super::backend::{CliCoordinator, RuntimeMsg};
use super::files::{self, FilesViewState};
use super::folders::{self, FoldersViewState};
use super::onboarding::{self, OnboardingChannel, OnboardingState};
use super::settings::{self, SettingsViewState, TechnicalPaths};
use super::state::{ActiveScreen, AppState, FileRow, FileStatusKind};
use super::theme::{ThemeTokens, detect_term_profile};

pub struct UiViews {
    pub onboarding: OnboardingState,
    pub files: FilesViewState,
    pub folders: FoldersViewState,
    pub add_folder: AddFolderState,
    pub activity: activity::ActivityViewState,
    pub settings: SettingsViewState,
}

impl UiViews {
    pub fn new(state: &AppState, tech: TechnicalPaths) -> Self {
        let mut settings_view = SettingsViewState::new();
        settings_view.tech = tech;
        Self {
            onboarding: OnboardingState::new(),
            files: FilesViewState::default(),
            folders: FoldersViewState::new(),
            add_folder: AddFolderState::from_preferences(&state.preferences),
            activity: activity::ActivityViewState::new(),
            settings: settings_view,
        }
    }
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
    pub current_version: &'static str,
}

impl LiveContext {
    pub fn refresh_theme(&mut self, state: &AppState) {
        self.theme = ThemeTokens::from_preferences(&state.preferences, detect_term_profile());
    }

    pub fn reload_cached(&self, state: &mut AppState, views: &mut UiViews) {
        if let Some(coord) = &self.coordinator {
            if let Ok(statuses) = coord.list_statuses() {
                state.bindings = statuses;
            }
            for st in &state.bindings {
                let bid = st.binding.binding_id;
                let files: Vec<String> = coord
                    .list_blocked_delete_paths(bid)
                    .into_iter()
                    .map(|p| p.to_string())
                    .collect();
                if !files.is_empty() {
                    views.activity.paused_delete_files.insert(bid, files);
                }
            }
        } else if let Ok(statuses) = load_statuses_from_store(&self.ws) {
            state.bindings = statuses;
        }
        state.file_rows = build_file_rows(&self.ws, &state.bindings);
        views.folders.dismissed_counts = dismissed_counts(&self.ws, &state.bindings);
        let files_dir = self.data_dir.join("tdlib").join("files");
        views.settings.tech.tdlib_cache_bytes = dir_size_bytes(&files_dir);
    }

    pub fn sync_channel_lists(&self, views: &mut UiViews) {
        views.onboarding.channels = self
            .channels
            .iter()
            .map(|c| OnboardingChannel {
                channel_id: c.channel_id,
                title: c.title.clone(),
            })
            .collect();
        views.add_folder.channels = self.channels.clone();
    }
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
            binding,
        });
    }
    Ok(out)
}

pub fn build_file_rows(ws: &SqliteWorkspaceStore, statuses: &[BindingStatus]) -> Vec<FileRow> {
    let mut rows = Vec::new();
    for st in statuses {
        let bs = ws.binding_store(st.binding.binding_id);
        let skipped = bs.list_os_skipped().unwrap_or_default();
        let pending_len = bs.list_pending_jobs().map_or(0, |j| j.len());
        let Ok(files) = bs.list_synced_files() else {
            continue;
        };
        for f in files {
            let status = if skipped.contains(&f.node_id) {
                FileStatusKind::Skipped
            } else if st.sync_in_flight && pending_len > 0 {
                FileStatusKind::Pending(pending_len)
            } else if st.binding.sync_mode == SyncMode::OnDemand && f.msg_id.is_some() {
                FileStatusKind::Cloud
            } else {
                FileStatusKind::Synced
            };
            let local_root = if status == FileStatusKind::Cloud
                && !st.binding.local_root.join(f.rel_path.as_str()).exists()
            {
                PathBuf::new()
            } else {
                st.binding.local_root.clone()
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

pub fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(ft) if ft.is_dir() => dir_size_bytes(&entry.path()),
            Ok(ft) if ft.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

pub fn clear_dir_contents(dir: &Path) -> io::Result<u64> {
    if !dir.exists() {
        return Ok(0);
    }
    let mut removed = 0_u64;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            removed += clear_dir_contents(&path)?;
            let _ = fs::remove_dir(&path);
        } else if ft.is_file() {
            removed += entry.metadata().map_or(0, |m| m.len());
            fs::remove_file(&path)?;
        }
    }
    Ok(removed)
}

pub fn render_screen(
    frame: &mut Frame<'_>,
    state: &AppState,
    views: &mut UiViews,
    theme: &ThemeTokens,
    hits: &mut HitRegistry,
    now: i64,
) {
    let area = frame.area();
    match state.screen {
        ActiveScreen::Onboarding => {
            onboarding::render(frame, area, &views.onboarding, theme, hits);
        }
        ActiveScreen::Files => {
            files::render(frame, area, state, &mut views.files, theme, hits, now);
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
            settings::render(frame, area, state, &mut views.settings, theme, hits);
        }
    }
    if state.show_help {
        let w = area.width.saturating_sub(6).clamp(36, 58);
        let h = area.height.saturating_sub(4).clamp(8, 13);
        let pop = Rect::new(
            area.x + (area.width.saturating_sub(w)) / 2,
            area.y + (area.height.saturating_sub(h)) / 2,
            w,
            h,
        );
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
        frame.render_widget(Clear, pop);
        frame.render_widget(
            Paragraph::new(lines)
                .block(theme.panel_block().title(" Shortcuts "))
                .wrap(Wrap { trim: false }),
            pop,
        );
    }
}

pub fn handle_mouse_event(mouse: MouseEvent, hits: &HitRegistry) -> Option<Action> {
    if !matches!(mouse.kind, MouseEventKind::Down(_)) {
        return None;
    }
    match hits.hit_test(mouse.column, mouse.row)? {
        HitTarget::NavItem(screen) => Some(Action::Navigate(*screen)),
        HitTarget::SettingsItem(cat) => Some(Action::OpenSettings(*cat)),
        HitTarget::Action("add_folder_start") => Some(Action::SubmitAddFolder),
        HitTarget::Action("onboarding_continue") => Some(Action::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        ))),
        _ => None,
    }
}
