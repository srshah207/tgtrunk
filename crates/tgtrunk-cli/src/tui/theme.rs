//! Apple-calibrated theme engine built on `rat-theme4 5.0.2` and `termprofile 0.2.6`.

use std::borrow::Cow;
use std::io;

use rat_theme4::palette::{Colors, Palette, define_alias};
use rat_theme4::theme::SalsaTheme;
use rat_theme4::themes::{create_dark, create_light};
use ratatui::layout::Margin;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType, Padding};
use termprofile::{DetectorSettings, TermProfile};
use tgtrunk_model::{ThemeAccent, ThemeBase, UiCorners, UiDensity, UiPreferences};

/// Resolved terminal palette, `SalsaTheme`, and spacing tokens for one `UiPreferences` snapshot.
#[derive(Debug)]
#[allow(dead_code)] // `salsa`, `corners`, and `is_light` are consumed by Screens 2-5 migration.
pub struct ThemeTokens {
    pub salsa: SalsaTheme,
    pub chrome: Color,
    pub base: Color,
    pub surface: Color,
    pub card_bg: Color,
    pub sheet_bg: Color,
    pub input_bg: Color,
    pub raised: Color,
    pub btn_secondary_bg: Color,
    pub btn_primary_pressed: Color,
    pub btn_destructive_bg: Color,
    pub hover_bg: Color,
    pub pressed_bg: Color,
    pub divider: Color,
    pub shadow_bg: Color,
    pub keycap_bg: Color,
    pub active_pill_bg: Color,
    pub disabled_bg: Color,
    pub disabled_fg: Color,
    pub hairline: Color,
    pub border_strong: Color,
    pub text: Color,
    pub sub: Color,
    pub muted: Color,
    pub placeholder: Color,
    pub btn_bg: Color,
    pub btn_fg: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub focus_ring: Color,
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
struct BaseRgbSpec {
    name: &'static str,
    is_light: bool,
    chrome: Color,
    base: Color,
    surface: Color,
    sheet_bg: Color,
    input_bg: Color,
    raised: Color,
    hover_bg: Color,
    pressed_bg: Color,
    divider: Color,
    shadow_bg: Color,
    keycap_bg: Color,
    active_pill_bg: Color,
    disabled_bg: Color,
    disabled_fg: Color,
    hairline: Color,
    border_strong: Color,
    text: Color,
    sub: Color,
    muted: Color,
    placeholder: Color,
    btn_bg: Color,
    btn_fg: Color,
    ok: Color,
    warn: Color,
    danger: Color,
    focus_ring: Color,
    accent_hover: Color,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}

// Apple macOS Sequoia Dark palette (`#1C1C1E` chrome / `#242426` stage / `#2A2A2D` card / `#2C2C2E` sheet).
const GRAPHITE: BaseRgbSpec = BaseRgbSpec {
    name: "Graphite",
    is_light: false,
    chrome: rgb(0x1C, 0x1C, 0x1E),
    base: rgb(0x1C, 0x1C, 0x1E),
    surface: rgb(0x24, 0x24, 0x26),
    sheet_bg: rgb(0x2C, 0x2C, 0x2E),
    input_bg: rgb(0x1C, 0x1C, 0x1E),
    raised: rgb(0x2A, 0x2A, 0x2D),
    hover_bg: rgb(0x48, 0x48, 0x4D),
    pressed_bg: rgb(0x2E, 0x2E, 0x32),
    divider: rgb(0x3A, 0x3A, 0x3E),
    shadow_bg: rgb(0x12, 0x12, 0x14),
    keycap_bg: rgb(0x3A, 0x3A, 0x3E),
    active_pill_bg: rgb(0x1E, 0x32, 0x4A),
    disabled_bg: rgb(0x34, 0x34, 0x38),
    disabled_fg: rgb(0x7A, 0x7A, 0x80),
    hairline: rgb(0x3A, 0x3A, 0x3E),
    border_strong: rgb(0x42, 0x42, 0x46),
    text: rgb(0xF5, 0xF5, 0xF7),
    sub: rgb(0xC7, 0xC7, 0xCC),
    muted: rgb(0xA1, 0xA1, 0xA6),
    placeholder: rgb(0x6E, 0x6E, 0x73),
    btn_bg: rgb(0x00, 0x71, 0xE3),
    btn_fg: rgb(0xFF, 0xFF, 0xFF),
    ok: rgb(0x30, 0xD1, 0x58),
    warn: rgb(0xFF, 0x9F, 0x0A),
    danger: rgb(0xFF, 0x78, 0x72),
    focus_ring: rgb(0x0A, 0x84, 0xFF),
    accent_hover: rgb(0x40, 0x9C, 0xFF),
};

const CINEMA: BaseRgbSpec = BaseRgbSpec {
    name: "Cinema",
    is_light: false,
    chrome: rgb(0x0A, 0x0A, 0x0A),
    base: rgb(0x10, 0x10, 0x10),
    surface: rgb(0x16, 0x16, 0x16),
    sheet_bg: rgb(0x21, 0x21, 0x24),
    input_bg: rgb(0x0D, 0x0D, 0x0F),
    raised: rgb(0x21, 0x21, 0x21),
    hover_bg: rgb(0x30, 0x30, 0x33),
    pressed_bg: rgb(0x18, 0x18, 0x1A),
    divider: rgb(0x22, 0x22, 0x24),
    shadow_bg: rgb(0x05, 0x05, 0x06),
    keycap_bg: rgb(0x22, 0x22, 0x26),
    active_pill_bg: rgb(0x1A, 0x2A, 0x3C),
    disabled_bg: rgb(0x21, 0x21, 0x24),
    disabled_fg: rgb(0x6E, 0x6E, 0x73),
    hairline: rgb(0x22, 0x22, 0x24),
    border_strong: rgb(0x38, 0x38, 0x3C),
    text: rgb(0xF5, 0xF5, 0xF5),
    sub: rgb(0xA8, 0xA8, 0xA8),
    muted: rgb(0x8D, 0x8D, 0x92),
    placeholder: rgb(0x58, 0x58, 0x5D),
    btn_bg: rgb(0xF5, 0xF5, 0xF5),
    btn_fg: rgb(0x0A, 0x0A, 0x0A),
    ok: rgb(0x4C, 0xC3, 0x8A),
    warn: rgb(0xD9, 0xA0, 0x36),
    danger: rgb(0xFF, 0x5C, 0x62),
    focus_ring: rgb(0x0A, 0x84, 0xFF),
    accent_hover: rgb(0x66, 0xB2, 0xFF),
};

const INK: BaseRgbSpec = BaseRgbSpec {
    name: "Ink",
    is_light: false,
    chrome: rgb(0x07, 0x08, 0x0D),
    base: rgb(0x0B, 0x0D, 0x14),
    surface: rgb(0x11, 0x14, 0x1C),
    sheet_bg: rgb(0x1A, 0x1E, 0x28),
    input_bg: rgb(0x09, 0x0B, 0x11),
    raised: rgb(0x1A, 0x1E, 0x28),
    hover_bg: rgb(0x27, 0x2C, 0x38),
    pressed_bg: rgb(0x14, 0x17, 0x20),
    divider: rgb(0x1E, 0x22, 0x2E),
    shadow_bg: rgb(0x04, 0x05, 0x08),
    keycap_bg: rgb(0x1D, 0x22, 0x2E),
    active_pill_bg: rgb(0x17, 0x28, 0x3D),
    disabled_bg: rgb(0x1A, 0x1E, 0x28),
    disabled_fg: rgb(0x6B, 0x72, 0x85),
    hairline: rgb(0x1E, 0x22, 0x2E),
    border_strong: rgb(0x32, 0x38, 0x4A),
    text: rgb(0xEE, 0xF0, 0xF5),
    sub: rgb(0xA3, 0xA9, 0xB8),
    muted: rgb(0x88, 0x90, 0xA4),
    placeholder: rgb(0x54, 0x5B, 0x6B),
    btn_bg: rgb(0xEE, 0xF0, 0xF5),
    btn_fg: rgb(0x0B, 0x0D, 0x14),
    ok: rgb(0x4C, 0xC3, 0x8A),
    warn: rgb(0xD9, 0xA0, 0x36),
    danger: rgb(0xFF, 0x69, 0x70),
    focus_ring: rgb(0x40, 0x9C, 0xFF),
    accent_hover: rgb(0x66, 0xB2, 0xFF),
};

// Apple macOS Sequoia Light palette (`#F5F5F7` sidebar / `#FFFFFF` canvas / `#F2F2F7` cards).
const PAPER: BaseRgbSpec = BaseRgbSpec {
    name: "Paper",
    is_light: true,
    chrome: rgb(0xF5, 0xF5, 0xF7),
    base: rgb(0xFF, 0xFF, 0xFF),
    surface: rgb(0xFF, 0xFF, 0xFF),
    sheet_bg: rgb(0xF2, 0xF2, 0xF7),
    input_bg: rgb(0xFF, 0xFF, 0xFF),
    raised: rgb(0xE5, 0xE5, 0xEA),
    hover_bg: rgb(0xE5, 0xE5, 0xEA),
    pressed_bg: rgb(0xF2, 0xF2, 0xF7),
    divider: rgb(0xD1, 0xD1, 0xD6),
    shadow_bg: rgb(0xC8, 0xC8, 0xCE),
    keycap_bg: rgb(0xE5, 0xE5, 0xEA),
    active_pill_bg: rgb(0xE3, 0xF0, 0xFF),
    disabled_bg: rgb(0xE5, 0xE5, 0xEA),
    disabled_fg: rgb(0x8E, 0x8E, 0x93),
    hairline: rgb(0xD1, 0xD1, 0xD6),
    border_strong: rgb(0xAE, 0xAE, 0xB2),
    text: rgb(0x1D, 0x1D, 0x1F),
    sub: rgb(0x48, 0x48, 0x4A),
    muted: rgb(0x55, 0x55, 0x59),
    placeholder: rgb(0x63, 0x63, 0x66),
    btn_bg: rgb(0x00, 0x71, 0xE3),
    btn_fg: rgb(0xFF, 0xFF, 0xFF),
    ok: rgb(0x16, 0x65, 0x34),
    warn: rgb(0x7A, 0x4F, 0x00),
    danger: rgb(0xB8, 0x10, 0x18),
    focus_ring: rgb(0x00, 0x71, 0xE3),
    accent_hover: rgb(0x00, 0x5B, 0xB5),
};

/// Explicit per-cell styles for `FileTableAdapter`, avoiding `rat-ftable` `revert_style` flips.
#[derive(Debug, Clone, Copy)]
pub struct FileRowStyles {
    pub base: Style,
    pub name: Style,
    pub meta: Style,
    pub status_ok: Style,
    pub status_accent: Style,
    pub status_warn: Style,
}

impl ThemeTokens {
    /// Returns WCAG AA selection/pressed/hover/normal styles for every file-table column.
    pub fn file_row_styles(&self, focused: bool, selected: bool, hovered: bool) -> FileRowStyles {
        self.file_row_styles_ext(focused, selected, hovered, false)
    }

