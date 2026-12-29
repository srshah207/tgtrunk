//! GOAL: Unified Apple Sequoia `MacButton` and `MacInput` primitives (zero bare buttons or corner halos).
//! FLOW: Renderers compute `MacButton::width` -> `MacButton::render` / `MacInput::render_box`.
//! INVARIANT: Primary buttons use `#0071E3` (never `#FFFFFF`); border cells always match `parent_bg`.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use super::text_fit::{display_width, truncate_end};
use super::theme::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Tinted,
    Destructive,
    Ghost,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonState {
    #[default]
    Normal,
    Hovered,
    Pressed,
}

pub struct MacButton;

impl MacButton {
    /// Returns exact unclipped width including symmetric horizontal padding.
    pub fn width(label: &str, variant: ButtonVariant) -> u16 {
        let pad = match variant {
            ButtonVariant::Primary | ButtonVariant::Disabled => 4,
            _ => 2,
        };
        (display_width(label) + pad).min(usize::from(u16::MAX)) as u16
    }

    pub fn colors(
        variant: ButtonVariant,
        state: ButtonState,
        parent_bg: Color,
        t: &ThemeTokens,
    ) -> (Color, Color, Modifier) {
        match variant {
            ButtonVariant::Primary => {
                // GOTCHA: Dark themes (`Ink`/`Cinema`) define light `btn_bg`; keep Primary CTAs
                // unmistakable Apple Blue (`#0071E3`) with `#FFFFFF` bold text on every dark base.
                let base_bg = if t.is_light {
                    t.btn_bg
                } else {
                    Color::Rgb(0x00, 0x71, 0xE3)
                };
                let bg = match state {
                    ButtonState::Normal => base_bg,
                    ButtonState::Hovered => Color::Rgb(0x0A, 0x84, 0xFF),
                    ButtonState::Pressed => Color::Rgb(0x00, 0x5B, 0xB5),
                };
                (Color::Rgb(0xFF, 0xFF, 0xFF), bg, Modifier::BOLD)
            }
            ButtonVariant::Secondary => {
                let bg = match state {
                    ButtonState::Normal => t.btn_secondary_bg,
                    ButtonState::Hovered => t.hover_bg,
                    ButtonState::Pressed => t.pressed_bg,
                };
                (t.text, bg, Modifier::empty())
            }
            ButtonVariant::Tinted => {
                let (fg, bg) = match state {
                    ButtonState::Normal => (t.accent_hover, t.active_pill_bg),
                    ButtonState::Hovered => (t.btn_fg, t.btn_bg),
                    ButtonState::Pressed => (t.btn_fg, t.btn_primary_pressed),
                };
                (fg, bg, Modifier::BOLD)
            }
            ButtonVariant::Destructive => {
                let bg = match state {
                    ButtonState::Normal => t.btn_destructive_bg,
                    ButtonState::Hovered => Color::Rgb(0x52, 0x29, 0x2C),
                    ButtonState::Pressed => Color::Rgb(0x31, 0x1A, 0x1C),
                };
                (t.danger, bg, Modifier::BOLD)
            }
            ButtonVariant::Ghost => match state {
                ButtonState::Normal => (t.muted, parent_bg, Modifier::empty()),
                ButtonState::Hovered => (t.text, t.btn_secondary_bg, Modifier::empty()),
                ButtonState::Pressed => (t.text, t.pressed_bg, Modifier::empty()),
            },
            ButtonVariant::Disabled => (t.disabled_fg, t.disabled_bg, Modifier::BOLD),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        buf: &mut Buffer,
        area: Rect,
        label: &str,
        variant: ButtonVariant,
        state: ButtonState,
        parent_bg: Color,
        t: &ThemeTokens,
    ) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let (fg, bg, modifier) = Self::colors(variant, state, parent_bg, t);
        let style = Style::default().fg(fg).bg(bg).add_modifier(modifier);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                let cell = &mut buf[(x, y)];
                cell.set_symbol(" ");
                cell.set_style(style);
            }
        }
        let pad_n = match variant {
            ButtonVariant::Primary | ButtonVariant::Disabled => 2_usize,
            _ => 1_usize,
        };
        let avail = usize::from(area.width).saturating_sub(pad_n * 2);
        let text = truncate_end(label, avail);
        let text_w = display_width(&text) as u16;
        let x = area.x + area.width.saturating_sub(text_w) / 2;
        let y = area.y + area.height / 2;
        buf.set_stringn(
            x,
            y,
            &text,
            usize::from(area.right().saturating_sub(x)),
            style,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        f: &mut Frame<'_>,
        area: Rect,
        label: &str,
        variant: ButtonVariant,
        state: ButtonState,
        parent_bg: Color,
        t: &ThemeTokens,
    ) {
        Self::render(f.buffer_mut(), area, label, variant, state, parent_bg, t);
    }
}

pub struct MacInput;

impl MacInput {
    /// Renders a rounded input box with zero corner bleed and a visible cursor when focused.
    #[allow(clippy::too_many_arguments)]
    pub fn render_box(
        f: &mut Frame<'_>,
        area: Rect,
        value: &str,
        placeholder: &str,
        focused: bool,
        invalid: bool,
        parent_bg: Color,
        t: &ThemeTokens,
    ) {
        let border = if focused {
            t.focus_ring
        } else if invalid {
            t.danger
        } else {
            t.hairline
        };
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border).bg(parent_bg))
            .style(Style::default().bg(parent_bg));
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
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
        let avail = usize::from(text_rect.width);
        let line = if value.is_empty() {
            let mut spans = Vec::new();
            if focused {
                spans.push(Span::styled(
                    "▏",
                    Style::default().fg(t.focus_ring).bg(t.input_bg),
                ));
            }
            spans.push(Span::styled(
                truncate_end(placeholder, avail.saturating_sub(usize::from(focused))),
                Style::default().fg(t.placeholder).bg(t.input_bg),
            ));
            Line::from(spans)
        } else if focused {
            let shown = truncate_end(value, avail.saturating_sub(1));
            Line::from(vec![
                Span::styled(shown, Style::default().fg(t.text).bg(t.input_bg)),
                Span::styled("▏", Style::default().fg(t.focus_ring).bg(t.input_bg)),
            ])
        } else {
            Line::styled(
                truncate_end(value, avail),
                Style::default().fg(t.text).bg(t.input_bg),
            )
        };
        f.render_widget(Paragraph::new(line).alignment(Alignment::Left), text_rect);
    }
}
