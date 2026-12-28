//! `4B` Add folder screen: single-sheet binding form, `ratatui-explorer` picker, and live preview.
#![allow(dead_code)] // Consumed by live TUI loop in Task 11.

use std::path::PathBuf;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, FrameExt as _, Paragraph, Wrap};
use ratatui_explorer::{FileExplorer, FileExplorerBuilder, Input as EInput, Theme as ETheme};
use tgtrunk_model::{ChannelId, DeletePolicy, SyncMode, UiPreferences};
use tui_input::{Input, backend::crossterm::EventHandler};

use super::actions::{Action, HitRegistry, HitTarget};
use super::state::AppState;
use super::theme::ThemeTokens;
use super::widgets::{render_shell, truncate_text, wrapped_row_count};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddFolderField {
    #[default]
    ComputerFolder,
    TelegramChannel,
    Subfolder,
    SyncStyle,
    OnLocalDelete,
    StartSyncing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelOption {
    pub channel_id: ChannelId,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DryRunCounts {
    pub upload: usize,
    pub download: usize,
    pub skipped_over_limit: usize,
    pub cloud: usize,
}

#[derive(Debug)]
pub struct AddFolderState {
    pub focused: AddFolderField,
    pub folder_input: Input,
    pub channels: Vec<ChannelOption>,
    pub selected_channel: usize,
    pub creating_channel: bool,
    pub new_channel_title: Input,
    pub subfolder_input: Input,
    pub sync_mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub preview: DryRunCounts,
    pub explorer_open: bool,
    pub explorer: Option<FileExplorer>,
    pub error: Option<String>,
}

const FIELDS: [AddFolderField; 6] = [
    AddFolderField::ComputerFolder,
    AddFolderField::TelegramChannel,
    AddFolderField::Subfolder,
    AddFolderField::SyncStyle,
    AddFolderField::OnLocalDelete,
    AddFolderField::StartSyncing,
];

impl Default for AddFolderState {
    fn default() -> Self {
        Self::from_preferences(&UiPreferences::default())
    }
}

impl AddFolderState {
    pub fn from_preferences(prefs: &UiPreferences) -> Self {
        Self {
            focused: AddFolderField::ComputerFolder,
            folder_input: Input::default(),
            channels: Vec::new(),
            selected_channel: 0,
            creating_channel: false,
            new_channel_title: Input::default(),
            subfolder_input: Input::default(),
            sync_mode: SyncMode::Mirror,
            delete_policy: prefs.default_delete_policy,
            preview: DryRunCounts::default(),
            explorer_open: false,
            explorer: None,
            error: None,
        }
    }

    pub fn resolved_folder_path(&self) -> PathBuf {
        let raw = self.folder_input.value().trim().trim_matches('"');
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
        crate::expand_home_dir(raw, home.as_deref())
    }

    pub fn can_submit(&self) -> bool {
        let ch_ok = if self.creating_channel {
            !self.new_channel_title.value().trim().is_empty()
        } else {
            self.selected_channel < self.channels.len()
        };
        !self.folder_input.value().trim().is_empty() && ch_ok
    }

    /// Opens the directory-only `ratatui-explorer` picker near the entered folder or home.
    pub fn open_explorer(&mut self, t: &ThemeTokens) {
        let cand = self.resolved_folder_path();
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
        let start = if cand.is_dir() {
            cand
        } else {
            home.or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from("."))
        };
        let hi = Style::default().bg(t.raised).fg(t.accent);
        let theme = ETheme::default()
            .with_block(t.panel_block().title(" Choose folder "))
            .with_style(Style::default().bg(t.surface).fg(t.text))
            .with_dir_style(t.text_style())
            .with_highlight_dir_style(hi.add_modifier(Modifier::BOLD))
            .with_highlight_symbol("▎ ");
        let built = FileExplorerBuilder::default()
            .working_dir(start)
            .filter_map(|f| f.is_dir.then_some(f))
            .theme(theme)
            .build();
        match built {
            Ok(exp) => (self.explorer, self.explorer_open, self.error) = (Some(exp), true, None),
            Err(_) => self.error = Some("Could not open folder picker".into()),
        }
    }

    fn channel_label(&self) -> String {
        if self.creating_channel {
            let v = self.new_channel_title.value();
            return if v.is_empty() {
                "+ Create new".into()
            } else {
                format!("+ {v}")
            };
        }
        self.channels
            .get(self.selected_channel)
            .map_or_else(|| "+ Create new".into(), |c| c.title.clone())
    }
}

fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

fn sheet_lines<'a>(ui: &'a AddFolderState, t: &ThemeTokens, w: u16) -> (Vec<Line<'a>>, u16) {
    let vw = usize::from(w).saturating_sub(20).max(10);
    let raw_dir = ui.folder_input.value();
    let dir_v = if raw_dir.is_empty() {
        crate::default_folder_placeholder().into()
    } else {
        crate::display_path(&PathBuf::from(raw_dir))
    };
    let sub_v = match ui.subfolder_input.value() {
        "" => "None (root)".into(),
        v => v.into(),
    };
    let on_demand = ui.sync_mode == SyncMode::OnDemand;
    let sync_v = if on_demand { "Browse only" } else { "Two-way" };
    let del_v = match ui.delete_policy {
        DeletePolicy::KeepRemote => "Keep Telegram",
        DeletePolicy::Mirror => "Delete both",
    };
    let ch_v = ui.channel_label();
    let rows = [
        ("Computer folder", dir_v, FIELDS[0]),
        ("Telegram channel", ch_v, FIELDS[1]),
        ("Subfolder", sub_v, FIELDS[2]),
        ("Sync style", sync_v.into(), FIELDS[3]),
        ("On local delete", del_v.into(), FIELDS[4]),
    ];
    let mut lines: Vec<Line<'a>> = rows
        .into_iter()
        .map(|(lbl, val, field)| {
            let on = ui.focused == field;
            let vs = if on {
                fg(t.text).bg(t.raised)
            } else {
                fg(t.sub)
            };
            let m = if on { "▎ " } else { "  " };
            let text = truncate_text(&val, vw);
            Line::from(vec![
                Span::styled(m, t.accent_style()),
                Span::styled(format!("{lbl:<18}"), t.text_style()),
                Span::styled(text, vs),
            ])
        })
        .collect();
    lines.push(Line::styled("─".repeat(usize::from(w)), fg(t.hairline)));
    let p = ui.preview;
    let mut counts = vec![
        ("Upload", p.upload),
        ("Download", p.download),
        ("Skipped over 2 GB", p.skipped_over_limit),
    ];
    if on_demand {
        counts.push(("Cloud", p.cloud));
    }
    for (lbl, n) in counts {
        let s = format!("  {lbl:<20}{n:>6}");
        lines.push(Line::styled(s, fg(t.sub)));
    }
    let note = "Nothing changed yet · conflicts keep both copies";
    lines.push(Line::styled(note, t.muted_style()));
    if let Some(err) = &ui.error {
        lines.push(Line::styled(err.as_str(), fg(t.warn)));
    }
    let cta_on = ui.focused == FIELDS[5];
    let cta_s = if cta_on && ui.can_submit() {
        t.primary_button_style()
    } else if ui.can_submit() {
        t.accent_style().add_modifier(Modifier::BOLD)
    } else {
        t.muted_style()
    };
    let cta_idx = u16::try_from(lines.len()).unwrap_or(0);
    let m = if cta_on { "▎ " } else { "  " };
    lines.push(Line::from(vec![
        Span::styled(m, t.accent_style()),
        Span::styled(" Start syncing ", cta_s),
    ]));
    (lines, cta_idx)
}

