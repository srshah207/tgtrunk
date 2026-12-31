//! GOAL: Clickable Apple Sequoia tab renderers for all 6 System Settings panes.
//! FLOW: `settings_macos::render` dispatches active tab -> `MacCard` + `MacToggle` + `MacButton`.
//! INVARIANT: Zero legacy `(l)`/`[u]`/`(p)` hints, zero `U+26A0`, numeric IDs ONLY in `TechnicalInfo`.

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::layout::{Constraint as C, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tgtrunk_model::{DeletePolicy, SyncMode, ThemeAccent, ThemeBase, UiCorners, UiDensity};

use super::mac_card::{MacCard, MacToggle};
use super::mac_controls::{ButtonState, ButtonVariant, MacButton};
use super::settings::TechnicalPaths;
use super::settings_macos::{MacSettingsHits, SettingsHitTarget};
use super::state::{AppState, FileStatusKind, UpdateViewState};
use super::text_fit::{format_parenthesized_dest, truncate_end, truncate_middle};
use super::theme::ThemeTokens;
use super::workspace::leaf_folder_name;

pub fn render_general(
    f: &mut Frame<'_>,
    area: Rect,
    s: &AppState,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let cards = Layout::vertical([
        C::Length(4),
        C::Length(1),
        C::Length(4),
        C::Length(1),
        C::Length(4),
        C::Min(0),
    ])
    .split(area);
    let b1 = MacCard::render(f, cards[0], Some("STARTUP & BACKGROUND"), t);
    toggle_row(
        f,
        Rect::new(b1.x, b1.y, b1.width, 1),
        "Start TgTrunk when I sign in",
        s.preferences.start_at_login,
        SettingsHitTarget::ToggleLogin,
        hits,
        t,
    );

    let b2 = MacCard::render(f, cards[2], Some("NOTIFICATIONS"), t);
    let notify_modes = tgtrunk_model::DesktopNotifyMode::ALL;
    let btn_specs: Vec<(tgtrunk_model::DesktopNotifyMode, ButtonVariant, u16)> = notify_modes
        .iter()
        .map(|&m| {
            let v = if s.preferences.desktop_notify_mode == m {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            };
            (m, v, MacButton::width(m.label(), v))
        })
        .collect();
    let mut n_constraints = vec![C::Min(10)];
    for &(_, _, w) in &btn_specs {
        n_constraints.push(C::Length(1));
        n_constraints.push(C::Length(w));
    }
    let nrow = Layout::horizontal(n_constraints).split(Rect::new(b2.x, b2.y, b2.width, 1));
    f.render_widget(
        Paragraph::new(Line::styled(
            "Desktop notifications",
            Style::default().fg(t.text).bg(t.card_bg),
        )),
        nrow[0],
    );
    for (i, &(mode, variant, _)) in btn_specs.iter().enumerate() {
        let slot = nrow[2 + i * 2];
        MacButton::render_frame(
            f,
            slot,
            mode.label(),
            variant,
            ButtonState::Normal,
            t.card_bg,
            t,
        );
        hits.push(slot, SettingsHitTarget::SetNotifyMode(mode));
    }

    let b3 = MacCard::render(f, cards[4], Some("UPDATES"), t);
    let (upd, upd_color, primary_btn, secondary_btn) = match &s.update_state {
        UpdateViewState::Available(r) => (
            format!("Update v{} available", r.version),
            t.accent,
            Some((
                "Update Now",
                ButtonVariant::Primary,
                SettingsHitTarget::StartUpdate,
            )),
            Some(("Check for Updates", SettingsHitTarget::CheckUpdates)),
        ),
        UpdateViewState::Checking => ("Checking for updates…".to_owned(), t.muted, None, None),
        UpdateViewState::Updating => (
            "Downloading and verifying update…".to_owned(),
            t.accent,
            None,
            None,
        ),
        UpdateViewState::AfterUpdate {
            version,
            previous_version,
            ..
        } => (
            format!("Updated to v{version} — restart to finish"),
            t.ok,
            previous_version.as_ref().map(|_| {
                (
                    "Roll Back",
                    ButtonVariant::Secondary,
                    SettingsHitTarget::RollbackUpdate,
                )
            }),
            None,
        ),
        UpdateViewState::Error(msg) => (
            truncate_end(msg, usize::from(b3.width).saturating_sub(18)),
            t.warn,
            Some((
                "Retry",
                ButtonVariant::Secondary,
                SettingsHitTarget::CheckUpdates,
            )),
            None,
        ),
        UpdateViewState::Idle => (
            format!("TgTrunk v{} · Up to date", env!("CARGO_PKG_VERSION")),
            t.text,
            Some((
                "Check for Updates",
                ButtonVariant::Secondary,
                SettingsHitTarget::CheckUpdates,
            )),
            None,
        ),
    };
    let mut constraints = vec![C::Min(10)];
    if let Some((lbl, variant, _)) = primary_btn {
        constraints.push(C::Length(1));
        constraints.push(C::Length(MacButton::width(lbl, variant)));
    }
    if let Some((lbl, _)) = secondary_btn {
        constraints.push(C::Length(1));
        constraints.push(C::Length(MacButton::width(lbl, ButtonVariant::Secondary)));
    }
    let row = Layout::horizontal(constraints).split(Rect::new(b3.x, b3.y, b3.width, 1));
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(&upd, usize::from(row[0].width)),
            Style::default().fg(upd_color).bg(t.card_bg),
        )),
        row[0],
    );
    let mut col_idx = 2;
    if let Some((lbl, variant, target)) = primary_btn {
        MacButton::render_frame(
            f,
            row[col_idx],
            lbl,
            variant,
            ButtonState::Normal,
            t.card_bg,
            t,
        );
        hits.push(row[col_idx], target);
        col_idx += 2;
    }
    if let Some((lbl, target)) = secondary_btn {
        MacButton::render_frame(
            f,
            row[col_idx],
            lbl,
            ButtonVariant::Secondary,
            ButtonState::Normal,
            t.card_bg,
            t,
        );
        hits.push(row[col_idx], target);
    }
}

