//! GOAL: Quick Look floating preview sheet (`Space`) with capped safe UTF-8 reads and cloud download cue.
//! FLOW: `open_preview` -> Reads up to 64 KiB safely (zero huge RAM load) -> Renders text/image metadata.
//! INVARIANT: Never loads > 64 KiB into RAM; never unwraps missing files or binary bytes.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::mac_primitives::render_mac_sheet_frame;
use super::state::{FileRow, FileStatusKind};
use super::theme::ThemeTokens;
use super::widgets::truncate_text;

pub const MAX_PREVIEW_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickLookContent {
    CloudOnly,
    TextLines(Vec<String>),
    BinarySummary { kind: String, size: u64 },
}

/// Reads at most `MAX_PREVIEW_BYTES` from `path` for safe instant Quick Look display.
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

pub fn render(
    f: &mut Frame<'_>,
    bounds: Rect,
    row: &FileRow,
    content: &QuickLookContent,
    index: usize,
    total: usize,
    t: &ThemeTokens,
) {
    let w = bounds.width.saturating_sub(6).clamp(42, 78);
    let h = bounds.height.saturating_sub(4).clamp(12, 22);
    let rect = centered(bounds, w, h);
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
        QuickLookContent::BinarySummary { kind, size } => vec![
            Line::styled(
                format!("{kind} file · {}", HumanBytes(*size)),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Line::styled(
                "Press Enter to open with your system default app.",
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
    f.render_widget(
        Paragraph::new(Line::styled(
            format!(
                "# {}   ·   ‹ Prev   Next ›   Esc Close",
                row.primary_channel_title
            ),
            t.muted_style(),
        )),
        rows[2],
    );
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
