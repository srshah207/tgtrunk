//! GOAL: Shared elevated `SyncSettingsSheet` modal for live-editing any existing `BindingId`.
//! FLOW: Home/Settings/Inspector/ContextMenu -> `SyncSettingsSheetState` -> `UpdateBinding` intent.
//! INVARIANT: Uses `MacSheet`, `MacButton`, `MacInput`, and `ModalHost`; zero fake dots or raw errors.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tgtrunk_model::{
    BindingId, BindingStatus, BindingUpdate, ChannelId, DeletePolicy, RelPath, SyncMode,
};

use super::mac_controls::{ButtonState, ButtonVariant, MacButton, MacInput};
use super::mac_sheet::{self, ModalChromeHitbox};
use super::os_path;
use super::text_fit::truncate_end;
use super::theme::ThemeTokens;
use super::workspace::leaf_folder_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncSettingsTarget {
    ModeMirror,
    ModeOnDemand,
    EvictNowToggle,
    DeleteKeep,
    DeleteMirror,
    ConfirmDeleteCancel,
    ConfirmDeleteAccept,
    SubfolderInput,
    Cancel,
    Save,
}

#[derive(Debug, Default)]
pub struct SyncSettingsHitMap {
    entries: Vec<(Rect, SyncSettingsTarget)>,
    pub chrome: ModalChromeHitbox,
    pub hovered: Option<SyncSettingsTarget>,
}

impl SyncSettingsHitMap {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.chrome = ModalChromeHitbox::default();
    }
    pub fn push(&mut self, rect: Rect, target: SyncSettingsTarget) {
        if rect.width > 0 && rect.height > 0 {
            self.entries.push((rect, target));
        }
    }
    pub fn hit_test(&self, col: u16, row: u16) -> Option<SyncSettingsTarget> {
        let pos = (col, row).into();
        self.entries
            .iter()
            .rev()
            .find(|(r, _)| r.contains(pos))
            .map(|(_, t)| *t)
    }
    #[cfg(test)]
    pub fn rect_of(&self, target: SyncSettingsTarget) -> Option<Rect> {
        self.entries
            .iter()
            .rev()
            .find(|(_, t)| *t == target)
            .map(|(r, _)| *r)
    }
}

#[derive(Debug)]
pub struct SyncSettingsSheetState {
    pub binding_id: BindingId,
    pub channel_id: ChannelId,
    pub channel_title: String,
    pub folder_leaf: String,
    orig_mode: SyncMode,
    orig_delete: DeletePolicy,
    orig_prefix: String,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub subfolder: String,
    pub evictable_count: usize,
    pub evictable_bytes: u64,
    pub evict_synced_local_now: bool,
    pub confirm_delete_both: bool,
    pub input_focused: bool,
    pub hitmap: SyncSettingsHitMap,
}

impl SyncSettingsSheetState {
    pub fn from_binding_with_evictable(
        status: &BindingStatus,
        evictable_count: usize,
        evictable_bytes: u64,
    ) -> Self {
        let prefix = status
            .binding
            .remote_prefix
            .as_ref()
            .map_or_else(String::new, |p| p.as_str().to_owned());
        Self {
            binding_id: status.binding.binding_id,
            channel_id: status.binding.channel_id,
            channel_title: status.channel_title.clone(),
            folder_leaf: leaf_folder_name(status.binding.local_root.as_deref()),
            orig_mode: status.binding.sync_mode,
            orig_delete: status.binding.delete_policy,
            orig_prefix: prefix.clone(),
            sync_mode: status.binding.sync_mode,
            delete_policy: status.binding.delete_policy,
            subfolder: prefix,
            evictable_count,
            evictable_bytes,
            evict_synced_local_now: false,
            confirm_delete_both: false,
            input_focused: false,
            hitmap: SyncSettingsHitMap::default(),
        }
    }

    pub fn normalized_prefix(&self) -> String {
        os_path::normalize_remote_subfolder(&self.subfolder)
    }

    pub fn is_dirty(&self) -> bool {
        self.sync_mode != self.orig_mode
            || self.delete_policy != self.orig_delete
            || self.normalized_prefix() != self.orig_prefix
            || (self.sync_mode == SyncMode::OnDemand && self.evict_synced_local_now)
    }

