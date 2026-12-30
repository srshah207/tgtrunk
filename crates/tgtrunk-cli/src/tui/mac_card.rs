//! GOAL: Shared Apple Sequoia `MacCard` inset card and `MacToggle` 6-col pill switch primitives.
//! FLOW: `Home`, `Live Sync`, and all 6 `Settings` tabs render `MacCard` + `MacToggle` identically.
//! INVARIANT: Border cells ALWAYS carry `parent_bg` (`t.surface`) so rounded corners never bleed.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Paragraph};

use super::text_fit::truncate_end;
use super::theme::ThemeTokens;

pub struct MacCard;

impl MacCard {
    /// Draws an optional uppercase muted header above a rounded `#2A2A2D` card with 2-col inner pad.
    pub fn render(f: &mut Frame<'_>, area: Rect, title: Option<&str>, t: &ThemeTokens) -> Rect {
        let area = area.intersection(f.area());
        if area.width < 6 || area.height < 3 {
            return Rect::default();
        }
        let card_rect = if let Some(lbl) = title {
            let hdr = Rect::new(area.x, area.y, area.width, 1);
            f.render_widget(
                Paragraph::new(Line::styled(
                    truncate_end(lbl, usize::from(hdr.width)),
                    Style::default()
                        .fg(t.muted)
                        .bg(t.surface)
                        .add_modifier(Modifier::BOLD),
                )),
                hdr,
            );
            Rect::new(
                area.x,
                area.y.saturating_add(1),
                area.width,
                area.height.saturating_sub(1),
            )
        } else {
            area
        };
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            // INVARIANT: Border cells keep parent `t.surface` bg so corners match canvas cleanly.
            .border_style(Style::default().fg(t.divider).bg(t.surface))
            .style(Style::default().bg(t.surface));
        let raw_inner = block.inner(card_rect);
        f.render_widget(block, card_rect);
        f.render_widget(
            Block::default().style(Style::default().bg(t.card_bg)),
            raw_inner,
        );
        let pad_x = if raw_inner.width >= 8 { 2 } else { 1 };
        Rect::new(
            raw_inner.x.saturating_add(pad_x),
            raw_inner.y,
            raw_inner.width.saturating_sub(pad_x * 2),
            raw_inner.height,
        )
    }

    /// Draws a subtle internal horizontal hairline between rows inside a `MacCard`.
    pub fn row_divider(f: &mut Frame<'_>, area: Rect, t: &ThemeTokens) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        f.render_widget(
            Paragraph::new(Line::styled(
                "─".repeat(usize::from(area.width)),
                Style::default().fg(t.divider).bg(t.card_bg),
            )),
            area,
        );
    }
}

pub struct MacToggle;

impl MacToggle {
    pub const WIDTH: u16 = 6;

    /// Renders a clickable 6-col pill switch (`   ● ` on Apple Blue when ON; ` ●   ` muted when OFF).
    pub fn render(
        f: &mut Frame<'_>,
        area: Rect,
        on: bool,
        hovered: bool,
        _parent_bg: Color,
        t: &ThemeTokens,
    ) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let bg = if on {
            if hovered {
                t.focus_ring
            } else {
                Color::Rgb(0x00, 0x71, 0xE3)
            }
        } else if hovered {
            Color::Rgb(0x5A, 0x5A, 0x60)
        } else {
            Color::Rgb(0x48, 0x48, 0x4D)
        };
        let fg = Color::Rgb(0xFF, 0xFF, 0xFF);
        let pill = if on { "   ●  " } else { " ●    " };
        let rect = Rect::new(area.x, area.y, area.width.min(Self::WIDTH), 1);
        f.render_widget(
            Paragraph::new(Line::styled(
                pill,
                Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(bg)),
            rect,
        );
    }
}
