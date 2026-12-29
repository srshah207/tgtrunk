//! GOAL: Virtualized `rat_widget::table::TableData` adapter for Home Overview and file browsing.
//! FLOW: Shared `file_table_widths` + `file_table_header` + `FileTableAdapter` -> Exact alignment.
//! INVARIANT: Zero cloning per frame; explicit WCAG AA selection styles (never `revert_style` flips).

use std::path::Path;

use indicatif::HumanBytes;
use rat_widget::table::TableData;
use rat_widget::table::textdata::{Cell, Row};
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Widget;

use super::state::{FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::transfers::{ActiveTransfer, FileSyncStatus, resolve_file_status};
use super::widgets::{format_relative_age, truncate_text};

pub const FILE_TABLE_COL_SPACING: u16 = 2;
pub const COMPACT_STAGE_THRESHOLD: u16 = 76;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileSortColumn {
    #[default]
    Name,
    Modified,
    Size,
    Status,
}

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

/// Computes exact header column rectangles sharing `file_table_widths` and `FILE_TABLE_COL_SPACING`.
pub fn file_table_column_rects(area: Rect, channel_mode: bool) -> Vec<(FileSortColumn, Rect)> {
    let compact = area.width < COMPACT_STAGE_THRESHOLD;
    let cols = Layout::horizontal(file_table_widths(area.width, channel_mode))
        .spacing(FILE_TABLE_COL_SPACING)
        .split(Rect::new(area.x, area.y, area.width, 1));
    let kinds: &[FileSortColumn] = if compact {
        &[
            FileSortColumn::Name,
            FileSortColumn::Size,
            FileSortColumn::Status,
        ]
    } else {
        &[
            FileSortColumn::Name,
            FileSortColumn::Modified,
            FileSortColumn::Size,
            FileSortColumn::Status,
        ]
    };
    kinds
        .iter()
        .copied()
        .enumerate()
        .map(|(i, k)| (k, cols[i]))
        .collect()
}

/// Shared alignment so every header label matches the data cells directly below it.
pub fn file_table_column_alignment(column: usize, compact: bool, channel_mode: bool) -> Alignment {
    if compact {
        if column == 0 {
            Alignment::Left
        } else {
            Alignment::Right
        }
    } else if column == 0 || (column == 1 && channel_mode) {
        Alignment::Left
    } else {
        Alignment::Right
    }
}

/// Native `rat-ftable` header row with sort indicator (`▾` / `▴`) and hover highlight.
pub fn file_table_header(
    stage_width: u16,
    channel_mode: bool,
    sort_col: FileSortColumn,
    sort_desc: bool,
    hovered_col: Option<FileSortColumn>,
    t: &ThemeTokens,
) -> Row<'static> {
    let compact = stage_width < COMPACT_STAGE_THRESHOLD;
    let specs: &[(FileSortColumn, &str)] = if compact {
        &[
            (FileSortColumn::Name, "Name"),
            (FileSortColumn::Size, "Size"),
            (FileSortColumn::Status, "Status"),
        ]
    } else if channel_mode {
        &[
            (FileSortColumn::Name, "Name"),
            (FileSortColumn::Modified, "Local Folder"),
            (FileSortColumn::Size, "Size"),
            (FileSortColumn::Status, "Status"),
        ]
    } else {
        &[
            (FileSortColumn::Name, "Name"),
            (FileSortColumn::Modified, "Modified"),
            (FileSortColumn::Size, "Size"),
            (FileSortColumn::Status, "Status"),
        ]
    };
    let cells = specs.iter().enumerate().map(|(col, (kind, label))| {
        let align = file_table_column_alignment(col, compact, channel_mode);
        let arrow = if *kind == sort_col {
            if sort_desc { " ▾" } else { " ▴" }
        } else {
            ""
        };
        let fg = if hovered_col == Some(*kind) || *kind == sort_col {
            t.text
        } else {
            t.muted
        };
        let style = Style::default()
            .fg(fg)
            .bg(t.surface)
            .add_modifier(Modifier::BOLD);
        let text = if col == 0 {
            format!(" {label}{arrow}")
        } else {
            format!("{label}{arrow}")
        };
        Cell::from(Text::from(
            Line::from(Span::styled(text, style)).alignment(align),
        ))
        .style(Some(style))
    });
    Row::new(cells).height(1).style(Some(
        Style::default()
            .fg(t.muted)
            .bg(t.surface)
            .add_modifier(Modifier::BOLD),
    ))
}

/// Virtualized adapter backing Home Recent Files, Folder views, and Channel views.
pub struct FileTableAdapter<'a> {
    pub rows: &'a [FileRow],
    pub transfers: &'a [ActiveTransfer],
    pub stage_width: u16,
    pub channel_mode: bool,
    pub focused: bool,
    pub hovered_row: Option<usize>,
    pub pressed_row: Option<usize>,
    pub opening_path: Option<&'a Path>,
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
        let styles = self.theme.file_row_styles_ext(
            self.focused,
            ctx.selected_row,
            self.hovered_row == Some(row),
            self.pressed_row == Some(row),
        );
        buf.set_style(area, styles.base);
        let is_opening = self
            .opening_path
            .is_some_and(|p| p == item.local_root.join(item.rel_path.as_str()).as_path());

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
                let fitted =
                    super::text_fit::truncate_filename(&item.name, max_w.saturating_sub(3));
                (format!("{prefix}{fitted}"), styles.name)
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
            _ if is_opening => ("↗ Opening…".to_owned(), styles.status_accent),
            _ => {
                let resolved = resolve_file_status(item, self.transfers);
                let style = match resolved {
                    FileSyncStatus::Uploading { .. } | FileSyncStatus::Downloading { .. } => {
                        styles.status_accent
                    }
                    FileSyncStatus::Synced => styles.status_ok,
                    FileSyncStatus::Paused
                    | FileSyncStatus::Failed
                    | FileSyncStatus::SkippedTooLarge => styles.status_warn,
                    FileSyncStatus::Preparing
                    | FileSyncStatus::Queued
                    | FileSyncStatus::CloudOnly => styles.meta,
                };
                (resolved.label(), style)
            }
        };
        let align = file_table_column_alignment(column, compact, self.channel_mode);
        Line::from(Span::styled(text, style))
            .alignment(align)
            .render(area, buf);
    }
}