pub fn render_sync_rules(
    f: &mut Frame<'_>,
    area: Rect,
    s: &AppState,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let rows = Layout::vertical([C::Length(8), C::Length(1), C::Min(5)]).split(area);
    let def_body = MacCard::render(f, rows[0], Some("DEFAULTS FOR NEW FOLDERS"), t);
    let mode_lbl = format!(
        "{}  ▾",
        super::policy_labels::storage_mode_short_label(s.preferences.default_sync_mode)
    );
    let del_lbl = format!(
        "{}  ▾",
        super::policy_labels::delete_policy_short_label(s.preferences.default_delete_policy)
    );
    button_row(
        f,
        Rect::new(def_body.x, def_body.y, def_body.width, 1),
        "Storage behavior",
        &mode_lbl,
        ButtonVariant::Secondary,
        SettingsHitTarget::CycleDefaultMode,
        hits,
        t,
    );
    MacCard::row_divider(
        f,
        Rect::new(def_body.x, def_body.y + 1, def_body.width, 1),
        t,
    );
    button_row(
        f,
        Rect::new(def_body.x, def_body.y + 2, def_body.width, 1),
        "When deleted locally",
        &del_lbl,
        ButtonVariant::Secondary,
        SettingsHitTarget::CycleDefaultDelete,
        hits,
        t,
    );
    MacCard::row_divider(
        f,
        Rect::new(def_body.x, def_body.y + 3, def_body.width, 1),
        t,
    );
    toggle_row(
        f,
        Rect::new(def_body.x, def_body.y + 4, def_body.width, 1),
        "Keep old versions in Telegram (global)",
        s.preferences.keep_old_versions,
        SettingsHitTarget::ToggleKeepOldVersions,
        hits,
        t,
    );

    let title = format!("ACTIVE SYNCED FOLDERS ({})", s.bindings.len());
    let body = MacCard::render(f, rows[2], Some(&title), t);
    if s.bindings.is_empty() {
        f.render_widget(
            Paragraph::new(Line::styled(
                "No synced folders yet — click + Add Folder above.",
                Style::default().fg(t.muted).bg(t.card_bg),
            )),
            Rect::new(body.x, body.y, body.width, 1),
        );
        return;
    }
    let mut y = body.y;
    for (i, b) in s.bindings.iter().enumerate() {
        if y.saturating_add(3) > body.bottom() {
            break;
        }
        if i > 0 {
            MacCard::row_divider(f, Rect::new(body.x, y, body.width, 1), t);
            y += 1;
            if y.saturating_add(3) > body.bottom() {
                break;
            }
        }
        let bid = b.binding.binding_id;
        let leaf = leaf_folder_name(b.binding.local_root.as_deref());
        let sub = b
            .binding
            .remote_prefix
            .as_ref()
            .map_or_else(|| "/".to_owned(), |p| format!("/{p}"));
        let st_txt = if b.binding.paused {
            "Paused"
        } else {
            "● Active"
        };
        let st_fg = if b.binding.paused { t.warn } else { t.ok };
        let top = Layout::horizontal([C::Min(10), C::Length(9)])
            .split(Rect::new(body.x, y, body.width, 1));
        let head = format!("{leaf}  →  # {} ", b.channel_title);
        let paren = format_parenthesized_dest(
            &sub,
            usize::from(top[0].width).saturating_sub(super::text_fit::display_width(&head)),
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                truncate_end(&format!("{head}{paren}"), usize::from(top[0].width)),
                Style::default()
                    .fg(t.text)
                    .bg(t.card_bg)
                    .add_modifier(Modifier::BOLD),
            )),
            top[0],
        );
        f.render_widget(
            Paragraph::new(Line::styled(
                st_txt,
                Style::default().fg(st_fg).bg(t.card_bg),
            )),
            top[1],
        );

        let path = crate::display_binding_root(b.binding.local_root.as_deref());
        let mode = super::policy_labels::storage_mode_pill(b.binding.sync_mode);
        let del = super::policy_labels::delete_policy_pill(b.binding.delete_policy);
        let del_fg = if b.binding.delete_policy == DeletePolicy::Mirror {
            t.warn
        } else {
            t.muted
        };
        let bstats = s.file_index.binding_stats(b);
        let is_active = b.sync_in_flight
            || s.transfers
                .in_progress_items()
                .iter()
                .any(|x| x.binding_id == bid);
        let items_txt = bstats.item_summary_copy(is_active);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(
                        "{} · {items_txt} · {mode} · ",
                        truncate_middle(&path, usize::from(body.width).saturating_sub(42))
                    ),
                    Style::default().fg(t.muted).bg(t.card_bg),
                ),
                Span::styled(del, Style::default().fg(del_fg).bg(t.card_bg)),
            ])),
            Rect::new(body.x, y + 1, body.width, 1),
        );

        let pause_lbl = if b.binding.paused { "Resume" } else { "Pause" };
        let show_free = b.binding.sync_mode == SyncMode::OnDemand && bstats.evictable_bytes > 0;
        let mut btns: Vec<(&str, ButtonVariant, SettingsHitTarget)> = Vec::with_capacity(6);
        if show_free {
            btns.push((
                "Free Space",
                ButtonVariant::Tinted,
                SettingsHitTarget::BindingFreeSpace(bid),
            ));
        }
        btns.extend([
            (
                "Open",
                ButtonVariant::Secondary,
                SettingsHitTarget::BindingOpen(bid),
            ),
            (
                "Sync",
                ButtonVariant::Secondary,
                SettingsHitTarget::BindingSync(bid),
            ),
            (
                pause_lbl,
                ButtonVariant::Secondary,
                SettingsHitTarget::BindingTogglePause(bid),
            ),
            (
                "Settings",
                ButtonVariant::Tinted,
                SettingsHitTarget::BindingSettings(bid),
            ),
            (
                "Remove",
                ButtonVariant::Destructive,
                SettingsHitTarget::BindingRemove(bid),
            ),
        ]);
        let total_w: u16 = btns
            .iter()
            .map(|(l, v, _)| MacButton::width(l, *v) + 1)
            .sum();
        let mut bx = body.right().saturating_sub(total_w);
        for (lbl, variant, tgt) in btns {
            let bw = MacButton::width(lbl, variant);
            let r = Rect::new(bx, y + 2, bw, 1);
            MacButton::render_frame(f, r, lbl, variant, ButtonState::Normal, t.card_bg, t);
            hits.push(r, tgt);
            bx = bx.saturating_add(bw + 1);
        }
        y += 3;
    }
}