    pub fn file_row_styles_ext(
        &self,
        focused: bool,
        selected: bool,
        hovered: bool,
        pressed: bool,
    ) -> FileRowStyles {
        if pressed {
            // Immediate frame-1 tactile press tint (`#005BB5`).
            let bg = adapt_for_profile(rgb(0x00, 0x5B, 0xB5), self.color_profile);
            let fg = adapt_for_profile(rgb(0xFF, 0xFF, 0xFF), self.color_profile);
            let base = Style::default().bg(bg).fg(fg);
            return FileRowStyles {
                base,
                name: base.add_modifier(Modifier::BOLD),
                meta: base,
                status_ok: base,
                status_accent: base,
                status_warn: base.add_modifier(Modifier::BOLD),
            };
        }
        if selected && focused {
            // GOTCHA: Never use `Cinema`/`Ink` white `btn_bg` for dark-mode row selection;
            // keep crisp Apple Blue (`#0071E3`) with `#FFFFFF` (4.70:1 WCAG AA) on every column.
            let apple_blue = adapt_for_profile(rgb(0x00, 0x71, 0xE3), self.color_profile);
            let bg = if self.is_light {
                self.btn_bg
            } else {
                apple_blue
            };
            let fg = adapt_for_profile(rgb(0xFF, 0xFF, 0xFF), self.color_profile);
            let base = Style::default().bg(bg).fg(fg);
            return FileRowStyles {
                base,
                name: base.add_modifier(Modifier::BOLD),
                meta: base,
                status_ok: base,
                status_accent: base,
                status_warn: base.add_modifier(Modifier::BOLD),
            };
        }
        if selected {
            let bg = self.sheet_bg;
            let base = Style::default().bg(bg).fg(self.text);
            return FileRowStyles {
                base,
                name: base.add_modifier(Modifier::BOLD),
                meta: Style::default().bg(bg).fg(self.sub),
                status_ok: Style::default().bg(bg).fg(self.ok),
                status_accent: Style::default().bg(bg).fg(self.accent),
                status_warn: Style::default().bg(bg).fg(self.warn),
            };
        }
        let bg = if hovered { self.hover_bg } else { self.surface };
        let base = Style::default().bg(bg).fg(self.text);
        FileRowStyles {
            base,
            name: base,
            meta: Style::default().bg(bg).fg(self.muted),
            status_ok: Style::default().bg(bg).fg(self.ok),
            status_accent: Style::default().bg(bg).fg(self.accent),
            status_warn: Style::default().bg(bg).fg(self.warn),
        }
    }

