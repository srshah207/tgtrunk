//! GOAL: Full-height macOS Setup/App window shell (`>= 96` cols sidebar, `< 96` topbar fallback).
//! FLOW: `render_onboarding_shell` -> Paints chrome/hairline/stage/keycaps -> Returns body `Rect`.
//! INVARIANT: Covers 100% of `area` with zero outer margins and returns exact close-dot hit area.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use termprofile::TermProfile;

use super::brand;
use super::theme::ThemeTokens;
use super::widgets::render_fullscreen_window_shell;

pub const WIDE_SIDEBAR_BREAKPOINT: u16 = 96;
const SIDEBAR_WIDTH: u16 = 24;
const TRAFFIC_RED: Color = Color::Rgb(0xFF, 0x5F, 0x56);
const TRAFFIC_AMBER: Color = Color::Rgb(0xFF, 0xBD, 0x2E);
const TRAFFIC_GREEN: Color = Color::Rgb(0x27, 0xC9, 0x3F);

/// Renders the Onboarding window shell and returns `(body_rect, close_dot_hit_rect)`.
pub fn render_onboarding_shell(
    f: &mut Frame<'_>,
    area: Rect,
    step: u8,
    t: &ThemeTokens,
    hints: &[(&str, &str)],
) -> (Rect, Rect) {
    if area.width < WIDE_SIDEBAR_BREAKPOINT {
        let close_dot = Rect::new(area.x.saturating_add(1), area.y, 2, 1);
        let (left, right) = build_compact_topbar(step, area.width < 76, t);
        let body = render_fullscreen_window_shell(f, area, t, left, right, hints);
        return (body, close_dot);
    }

    // FLOW: [1/3] Full-height 24-col `#1B1B1E` sidebar | `│` hairline | `#232326` stage.
    let cols = Layout::horizontal([C::Length(SIDEBAR_WIDTH), C::Length(1), C::Min(20)]).split(area);
    let close_dot = Rect::new(cols[0].x.saturating_add(1), cols[0].y, 2, 1);
    render_setup_sidebar(f, cols[0], step, t);

    let div_bg = Style::default().fg(t.divider).bg(t.surface);
    for y in cols[1].top()..cols[1].bottom() {
        f.render_widget(
            Paragraph::new(Line::styled("│", div_bg)),
            Rect::new(cols[1].x, y, 1, 1),
        );
    }

    // FLOW: [2/3] Right stage (`#232326`) + bottom `─` divider + `#1B1B1E` keycap bar.
    let stage_rows = Layout::vertical([C::Min(4), C::Length(1), C::Length(1)]).split(cols[2]);
    f.render_widget(
        Block::default().style(Style::default().bg(t.surface).fg(t.text)),
        stage_rows[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(stage_rows[1].width)),
            Style::default().fg(t.divider).bg(t.surface),
        )),
        stage_rows[1],
    );

    // FLOW: [3/3] Keycap bar pinned cleanly at bottom of the stage.
    render_stage_keycaps(f, stage_rows[2], hints, t);
    (stage_rows[0], close_dot)
}

