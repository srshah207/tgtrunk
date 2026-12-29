//! GOAL: Virtualized `rat_widget::table::TableData` adapter for Home Workspace file browsing.
//! FLOW: Shared `file_table_widths` + `file_table_header` + `FileTableAdapter` -> Exact column alignment.
//! INVARIANT: Zero cloning per frame; explicit WCAG AA selection styles (never `revert_style` flips).

use indicatif::HumanBytes;
use rat_widget::table::TableData;
use rat_widget::table::textdata::{Cell, Row};
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint as C, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Widget;

use super::state::{FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::widgets::{format_relative_age, truncate_text};

pub const FILE_TABLE_COL_SPACING: u16 = 2;
pub const COMPACT_STAGE_THRESHOLD: u16 = 76;

/// Single source of truth for header and row column widths on wide and compact stages.
pub fn file_table_widths(stage_width: u16, channel_mode: bool) -> Vec<C> {
    if stage_width < COMPACT_STAGE_THRESHOLD {
        // Hide `Modified` / `Local Folder` below 76 cols so `Name`, `Size`, and `Status` breathe.
        vec![C::Fill(1), C::Length(11), C::Length(9)]
    } else if channel_mode {
        vec![C::Fill(1), C::Length(22), C::Length(12), C::Length(10)]
    } else {
        vec![C::Fill(1), C::Length(14), C::Length(12), C::Length(10)]
    }
}

/// Shared alignment so every header label matches the data cells directly below it.
pub fn file_table_column_alignment(column: usize, compact: bool, channel_mode: bool) -> Alignment {
    if compact {
        match column {
            0 => Alignment::Left,
            _ => Alignment::Right,
        }
    } else {
        match column {
            0 => Alignment::Left,
            1 if channel_mode => Alignment::Left,
            _ => Alignment::Right,
        }
    }
}

/// Native `rat-ftable` header row sharing `file_table_widths` and alignments with body cells.
pub fn file_table_header(stage_width: u16, channel_mode: bool, t: &ThemeTokens) -> Row<'static> {
    let compact = stage_width < COMPACT_STAGE_THRESHOLD;
    let labels: &[&str] = if compact {
        &["Name", "Size", "Status"]
    } else if channel_mode {
        &["Name", "Local Folder", "Size", "Status"]
    } else {
        &["Name", "Modified", "Size", "Status"]
    };
    let hdr_style = Style::default()
        .fg(t.muted)
        .bg(t.surface)
        .add_modifier(Modifier::BOLD);
    let cells = labels.iter().enumerate().map(|(col, label)| {
        let align = file_table_column_alignment(col, compact, channel_mode);
        let pad_label = if col == 0 {
            format!(" {label}")
        } else {
            (*label).to_owned()
        };
        Cell::from(Text::from(
            Line::from(Span::styled(pad_label, hdr_style)).alignment(align),
        ))
        .style(Some(hdr_style))
    });
    Row::new(cells).height(1).style(Some(hdr_style))
}

/// Virtualized adapter backing both Folder view (`Name | Modified | Size | Status`) and Channel view.
pub struct FileTableAdapter<'a> {
    pub rows: &'a [FileRow],
    pub stage_width: u16,
    pub channel_mode: bool,
    pub focused: bool,
    pub hovered_row: Option<usize>,
    pub now_unix: i64,
    pub theme: &'a ThemeTokens,
}

impl<'a> TableData<'a> for FileTableAdapter<'a> {
    fn rows(&self) -> usize {
        self.rows.len()
    }

    fn widths(&self) -> Vec<C> {
        file_table_widths(self.stage_width, self.channel_mode)
    }

    fn render_cell(
        &self,
        ctx: &rat_widget::table::TableContext,
        column: usize,
        row: usize,
        area: Rect,
        buf: &mut Buffer,
    ) {
        let Some(item) = self.rows.get(row) else {
            return;
        };
        let compact = self.stage_width < COMPACT_STAGE_THRESHOLD;
        let styles = self.theme.file_row_styles(
            self.focused,
            ctx.selected_row,
            self.hovered_row == Some(row),
        );
        buf.set_style(area, styles.base);

        let max_w = usize::from(area.width);
        let logical_col = if compact && column >= 1 {
            column + 1
        } else {
            column
        };
        let (text, style) = match logical_col {
            0 => {
                let prefix = if item.status == FileStatusKind::Skipped {
                    "   "
                } else {
                    " ▸ "
                };
                (
                    truncate_text(&format!("{prefix}{}", item.name), max_w),
                    styles.name,
                )
            }
            1 if self.channel_mode => {
                let root = crate::display_path(&item.local_root);
                (truncate_text(&root, max_w), styles.meta)
            }
            1 => (
                truncate_text(
                    &format_relative_age(self.now_unix, item.modified_unix),
                    max_w,
                ),
                styles.meta,
            ),
            2 => (format!("{}", HumanBytes(item.size)), styles.meta),
            _ => match item.status {
                FileStatusKind::Synced => ("✓".to_owned(), styles.status_ok),
                FileStatusKind::Transferring(p) => (format!("↑ {p}%"), styles.status_accent),
                FileStatusKind::Pending(n) => (format!("{n} left"), styles.status_warn),
                FileStatusKind::Cloud => ("Cloud".to_owned(), styles.meta),
                FileStatusKind::Skipped => ("⚠ >2 GB".to_owned(), styles.status_warn),
            },
        };
        let align = file_table_column_alignment(column, compact, self.channel_mode);
        Line::from(Span::styled(text, style))
            .alignment(align)
            .render(area, buf);
    }
}