    /// Validates live sibling subfolder overlaps on the same channel.
    pub fn conflict_message(&self, bindings: &[BindingStatus]) -> Option<String> {
        let norm = self.normalized_prefix();
        let siblings: Vec<&BindingStatus> = bindings
            .iter()
            .filter(|b| {
                b.binding.channel_id == self.channel_id && b.binding.binding_id != self.binding_id
            })
            .collect();
        if norm.is_empty() && !siblings.is_empty() {
            return Some(format!(
                "! Subfolder name is required when other folders share # {}.",
                self.channel_title
            ));
        }
        if !norm.is_empty() && RelPath::parse(&norm).is_err() {
            return Some("! Enter a valid subfolder name (no leading/invalid chars).".to_owned());
        }
        let lower = norm.to_ascii_lowercase();
        for sib in siblings {
            let ex = sib
                .binding
                .remote_prefix
                .as_ref()
                .map_or("", RelPath::as_str)
                .to_ascii_lowercase();
            let overlaps = ex.is_empty()
                || lower == ex
                || lower.strip_prefix(&ex).is_some_and(|r| r.starts_with('/'))
                || ex.strip_prefix(&lower).is_some_and(|r| r.starts_with('/'));
            if overlaps {
                return Some(format!(
                    "! Subfolder /{norm} is already used in # {}. Pick another name.",
                    self.channel_title
                ));
            }
        }
        None
    }

    pub fn can_save(&self, bindings: &[BindingStatus]) -> bool {
        self.is_dirty() && self.conflict_message(bindings).is_none()
    }

    /// Returns one crisp context-aware `Impact:` line explaining what Saving will do.
    pub fn impact_line(&self, bindings: &[BindingStatus], t: &ThemeTokens) -> (String, Color) {
        if let Some(err) = self.conflict_message(bindings) {
            return (err, t.danger);
        }
        if self.delete_policy != self.orig_delete {
            return if self.delete_policy == DeletePolicy::KeepRemote {
                (
                    "Impact: Future local deletions will stay backed up in Telegram.".to_owned(),
                    t.ok,
                )
            } else {
                (
                    format!(
                        "! Impact: Future local deletions will also delete files from # {}.",
                        self.channel_title
                    ),
                    t.warn,
                )
            };
        }
        if self.sync_mode == SyncMode::OnDemand
            && (self.sync_mode != self.orig_mode || self.evict_synced_local_now)
            && self.evictable_count > 0
        {
            return if self.evict_synced_local_now {
                (
                    format!(
                        "Impact: Frees {} on this device; {} synced files remain in # {} as Cloud-only.",
                        HumanBytes(self.evictable_bytes),
                        self.evictable_count,
                        self.channel_title
                    ),
                    t.accent_hover,
                )
            } else {
                (
                    "Impact: Existing local files stay on disk until you click Free Space."
                        .to_owned(),
                    t.muted,
                )
            };
        }
        if self.sync_mode != self.orig_mode {
            return if self.sync_mode == SyncMode::OnDemand {
                (
                    "Impact: Existing local files stay untouched; new remote files won't auto-download."
                        .to_owned(),
                    t.muted,
                )
            } else {
                (
                    "Impact: Cloud-only files in this folder will start downloading to this device."
                        .to_owned(),
                    t.accent_hover,
                )
            };
        }
        if self.normalized_prefix() != self.orig_prefix {
            return (
                format!(
                    "Impact: Renames virtual folder inside # {} (no files re-uploaded).",
                    self.channel_title
                ),
                t.muted,
            );
        }
        ("No unsaved changes.".to_owned(), t.placeholder)
    }

    pub fn to_update(&self, bindings: &[BindingStatus]) -> Option<BindingUpdate> {
        if !self.can_save(bindings) {
            return None;
        }
        let norm = self.normalized_prefix();
        let remote_prefix = if norm.is_empty() {
            None
        } else {
            Some(RelPath::parse(&norm).ok()?)
        };
        Some(BindingUpdate {
            binding_id: self.binding_id,
            sync_mode: self.sync_mode,
            delete_policy: self.delete_policy,
            remote_prefix,
            evict_synced_local_now: self.sync_mode == SyncMode::OnDemand
                && self.evict_synced_local_now,
        })
    }
}

pub enum SyncSettingsIntent {
    Close,
    Save(BindingUpdate),
}

