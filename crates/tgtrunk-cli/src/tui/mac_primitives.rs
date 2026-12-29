//! GOAL: Shared macOS-style input and modal primitives eliminating corner bleed and duplicated chrome.
//! FLOW: Widgets call `render_mac_input` / `render_mac_sheet_frame` -> Theme tokens applied uniformly.
//! INVARIANT: Border corner cells ALWAYS keep `parent_bg` (surface or `sheet_bg`); only inner uses `t.input_bg`.

use rat_widget::shadow::{Shadow, ShadowDirection};
use rat_widget::text_input::{TextInput, TextInputState};
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use termprofile::TermProfile;

use super::theme::ThemeTokens;
use super::widgets::truncate_text;

/// Renders a rounded macOS input box on `t.surface` with zero corner bleed and calm placeholder.
pub fn render_mac_input(
    f: &mut Frame<'_>,
    area: Rect,
    state: &mut TextInputState,
    masked: bool,
    invalid: bool,
    placeholder: &str,
    t: &ThemeTokens,
) {
    render_mac_input_on(f, area, state, masked, invalid, placeholder, t.surface, t);
}

/// Renders a rounded macOS input box whose border corners match `parent_bg` (e.g. `t.sheet_bg`).
#[allow(clippy::too_many_arguments)]
pub fn render_mac_input_on(
    f: &mut Frame<'_>,
    area: Rect,
    state: &mut TextInputState,
    masked: bool,
    invalid: bool,
    placeholder: &str,
    parent_bg: ratatui::style::Color,
    t: &ThemeTokens,
) {
    let focused = state.focus.get();
    let border = if focused {
        t.focus_ring
    } else if invalid {
        t.danger
    } else {
        t.hairline
    };
    // GOTCHA: Painting `Block::style` with `input_bg` bleeds dark rectangles into rounded corners.
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border).bg(parent_bg))
        .style(Style::default().bg(parent_bg));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        state.area = area;
        state.inner = inner;
        return;
    }

    // Paint ONLY the interior rectangle with recessed `input_bg`, leaving rounded border corners clean.
    f.render_widget(
        Block::default().style(Style::default().bg(t.input_bg)),
        inner,
    );
    let pad = u16::from(inner.width >= 4);
    let text_rect = Rect::new(
        inner.x.saturating_add(pad),
        inner.y,
        inner.width.saturating_sub(pad * 2),
        inner.height,
    );
    let mut input = TextInput::new()
        .style(Style::default().fg(t.text).bg(t.input_bg))
        .focus_style(Style::default().fg(t.text).bg(t.input_bg))
        .select_style(Style::default().fg(t.btn_fg).bg(t.btn_bg));
    if masked {
        input = input.passwd();
    }
    f.render_stateful_widget(input, text_rect, state);

    // Show calm placeholder strictly when empty; cursor stays at text_rect.x when focused.
    if state.text().is_empty() && !placeholder.is_empty() {
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_text(placeholder, usize::from(text_rect.width)),
                Style::default().fg(t.placeholder).bg(t.input_bg),
            )),
            text_rect,
        );
    }
    // Keep outer box bounds on `state.area` for accurate flush-grid assertions and mouse clicks.
    state.area = area;
}

/// Dims cells outside `modal` so elevated floating sheets separate cleanly over full-screen windows.
pub fn dim_backdrop(f: &mut Frame<'_>, bounds: Rect, modal: Rect) {
    let buf = f.buffer_mut();
    for y in bounds.top()..bounds.bottom() {
        for x in bounds.left()..bounds.right() {
            if modal.contains((x, y).into()) {
                continue;
            }
            let cell = &mut buf[(x, y)];
            cell.set_style(cell.style().add_modifier(Modifier::DIM));
        }
    }
}

/// Renders shared floating rounded modal chrome (`Clear` + `Shadow` >= 90x28 + title + hairline).
pub fn render_mac_sheet_frame(
    f: &mut Frame<'_>,
    sheet: Rect,
    bounds: Rect,
    t: &ThemeTokens,
    title: &str,
) -> Rect {
    dim_backdrop(f, bounds, sheet);
    let show_shadow = bounds.width >= 90
        && bounds.height >= 28
        && sheet.width < bounds.width
        && !matches!(t.color_profile, TermProfile::NoColor | TermProfile::NoTty);
    f.render_widget(Clear, sheet);
    if show_shadow {
        f.render_stateful_widget(
            Shadow::new()
                .direction(ShadowDirection::BottomRight)
                .style(Style::default().bg(t.shadow_bg)),
            sheet,
            &mut (),
        );
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.hairline).bg(t.sheet_bg))
        .style(Style::default().bg(t.sheet_bg).fg(t.text))
        .padding(Padding::horizontal(1));
    let inner = block.inner(sheet);
    f.render_widget(block, sheet);
    let chrome = Layout::vertical([C::Length(1), C::Length(1), C::Min(2)]).split(inner);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("● ● ●  ", Style::default().fg(t.muted).bg(t.sheet_bg)),
            Span::styled(
                truncate_text(title, usize::from(chrome[0].width.saturating_sub(8))),
                Style::default()
                    .fg(t.text)
                    .bg(t.sheet_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ]))
        .style(Style::default().bg(t.sheet_bg)),
        chrome[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(chrome[1].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        chrome[1],
    );
    chrome[2]
}
