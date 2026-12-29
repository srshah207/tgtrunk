//! GOAL: Shared macOS-style input and modal primitives eliminating corner bleed and duplicated chrome.
//! FLOW: Widgets call `render_mac_input` / `render_mac_sheet_frame` -> Theme tokens applied uniformly.
//! INVARIANT: Border corner cells ALWAYS keep `parent_bg` (surface or `sheet_bg`); only inner uses `t.input_bg`.

use rat_widget::text_input::{TextInput, TextInputState};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Paragraph};

use super::mac_sheet;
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

/// Dims every RGB cell outside `modal` toward `#111113` so zero `#0071E3` bleeds through.
#[allow(dead_code)]
pub fn dim_backdrop(f: &mut Frame<'_>, bounds: Rect, modal: Rect) {
    mac_sheet::dim_backdrop_rgb(f.buffer_mut(), bounds, modal);
}

/// Renders shared floating rounded modal chrome via `mac_sheet::render_chrome`.
pub fn render_mac_sheet_frame(
    f: &mut Frame<'_>,
    sheet: Rect,
    bounds: Rect,
    t: &ThemeTokens,
    title: &str,
) -> Rect {
    mac_sheet::render_chrome(f, sheet, bounds, t, title, false).0
}
