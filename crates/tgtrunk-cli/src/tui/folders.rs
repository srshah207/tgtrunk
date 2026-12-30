//! `3A` Folders screen: grouped N:M tree view, inline rules sheet, and remove confirm dialog.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::{self, Receiver};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use tgtrunk_model::{BindingId, BindingStatus, DeletePolicy, SyncMode};
use tui_confirm_dialog::{ConfirmDialog, ConfirmDialogState, Listener};
use tui_tree_widget::{Tree, TreeItem, TreeState};

use super::actions::{Action, HitRegistry};
use super::state::{ActiveScreen, AppState, FolderGroupBy};
use super::theme::ThemeTokens;
use super::widgets::{render_shell, truncate_text, wrapped_row_count};

#[derive(Debug)]
pub struct FoldersViewState {
    pub tree_state: TreeState<String>,
    pub rules_open: bool,
    pub dismissed_counts: HashMap<BindingId, usize>,
    opened_defaults: HashSet<String>,
    pub confirm_remove: ConfirmDialogState,
    confirm_rx: Receiver<Listener>,
    pub pending_remove_binding: Option<BindingId>,
}

impl Default for FoldersViewState {
    fn default() -> Self {
        Self::new()
    }
}

impl FoldersViewState {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let mut confirm = ConfirmDialogState::new(
            1,
            "Remove folder link",
            "Local files and Telegram messages stay untouched.",
        );
        confirm.with_listener(Some(tx));
        Self {
            tree_state: TreeState::default(),
            rules_open: false,
            dismissed_counts: HashMap::new(),
            opened_defaults: HashSet::new(),
            confirm_remove: confirm,
            confirm_rx: rx,
            pending_remove_binding: None,
        }
    }

    /// Resolves the active leaf `BindingId` directly from tree selection (returns `None` on headers).
    pub fn selected_binding_id(&self, state: &AppState) -> Option<BindingId> {
        let leaf = self.tree_state.selected().last()?;
        if leaf.starts_with("group:") {
            return None;
        }
        state
            .bindings
            .iter()
            .find(|b| b.binding.binding_id.to_string() == *leaf)
            .map(|b| b.binding.binding_id)
    }
}

fn rule_label(s: &BindingStatus) -> &'static str {
    match (s.binding.sync_mode, s.binding.delete_policy) {
        (SyncMode::OnDemand, _) => "Browse only",
        (SyncMode::Mirror, DeletePolicy::Mirror) => "Delete both",
        (SyncMode::Mirror, DeletePolicy::KeepRemote) => "Keep Telegram",
    }
}

fn state_label(state: &AppState, s: &BindingStatus) -> String {
    let pending = state.file_index.binding_stats(s).pending_items;
    if s.binding.paused {
        "Paused".to_owned()
    } else if pending > 0 {
        format!("{pending} left")
    } else if s.binding.sync_mode == SyncMode::OnDemand {
        "Cloud".to_owned()
    } else {
        "Synced".to_owned()
    }
}

fn build_tree(state: &AppState, by: FolderGroupBy, width: usize) -> Vec<TreeItem<'static, String>> {
    let name_w = width.saturating_sub(28).max(12);
    let mut groups: BTreeMap<String, Vec<&BindingStatus>> = BTreeMap::new();
    for s in &state.bindings {
        let key = match by {
            FolderGroupBy::ByFolder => crate::display_binding_root(s.binding.local_root.as_deref()),
            FolderGroupBy::ByChannel => s.channel_title.clone(),
        };
        groups.entry(key).or_default().push(s);
    }
    groups
        .into_iter()
        .map(|(label, members)| {
            let children: Vec<_> = members
                .into_iter()
                .map(|m| {
                    let child = match by {
                        FolderGroupBy::ByFolder => m.channel_title.clone(),
                        FolderGroupBy::ByChannel => {
                            crate::display_binding_root(m.binding.local_root.as_deref())
                        }
                    };
                    let name = truncate_text(&child, name_w);
                    let row = format!(
                        "{name:<name_w$} {:<14} {:>8}",
                        rule_label(m),
                        state_label(state, m)
                    );
                    TreeItem::new_leaf(m.binding.binding_id.to_string(), row)
                })
                .collect();
            let header = format!("{label} ({})", children.len());
            let id = format!("group:{label}");
            TreeItem::new(id.clone(), header, children)
                .unwrap_or_else(|_| TreeItem::new_leaf(id, label))
        })
        .collect()
}