/// Renders the `4B` single-sheet Add folder form, live 3-row dry-run preview, and optional picker.
pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ui: &AddFolderState,
    t: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    hits.clear();
    let hints: &[(&str, &str)] = if ui.explorer_open {
        &[("Enter", "Pick folder"), ("Esc", "Close picker")]
    } else {
        &[("Tab", "Next"), ("←/→", "Change"), ("Esc", "Back")]
    };
    render_shell(f, area, state, t, hits, hints, |f, body, hits| {
        let pad = t.panel_padding();
        let iw = body.width.saturating_sub(2 + pad.left + pad.right).max(20);
        let (lines, cta_idx) = sheet_lines(ui, t, iw);
        let h = wrapped_row_count(&lines, iw)
            .saturating_add(2 + pad.top + pad.bottom)
            .min(body.height);
        let sheet = Rect::new(body.x, body.y, body.width, h);
        let p = Paragraph::new(lines).block(t.panel_block().title(" Add folder "));
        f.render_widget(p.wrap(Wrap { trim: false }), sheet);
        let by = sheet.y.saturating_add(1 + pad.top + cta_idx);
        if by < sheet.bottom() {
            let r = Rect::new(sheet.x + 1 + pad.left, by, 18, 1);
            hits.push(r, HitTarget::Action("add_folder_start"));
        }
        if ui.explorer_open
            && let Some(exp) = &ui.explorer
        {
            let pw = body.width.saturating_sub(4).max(30);
            let ph = body.height.saturating_sub(2).max(10);
            let x = body.x + (body.width - pw) / 2;
            let y = body.y + (body.height - ph) / 2;
            let pop = Rect::new(x, y, pw, ph);
            f.render_widget(Clear, pop);
            let cols = Layout::vertical([C::Min(6), C::Length(1)]).split(pop);
            f.render_widget_ref(exp.widget(), cols[0]);
            let bar = Line::styled("Enter Pick folder · Esc Close", t.muted_style());
            f.render_widget(
                Paragraph::new(bar).style(Style::default().bg(t.chrome)),
                cols[1],
            );
        }
    });
}

