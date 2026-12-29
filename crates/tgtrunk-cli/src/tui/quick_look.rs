//! GOAL: Quick Look floating preview (`Space`) on unified `MacSheet` with `MacButton` pills.
//! FLOW: `load_preview_content` -> `ArchiveSummary` / `TextLines` / `CloudOnly` -> `mac_sheet::render_chrome`.
//! INVARIANT: Never loads > 64 KiB or extracts zip entries; zero fake dots, zero clipped buttons.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::mac_sheet::{self, ModalChromeHitbox};
use super::state::{FileRow, FileStatusKind};
use super::text_fit::{truncate_end, truncate_filename};
use super::theme::ThemeTokens;
use super::widgets::pluralize;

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
    pub chrome: ModalChromeHitbox,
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
                let name = entry.name().map_or_else(
                    |_| "(unreadable name)".to_owned(),
                    std::borrow::Cow::into_owned,
                );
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
    } else if hits.close_btn.contains(pos)
        || hits.chrome.close_x.contains(pos)
        || !hits.sheet.contains(pos)
    {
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
    let rect = mac_sheet::centered_rect(bounds, w, h);
    let short_name = truncate_filename(&row.name, usize::from(w.saturating_sub(28)));
    let title = format!(
        "{short_name} — {} ({} of {})",
        HumanBytes(row.size),
        index + 1,
        total.max(1)
    );
    let (inner, mut chrome) = mac_sheet::render_chrome(f, rect, bounds, t, &title, false);
    let rows = Layout::vertical([C::Min(4), C::Length(1), C::Length(1)]).split(inner);
    let body_lines: Vec<Line<'_>> = match content {
        QuickLookContent::CloudOnly => vec![
            Line::styled(
                "File lives in Telegram only (cloud copy).",
                Style::default().fg(t.sub).bg(t.sheet_bg),
            ),
            Line::styled(
                "Press Enter to download it to this device.",
                Style::default().fg(t.accent_hover).bg(t.sheet_bg),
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
                    Style::default()
                        .fg(t.text)
                        .bg(t.sheet_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::raw(""),
            ];
            for (name, sz) in entries {
                out.push(Line::styled(
                    truncate_end(
                        &format!("  {name}  ({})", HumanBytes(*sz)),
                        usize::from(rows[0].width),
                    ),
                    Style::default().fg(t.sub).bg(t.sheet_bg),
                ));
            }
            if *entry_count > entries.len() {
                out.push(Line::styled(
                    format!("  … and {} more", entry_count - entries.len()),
                    Style::default().fg(t.muted).bg(t.sheet_bg),
                ));
            }
            out
        }
        QuickLookContent::BinarySummary { kind, size } => vec![
            Line::styled(
                format!("{kind} file · {}", HumanBytes(*size)),
                Style::default()
                    .fg(t.text)
                    .bg(t.sheet_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::styled(
                "Press Enter or click Open Locally to launch with default app.",
                Style::default().fg(t.sub).bg(t.sheet_bg),
            ),
        ],
        QuickLookContent::TextLines(lines) => lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                Line::styled(
                    truncate_end(&format!("{:>3} │ {l}", i + 1), usize::from(rows[0].width)),
                    Style::default().fg(t.sub).bg(t.sheet_bg),
                )
            })
            .collect(),
    };
    f.render_widget(Paragraph::new(body_lines), rows[0]);
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(usize::from(rows[1].width)),
            Style::default().fg(t.divider).bg(t.sheet_bg),
        )),
        rows[1],
    );
    let open_w = MacButton::width("Open Locally", ButtonVariant::Primary);
    let rev_w = MacButton::width("Reveal", ButtonVariant::Secondary);
    let close_w = MacButton::width("Close", ButtonVariant::Secondary);
    let foot = Layout::horizontal([
        C::Min(8),
        C::Length(open_w),
        C::Length(rev_w),
        C::Length(close_w),
    ])
    .spacing(1)
    .split(rows[2]);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(
                &format!("# {}", row.primary_channel_title),
                usize::from(foot[0].width),
            ),
            Style::default().fg(t.muted).bg(t.sheet_bg),
        )),
        foot[0],
    );
    MacButton::render_frame(
        f,
        foot[1],
        "Open Locally",
        ButtonVariant::Primary,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    MacButton::render_frame(
        f,
        foot[2],
        "Reveal",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    MacButton::render_frame(
        f,
        foot[3],
        "Close",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.sheet_bg,
        t,
    );
    chrome.cancel_btn = foot[3];
    hits.sheet = chrome.outer;
    hits.chrome = chrome;
    hits.open_btn = foot[1];
    hits.reveal_btn = foot[2];
    hits.close_btn = foot[3];
}