pub fn render_account(
    f: &mut Frame<'_>,
    area: Rect,
    s: &AppState,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let cards = Layout::vertical([
        C::Length(6),
        C::Length(1),
        C::Length(4),
        C::Length(1),
        C::Length(4),
        C::Min(0),
    ])
    .split(area);
    let b1 = MacCard::render(f, cards[0], Some("TELEGRAM ACCOUNT"), t);
    let (status_line, fg) = if let Some(a) = &s.account_info {
        (format!("● Connected · {}", a.display_name), t.ok)
    } else {
        ("● Not signed in".to_owned(), t.muted)
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            status_line,
            Style::default()
                .fg(fg)
                .bg(t.card_bg)
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(b1.x, b1.y, b1.width, 1),
    );
    if let Some(phone) = s
        .account_info
        .as_ref()
        .and_then(|a| a.phone_hint.as_deref())
    {
        f.render_widget(
            Paragraph::new(Line::styled(
                format!("Phone: {phone}"),
                Style::default().fg(t.sub).bg(t.card_bg),
            )),
            Rect::new(b1.x, b1.y + 1, b1.width, 1),
        );
    }
    f.render_widget(
        Paragraph::new(Line::styled(
            format!(
                "Session stored in {} — never leaves this device.",
                crate::os_keychain_name()
            ),
            Style::default().fg(t.muted).bg(t.card_bg),
        )),
        Rect::new(b1.x, b1.y + 2, b1.width, 1),
    );

    let b2 = MacCard::render(f, cards[2], Some("API CREDENTIALS"), t);
    button_row(
        f,
        Rect::new(b2.x, b2.y, b2.width, 1),
        "Telegram app keys saved locally",
        "Update API Keys…",
        ButtonVariant::Secondary,
        SettingsHitTarget::UpdateApiKeys,
        hits,
        t,
    );

    let b3 = MacCard::render(f, cards[4], Some("SIGN OUT"), t);
    button_row(
        f,
        Rect::new(b3.x, b3.y, b3.width, 1),
        "Keeps API keys and synced folders safe",
        "Sign Out of Telegram…",
        ButtonVariant::Destructive,
        SettingsHitTarget::SignOut,
        hits,
        t,
    );
}

