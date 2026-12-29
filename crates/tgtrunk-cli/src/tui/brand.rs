//! Single source of truth for `TgTrunk`'s name and logo glyph across every TUI screen.

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use termprofile::TermProfile;

use super::theme::ThemeTokens;

pub const APP_NAME: &str = "TgTrunk";
pub const LOGO_GLYPH: &str = "☁";
pub const LOGO_ASCII_FALLBACK: &str = "*";

/// Returns the active brand glyph, falling back to plain ASCII on `NoColor`/`NoTty`.
pub fn logo_symbol(t: &ThemeTokens) -> &'static str {
    if matches!(t.color_profile, TermProfile::NoColor | TermProfile::NoTty) {
        LOGO_ASCII_FALLBACK
    } else {
        LOGO_GLYPH
    }
}

/// Renders the styled `[logo]  TgTrunk` header lockup from one central definition.
/// Uses two spaces after the glyph so terminals rendering `☁` wide never touch `TgTrunk`.
pub fn lockup_spans(t: &ThemeTokens) -> Vec<Span<'static>> {
    vec![
        Span::styled(logo_symbol(t), Style::default().fg(t.accent)),
        Span::raw("  "),
        Span::styled(
            APP_NAME,
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
    ]
}
