//! GOAL: Quick Look floating preview (`Space`) with safe `.zip` inspection, capped UTF-8 read, and mouse buttons.
//! FLOW: `load_preview_content` -> `ArchiveSummary` / `TextLines` / `CloudOnly` -> Clickable `MacSheet`.
//! INVARIANT: Never loads > 64 KiB of raw bytes or extracts zip entries; backdrop click dismisses cleanly.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Flex, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::mac_primitives::render_mac_sheet_frame;
use super::state::{FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::widgets::{pluralize, truncate_text};

pub const MAX_PREVIEW_BYTES: usize = 64 * 1024;
const MAX_ZIP_ENTRIES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickLookContent {
    CloudOnly,
    ArchiveSummary {
        entry_count: usize,
        total_uncompressed: u64,
        entries: Vec<(String, u64)>,
    },
    TextLines(Vec<String>),
    BinarySummary {
        kind: String,
        size: u64,
    },
}

#[derive(Debug, Default)]
pub struct QuickLookHits {
    pub sheet: Rect,
    pub open_btn: Rect,
    pub reveal_btn: Rect,
    pub close_btn: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickLookMouseOutcome {
    None,
    Close,
    Open,
    Reveal,
}

/// Safely inspects `.zip` metadata or reads at most `MAX_PREVIEW_BYTES` of UTF-8 text.
pub fn load_preview_content(row: &FileRow) -> QuickLookContent {
    if row.status == FileStatusKind::Cloud {
        return QuickLookContent::CloudOnly;
    }
    let full = row.local_root.join(row.rel_path.as_str());
    let ext = Path::new(&row.name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("file")
        .to_ascii_lowercase();
    if ext == "zip"
        && let Some(summary) = inspect_zip_archive(&full)
    {
        return summary;
    }
    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "mov" | "mp4" | "zip" | "pdf"
    ) {
        return QuickLookContent::BinarySummary {
            kind: ext.to_ascii_uppercase(),
            size: row.size,
        };
    }
    let Ok(mut f) = File::open(&full) else {
        return QuickLookContent::BinarySummary {
            kind: ext.to_ascii_uppercase(),
            size: row.size,
        };
    };
    let mut buf = vec![0_u8; MAX_PREVIEW_BYTES];
    let n = f.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    match String::from_utf8(buf) {
        Ok(text) => QuickLookContent::TextLines(text.lines().take(18).map(str::to_owned).collect()),
        Err(_) => QuickLookContent::BinarySummary {
            kind: ext.to_ascii_uppercase(),
            size: row.size,
        },
    }
}

fn inspect_zip_archive(path: &Path) -> Option<QuickLookContent> {
    let file = File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let entry_count = archive.len();
    let mut total_uncompressed = 0_u64;
    let mut entries = Vec::new();
    for i in 0..entry_count {
        if let Ok(entry) = archive.by_index_raw(i) {
            total_uncompressed = total_uncompressed.saturating_add(entry.size());
            if entries.len() < MAX_ZIP_ENTRIES {
                let name = entry
                    .name()
                    .map(|n| n.into_owned())
                    .unwrap_or_else(|_| "(unreadable name)".to_owned());
                entries.push((name, entry.size()));
            }
        }
    }
    Some(QuickLookContent::ArchiveSummary {
        entry_count,
        total_uncompressed,
        entries,
    })
}

pub fn handle_mouse(mouse: MouseEvent, hits: &QuickLookHits) -> QuickLookMouseOutcome {
    if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        return QuickLookMouseOutcome::None;
    }
    let pos = Position::new(mouse.column, mouse.row);
    if hits.open_btn.contains(pos) {
        QuickLookMouseOutcome::Open
    } else if hits.reveal_btn.contains(pos) {
        QuickLookMouseOutcome::Reveal
    } else if hits.close_btn.contains(pos) || !hits.sheet.contains(pos) {
        QuickLookMouseOutcome::Close
    } else {
        QuickLookMouseOutcome::None
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render(
    f: &mut Frame<'_>,
    bounds: Rect,
    row: &FileRow,
    content: &QuickLookContent,
    index: usize,
    total: usize,
    hits: &mut QuickLookHits,
    t: &ThemeTokens,
) {
    let w = bounds.width.saturating_sub(6).clamp(44, 78);
    let h = bounds.height.saturating_sub(4).clamp(12, 22);
    let rect = centered(bounds, w, h);
    hits.sheet = rect;
    let title = format!(
        "{}  —  {} ({} of {})",
        row.name,
        HumanBytes(row.size),
        index + 1,
        total.max(1)
    );
    let inner = render_mac_sheet_frame(f, rect, bounds, t, &title);
    let rows = Layout::vertical([C::Min(4), C::Length(1), C::Length(1)]).split(inner);
    let body_lines: Vec<Line<'_>> = match content {
        QuickLookContent::CloudOnly => vec![
            Line::styled(
                "File lives in Telegram only (cloud copy).",
                Style::default().fg(t.sub),
            ),
            Line::styled(
                "Press Enter to download it to this device.",
                Style::default().fg(t.accent),
            ),
        ],
        QuickLookContent::ArchiveSummary {
            entry_count,
            total_uncompressed,
            entries,
        } => {
            let mut out = vec![
                Line::styled(
                    format!(
                        "ZIP Archive · {} · {} uncompressed",
                        pluralize(*entry_count, "entry", "entries"),
                        HumanBytes(*total_uncompressed)
                    ),
                    Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                ),
                Line::raw(""),
            ];
            for (name, sz) in entries {
                out.push(Line::styled(
                    truncate_text(
                        &format!("  {}  ({})", name, HumanBytes(*sz)),
                        usize::from(rows[0].width),
                    ),
                    Style::default().fg(t.sub),
                ));
            }
            if *entry_count > entries.len() {
                out.push(Line::styled(
                    format!("  … and {} more", entry_count - entries.len()),
                    t.muted_style(),
                ));
            }
            out
        }
        QuickLookContent::BinarySummary { kind, size } => vec![
            Line::styled(
                format!("{kind} file · {}", HumanBytes(*size)),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Line::styled(
                "Press Enter or click Open Locally to launch with default app.",
                Style::default().fg(t.sub),
            ),
        ],
        QuickLookContent::TextLines(lines) => lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                Line::styled(
                    truncate_text(&format!("{:>3} │ {l}", i + 1), usize::from(rows[0].width)),
                    Style::default().fg(t.sub),
                )
            })
            .collect(),
    };
    f.render_widget(Paragraph::new(body_lines), rows[0]);
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[1].width)),
            Style::default().fg(t.divider),
        )),
        rows[1],
    );
    let foot = Layout::horizontal([C::Min(10), C::Length(14), C::Length(12), C::Length(8)])
        .spacing(1)
        .split(rows[2]);
    f.render_widget(
        Paragraph::new(Line::styled(
            format!("# {}", row.primary_channel_title),
            t.muted_style(),
        )),
        foot[0],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            " Open Locally ",
            Style::default().fg(t.btn_fg).bg(t.btn_bg),
        )),
        foot[1],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            " Reveal ",
            Style::default().fg(t.text).bg(t.keycap_bg),
        )),
        foot[2],
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            " Close ",
            Style::default().fg(t.muted).bg(t.keycap_bg),
        )),
        foot[3],
    );
    hits.open_btn = foot[1];
    hits.reveal_btn = foot[2];
    hits.close_btn = foot[3];
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let [v] = Layout::vertical([C::Length(h)])
        .flex(Flex::Center)
        .areas(area);
    let [c] = Layout::horizontal([C::Length(w)])
        .flex(Flex::Center)
        .areas(v);
    c
}