pub fn handle_key(
    key: KeyEvent,
    sheet: &mut SyncSettingsSheetState,
    bindings: &[BindingStatus],
) -> Option<SyncSettingsIntent> {
    if sheet.confirm_delete_both {
        return match key.code {
            KeyCode::Esc => {
                sheet.confirm_delete_both = false;
                None
            }
            KeyCode::Enter => {
                sheet.delete_policy = DeletePolicy::Mirror;
                sheet.confirm_delete_both = false;
                None
            }
            _ => None,
        };
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => Some(SyncSettingsIntent::Close),
        KeyCode::Tab | KeyCode::BackTab => {
            sheet.input_focused = !sheet.input_focused;
            None
        }
        KeyCode::Enter => sheet.to_update(bindings).map(SyncSettingsIntent::Save),
        KeyCode::Backspace if sheet.input_focused => {
            sheet.subfolder.pop();
            None
        }
        KeyCode::Char(ch) if !ctrl && sheet.input_focused => {
            sheet.subfolder.push(ch);
            None
        }
        _ => None,
    }
}

pub fn handle_mouse(
    mouse: MouseEvent,
    sheet: &mut SyncSettingsSheetState,
    bindings: &[BindingStatus],
) -> Option<SyncSettingsIntent> {
    let target = sheet.hitmap.hit_test(mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Moved => {
            sheet.hitmap.hovered = target;
            None
        }
        MouseEventKind::Down(MouseButton::Left) => match target? {
            SyncSettingsTarget::ModeMirror => {
                sheet.sync_mode = SyncMode::Mirror;
                sheet.evict_synced_local_now = false;
                sheet.input_focused = false;
                None
            }
            SyncSettingsTarget::ModeOnDemand => {
                // Default checked when switching Mirror -> OnDemand with verified synced copies on disk.
                if sheet.sync_mode != SyncMode::OnDemand && sheet.evictable_count > 0 {
                    sheet.evict_synced_local_now = true;
                }
                sheet.sync_mode = SyncMode::OnDemand;
                sheet.input_focused = false;
                None
            }
            SyncSettingsTarget::EvictNowToggle => {
                sheet.evict_synced_local_now = !sheet.evict_synced_local_now;
                sheet.input_focused = false;
                None
            }
            SyncSettingsTarget::DeleteKeep => {
                sheet.delete_policy = DeletePolicy::KeepRemote;
                sheet.confirm_delete_both = false;
                sheet.input_focused = false;
                None
            }
            SyncSettingsTarget::DeleteMirror => {
                if sheet.delete_policy == DeletePolicy::KeepRemote {
                    sheet.confirm_delete_both = true;
                }
                sheet.input_focused = false;
                None
            }
            SyncSettingsTarget::ConfirmDeleteCancel => {
                sheet.confirm_delete_both = false;
                None
            }
            SyncSettingsTarget::ConfirmDeleteAccept => {
                sheet.delete_policy = DeletePolicy::Mirror;
                sheet.confirm_delete_both = false;
                None
            }
            SyncSettingsTarget::SubfolderInput => {
                sheet.input_focused = true;
                None
            }
            SyncSettingsTarget::Cancel => Some(SyncSettingsIntent::Close),
            SyncSettingsTarget::Save => sheet.to_update(bindings).map(SyncSettingsIntent::Save),
        },
        _ => None,
    }
}

