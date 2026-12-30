//! `TestBackend` tests for `6A` Settings & updates screen.

use std::path::PathBuf;

use crossterm::event::KeyCode;
use ratatui::style::Color;
use termprofile::TermProfile;
use tgtrunk_model::{AccountInfo, DeviceId, ThemeAccent, ThemeBase};

use crate::release_updater::AvailableRelease;

use super::actions::{Action, HitTarget};
use super::settings;
use super::state::{ActiveScreen, AppState, SettingsCategory, UpdateViewState};
use super::test_screens_late::{
    airy_theme, default_theme, has_all, key, mk_binding, render_buf, render_text,
};
use super::theme::ThemeTokens;

#[test]
fn settings_appearance_swatches_updates_account_signout_and_technical_isolation() {
    let (compact, airy) = (default_theme(), airy_theme());
    let mut state = AppState {
        screen: ActiveScreen::Settings,
        settings_category: SettingsCategory::Appearance,
        connection_status: super::state::ConnectionStatus::Synced,
        account_info: Some(AccountInfo {
            display_name: "Alice".into(),
            phone_hint: Some("+1 ••• ••99".into()),
            username: Some("alice".into()),
            is_premium: false,
        }),
        ..AppState::new()
    };
    state
        .bindings
        .push(mk_binding("Personal", r"D:\Photos", -1_006_062_023_612, 0));
    let mut view = settings::SettingsViewState::new();
    let dev_id = DeviceId::new();
    view.tech = settings::TechnicalPaths {
        data_dir: PathBuf::from(r"C:\tgtrunk\data"),
        db_path: PathBuf::from(r"C:\tgtrunk\data\local.db"),
        log_path: PathBuf::from(r"C:\tgtrunk\logs\tgtrunk.log"),
        device_id: Some(dev_id),
        tdlib_cache_bytes: 12 * 1024 * 1024,
    };

    let app_keys = [
        "Account",
        "Sync defaults",
        "Appearance",
        "Storage",
        "Updates",
        "Technical",
        "Recommended",
        "Graphite",
        "Blue",
        "Crimson",
        "Teal",
        "Amber",
        "Sage",
        "Mono",
    ];
    for (w, h, theme) in [(80, 24, &compact), (80, 24, &airy), (120, 36, &compact)] {
        let (buf, hits) = render_buf(w, h, |f, hits| {
            settings::render(f, f.area(), &state, &mut view, theme, hits);
        });
        let rows: Vec<String> = (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let out = rows.concat();
        has_all(&out, &app_keys, &format!("6A {w}x{h}"));
        let sw = rows.iter().find(|r| r.contains("Accent"));
        assert!(
            sw.is_some_and(|r| ["Blue", "Crimson", "Teal", "Amber", "Sage", "Mono"]
                .iter()
                .all(|s| r.contains(s))),
            "{w}x{h} swatches wrapped"
        );
        assert_eq!(
            hits.hit_test(2, 1),
            Some(&HitTarget::NavItem(ActiveScreen::Files))
        );
        assert!(!out.contains("-1006062023612") && !out.contains('!'));
    }

    state.preferences.theme = ThemeBase::Paper;
    let paper = ThemeTokens::from_preferences(&state.preferences, TermProfile::TrueColor);
    let (pbuf, _) = render_buf(80, 24, |f, hits| {
        settings::render(f, f.area(), &state, &mut view, &paper, hits);
    });
    let mono_fg = (0..24)
        .flat_map(|y| (0..80).map(move |x| (x, y)))
        .rfind(|&(x, y)| pbuf[(x, y)].symbol() == "■")
        .map(|(x, y)| pbuf[(x, y)].fg);
    assert_eq!(mono_fg, Some(Color::Rgb(0x1D, 0x1D, 0x1F)));

    let rs = |st: &AppState, vw: &mut settings::SettingsViewState, th: &ThemeTokens| {
        render_text(80, 24, |f, hits| {
            settings::render(f, f.area(), st, vw, th, hits);
        })
    };
    state.preferences.accent = ThemeAccent::Sage;
    let custom = rs(&state, &mut view, &compact);
    has_all(&custom, &["Custom", "Reset"], "6A custom");
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('r')), &state, &mut view),
        Some(Action::ResetAppearance)
    ));
    view.selected_row = 0;
    assert!(matches!(
        settings::handle_key(key(KeyCode::Right), &state, &mut view),
        Some(Action::UpdatePreferences(p)) if p.theme == ThemeBase::Graphite
    ));
    state.settings_category = SettingsCategory::SyncDefaults;
    has_all(
        &rs(&state, &mut view, &compact),
        &["Keep Telegram", "2+ and >50%"],
        "6A sync defaults",
    );
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char(' ')), &state, &mut view),
        Some(Action::UpdatePreferences(p)) if p.default_delete_policy == tgtrunk_model::DeletePolicy::Mirror
    ));

    state.settings_category = SettingsCategory::Updates;
    state.update_state = UpdateViewState::Available(AvailableRelease {
        version: "0.9.0".into(),
        tag: "v0.9.0".into(),
        asset_name: "tgtrunk.zip".into(),
        download_url: "https://example.invalid/tgtrunk.zip".into(),
        checksums_url: "https://example.invalid/SHA256SUMS.txt".into(),
        checksums_sig_url: "https://example.invalid/SHA256SUMS.txt.minisig".into(),
        release_notes: "Faster sync".into(),
    });
    let avail = rs(&state, &mut view, &compact);
    has_all(
        &avail,
        &["v0.9.0 ready", env!("CARGO_PKG_VERSION"), "Update"],
        "6A avail",
    );
    assert!(!avail.contains('!'));
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('u')), &state, &mut view),
        Some(Action::StartUpdate)
    ));

    state.update_state = UpdateViewState::AfterUpdate {
        version: "0.9.0".into(),
        notes: "\n  Added single rail  \nSecond".into(),
        previous_version: Some("0.8.0".into()),
    };
    let after = rs(&state, &mut view, &compact);
    has_all(
        &after,
        &[
            "Updated to v0.9.0",
            "Up to date",
            "What changed",
            "Added single rail",
            "Kept safe",
            "Rollback",
            "[b] Restore v0.8.0",
            "Recommended defaults stay active",
        ],
        "6A after",
    );
    assert!(!after.contains('!') && !after.contains("Cleaner layout"));

    assert!(
        after.contains("[b] Rollback")
            && after.contains("[c] Check")
            && !after.contains("[u] Update")
    );
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('b')), &state, &mut view),
        Some(Action::RollbackUpdate)
    ));
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('c')), &state, &mut view),
        Some(Action::CheckUpdates)
    ));

    state.update_state = UpdateViewState::AfterUpdate {
        version: "0.9.0".into(),
        notes: "   ".into(),
        previous_version: None,
    };
    let no_prev = rs(&state, &mut view, &compact);
    has_all(
        &no_prev,
        &["See release notes", "Not available", "[c] Check"],
        "6A no prev",
    );
    assert!(!no_prev.contains("vprevious") && !no_prev.contains("[b]"));

    state.settings_category = SettingsCategory::Storage;
    has_all(
        &rs(&state, &mut view, &compact),
        &["Clear cache", "Open data folder"],
        "6A storage",
    );
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('c')), &state, &mut view),
        Some(Action::ClearCache)
    ));
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('o')), &state, &mut view),
        Some(Action::OpenExternal(p)) if p.contains("tgtrunk")
    ));

    state.settings_category = SettingsCategory::Account;
    let acct = rs(&state, &mut view, &compact);
    has_all(&acct, &["Alice", crate::os_keychain_name()], "6A account");
    assert!(!acct.contains("-1006062023612"));
    assert!(settings::handle_key(key(KeyCode::Char('s')), &state, &mut view).is_none());
    has_all(
        &rs(&state, &mut view, &compact),
        &["API keys", "Sign out"],
        "6A sign out",
    );
    assert!(matches!(
        settings::handle_key(key(KeyCode::Char('y')), &state, &mut view),
        Some(Action::SignOut)
    ));

    state.settings_category = SettingsCategory::Technical;
    has_all(
        &rs(&state, &mut view, &compact),
        &["-1006062023612", "local.db", &dev_id.to_string()],
        "6A tech",
    );
}