pub fn render_appearance(
    f: &mut Frame<'_>,
    area: Rect,
    s: &AppState,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let cards = Layout::vertical([
        C::Length(4),
        C::Length(1),
        C::Length(4),
        C::Length(1),
        C::Length(8),
        C::Min(0),
    ])
    .split(area);
    let b1 = MacCard::render(f, cards[0], Some("THEME BASE"), t);
    pill_strip(
        f,
        Rect::new(b1.x, b1.y, b1.width, 1),
        &[
            (
                "Graphite",
                s.preferences.theme == ThemeBase::Graphite,
                SettingsHitTarget::SetTheme(ThemeBase::Graphite),
            ),
            (
                "Cinema",
                s.preferences.theme == ThemeBase::Cinema,
                SettingsHitTarget::SetTheme(ThemeBase::Cinema),
            ),
            (
                "Ink",
                s.preferences.theme == ThemeBase::Ink,
                SettingsHitTarget::SetTheme(ThemeBase::Ink),
            ),
            (
                "Paper (Light)",
                s.preferences.theme == ThemeBase::Paper,
                SettingsHitTarget::SetTheme(ThemeBase::Paper),
            ),
        ],
        hits,
        t,
    );

    let b2 = MacCard::render(f, cards[2], Some("ACCENT COLOR"), t);
    pill_strip(
        f,
        Rect::new(b2.x, b2.y, b2.width, 1),
        &[
            (
                "Blue",
                s.preferences.accent == ThemeAccent::Blue,
                SettingsHitTarget::SetAccent(ThemeAccent::Blue),
            ),
            (
                "Crimson",
                s.preferences.accent == ThemeAccent::Crimson,
                SettingsHitTarget::SetAccent(ThemeAccent::Crimson),
            ),
            (
                "Teal",
                s.preferences.accent == ThemeAccent::Teal,
                SettingsHitTarget::SetAccent(ThemeAccent::Teal),
            ),
            (
                "Amber",
                s.preferences.accent == ThemeAccent::Amber,
                SettingsHitTarget::SetAccent(ThemeAccent::Amber),
            ),
            (
                "Sage",
                s.preferences.accent == ThemeAccent::Sage,
                SettingsHitTarget::SetAccent(ThemeAccent::Sage),
            ),
            (
                "Mono",
                s.preferences.accent == ThemeAccent::Mono,
                SettingsHitTarget::SetAccent(ThemeAccent::Mono),
            ),
        ],
        hits,
        t,
    );

    let b3 = MacCard::render(f, cards[4], Some("LAYOUT & MOTION"), t);
    button_row(
        f,
        Rect::new(b3.x, b3.y, b3.width, 1),
        "List density",
        if s.preferences.density == UiDensity::Airy {
            "Airy"
        } else {
            "Compact"
        },
        ButtonVariant::Secondary,
        SettingsHitTarget::ToggleDensity,
        hits,
        t,
    );
    MacCard::row_divider(f, Rect::new(b3.x, b3.y + 1, b3.width, 1), t);
    button_row(
        f,
        Rect::new(b3.x, b3.y + 2, b3.width, 1),
        "Card corners",
        if s.preferences.corners == UiCorners::Round {
            "Round"
        } else {
            "Sharp"
        },
        ButtonVariant::Secondary,
        SettingsHitTarget::ToggleCorners,
        hits,
        t,
    );
}