pub fn render(
    f: &mut Frame<'_>,
    bounds: Rect,
    sheet: &mut SyncSettingsSheetState,
    bindings: &[BindingStatus],
    close_hovered: bool,
    t: &ThemeTokens,
) -> ModalChromeHitbox {
    sheet.hitmap.clear();
    let show_evict = sheet.sync_mode == SyncMode::OnDemand && sheet.evictable_count > 0;
    let w = bounds.width.saturating_sub(4).clamp(44, 78);
    let h = bounds
        .height
        .saturating_sub(2)
        .clamp(18, if show_evict { 24 } else { 22 });
    let rect = mac_sheet::centered_rect(bounds, w, h);
    let title = format!(
        "Sync settings — {} → # {}",
        sheet.folder_leaf, sheet.channel_title
    );
    let (inner, mut chrome) = mac_sheet::render_chrome(f, rect, bounds, t, &title, close_hovered);
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(2),
        C::Length(2),
        C::Length(if show_evict { 2 } else { 0 }),
        C::Length(1),
        C::Length(2),
        C::Length(2),
        C::Length(1),
        C::Length(3),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Min(0),
    ])
    .split(inner);

    section_hdr(f, rows[0], "HOW FILES ARE STORED", t);
    radio_row(
        f,
        rows[1],
        sheet.sync_mode == SyncMode::Mirror,
        "Keep on this device & Telegram",
        "Full copies stay on your computer for offline access; two-way.",
        SyncSettingsTarget::ModeMirror,
        sheet,
        t,
    );
    radio_row(
        f,
        rows[2],
        sheet.sync_mode == SyncMode::OnDemand,
        "Keep in Telegram only (save disk space)",
        "Files live in Telegram and download only when you open them.",
        SyncSettingsTarget::ModeOnDemand,
        sheet,
        t,
    );
    if show_evict {
        let chk = if sheet.evict_synced_local_now {
            "[✓]"
        } else {
            "[ ]"
        };
        let line1 = format!(
            "  {chk} Remove local copies of synced files now (frees {} · {} files)",
            HumanBytes(sheet.evictable_bytes),
            sheet.evictable_count
        );
        let ev_rows = Layout::vertical([C::Length(1), C::Length(1)]).split(rows[3]);
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(&line1, usize::from(ev_rows[0].width)),
                Style::default()
                    .fg(t.text)
                    .bg(t.sheet_bg)
                    .add_modifier(Modifier::BOLD),
            )),
            ev_rows[0],
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(
                    "      Unsynced, uploading, or >2 GB files always stay safe on this device.",
                    usize::from(ev_rows[1].width),
                ),
                Style::default().fg(t.muted).bg(t.sheet_bg),
            )),
            ev_rows[1],
        );
        sheet
            .hitmap
            .push(rows[3], SyncSettingsTarget::EvictNowToggle);
    }
    section_hdr(f, rows[4], "WHEN YOU DELETE A FILE LOCALLY", t);
    radio_row(
        f,
        rows[5],
        sheet.delete_policy == DeletePolicy::KeepRemote,
        "Keep backup in Telegram  (Recommended)",
        "Deleting locally leaves the copy safe in your Telegram channel.",
        SyncSettingsTarget::DeleteKeep,
        sheet,
        t,
    );
    radio_row(
        f,
        rows[6],
        sheet.delete_policy == DeletePolicy::Mirror,
        "Delete from both places",
        "Deleting locally also removes it from Telegram. Cannot undo.",
        SyncSettingsTarget::DeleteMirror,
        sheet,
        t,
    );
    section_hdr(f, rows[7], "SUBFOLDER INSIDE CHANNEL", t);
    let invalid = sheet.conflict_message(bindings).is_some();
    MacInput::render_box(
        f,
        rows[8],
        &sheet.subfolder,
        "Leave blank to use channel root",
        sheet.input_focused,
        invalid,
        t.sheet_bg,
        t,
    );
    sheet
        .hitmap
        .push(rows[8], SyncSettingsTarget::SubfolderInput);
    let (impact, impact_fg) = sheet.impact_line(bindings, t);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(&impact, usize::from(rows[9].width)),
            Style::default().fg(impact_fg).bg(t.sheet_bg),
        )),
        rows[9],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[10].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        rows[10],
    );
    let cancel_w = MacButton::width("Cancel", ButtonVariant::Secondary);
    let can_save = sheet.can_save(bindings);
    let save_v = if can_save {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Disabled
    };
    let save_w = MacButton::width("Save Changes", save_v);
    let foot =
        Layout::horizontal([C::Length(cancel_w), C::Min(2), C::Length(save_w)]).split(rows[11]);
    MacButton::render_frame(
        f,
        foot[0],
        "Cancel",
        ButtonVariant::Secondary,
        if sheet.hitmap.hovered == Some(SyncSettingsTarget::Cancel) {
            ButtonState::Hovered
        } else {
            ButtonState::Normal
        },
        t.sheet_bg,
        t,
    );
    MacButton::render_frame(
        f,
        foot[2],
        "Save Changes",
        save_v,
        if can_save && sheet.hitmap.hovered == Some(SyncSettingsTarget::Save) {
            ButtonState::Hovered
        } else {
            ButtonState::Normal
        },
        t.sheet_bg,
        t,
    );
    chrome.cancel_btn = foot[0];
    sheet.hitmap.chrome = chrome;
    sheet.hitmap.push(foot[0], SyncSettingsTarget::Cancel);
    sheet.hitmap.push(foot[2], SyncSettingsTarget::Save);
    if sheet.confirm_delete_both {
        sheet.hitmap.clear();
        let (cc, cancel_r, accept_r) = render_delete_both_confirm(f, bounds, close_hovered, t);
        sheet.hitmap.chrome = cc;
        sheet
            .hitmap
            .push(cancel_r, SyncSettingsTarget::ConfirmDeleteCancel);
        sheet
            .hitmap
            .push(accept_r, SyncSettingsTarget::ConfirmDeleteAccept);
        return cc;
    }
    chrome
}

