//! `3A` Folders screen: grouped N:M tree view, inline rules sheet, and remove confirm dialog.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use std::collections::{BTreeMap, HashMap};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use tgtrunk_model::{BindingId, BindingStatus, DeletePolicy, SyncMode};
use tui_confirm_dialog::{ConfirmDialog, ConfirmDialogState};
use tui_tree_widget::{Tree, TreeItem, TreeState};

use super::actions::{Action, HitRegistry};
use super::state::{ActiveScreen, AppState, FolderGroupBy};
use super::theme::ThemeTokens;
use super::widgets::{render_shell, truncate_text};

#[derive(Debug)]
pub struct FoldersViewState {
    pub tree_state: TreeState<String>,
    pub rules_open: bool,
    pub dismissed_counts: HashMap<BindingId, usize>,
    pub confirm_remove: ConfirmDialogState,
    pub pending_remove_binding: Option<BindingId>,
}

impl Default for FoldersViewState {
    fn default() -> Self {
        Self::new()
    }
}

impl FoldersViewState {
    pub fn new() -> Self {
        let msg = "Local files and Telegram messages stay untouched.";
        Self {
            tree_state: TreeState::default(),
            rules_open: false,
            dismissed_counts: HashMap::new(),
            confirm_remove: ConfirmDialogState::new(1, "Remove folder link", msg),
            pending_remove_binding: None,
        }
    }
}

fn rule_label(s: &BindingStatus) -> &'static str {
    match (s.binding.sync_mode, s.binding.delete_policy) {
        (SyncMode::OnDemand, _) => "Browse only",
        (SyncMode::Mirror, DeletePolicy::Mirror) => "Delete both",
        (SyncMode::Mirror, DeletePolicy::KeepRemote) => "Keep Telegram",
    }
}