pub fn render_storage(
    f: &mut Frame<'_>,
    area: Rect,
    s: &AppState,
    tech: &TechnicalPaths,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let cards = Layout::vertical([
        C::Length(4),
        C::Length(1),
        C::Length(4),
        C::Length(1),
        C::Length(6),
        C::Min(0),
    ])
    .split(area);
    let b1 = MacCard::render(f, cards[0], Some("LOCAL CACHE"), t);
    button_row(
        f,
        Rect::new(b1.x, b1.y, b1.width, 1),
        &format!(
            "Temporary Telegram cache: {}",
            HumanBytes(tech.tdlib_cache_bytes)
        ),
        "Clear Cache",
        ButtonVariant::Secondary,
        SettingsHitTarget::ClearCache,
        hits,
        t,
    );

    let reclaim_bytes: u64 = s
        .bindings
        .iter()
        .filter(|b| b.binding.sync_mode == SyncMode::OnDemand)
        .map(|b| s.file_index.binding_stats(b).evictable_bytes)
        .sum();
    let b_evict = MacCard::render(f, cards[2], Some("CLOUD-ONLY STORAGE"), t);
    let ev_variant = if reclaim_bytes > 0 {
        ButtonVariant::Tinted
    } else {
        ButtonVariant::Disabled
    };
    button_row(
        f,
        Rect::new(b_evict.x, b_evict.y, b_evict.width, 1),
        &format!(
            "Synced local copies ready to free: {}",
            HumanBytes(reclaim_bytes)
        ),
        "Evict Unused…",
        ev_variant,
        SettingsHitTarget::EvictUnused,
        hits,
        t,
    );

    let skipped = s
        .file_rows
        .iter()
        .filter(|r| r.status == FileStatusKind::Skipped)
        .count();
    let b2 = MacCard::render(f, cards[4], Some("TELEGRAM FILE LIMIT (2 GB)"), t);
    f.render_widget(
        Paragraph::new(Line::styled(
            "Every synced file stays raw and unencrypted — files over 2 GB are skipped, never split.",
            Style::default().fg(t.muted).bg(t.card_bg),
        )),
        Rect::new(b2.x, b2.y, b2.width, 1),
    );
    button_row(
        f,
        Rect::new(b2.x, b2.y + 1, b2.width, 1),
        &format!("{skipped} skipped file(s)"),
        "View Skipped Files →",
        ButtonVariant::Tinted,
        SettingsHitTarget::ViewSkipped,
        hits,
        t,
    );
}

