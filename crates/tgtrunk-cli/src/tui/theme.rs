//! Theme tokens, `opaline` palette mapping, `termprofile` depth fallback, and WCAG AA contrast.

use std::io;

use opaline::{ColorDepth, OpalineColor, TerminalColor, Theme, ThemeVariant};
use ratatui::layout::Margin;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType, Padding};
use termprofile::{DetectorSettings, TermProfile};
use tgtrunk_model::{ThemeAccent, ThemeBase, UiCorners, UiDensity, UiPreferences};

const ANSI_16: [Color; 16] = [
    Color::Black,
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::Gray,
    Color::DarkGray,
    Color::LightRed,
    Color::LightGreen,
    Color::LightYellow,
    Color::LightBlue,
    Color::LightMagenta,
    Color::LightCyan,
    Color::White,
];

/// Resolved terminal palette and spacing tokens for one `UiPreferences` snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeTokens {
    pub chrome: Color,
    pub base: Color,
    pub surface: Color,
    pub raised: Color,
    pub hairline: Color,
    pub border_strong: Color,
    pub text: Color,
    pub sub: Color,
    pub muted: Color,
    pub btn_bg: Color,
    pub btn_fg: Color,
    pub accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub danger: Color,
    pub border_type: BorderType,
    pub density: UiDensity,
    pub corners: UiCorners,
    pub color_profile: TermProfile,
    pub is_light: bool,
}

#[derive(Clone, Copy)]
struct BasePalette {
    name: &'static str,
    is_light: bool,
    tokens: [(&'static str, &'static str); 14],
}

const fn palette(name: &'static str, is_light: bool, h: [&'static str; 14]) -> BasePalette {
    BasePalette {
        name,
        is_light,
        tokens: [
            ("bg.chrome", h[0]),
            ("bg.base", h[1]),
            ("bg.surface", h[2]),
            ("bg.raised", h[3]),
            ("border.hairline", h[4]),
            ("border.strong", h[5]),
            ("text.primary", h[6]),
            ("text.sub", h[7]),
            ("text.muted", h[8]),
            ("button.bg", h[9]),
            ("button.fg", h[10]),
            ("status.ok", h[11]),
            ("status.warn", h[12]),
            ("status.danger", h[13]),
        ],
    }
}

const GRAPHITE: BasePalette = palette(
    "graphite",
    false,
    [
        "#0f0f10", "#141415", "#19191b", "#232325", "#262628", "#3b3b3f", "#ededed", "#a1a1a6",
        "#8e8e95", "#ededed", "#0f0f10", "#4cc38a", "#d9a036", "#ff5c62",
    ],
);
const CINEMA: BasePalette = palette(
    "cinema",
    false,
    [
        "#0a0a0a", "#101010", "#161616", "#212121", "#222224", "#38383c", "#f5f5f5", "#a8a8a8",
        "#8d8d92", "#f5f5f5", "#0a0a0a", "#4cc38a", "#d9a036", "#ff5c62",
    ],
);
const INK: BasePalette = palette(
    "ink",
    false,
    [
        "#07080d", "#0b0d14", "#11141c", "#1a1e28", "#1e222e", "#32384a", "#eef0f5", "#a3a9b8",
        "#8890a4", "#eef0f5", "#0b0d14", "#4cc38a", "#d9a036", "#ff5c62",
    ],
);
const PAPER: BasePalette = palette(
    "paper",
    true,
    [
        "#f4f4f5", "#fafafa", "#ffffff", "#ececef", "#dcdce0", "#c2c2c8", "#171717", "#4b4b52",
        "#5c5c63", "#171717", "#ffffff", "#166534", "#855800", "#c0121b",
    ],
);

