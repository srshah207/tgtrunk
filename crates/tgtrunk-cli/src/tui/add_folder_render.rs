//! Form rendering and horizontal input scrolling for the `4B` Add folder sheet.

use std::path::PathBuf;

use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, FrameExt as _, Paragraph, Wrap};
use tgtrunk_model::{DeletePolicy, SyncMode};
use tui_input::Input;

use super::actions::{HitRegistry, HitTarget};
use super::add_folder::{AddFolderState, FIELDS};
use super::state::AppState;
use super::theme::ThemeTokens;
use super::widgets::{render_shell, truncate_text, wrapped_row_count};

fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

fn input_window(input: &Input, vw: usize, focused: bool, fallback: &str) -> String {
    if !focused {
        let s = if input.value().is_empty() {
            fallback
        } else {
            input.value()
        };
        return truncate_text(s, vw);
    }
    let width = vw.saturating_sub(1).max(1);
    let scroll = input.visual_scroll(width);
    let mut vis: Vec<char> = input.value().chars().skip(scroll).take(width).collect();
    vis.insert(
        input.visual_cursor().saturating_sub(scroll).min(vis.len()),
        '▏',
    );
    vis.into_iter().collect()
}

fn sheet_lines<'a>(ui: &'a AddFolderState, t: &ThemeTokens, w: u16) -> (Vec<Line<'a>>, u16) {
    let vw = usize::from(w).saturating_sub(20).max(10);
    let raw = ui.folder_input.value();
    let dir_v = if ui.focused == FIELDS[0] {
        input_window(&ui.folder_input, vw, true, "")
    } else if raw.is_empty() {
        truncate_text(crate::default_folder_placeholder(), vw)
    } else {
        truncate_text(&crate::display_path(&PathBuf::from(raw)), vw)
    };
    let ch_v = if ui.focused == FIELDS[1] && ui.creating_channel {
        let iw = vw.saturating_sub(2).max(4);
        format!("+ {}", input_window(&ui.new_channel_title, iw, true, ""))
    } else if ui.creating_channel {
        let v = ui.new_channel_title.value();
        let label = if v.is_empty() {
            "+ Create new".into()
        } else {
            format!("+ {v}")
        };
        truncate_text(&label, vw)
    } else {
        let title = ui
            .channels
            .get(ui.selected_channel)
            .map_or("+ Create new", |c| c.title.as_str());
        truncate_text(title, vw)
    };
    let sub_v = input_window(
        &ui.subfolder_input,
        vw,
        ui.focused == FIELDS[2],
        "None (root)",
    );
    let on_demand = ui.sync_mode == SyncMode::OnDemand;
    let sync_v = truncate_text(if on_demand { "Browse only" } else { "Two-way" }, vw);
    let del_s = match ui.delete_policy {
        DeletePolicy::KeepRemote => "Keep Telegram",
        DeletePolicy::Mirror => "Delete both",
    };
    let rows = [
        ("Computer folder", dir_v, FIELDS[0]),
        ("Telegram channel", ch_v, FIELDS[1]),
        ("Subfolder", sub_v, FIELDS[2]),
        ("Sync style", sync_v, FIELDS[3]),
        ("On local delete", truncate_text(del_s, vw), FIELDS[4]),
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
            Line::from(vec![
                Span::styled(m, t.accent_style()),
                Span::styled(format!("{lbl:<18}"), t.text_style()),
                Span::styled(val, vs),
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
        lines.push(Line::styled(format!("  {lbl:<20}{n:>6}"), fg(t.sub)));
    }
    lines.push(Line::styled(
        "Nothing changed yet · conflicts keep both copies",
        t.muted_style(),
    ));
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
        let cta_y_offset = wrapped_row_count(&lines[..usize::from(cta_idx)], iw);
        let h = wrapped_row_count(&lines, iw)
            .saturating_add(2 + pad.top + pad.bottom)
            .min(body.height);
        let sheet = Rect::new(body.x, body.y, body.width, h);
        let p = Paragraph::new(lines).block(t.panel_block().title(" Add folder "));
        f.render_widget(p.wrap(Wrap { trim: false }), sheet);
        let by = sheet.y.saturating_add(1 + pad.top + cta_y_offset);
        if by < sheet.bottom() {
            let max_w = sheet.width.saturating_sub(2 + pad.left + pad.right);
            let r = Rect::new(sheet.x + 1 + pad.left, by, 18_u16.min(max_w), 1);
            hits.push(r, HitTarget::Action("add_folder_start"));
        }
        if ui.explorer_open
            && let Some(exp) = &ui.explorer
        {
            let (pw, ph) = (
                body.width.saturating_sub(4).max(30),
                body.height.saturating_sub(2).max(10),
            );
            let pop = Rect::new(
                body.x + (body.width - pw) / 2,
                body.y + (body.height - ph) / 2,
                pw,
                ph,
            );
            f.render_widget(Clear, pop);
            let cols = Layout::vertical([C::Min(6), C::Length(1)]).split(pop);
            f.render_widget_ref(exp.widget(), cols[0]);
            let bar = Paragraph::new(Line::styled(
                "Enter Pick folder · Esc Close",
                t.muted_style(),
            ));
            f.render_widget(bar.style(Style::default().bg(t.chrome)), cols[1]);
        }
    });
}