pub fn render_technical(
    f: &mut Frame<'_>,
    area: Rect,
    s: &AppState,
    tech: &TechnicalPaths,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let cards = Layout::vertical([
        C::Length(7),
        C::Length(1),
        C::Length(6),
        C::Length(1),
        C::Min(4),
    ])
    .split(area);
    let b1 = MacCard::render(f, cards[0], Some("DIAGNOSTICS"), t);
    f.render_widget(
        Paragraph::new(vec![
            Line::styled(
                format!("TermProfile: {:?}", t.color_profile),
                Style::default().fg(t.sub).bg(t.card_bg),
            ),
            Line::styled(
                truncate_end(
                    &format!("Database: {}", tech.db_path.display()),
                    usize::from(b1.width),
                ),
                Style::default().fg(t.muted).bg(t.card_bg),
            ),
            Line::styled(
                truncate_end(
                    &format!("Log file: {}", tech.log_path.display()),
                    usize::from(b1.width),
                ),
                Style::default().fg(t.muted).bg(t.card_bg),
            ),
        ]),
        Rect::new(b1.x, b1.y, b1.width, 3),
    );
    let open_w = MacButton::width("Open Log Folder", ButtonVariant::Secondary);
    let copy_w = MacButton::width("Copy Diagnostics", ButtonVariant::Secondary);
    let r_open = Rect::new(b1.x, b1.y + 3, open_w, 1);
    let r_copy = Rect::new(b1.x + open_w + 1, b1.y + 3, copy_w, 1);
    MacButton::render_frame(
        f,
        r_open,
        "Open Log Folder",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.card_bg,
        t,
    );
    MacButton::render_frame(
        f,
        r_copy,
        "Copy Diagnostics",
        ButtonVariant::Secondary,
        ButtonState::Normal,
        t.card_bg,
        t,
    );
    hits.push(r_open, SettingsHitTarget::OpenLogFolder);
    hits.push(r_copy, SettingsHitTarget::CopyDiagnostics);

    let b_dev = MacCard::render(f, cards[2], Some("DEVELOPER"), t);
    toggle_row(
        f,
        Rect::new(b_dev.x, b_dev.y, b_dev.width, 1),
        "Developer mode",
        s.preferences.developer_mode,
        SettingsHitTarget::ToggleDeveloperMode,
        hits,
        t,
    );
    MacCard::row_divider(f, Rect::new(b_dev.x, b_dev.y + 1, b_dev.width, 1), t);
    let cur = tgtrunk_engine::clamp_parallel_transfers(s.preferences.parallel_transfers);
    let dec_v = if s.preferences.developer_mode && cur > tgtrunk_engine::MIN_PARALLEL_TRANSFERS {
        ButtonVariant::Secondary
    } else {
        ButtonVariant::Disabled
    };
    let inc_v = if s.preferences.developer_mode && cur < tgtrunk_engine::MAX_PARALLEL_TRANSFERS {
        ButtonVariant::Secondary
    } else {
        ButtonVariant::Disabled
    };
    let bw_m = MacButton::width("−", dec_v);
    let bw_p = MacButton::width("+", inc_v);
    let row = Layout::horizontal([
        C::Min(10),
        C::Length(1),
        C::Length(bw_m),
        C::Length(3),
        C::Length(bw_p),
    ])
    .split(Rect::new(b_dev.x, b_dev.y + 2, b_dev.width, 1));
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(
                "Parallel transfers (Telegram-safe: 1–4, default 2)",
                usize::from(row[0].width),
            ),
            Style::default()
                .fg(if s.preferences.developer_mode {
                    t.text
                } else {
                    t.muted
                })
                .bg(t.card_bg),
        )),
        row[0],
    );
    MacButton::render_frame(f, row[2], "−", dec_v, ButtonState::Normal, t.card_bg, t);
    f.render_widget(
        Paragraph::new(Line::styled(
            format!(" {cur} "),
            Style::default()
                .fg(if s.preferences.developer_mode {
                    t.text
                } else {
                    t.muted
                })
                .bg(t.card_bg)
                .add_modifier(Modifier::BOLD),
        )),
        row[3],
    );
    MacButton::render_frame(f, row[4], "+", inc_v, ButtonState::Normal, t.card_bg, t);
    hits.push(row[2], SettingsHitTarget::ParallelTransfersDec);
    hits.push(row[4], SettingsHitTarget::ParallelTransfersInc);

    let b2 = MacCard::render(f, cards[4], Some("CHANNEL & INDEX METADATA"), t);
    let lines: Vec<Line<'static>> = s
        .bindings
        .iter()
        .map(|b| {
            let ck = b
                .checkpoint_msg_id
                .map_or_else(|| "none".to_owned(), |m| m.get().to_string());
            Line::styled(
                truncate_end(
                    &format!(
                        "{} -> channel_id={} · checkpoint={ck}",
                        b.channel_title,
                        b.binding.channel_id.get()
                    ),
                    usize::from(b2.width),
                ),
                Style::default().fg(t.muted).bg(t.card_bg),
            )
        })
        .collect();
    f.render_widget(Paragraph::new(lines), b2);
}