impl ThemeTokens {
    pub fn from_preferences(prefs: &UiPreferences, color_profile: TermProfile) -> Self {
        let theme = to_opaline_theme(prefs);
        // Convert per-call without mutating opaline's global atomic depth flag.
        let depth = color_depth_for(color_profile);
        let tok = |name: &str| to_ratatui_color(theme.color(name), depth);

        Self {
            chrome: tok("bg.chrome"),
            base: tok("bg.base"),
            surface: tok("bg.surface"),
            raised: tok("bg.raised"),
            hairline: tok("border.hairline"),
            border_strong: tok("border.strong"),
            text: tok("text.primary"),
            sub: tok("text.sub"),
            muted: tok("text.muted"),
            btn_bg: tok("button.bg"),
            btn_fg: tok("button.fg"),
            accent: tok("accent.primary"),
            ok: tok("status.ok"),
            warn: tok("status.warn"),
            danger: tok("status.danger"),
            border_type: border_type_for(prefs.corners),
            density: prefs.density,
            corners: prefs.corners,
            color_profile,
            is_light: matches!(prefs.theme, ThemeBase::Paper),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))] // Consumed by TUI screens in Tasks 9-10.
    pub fn density_gap(&self) -> u16 {
        density_gap(self.density)
    }

    pub fn panel_padding(&self) -> Padding {
        density_padding(self.density)
    }

    #[allow(dead_code)] // Consumed by TUI screens in Tasks 9-10.
    pub fn inner_margin(&self) -> Margin {
        let pad = self.panel_padding();
        Margin::new(pad.left, pad.top)
    }

    pub fn panel_block(&self) -> Block<'static> {
        Block::bordered()
            .border_type(self.border_type)
            .border_style(Style::default().fg(self.hairline))
            .style(Style::default().bg(self.surface).fg(self.text))
            .padding(self.panel_padding())
    }

    #[allow(dead_code)] // Consumed by TUI screens in Tasks 9-10.
    pub fn text_style(&self) -> Style {
        Style::default().fg(self.text)
    }

    pub fn muted_style(&self) -> Style {
        Style::default().fg(self.muted)
    }

    #[allow(dead_code)] // Consumed by TUI screens in Tasks 9-10.
    pub fn accent_style(&self) -> Style {
        Style::default().fg(self.accent)
    }

    #[allow(dead_code)] // Consumed by TUI screens in Tasks 9-10.
    pub fn primary_button_style(&self) -> Style {
        Style::default()
            .bg(self.btn_bg)
            .fg(self.btn_fg)
            .add_modifier(Modifier::BOLD)
    }

    /// Resolves any base+accent swatch pair through the active terminal color depth.
    pub fn resolved_accent_color(&self, base: ThemeBase, accent: ThemeAccent) -> Color {
        let hex =
            OpalineColor::from_hex(accent_hex(base, accent)).unwrap_or(OpalineColor::FALLBACK);
        to_ratatui_color(hex, color_depth_for(self.color_profile))
    }
}

/// Detects the current stdout color capability once at TUI startup.
pub fn detect_term_profile() -> TermProfile {
    TermProfile::detect(&io::stdout(), DetectorSettings::new())
}

/// Builds the `opaline::Theme` definition backing `prefs`.
pub fn to_opaline_theme(prefs: &UiPreferences) -> Theme {
    let base = match prefs.theme {
        ThemeBase::Graphite => GRAPHITE,
        ThemeBase::Cinema => CINEMA,
        ThemeBase::Ink => INK,
        ThemeBase::Paper => PAPER,
    };
    let variant = if base.is_light {
        ThemeVariant::Light
    } else {
        ThemeVariant::Dark
    };
    let parse = |hex: &str| OpalineColor::from_hex(hex).unwrap_or(OpalineColor::FALLBACK);
    let mut builder = Theme::builder(format!("{}-{}", base.name, prefs.accent.as_str()))
        .variant(variant)
        .token(
            "accent.primary",
            parse(accent_hex(prefs.theme, prefs.accent)),
        );
    for (key, hex) in base.tokens {
        builder = builder.token(key, parse(hex));
    }
    builder.build()
}

fn accent_hex(base: ThemeBase, accent: ThemeAccent) -> &'static str {
    match (base, accent) {
        (ThemeBase::Paper, ThemeAccent::Blue) => "#0066cc",
        (ThemeBase::Paper, ThemeAccent::Crimson) => "#c0121b",
        (ThemeBase::Paper, ThemeAccent::Teal) => "#0f766e",
        (ThemeBase::Paper, ThemeAccent::Amber) => "#855800",
        (ThemeBase::Paper, ThemeAccent::Sage) => "#166534",
        (ThemeBase::Paper, ThemeAccent::Mono) => "#171717",
        (_, ThemeAccent::Blue) => "#4f9cf9",
        (_, ThemeAccent::Crimson) => "#ff5c62",
        (_, ThemeAccent::Teal) => "#2db4a8",
        (_, ThemeAccent::Amber) => "#d99b26",
        (_, ThemeAccent::Sage) => "#4cc38a",
        (_, ThemeAccent::Mono) => "#ededed",
    }
}

pub const fn border_type_for(corners: UiCorners) -> BorderType {
    match corners {
        UiCorners::Sharp => BorderType::Plain,
        UiCorners::Round => BorderType::Rounded,
    }
}

#[cfg_attr(not(test), allow(dead_code))] // Consumed by TUI screens in Tasks 9-10.
pub const fn density_gap(density: UiDensity) -> u16 {
    match density {
        UiDensity::Compact => 0,
        UiDensity::Airy => 1,
    }
}