/// Handles keyboard input for `4B` Add folder and the embedded `ratatui-explorer` picker.
pub fn handle_key(key: KeyEvent, ui: &mut AddFolderState, t: &ThemeTokens) -> Option<Action> {
    if ui.explorer_open {
        match key.code {
            KeyCode::Esc => ui.explorer_open = false,
            KeyCode::Enter => {
                if let Some(exp) = &ui.explorer {
                    let p = if exp.current().name == ".." {
                        exp.cwd()
                    } else {
                        &exp.current().path
                    };
                    ui.folder_input = Input::new(crate::display_path(p));
                }
                ui.explorer_open = false;
            }
            _ => {
                if let Some(exp) = &mut ui.explorer {
                    let _ = exp.handle(EInput::from(&Event::Key(key)));
                }
            }
        }
        return None;
    }
    let has_mod = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let bare_s = !has_mod && key.code == KeyCode::Char('s') && ui.can_submit();
    let toggle = !has_mod
        && matches!(
            key.code,
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
        );
    let idx = FIELDS.iter().position(|&f| f == ui.focused).unwrap_or(0);
    match key.code {
        KeyCode::Esc if ui.creating_channel => {
            ui.creating_channel = false;
            ui.new_channel_title.reset();
        }
        KeyCode::Esc => return Some(Action::Back),
        KeyCode::Tab | KeyCode::Down => ui.focused = FIELDS[(idx + 1) % FIELDS.len()],
        KeyCode::BackTab | KeyCode::Up => {
            ui.focused = FIELDS[(idx + FIELDS.len() - 1) % FIELDS.len()]
        }
        _ => match ui.focused {
            AddFolderField::ComputerFolder if key.code == KeyCode::Enter => ui.open_explorer(t),
            AddFolderField::ComputerFolder => {
                let _ = ui.folder_input.handle_event(&Event::Key(key));
            }
            AddFolderField::TelegramChannel
                if !ui.creating_channel && matches!(key.code, KeyCode::Left | KeyCode::Right) =>
            {
                let n = ui.channels.len() + 1;
                let step = if key.code == KeyCode::Right { 1 } else { n - 1 };
                let next = (ui.selected_channel + step) % n;
                ui.creating_channel = next == ui.channels.len();
                if !ui.creating_channel {
                    ui.selected_channel = next;
                }
            }
            AddFolderField::TelegramChannel if ui.creating_channel => {
                let _ = ui.new_channel_title.handle_event(&Event::Key(key));
            }
            AddFolderField::Subfolder => {
                let _ = ui.subfolder_input.handle_event(&Event::Key(key));
            }
            AddFolderField::SyncStyle if toggle => {
                ui.sync_mode = match ui.sync_mode {
                    SyncMode::Mirror => SyncMode::OnDemand,
                    SyncMode::OnDemand => SyncMode::Mirror,
                };
            }
            AddFolderField::OnLocalDelete if toggle => {
                ui.delete_policy = match ui.delete_policy {
                    DeletePolicy::KeepRemote => DeletePolicy::Mirror,
                    DeletePolicy::Mirror => DeletePolicy::KeepRemote,
                };
            }
            AddFolderField::StartSyncing
                if (key.code == KeyCode::Enter || bare_s) && ui.can_submit() =>
            {
                return Some(Action::SubmitAddFolder);
            }
            _ if bare_s => return Some(Action::SubmitAddFolder),
            _ => {}
        },
    }
    None
}