/// Shared Apple Sequoia confirmation sheet before switching `Keep backup in Telegram` to `Delete from both places`.
pub fn render_delete_both_confirm(
    f: &mut Frame<'_>,
    bounds: Rect,
    close_hovered: bool,
    t: &ThemeTokens,
) -> (ModalChromeHitbox, Rect, Rect) {
    let w = bounds.width.saturating_sub(6).clamp(42, 60);
    let rect = mac_sheet::centered_rect(bounds, w, 10);
    let (inner, mut chrome) = mac_sheet::render_chrome(
        f,
        rect,
        bounds,
        t,
        "Delete from both places?",
        close_hovered,
    );
    let rows = Layout::vertical([
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Length(1),
        C::Min(0),
        C::Length(1),
    ])
    .split(inner);
    f.render_widget(
        Paragraph::new(Line::styled(
            "Deleting a file on this computer will also delete it",
            Style::default().fg(t.text).bg(t.sheet_bg),
        )),
        rows[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "from your private Telegram channel.",
            Style::default().fg(t.text).bg(t.sheet_bg),
        )),
        rows[1],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "You cannot undo a Telegram deletion.",
            Style::default().fg(t.danger).bg(t.sheet_bg),
        )),
        rows[3],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[4].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        rows[4],
    );
    let cancel_w = MacButton::width("Cancel", ButtonVariant::Secondary);
    let accept_w = MacButton::width("Enable Delete Both", ButtonVariant::Destructive);
    let foot =
        Layout::horizontal([C::Length(cancel_w), C::Min(2), C::Length(accept_w)]).split(rows[6]);
    MacButton::render_frame(
        f,
        foot[0],
        "Cancel",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    MacButton::render_frame(
        f,
        foot[2],
        "Enable Delete Both",
        ButtonVariant::Destructive,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    chrome.cancel_btn = foot[0];
    (chrome, foot[0], foot[2])
}

fn section_hdr(f: &mut Frame<'_>, area: Rect, label: &str, t: &ThemeTokens) {
    f.render_widget(
        Paragraph::new(Line::styled(
            label,
            Style::default()
                .fg(t.muted)
                .bg(t.sheet_bg)
                .add_modifier(Modifier::BOLD),
        )),
        area,
    );
}

#[allow(clippy::too_many_arguments)]
fn radio_row(
    f: &mut Frame<'_>,
    area: Rect,
    selected: bool,
    title: &str,
    subtitle: &str,
    target: SyncSettingsTarget,
    sheet: &mut SyncSettingsSheetState,
    t: &ThemeTokens,
) {
    let bg = if selected {
        t.active_pill_bg
    } else if sheet.hitmap.hovered == Some(target) {
        t.pressed_bg
    } else {
        t.sheet_bg
    };
    let dot = if selected { "⬤" } else { "◯" };
    let dot_fg = if selected { t.focus_ring } else { t.muted };
    let rows = Layout::vertical([C::Length(1), C::Length(1)]).split(area);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!(" {dot} "), Style::default().fg(dot_fg).bg(bg)),
            Span::styled(
                truncate_end(title, usize::from(rows[0].width.saturating_sub(4))),
                Style::default()
                    .fg(t.text)
                    .bg(bg)
                    .add_modifier(if selected {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
        ]))
        .style(Style::default().bg(bg)),
        rows[0],
    );
    if rows.len() > 1 {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(&format!("   {subtitle}"), usize::from(rows[1].width)),
                Style::default().fg(t.muted).bg(bg),
            ))
            .style(Style::default().bg(bg)),
            rows[1],
        );
    }
    sheet.hitmap.push(area, target);
}