/// Renders the `3A` Folders screen with `tui-tree-widget`, rules sheet, and confirm modal.
pub fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    view: &mut FoldersViewState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    hits.clear();
    let hints = [
        ("g", "Group"),
        ("e", "Rules"),
        ("p", "Pause"),
        ("o", "Open"),
        ("a", "Add"),
    ];
    let flip = match state.folder_group_by {
        FolderGroupBy::ByFolder => "[g] By channel",
        FolderGroupBy::ByChannel => "[g] By folder",
    };
    let active_id = view.selected_binding_id(state);
    let pad = t.panel_padding();

    render_shell(frame, area, state, t, hits, &hints, |f, body, _| {
        let sheet_lines = view
            .rules_open
            .then(|| rules_lines(state, view, active_id, t));
        let inner_w = body.width.saturating_sub(2 + pad.left + pad.right).max(1);
        let sheet_h = sheet_lines.as_deref().map_or(0, |lines| {
            wrapped_row_count(lines, inner_w)
                .saturating_add(2)
                .saturating_add(pad.top)
                .saturating_add(pad.bottom)
                .min(body.height.saturating_sub(5))
        });
        let parts = Layout::vertical([C::Length(1), C::Min(4), C::Length(sheet_h)]).split(body);
        let hdr = Layout::horizontal([C::Min(12), C::Length(16)]).split(parts[0]);
        let bold = Style::default().fg(t.text).add_modifier(Modifier::BOLD);
        f.render_widget(Paragraph::new(Line::styled(" Folders", bold)), hdr[0]);
        let flip_p = Paragraph::new(Line::styled(flip, Style::default().fg(t.accent)))
            .alignment(Alignment::Right);
        f.render_widget(flip_p, hdr[1]);

        let row_w = usize::from(parts[1].width.saturating_sub(4));
        let items = build_tree(state, state.folder_group_by, row_w);
        for item in &items {
            let id = item.identifier();
            if view.opened_defaults.insert(id.clone()) {
                view.tree_state.open(vec![id.clone()]);
            }
        }
        if let Ok(tree) = Tree::new(&items) {
            let blk = Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(t.hairline));
            let hi = Style::default()
                .bg(t.raised)
                .fg(t.text)
                .add_modifier(Modifier::BOLD);
            let w = tree
                .block(blk)
                .style(Style::default().fg(t.text))
                .highlight_style(hi);
            f.render_stateful_widget(w, parts[1], &mut view.tree_state);
        }
        if let Some(lines) = sheet_lines {
            f.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .block(t.panel_block().title(" Rules ")),
                parts[2],
            );
        }
    });

    if view.confirm_remove.is_opened() {
        let dialog = ConfirmDialog::default()
            .bg(t.surface)
            .borders(Borders::ALL)
            .border_type(t.border_type)
            .border_style(Style::default().fg(t.border_strong))
            .text_style(Style::default().fg(t.text))
            .button_style(Style::default().fg(t.sub))
            .selected_button_style(t.primary_button_style());
        frame.render_stateful_widget(dialog, area, &mut view.confirm_remove);
    }
}

fn rules_lines<'a>(
    state: &'a AppState,
    view: &FoldersViewState,
    active_id: Option<BindingId>,
    t: &ThemeTokens,
) -> Vec<Line<'a>> {
    let found = active_id.and_then(|id| state.bindings.iter().find(|b| b.binding.binding_id == id));
    if let Some(b) = found {
        let mode = if b.binding.sync_mode == SyncMode::Mirror {
            "Two-way"
        } else {
            "Browse only"
        };
        let pol = if b.binding.delete_policy == DeletePolicy::KeepRemote {
            "Keep Telegram"
        } else {
            "Delete both"
        };
        let n = view
            .dismissed_counts
            .get(&b.binding.binding_id)
            .copied()
            .unwrap_or(0);
        let mut out = vec![
            Line::from(vec![
                Span::styled(
                    format!("{}   ", b.channel_title),
                    Style::default().fg(t.text),
                ),
                Span::styled(format!("Mode: {mode}   "), Style::default().fg(t.accent)),
                Span::styled(format!("On delete: {pol}"), Style::default().fg(t.sub)),
            ]),
            Line::styled(
                "[m] Toggle mode   [d] Toggle delete rule   [x] Remove link",
                t.muted_style(),
            ),
        ];
        if n > 0 {
            out.push(Line::styled(
                format!("{n} previously removed files stay kept in Telegram"),
                Style::default().fg(t.warn),
            ));
            out.push(Line::styled(
                "[r] Re-sync dismissed",
                Style::default().fg(t.accent),
            ));
        }
        out
    } else {
        vec![Line::styled("Select a folder link row", t.muted_style())]
    }
}

/// Handles keyboard input for `3A` Folders, rules sheet, and binding removal modal.
pub fn handle_key(
    key: KeyEvent,
    state: &mut AppState,
    view: &mut FoldersViewState,
) -> Option<Action> {
    if view.confirm_remove.is_opened() {
        view.confirm_remove.handle(&key);
        return match view.confirm_rx.try_recv() {
            Ok((_, Some(true))) => view
                .pending_remove_binding
                .take()
                .map(Action::ConfirmRemoveBinding),
            Ok((_, Some(false) | None)) => {
                view.pending_remove_binding = None;
                None
            }
            Err(_) => None,
        };
    }
    let active_id = view.selected_binding_id(state);
    if view.rules_open {
        return match key.code {
            KeyCode::Esc | KeyCode::Char('e') => {
                view.rules_open = false;
                None
            }
            KeyCode::Char('m') => active_id.map(Action::ToggleBindingSyncMode),
            KeyCode::Char('d') => active_id.map(Action::ToggleBindingDeletePolicy),
            KeyCode::Char('r') => active_id
                .filter(|id| view.dismissed_counts.get(id).copied().unwrap_or(0) > 0)
                .map(Action::ClearDismissedNodes),
            KeyCode::Char('x') => {
                if let Some(id) = active_id {
                    view.pending_remove_binding = Some(id);
                    view.confirm_remove.open();
                }
                None
            }
            _ => None,
        };
    }
    match key.code {
        KeyCode::Char('g') => Some(Action::ToggleFolderGroupBy),
        KeyCode::Char('e') => {
            if active_id.is_some() {
                view.rules_open = true;
            }
            None
        }
        KeyCode::Char('p') => active_id.map(Action::TogglePauseBinding),
        KeyCode::Char('o') => {
            let b = state
                .bindings
                .iter()
                .find(|b| Some(b.binding.binding_id) == active_id)?;
            Some(Action::OpenExternal(crate::display_binding_root(
                b.binding.local_root.as_deref(),
            )))
        }
        KeyCode::Char('a') => Some(Action::Navigate(ActiveScreen::AddFolder)),
        KeyCode::Up | KeyCode::Char('k') => {
            view.tree_state.key_up();
            None
        }
        KeyCode::Down | KeyCode::Char('j') => {
            view.tree_state.key_down();
            None
        }
        _ => None,
    }
}