fn state_label(s: &BindingStatus) -> String {
    if s.binding.paused {
        "Paused".to_owned()
    } else if s.pending_jobs > 0 {
        format!("{} left", s.pending_jobs)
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
            FolderGroupBy::ByFolder => crate::display_path(&s.binding.local_root),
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
                        FolderGroupBy::ByChannel => crate::display_path(&m.binding.local_root),
                    };
                    let name = truncate_text(&child, name_w);
                    let row = format!(
                        "{name:<name_w$} {:<14} {:>8}",
                        rule_label(m),
                        state_label(m)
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
    render_shell(frame, area, state, t, hits, &hints, |f, body, _| {
        let parts = Layout::vertical([
            C::Length(1),
            C::Min(4),
            C::Length(if view.rules_open { 6 } else { 0 }),
        ])
        .split(body);
        let hdr = Layout::horizontal([C::Min(12), C::Length(16)]).split(parts[0]);
        let bold = Style::default().fg(t.text).add_modifier(Modifier::BOLD);
        f.render_widget(Paragraph::new(Line::styled(" Folders", bold)), hdr[0]);
        f.render_widget(
            Paragraph::new(Line::styled(flip, Style::default().fg(t.accent)))
                .alignment(Alignment::Right),
            hdr[1],
        );
        let items = build_tree(
            state,
            state.folder_group_by,
            usize::from(parts[1].width.saturating_sub(4)),
        );
        for item in &items {
            view.tree_state.open(vec![item.identifier().clone()]);
        }
        if let Ok(tree) = Tree::new(&items) {
            let blk = Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(t.hairline));
            let hi = Style::default()
                .bg(t.raised)
                .fg(t.text)
                .add_modifier(Modifier::BOLD);
            f.render_stateful_widget(
                tree.block(blk)
                    .style(Style::default().fg(t.text))
                    .highlight_style(hi),
                parts[1],
                &mut view.tree_state,
            );
        }
        if view.rules_open {
            render_rules(f, parts[2], state, view, t);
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

fn render_rules(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    view: &FoldersViewState,
    t: &ThemeTokens,
) {
    let lines = if let Some(b) = state.bindings.get(state.selected_folder) {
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
            let note = format!(
                "{n} previously removed files stay kept in Telegram  [r] Re-sync dismissed"
            );
            out.push(Line::styled(note, Style::default().fg(t.warn)));
        }
        out
    } else {
        vec![Line::styled("No folder link selected", t.muted_style())]
    };
    frame.render_widget(
        Paragraph::new(lines).block(t.panel_block().title(" Rules ")),
        area,
    );
}

/// Handles keyboard input for `3A` Folders, rules sheet, and binding removal modal.
pub fn handle_key(
    key: KeyEvent,
    state: &mut AppState,
    view: &mut FoldersViewState,
) -> Option<Action> {
    if view.confirm_remove.is_opened() {
        view.confirm_remove.handle(&key);
        return None;
    }
    if view.rules_open {
        return match key.code {
            KeyCode::Esc | KeyCode::Char('e') => {
                view.rules_open = false;
                None
            }
            KeyCode::Char('x') => {
                view.pending_remove_binding = state
                    .bindings
                    .get(state.selected_folder)
                    .map(|b| b.binding.binding_id);
                view.confirm_remove.open();
                None
            }
            _ => None,
        };
    }
    let cur = state.bindings.get(state.selected_folder);
    match key.code {
        KeyCode::Char('g') => Some(Action::ToggleFolderGroupBy),
        KeyCode::Char('e') => {
            view.rules_open = true;
            None
        }
        KeyCode::Char('p') => cur.map(|b| Action::TogglePauseBinding(b.binding.binding_id)),
        KeyCode::Char('o') => cur.map(|b| {
            let _ = open::that_detached(&b.binding.local_root);
            Action::Notice(format!(
                "Opened {}",
                crate::display_path(&b.binding.local_root)
            ))
        }),
        KeyCode::Char('a') => Some(Action::Navigate(ActiveScreen::AddFolder)),
        KeyCode::Up | KeyCode::Char('k') => {
            state.selected_folder = state.selected_folder.saturating_sub(1);
            view.tree_state.key_up();
            None
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.selected_folder =
                (state.selected_folder + 1).min(state.bindings.len().saturating_sub(1));
            view.tree_state.key_down();
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use termprofile::TermProfile;
    use tgtrunk_model::{ChannelId, SyncBinding, UiPreferences};

    use super::*;

    fn mk(
        title: &str,
        root: &str,
        mode: SyncMode,
        policy: DeletePolicy,
        paused: bool,
    ) -> BindingStatus {
        BindingStatus {
            binding: SyncBinding {
                binding_id: BindingId::new(),
                channel_id: ChannelId::new(-1006062023612),
                local_root: PathBuf::from(root),
                remote_prefix: None,
                sync_mode: mode,
                delete_policy: policy,
                paused,
                created_at: 0,
            },
            channel_title: title.to_owned(),
            checkpoint_msg_id: None,
            pending_jobs: 0,
            blocked_deletes: 0,
            index_unavailable: false,
            active_transfers: 0,
            synced_count: 10,
            sync_in_flight: false,
        }
    }

    fn snap(state: &AppState, view: &mut FoldersViewState, w: u16, h: u16) -> String {
        let t = ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor);
        let mut hits = HitRegistry::default();
        let mut term = Terminal::new(TestBackend::new(w, h)).expect("term");
        term.draw(|f| render(f, f.area(), state, view, &t, &mut hits))
            .expect("draw");
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn folders_screen_rules_sheet_flip_and_confirm_modal() {
        let (m, d) = (SyncMode::Mirror, DeletePolicy::KeepRemote);
        let mut state = AppState {
            screen: ActiveScreen::Folders,
            ..AppState::new()
        };
        state.bindings = vec![
            mk("Personal", r"D:\Photos", m, d, false),
            mk("Family", r"D:\Photos", m, DeletePolicy::Mirror, true),
            mk("Archive", r"D:\Archive", SyncMode::OnDemand, d, false),
        ];
        let mut view = FoldersViewState::new();
        for (w, h) in [(80, 24), (120, 36)] {
            let out = snap(&state, &mut view, w, h);
            for s in [
                "Folders",
                "By channel",
                "Keep Telegram",
                "Delete both",
                "Browse only",
                "Paused",
            ] {
                assert!(out.contains(s), "{w}x{h} missing {s}");
            }
            assert!(!out.contains("-1006062023612") && !out.contains('!'));
        }
        let g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE);
        assert!(matches!(
            handle_key(g, &mut state, &mut view),
            Some(Action::ToggleFolderGroupBy)
        ));
        state.folder_group_by = FolderGroupBy::ByChannel;
        assert!(snap(&state, &mut view, 80, 24).contains("By folder"));
        view.dismissed_counts
            .insert(state.bindings[0].binding.binding_id, 4);
        view.rules_open = true;
        assert!(
            snap(&state, &mut view, 120, 36)
                .contains("4 previously removed files stay kept in Telegram")
        );
        view.confirm_remove.open();
        let modal = snap(&state, &mut view, 120, 36);
        assert!(
            modal.contains("Local files and Telegram messages stay untouched")
                && !modal.contains('!')
        );
    }
}
