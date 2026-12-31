//! GOAL: In-stack macOS `ToastStack` built on `rat-widget` `Shadow` (zero banned toaster crates).
//! FLOW: `push` -> Bottom-right floating pills (max 3) -> Auto-dismiss 2.5s/4s (paused on hover) / click dismiss.
//! INVARIANT: Never blocks underlying input outside its visible pill rectangles; max 3 rendered at once.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use rat_widget::shadow::{Shadow, ShadowDirection};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use termprofile::TermProfile;

use super::theme::ThemeTokens;
use super::widgets::truncate_text;

pub const MAX_VISIBLE_TOASTS: usize = 3;
pub const TOAST_TTL: Duration = Duration::from_secs(4);
pub const TOAST_OK_TTL: Duration = Duration::from_millis(2500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct ToastItem {
    pub message: String,
    pub tone: ToastTone,
    pub created_at: Instant,
    pub ttl: Duration,
    pub area: Rect,
}

#[derive(Debug, Default)]
pub struct ToastStack {
    items: VecDeque<ToastItem>,
    pub hovered: bool,
}

impl ToastStack {
    pub fn push(&mut self, message: impl Into<String>, tone: ToastTone, now: Instant) {
        let ttl = if tone == ToastTone::Ok {
            TOAST_OK_TTL
        } else {
            TOAST_TTL
        };
        self.push_with_ttl(message, tone, now, ttl);
    }

    pub fn push_with_ttl(
        &mut self,
        message: impl Into<String>,
        tone: ToastTone,
        now: Instant,
        ttl: Duration,
    ) {
        self.items.push_front(ToastItem {
            message: message.into(),
            tone,
            created_at: now,
            ttl,
            area: Rect::default(),
        });
        while self.items.len() > MAX_VISIBLE_TOASTS * 2 {
            self.items.pop_back();
        }
    }

    #[cfg(test)]
    pub fn visible_count(&self) -> usize {
        self.items.len().min(MAX_VISIBLE_TOASTS)
    }

    #[cfg(test)]
    pub fn latest_message(&self) -> Option<&str> {
        self.items.front().map(|t| t.message.as_str())
    }

    /// Prunes expired toasts unless pointer is hovering over the stack.
    pub fn prune_expired(&mut self, now: Instant) {
        if self.hovered {
            return;
        }
        self.items
            .retain(|t| now.saturating_duration_since(t.created_at) < t.ttl);
    }

    /// Handles hover tracking and left-click dismissal; returns `true` if event was consumed.
    pub fn handle_mouse(&mut self, m: MouseEvent) -> bool {
        let pos = (m.column, m.row).into();
        let hit_idx = self
            .items
            .iter()
            .take(MAX_VISIBLE_TOASTS)
            .position(|t| t.area.contains(pos));
        self.hovered = hit_idx.is_some();
        if matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
            && let Some(idx) = hit_idx
        {
            self.items.remove(idx);
            return true;
        }
        false
    }

    pub fn render(&mut self, f: &mut Frame<'_>, bounds: Rect, t: &ThemeTokens) {
        if self.items.is_empty() || bounds.width < 28 || bounds.height < 6 {
            return;
        }
        let max_w = bounds.width.saturating_sub(4).clamp(24, 96);
        let show_shadow = bounds.width >= 90
            && !matches!(t.color_profile, TermProfile::NoColor | TermProfile::NoTty);
        for (i, item) in self.items.iter_mut().take(MAX_VISIBLE_TOASTS).enumerate() {
            // WHY: bottom-right avoids covering the toolbar or row 0's inline `↗ Opening…` status.
            let bottom_offset = 5u16.saturating_add((i as u16) * 3);
            if bounds.height < bottom_offset + 1 {
                break;
            }
            let needed =
                u16::try_from(super::text_fit::display_width(&item.message) + 6).unwrap_or(max_w);
            let pill_w = needed.clamp(24, max_w);
            let x = bounds.right().saturating_sub(pill_w + 1);
            let y = bounds.bottom().saturating_sub(bottom_offset);
            let rect = Rect::new(x, y, pill_w, 3);
            item.area = rect;
            let dot_color = match item.tone {
                ToastTone::Ok => t.ok,
                ToastTone::Warn => t.warn,
                ToastTone::Error => t.danger,
            };
            f.render_widget(Clear, rect);
            if show_shadow {
                f.render_stateful_widget(
                    Shadow::new()
                        .direction(ShadowDirection::BottomRight)
                        .style(Style::default().bg(t.shadow_bg)),
                    rect,
                    &mut (),
                );
            }
            let block = Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(t.border_strong).bg(t.sheet_bg))
                .style(Style::default().bg(t.sheet_bg));
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            let msg = truncate_text(&item.message, usize::from(inner.width.saturating_sub(3)));
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(" ● ", Style::default().fg(dot_color).bg(t.sheet_bg)),
                    Span::styled(
                        msg,
                        Style::default()
                            .fg(t.text)
                            .bg(t.sheet_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])),
                inner,
            );
        }
    }
}