pub const fn density_padding(density: UiDensity) -> Padding {
    match density {
        UiDensity::Compact => Padding::new(1, 1, 0, 0),
        UiDensity::Airy => Padding::new(2, 2, 1, 1),
    }
}

fn color_depth_for(profile: TermProfile) -> ColorDepth {
    match profile {
        TermProfile::TrueColor => ColorDepth::TrueColor,
        TermProfile::Ansi256 => ColorDepth::Ansi256,
        TermProfile::Ansi16 => ColorDepth::Ansi16,
        TermProfile::NoColor | TermProfile::NoTty => ColorDepth::NoColor,
    }
}

fn to_ratatui_color(color: OpalineColor, depth: ColorDepth) -> Color {
    match color.at_depth(depth) {
        TerminalColor::Default => Color::Reset,
        TerminalColor::Ansi(index) => ANSI_16[usize::from(index % 16)],
        TerminalColor::Indexed(index) => Color::Indexed(index),
        TerminalColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn to_opaline_rgb(color: Color) -> OpalineColor {
    match color {
        Color::Rgb(r, g, b) => OpalineColor::new(r, g, b),
        Color::Black => OpalineColor::BLACK,
        Color::White => OpalineColor::WHITE,
        Color::Gray => OpalineColor::new(192, 192, 192),
        Color::DarkGray => OpalineColor::new(128, 128, 128),
        _ => OpalineColor::FALLBACK,
    }
}

/// Computes WCAG 2.1 contrast ratio (`1.0`..=`21.0`) between two terminal colors.
#[cfg_attr(not(test), allow(dead_code))] // Verified by unit tests and theme previews.
pub fn wcag_contrast_ratio(fg: Color, bg: Color) -> f64 {
    f64::from(to_opaline_rgb(fg).contrast_ratio(to_opaline_rgb(bg)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_theme_base_and_accent_pairs_meet_wcag_aa() {
        let bases = [
            ThemeBase::Graphite,
            ThemeBase::Cinema,
            ThemeBase::Ink,
            ThemeBase::Paper,
        ];
        let accents = [
            ThemeAccent::Blue,
            ThemeAccent::Crimson,
            ThemeAccent::Teal,
            ThemeAccent::Amber,
            ThemeAccent::Sage,
            ThemeAccent::Mono,
        ];
        for theme in bases {
            for accent in accents {
                let prefs = UiPreferences {
                    theme,
                    accent,
                    ..UiPreferences::default()
                };
                let t = ThemeTokens::from_preferences(&prefs, TermProfile::TrueColor);
                for (surf, bg) in [("base", t.base), ("raised", t.raised)] {
                    for (role, fg) in [
                        ("text", t.text),
                        ("sub", t.sub),
                        ("muted", t.muted),
                        ("accent", t.accent),
                        ("ok", t.ok),
                        ("warn", t.warn),
                        ("danger", t.danger),
                    ] {
                        let ratio = wcag_contrast_ratio(fg, bg);
                        assert!(
                            ratio >= 4.5,
                            "{theme}/{accent} {role} on {surf}: {ratio:.2}"
                        );
                    }
                }
                let btn_ratio = wcag_contrast_ratio(t.btn_fg, t.btn_bg);
                assert!(btn_ratio >= 4.5, "{theme}/{accent} button: {btn_ratio:.2}");
            }
        }
    }

    #[test]
    fn corners_and_density_map_to_expected_layout_tokens() {
        let sharp =
            ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor);
        let round_prefs = UiPreferences {
            corners: UiCorners::Round,
            density: UiDensity::Airy,
            ..UiPreferences::default()
        };
        let round = ThemeTokens::from_preferences(&round_prefs, TermProfile::TrueColor);
        assert_eq!(
            (sharp.border_type, sharp.density_gap()),
            (BorderType::Plain, 0)
        );
        assert_eq!(
            (round.border_type, round.density_gap()),
            (BorderType::Rounded, 1)
        );
    }

    #[test]
    fn termprofile_degrades_truecolor_to_256_16_and_reset() {
        let prefs = UiPreferences::default();
        let c256 = ThemeTokens::from_preferences(&prefs, TermProfile::Ansi256);
        let c16 = ThemeTokens::from_preferences(&prefs, TermProfile::Ansi16);
        let no_color = ThemeTokens::from_preferences(&prefs, TermProfile::NoColor);
        assert!(matches!(c256.accent, Color::Indexed(_)));
        assert!(!matches!(c16.accent, Color::Rgb(_, _, _)));
        assert_eq!(no_color.accent, Color::Reset);
    }
}