fn toggle_row(
    f: &mut Frame<'_>,
    area: Rect,
    label: &str,
    on: bool,
    target: SettingsHitTarget,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let cols = Layout::horizontal([C::Min(8), C::Length(MacToggle::WIDTH)]).split(area);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(label, usize::from(cols[0].width)),
            Style::default().fg(t.text).bg(t.card_bg),
        )),
        cols[0],
    );
    MacToggle::render(f, cols[1], on, false, t.card_bg, t);
    hits.push(area, target);
}

#[allow(clippy::too_many_arguments)]
fn button_row(
    f: &mut Frame<'_>,
    area: Rect,
    label: &str,
    btn_lbl: &str,
    variant: ButtonVariant,
    target: SettingsHitTarget,
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let bw = MacButton::width(btn_lbl, variant).min(area.width.saturating_sub(8));
    let cols = Layout::horizontal([C::Min(8), C::Length(1), C::Length(bw)]).split(area);
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate_end(label, usize::from(cols[0].width)),
            Style::default().fg(t.text).bg(t.card_bg),
        )),
        cols[0],
    );
    MacButton::render_frame(
        f,
        cols[2],
        btn_lbl,
        variant,
        ButtonState::Normal,
        t.card_bg,
        t,
    );
    hits.push(cols[2], target);
}

fn pill_strip(
    f: &mut Frame<'_>,
    area: Rect,
    items: &[(&str, bool, SettingsHitTarget)],
    hits: &mut MacSettingsHits,
    t: &ThemeTokens,
) {
    let mut x = area.x;
    for (lbl, active, tgt) in items {
        let v = if *active {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        };
        let bw = MacButton::width(lbl, v);
        if x.saturating_add(bw) > area.right() {
            break;
        }
        let r = Rect::new(x, area.y, bw, 1);
        MacButton::render_frame(f, r, lbl, v, ButtonState::Normal, t.card_bg, t);
        hits.push(r, *tgt);
        x = x.saturating_add(bw + 1);
    }
}