    pub fn from_preferences(prefs: &UiPreferences, color_profile: TermProfile) -> Self {
        let raw = base_spec(prefs.theme);
        let raw_accent = accent_rgb(prefs.theme, prefs.accent);
        let adapt = |c: Color| adapt_for_profile(c, color_profile);

        let chrome = adapt(raw.chrome);
        let base = adapt(raw.base);
        let surface = adapt(raw.surface);
        let card_bg = adapt(raw.raised);
        let sheet_bg = adapt(raw.sheet_bg);
        let input_bg = adapt(raw.input_bg);
        let raised = adapt(raw.raised);
        let btn_secondary_bg = adapt(if raw.is_light {
            rgb(0xE5, 0xE5, 0xEA)
        } else {
            rgb(0x3A, 0x3A, 0x3E)
        });
        let btn_primary_pressed = adapt(rgb(0x00, 0x5B, 0xB5));
        let btn_destructive_bg = adapt(if raw.is_light {
            rgb(0xFF, 0xE5, 0xE5)
        } else {
            rgb(0x3D, 0x22, 0x24)
        });
        let hover_bg = adapt(raw.hover_bg);
        let pressed_bg = adapt(raw.pressed_bg);
        let divider = adapt(raw.divider);
        let shadow_bg = adapt(raw.shadow_bg);
        let keycap_bg = adapt(raw.keycap_bg);
        let active_pill_bg = adapt(raw.active_pill_bg);
        let disabled_bg = adapt(raw.disabled_bg);
        let disabled_fg = adapt(raw.disabled_fg);
        let hairline = adapt(raw.hairline);
        let border_strong = adapt(raw.border_strong);
        let text = adapt(raw.text);
        let sub = adapt(raw.sub);
        let muted = adapt(raw.muted);
        let placeholder = adapt(raw.placeholder);
        let btn_bg = adapt(raw.btn_bg);
        let btn_fg = adapt(raw.btn_fg);
        let accent = adapt(raw_accent);
        let accent_hover = adapt(raw.accent_hover);
        let focus_ring = adapt(raw.focus_ring);
        let ok = adapt(raw.ok);
        let warn = adapt(raw.warn);
        let danger = adapt(raw.danger);

        let pal = build_palette(
            raw.name,
            raw.is_light,
            &PaletteColors {
                chrome,
                base,
                surface,
                raised,
                hairline,
                text,
                muted,
                accent,
                focus_ring,
                btn_bg,
                btn_fg,
                ok,
                warn,
                danger,
            },
        );
        let salsa = if raw.is_light {
            create_light(pal)
        } else {
            create_dark(pal)
        };

        Self {
            salsa,
            chrome,
            base,
            surface,
            card_bg,
            sheet_bg,
            input_bg,
            raised,
            btn_secondary_bg,
            btn_primary_pressed,
            btn_destructive_bg,
            hover_bg,
            pressed_bg,
            divider,
            shadow_bg,
            keycap_bg,
            active_pill_bg,
            disabled_bg,
            disabled_fg,
            hairline,
            border_strong,
            text,
            sub,
            muted,
            placeholder,
            btn_bg,
            btn_fg,
            accent,
            accent_hover,
            focus_ring,
            ok,
            warn,
            danger,
            border_type: border_type_for(prefs.corners),
            density: prefs.density,
            corners: prefs.corners,
            color_profile,
            is_light: raw.is_light,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn density_gap(&self) -> u16 {
        density_gap(self.density)
    }

    pub fn panel_padding(&self) -> Padding {
        density_padding(self.density)
    }

    #[allow(dead_code)]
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

    #[allow(dead_code)]
    pub fn text_style(&self) -> Style {
        Style::default().fg(self.text)
    }

    pub fn muted_style(&self) -> Style {
        Style::default().fg(self.muted)
    }

    #[allow(dead_code)]
    pub fn accent_style(&self) -> Style {
        Style::default().fg(self.accent)
    }

    #[allow(dead_code)]
    pub fn primary_button_style(&self) -> Style {
        Style::default()
            .bg(self.btn_bg)
            .fg(self.btn_fg)
            .add_modifier(Modifier::BOLD)
    }

    /// Resolves any base+accent swatch pair through the active terminal color depth.
    pub fn resolved_accent_color(&self, base: ThemeBase, accent: ThemeAccent) -> Color {
        adapt_for_profile(accent_rgb(base, accent), self.color_profile)
    }
}

struct PaletteColors {
    chrome: Color,
    base: Color,
    surface: Color,
    raised: Color,
    hairline: Color,
    text: Color,
    muted: Color,
    accent: Color,
    focus_ring: Color,
    btn_bg: Color,
    btn_fg: Color,
    ok: Color,
    warn: Color,
    danger: Color,
}

// Kept strictly sorted because `rat-theme4` looks up aliases by binary search.
const PALETTE_ALIASES: &[(Cow<'static, str>, rat_theme4::palette::ColorIdx)] = &[
    define_alias("button-base.bg", Colors::Purple, 0),
    define_alias("container-arrow.fg", Colors::Gray, 0),
    define_alias("container-base.bg", Colors::Black, 0),
    define_alias("container-border.fg", Colors::Magenta, 0),
    define_alias("dialog-arrow.fg", Colors::Gray, 0),
    define_alias("dialog-base.bg", Colors::RedPink, 0),
    define_alias("dialog-border.fg", Colors::Magenta, 0),
    define_alias("disabled.bg", Colors::RedPink, 0),
    define_alias("document-arrow.fg", Colors::Gray, 0),
    define_alias("document-base.bg", Colors::Black, 0),
    define_alias("document-border.fg", Colors::Magenta, 0),
    define_alias("focus.bg", Colors::Blue, 0),
    define_alias("footer.bg", Colors::DeepBlue, 0),
    define_alias("footer.fg", Colors::Gray, 0),
    define_alias("header.bg", Colors::DeepBlue, 0),
    define_alias("header.fg", Colors::White, 0),
    define_alias("hover.bg", Colors::Purple, 0),
    define_alias("input-focus.bg", Colors::Purple, 0),
    define_alias("input-select.bg", Colors::Primary, 0),
    define_alias("input.bg", Colors::Black, 0),
    define_alias("invalid.bg", Colors::Red, 0),
    define_alias("key-binding.bg", Colors::Purple, 0),
    define_alias("label.fg", Colors::White, 0),
    define_alias("md+hidden", Colors::None, 0),
    define_alias("menu-base.bg", Colors::DeepBlue, 0),
    define_alias("month-header.fg", Colors::Gray, 0),
    define_alias("popup-arrow.fg", Colors::Gray, 0),
    define_alias("popup-base.bg", Colors::RedPink, 0),
    define_alias("popup-border.fg", Colors::Magenta, 0),
    define_alias("select.bg", Colors::Blue, 0),
    define_alias("shadow.bg", Colors::None, 0),
    define_alias("status-base.bg", Colors::DeepBlue, 0),
    define_alias("title.bg", Colors::RedPink, 0),
    define_alias("title.fg", Colors::White, 0),
    define_alias("week-header.fg", Colors::Gray, 0),
];

fn build_palette(name: &'static str, is_light: bool, c: &PaletteColors) -> Palette {
    let ramp = |v: Color| [v, v, v, v, v, v, v, v];
    Palette {
        theme_name: Cow::Borrowed(name),
        theme: Cow::Borrowed(if is_light { "Light" } else { "Dark" }),
        name: Cow::Borrowed(name),
        doc: Cow::Borrowed("TgTrunk Apple-calibrated palette"),
        generator: Cow::Borrowed("tgtrunk"),
        color: [
            ramp(if is_light { c.btn_fg } else { c.text }), // TextLight
            ramp(if is_light { c.text } else { c.btn_fg }), // TextDark
            ramp(c.focus_ring),                             // Primary
            ramp(c.accent),                                 // Secondary
            ramp(c.text),                                   // White
            ramp(c.base),                                   // Black
            ramp(c.muted),                                  // Gray
            ramp(c.danger),                                 // Red
            ramp(c.warn),                                   // Orange
            ramp(c.warn),                                   // Yellow
            ramp(c.ok),                                     // LimeGreen
            ramp(c.ok),                                     // Green
            ramp(c.accent),                                 // BlueGreen
            ramp(c.accent),                                 // Cyan
            ramp(c.btn_bg),                                 // Blue
            ramp(c.chrome),                                 // DeepBlue
            ramp(c.raised),                                 // Purple
            ramp(c.hairline),                               // Magenta
            ramp(c.surface),                                // RedPink
        ],
        aliased: Cow::Borrowed(PALETTE_ALIASES),
    }
}

/// Detects terminal color depth with explicit per-OS promotions (fixes Windows Terminal unset `TERM`).
pub fn detect_term_profile() -> TermProfile {
    let detected = TermProfile::detect(&io::stdout(), DetectorSettings::new());
    let has_no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let has_wt_session = std::env::var_os("WT_SESSION").is_some();
    let term_program = std::env::var("TERM_PROGRAM").ok();
    let colorterm = std::env::var("COLORTERM").ok();
    let term = std::env::var("TERM").ok();
    resolve_term_profile_for_os(
        detected,
        has_no_color,
        has_wt_session,
        term_program.as_deref(),
        colorterm.as_deref(),
        term.as_deref(),
    )
}

pub fn resolve_term_profile_for_os(
    detected: TermProfile,
    has_no_color: bool,
    has_wt_session: bool,
    term_program: Option<&str>,
    colorterm: Option<&str>,
    term: Option<&str>,
) -> TermProfile {
    if has_no_color {
        return TermProfile::NoColor;
    }
    let truecolor_env = colorterm
        .is_some_and(|c| c.eq_ignore_ascii_case("truecolor") || c.eq_ignore_ascii_case("24bit"));
    #[cfg(target_os = "windows")]
    {
        let _ = term;
        let modern_prog = term_program
            .is_some_and(|p| matches!(p, "WezTerm" | "vscode" | "Hyper" | "Windows_Terminal"));
        if has_wt_session || truecolor_env || modern_prog {
            TermProfile::TrueColor
        } else {
            detected
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (has_wt_session, term);
        if term_program == Some("Apple_Terminal") {
            return detected.min(TermProfile::Ansi256);
        }
        let modern_prog = term_program.is_some_and(|p| {
            matches!(
                p,
                "iTerm.app" | "WezTerm" | "ghostty" | "vscode" | "WarpTerminal"
            )
        });
        if truecolor_env || modern_prog {
            TermProfile::TrueColor
        } else {
            detected
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = (has_wt_session, term_program);
        let modern_term = term.is_some_and(|t| {
            ["kitty", "alacritty", "wezterm", "ghostty", "foot"]
                .iter()
                .any(|k| t.to_ascii_lowercase().contains(k))
        });
        if truecolor_env || modern_term {
            TermProfile::TrueColor
        } else {
            detected
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        // M4+: mobile terminals are not used; return detected profile verbatim.
        let _ = (has_wt_session, term_program, colorterm, term, truecolor_env);
        detected
    }
}

/// Returns the native paste shortcut label for the active OS.
pub const fn os_paste_shortcut() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Cmd+V"
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        "Ctrl+V"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "Paste"
    }
}

/// Returns the native show/hide shortcut label for the active OS.
pub const fn os_reveal_shortcut() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Opt+S"
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        "Alt+S"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "Show"
    }
}

const fn base_spec(theme: ThemeBase) -> BaseRgbSpec {
    match theme {
        ThemeBase::Graphite => GRAPHITE,
        ThemeBase::Cinema => CINEMA,
        ThemeBase::Ink => INK,
        ThemeBase::Paper => PAPER,
    }
}

const fn accent_rgb(base: ThemeBase, accent: ThemeAccent) -> Color {
    match (base, accent) {
        (ThemeBase::Paper, ThemeAccent::Blue) => rgb(0x00, 0x5B, 0xB8),
        (ThemeBase::Paper, ThemeAccent::Crimson) => rgb(0xB8, 0x10, 0x18),
        (ThemeBase::Paper, ThemeAccent::Teal) => rgb(0x0C, 0x6B, 0x64),
        (ThemeBase::Paper, ThemeAccent::Amber) => rgb(0x7A, 0x4F, 0x00),
        (ThemeBase::Paper, ThemeAccent::Sage) => rgb(0x16, 0x65, 0x34),
        (ThemeBase::Paper, ThemeAccent::Mono) => rgb(0x1D, 0x1D, 0x1F),
        // Dark-accessible Apple Blue (`>= 4.5:1` even on elevated `#36363A`).
        (_, ThemeAccent::Blue) => rgb(0x63, 0xB3, 0xFF),
        (_, ThemeAccent::Crimson) => rgb(0xFF, 0x7A, 0x7E),
        (_, ThemeAccent::Teal) => rgb(0x3B, 0xCC, 0xBF),
        (_, ThemeAccent::Amber) => rgb(0xFF, 0xAD, 0x26),
        (_, ThemeAccent::Sage) => rgb(0x52, 0xD9, 0x8F),
        (_, ThemeAccent::Mono) => rgb(0xF5, 0xF5, 0xF7),
    }
}

fn adapt_for_profile(color: Color, profile: TermProfile) -> Color {
    match profile {
        TermProfile::TrueColor => color,
        TermProfile::NoColor | TermProfile::NoTty => Color::Reset,
        TermProfile::Ansi256 | TermProfile::Ansi16 => {
            profile.adapt_color(color).unwrap_or(Color::Reset)
        }
    }
}

pub const fn border_type_for(corners: UiCorners) -> BorderType {
    match corners {
        UiCorners::Sharp => BorderType::Plain,
        UiCorners::Round => BorderType::Rounded,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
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

/// Computes W3C WCAG 2.1 contrast ratio (`1.0`..=`21.0`) between two RGB terminal colors.
#[cfg_attr(not(test), allow(dead_code))]
pub fn wcag_contrast_ratio(fg: Color, bg: Color) -> f64 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn relative_luminance(color: Color) -> f64 {
    let (r, g, b) = match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (0, 0, 0),
        Color::White => (255, 255, 255),
        Color::Gray => (192, 192, 192),
        _ => (128, 128, 128),
    };
    let lin = |ch: u8| {
        let s = f64::from(ch) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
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
                for (surf, bg) in [
                    ("base", t.base),
                    ("surface", t.surface),
                    ("raised", t.raised),
                ] {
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
