//! GOAL: Single Apple Sequoia modal chrome (`dim_backdrop_rgb`, subtle shadow, `Esc ×`, zero fake dots).
//! FLOW: Modal calls `render_chrome` -> Dims full frame -> Returns `(inner, ModalChromeHitbox)`.
//! INVARIANT: ZERO `● ● ●` inside modal sheets; ZERO bright `#0071E3` leaking through the backdrop.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint as C, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use termprofile::TermProfile;

use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::text_fit::truncate_end;
use super::theme::ThemeTokens;

const DIM_TARGET: (u8, u8, u8) = (0x11, 0x11, 0x13);
const DIM_FACTOR: f32 = 0.38;
const SUBTLE_SHADOW: Color = Color::Rgb(0x12, 0x12, 0x14);
const SHEET_BORDER: Color = Color::Rgb(0x42, 0x42, 0x46);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModalChromeHitbox {
    pub outer: Rect,
    pub close_x: Rect,
    pub cancel_btn: Rect,
}

/// Centers a `w × h` modal rect inside `area`, clamped so it always fits safely.
pub fn centered_rect(area: Rect, w: u16, h: u16) -> Rect {
    let cw = w.min(area.width);
    let ch = h.min(area.height);
    let [v] = Layout::vertical([C::Length(ch)])
        .flex(Flex::Center)
        .areas(area);
    let [c] = Layout::horizontal([C::Length(cw)])
        .flex(Flex::Center)
        .areas(v);
    c
}

/// Darkens every RGB cell outside `modal` toward `#111113` by `0.38` so zero `#0071E3` bleeds out.
pub fn dim_backdrop_rgb(buf: &mut Buffer, bounds: Rect, modal: Rect) {
    let area = bounds.intersection(*buf.area());
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if modal.contains((x, y).into()) {
                continue;
            }
            let cell = &mut buf[(x, y)];
            cell.fg = darken_color(cell.fg);
            cell.bg = darken_color(cell.bg);
        }
    }
}

fn darken_color(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => Color::Rgb(
            lerp_u8(r, DIM_TARGET.0),
            lerp_u8(g, DIM_TARGET.1),
            lerp_u8(b, DIM_TARGET.2),
        ),
        Color::Reset => Color::Reset,
        _ => Color::Rgb(DIM_TARGET.0, DIM_TARGET.1, DIM_TARGET.2),
    }
}

fn lerp_u8(src: u8, target: u8) -> u8 {
    let v = f32::from(target) + (f32::from(src) - f32::from(target)) * DIM_FACTOR;
    v.round().clamp(0.0, 255.0) as u8
}

/// Renders clean floating Sequoia sheet chrome (no fake traffic lights, clickable `Esc ×`).
pub fn render_chrome(
    f: &mut Frame<'_>,
    sheet: Rect,
    bounds: Rect,
    t: &ThemeTokens,
    title: &str,
    close_hovered: bool,
) -> (Rect, ModalChromeHitbox) {
    let clamped = sheet.intersection(bounds);
    dim_backdrop_rgb(f.buffer_mut(), bounds, clamped);

    let show_shadow = bounds.width >= 90
        && bounds.height >= 28
        && clamped.width < bounds.width
        && !matches!(t.color_profile, TermProfile::NoColor | TermProfile::NoTty);
    f.render_widget(Clear, clamped);
    if show_shadow {
        let shadow_color = if t.is_light {
            t.shadow_bg
        } else {
            SUBTLE_SHADOW
        };
        paint_subtle_shadow(f.buffer_mut(), clamped, bounds, shadow_color);
    }

    let border_fg = if t.is_light {
        t.border_strong
    } else {
        SHEET_BORDER
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_fg).bg(t.sheet_bg))
        .style(Style::default().bg(t.sheet_bg).fg(t.text))
        .padding(Padding::horizontal(1));
    let inner = block.inner(clamped);
    f.render_widget(block, clamped);

    if inner.height < 3 {
        return (
            inner,
            ModalChromeHitbox {
                outer: clamped,
                close_x: Rect::default(),
                cancel_btn: Rect::default(),
            },
        );
    }
    let rows = Layout::vertical([C::Length(1), C::Length(1), C::Min(1)]).split(inner);
    let close_w = MacButton::width("Esc ×", ButtonVariant::Ghost);
    let hdr = Layout::horizontal([C::Min(6), C::Length(close_w)]).split(rows[0]);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(title, usize::from(hdr[0].width)),
            Style::default()
                .fg(t.text)
                .bg(t.sheet_bg)
                .add_modifier(Modifier::BOLD),
        )),
        hdr[0],
    );
    let close_state = if close_hovered {
        ButtonState::Hovered
    } else {
        ButtonState::Normal
    };
    MacButton::render_frame(
        f,
        hdr[1],
        "Esc ×",
        ButtonVariant::Ghost,
        close_state,
        t.sheet_bg,
        t,
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[1].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        rows[1],
    );
    (
        rows[2],
        ModalChromeHitbox {
            outer: clamped,
            close_x: hdr[1],
            cancel_btn: Rect::default(),
        },
    )
}

fn paint_subtle_shadow(buf: &mut Buffer, modal: Rect, bounds: Rect, color: Color) {
    let style = Style::default().bg(color);
    let rx = modal.right();
    if rx < bounds.right() {
        for y in (modal.y + 1)..modal.bottom().saturating_add(1).min(bounds.bottom()) {
            let cell = &mut buf[(rx, y)];
            cell.set_bg(color);
            cell.set_fg(color);
            cell.set_style(style);
        }
    }
    let by = modal.bottom();
    if by < bounds.bottom() {
        for x in (modal.x + 1)..modal.right().saturating_add(1).min(bounds.right()) {
            let cell = &mut buf[(x, by)];
            cell.set_bg(color);
            cell.set_fg(color);
            cell.set_style(style);
        }
    }
}
