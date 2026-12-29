//! GOAL: Virtualized `rat_widget::table::TableData` adapter for Home Workspace file browsing.
//! FLOW: `FileTableAdapter` borrows filtered `&[FileRow]` -> Renders only visible cells at 60 FPS.
//! INVARIANT: Zero cloning per frame; monochrome symbols only (never color emoji or numeric IDs).

use indicatif::HumanBytes;
use rat_widget::table::TableData;
use rat_widget::table::textdata::Row;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint as C, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use super::state::{FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::widgets::{format_relative_age, truncate_text};

/// Virtualized adapter backing both Folder view (`Name | Modified | Size | Status`) and Channel view.
pub struct FileTableAdapter<'a> {
    pub rows: &'a [FileRow],
    pub channel_mode: bool,
    pub now_unix: i64,
    pub theme: &'a ThemeTokens,
}

impl<'a> TableData<'a> for FileTableAdapter<'a> {
    fn rows(&self) -> usize {
        self.rows.len()
    }

    fn header(&self) -> Option<Row<'a>> {
        let style = Style::default()
            .fg(self.theme.muted)
            .bg(self.theme.surface)
            .add_modifier(Modifier::BOLD);
        Some(Row::default().height(1).style(Some(style)))
    }

    fn widths(&self) -> Vec<C> {
        if self.channel_mode {
            vec![C::Min(18), C::Length(22), C::Length(10), C::Length(10)]
        } else {
            vec![C::Min(18), C::Length(14), C::Length(10), C::Length(10)]
        }
    }

    fn render_cell(
        &self,
        _ctx: &rat_widget::table::TableContext,
        column: usize,
        row: usize,
        area: Rect,
        buf: &mut Buffer,
    ) {
        let Some(item) = self.rows.get(row) else {
            return;
        };
        let t = self.theme;
        let max_w = usize::from(area.width);
        let (text, fg) = match column {
            0 => {
                let prefix = if item.status == FileStatusKind::Skipped {
                    "  "
                } else {
                    "▸ "
                };
                (
                    truncate_text(&format!("{prefix}{}", item.name), max_w),
                    t.text,
                )
            }
            1 if self.channel_mode => {
                let root = crate::display_path(&item.local_root);
                (truncate_text(&root, max_w), t.sub)
            }
            1 => (
                truncate_text(
                    &format_relative_age(self.now_unix, item.modified_unix),
                    max_w,
                ),
                t.muted,
            ),
            2 => (format!("{}", HumanBytes(item.size)), t.sub),
            _ => match item.status {
                FileStatusKind::Synced => ("✓".to_owned(), t.ok),
                FileStatusKind::Transferring(p) => (format!("↑ {p}%"), t.accent),
                FileStatusKind::Pending(n) => (format!("{n} left"), t.warn),
                FileStatusKind::Cloud => ("Cloud".to_owned(), t.muted),
                FileStatusKind::Skipped => ("⚠ >2 GB".to_owned(), t.warn),
            },
        };
        Line::from(Span::styled(text, Style::default().fg(fg))).render(area, buf);
    }
}