fn render_setup_sidebar(f: &mut Frame<'_>, area: Rect, step: u8, t: &ThemeTokens) {
    let chrome = Style::default().bg(t.chrome).fg(t.text);
    f.render_widget(Block::default().style(chrome), area);
    let no_color = matches!(t.color_profile, TermProfile::NoColor | TermProfile::NoTty);
    let dot = |c: Color| {
        if no_color {
            Style::default()
        } else {
            Style::default().fg(c)
        }
    };
    let rows = Layout::vertical([
        C::Length(1), // traffic lights
        C::Length(1), // gap
        C::Length(1), // brand lockup
        C::Length(2), // gap
        C::Length(1), // SETUP label
        C::Length(1), // step 1
        C::Length(1), // step 2
        C::Length(1), // step 3
        C::Min(1),    // spacer
        C::Length(1), // Local only · $0
        C::Length(1), // Keys stay on device
    ])
    .split(area);

    let pad = |r: Rect, left: u16| {
        Rect::new(
            r.x.saturating_add(left),
            r.y,
            r.width.saturating_sub(left + 1),
            1,
        )
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("●", dot(TRAFFIC_RED)),
            Span::raw(" "),
            Span::styled("●", dot(TRAFFIC_AMBER)),
            Span::raw(" "),
            Span::styled("●", dot(TRAFFIC_GREEN)),
        ])),
        pad(rows[0], 1),
    );
    f.render_widget(
        Paragraph::new(Line::from(brand::lockup_spans(t))),
        pad(rows[2], 3),
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "SETUP",
            Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
        )),
        pad(rows[4], 3),
    );

    let mut step_line = |n: u8, name: &str, r: Rect| {
        let active = n == step;
        let done = n < step;
        let bg = if active { t.active_pill_bg } else { t.chrome };
        let (glyph, g_fg, txt_fg) = if active {
            ("●", t.focus_ring, t.text)
        } else if done {
            ("✓", t.ok, t.sub)
        } else {
            ("○", t.disabled_fg, t.muted)
        };
        let row = Rect::new(r.x.saturating_add(1), r.y, r.width.saturating_sub(2), 1);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!("  {glyph} "), Style::default().fg(g_fg).bg(bg)),
                Span::styled(
                    format!("{n}. {name}"),
                    Style::default().fg(txt_fg).bg(bg).add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
            ]))
            .style(Style::default().bg(bg)),
            row,
        );
    };
    step_line(1, "Connect", rows[5]);
    step_line(2, "Sign In", rows[6]);
    step_line(3, "First Sync", rows[7]);

    f.render_widget(
        Paragraph::new(Line::styled("Local only · $0", Style::default().fg(t.sub))),
        pad(rows[9], 3),
    );
    f.render_widget(
        Paragraph::new(Line::styled("Keys stay on device", t.muted_style())),
        pad(rows[10], 3),
    );
}

fn render_stage_keycaps(f: &mut Frame<'_>, area: Rect, hints: &[(&str, &str)], t: &ThemeTokens) {
    f.render_widget(
        Block::default().style(Style::default().bg(t.chrome).fg(t.text)),
        area,
    );
    let mut spans = Vec::with_capacity(hints.len() * 4);
    for (idx, (key, lbl)) in hints.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(
            format!(" {key} "),
            Style::default()
                .bg(t.keycap_bg)
                .fg(t.text)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!(" {lbl}"), t.muted_style()));
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
        area,
    );
}

fn build_compact_topbar(step: u8, narrow: bool, t: &ThemeTokens) -> (Line<'static>, Line<'static>) {
    let no_color = matches!(t.color_profile, TermProfile::NoColor | TermProfile::NoTty);
    let dot = |c: Color| {
        if no_color {
            Style::default()
        } else {
            Style::default().fg(c)
        }
    };
    let mut left_spans = vec![
        Span::styled("●", dot(TRAFFIC_RED)),
        Span::raw(" "),
        Span::styled("●", dot(TRAFFIC_AMBER)),
        Span::raw(" "),
        Span::styled("●", dot(TRAFFIC_GREEN)),
        Span::raw("  "),
    ];
    left_spans.extend(brand::lockup_spans(t));

    let pill = |n: u8, name: &str| match n.cmp(&step) {
        std::cmp::Ordering::Equal => Span::styled(
            format!(" {n}. {name} "),
            Style::default()
                .bg(t.btn_bg)
                .fg(t.btn_fg)
                .add_modifier(Modifier::BOLD),
        ),
        std::cmp::Ordering::Less => Span::styled(format!("✓ {name}"), Style::default().fg(t.ok)),
        std::cmp::Ordering::Greater => {
            Span::styled(format!("{n}. {name}"), Style::default().fg(t.disabled_fg))
        }
    };
    let right = if narrow {
        let name = match step {
            2 => "Sign In",
            3 => "First Sync",
            _ => "Connect",
        };
        Line::from(vec![pill(step, name)])
    } else {
        Line::from(vec![
            pill(1, "Connect"),
            Span::styled(" › ", t.muted_style()),
            pill(2, "Sign In"),
            Span::styled(" › ", t.muted_style()),
            pill(3, "First Sync"),
        ])
    };
    (Line::from(left_spans), right)
}
