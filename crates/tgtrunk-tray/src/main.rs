//! Windowless system tray binary (`tgtrunk-tray`) talking exclusively to `tgtrunkd` over IPC.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use anyhow::Result;
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
use tgtrunk_model::TgTrunkError;

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
mod desktop {
    use std::path::PathBuf;
    use std::time::Duration;

    use anyhow::{Context, Result};
    use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tgtrunk_ipc::{IpcDaemonClient, resolve_ipc_endpoint};
    use tgtrunk_model::SyncDaemonClient;
    use tgtrunk_tray::icon::render_tray_icon;
    use tgtrunk_tray::{MenuAction, TrayMenuModel, build_tray_menu_model, execute_menu_action};
    use tracing::warn;
    use tray_icon::TrayIconBuilder;

    const ID_ALERT: &str = "alert";
    const ID_OPEN_FOLDER: &str = "open_folder";
    const ID_OPEN_DASHBOARD: &str = "open_dashboard";
    const ID_PAUSE_TOGGLE: &str = "pause_toggle";
    const ID_AUTOSTART: &str = "autostart";
    const ID_CLOSE_TRAY: &str = "close_tray";
    const ID_STOP_DAEMON: &str = "stop_daemon";
    const POLL_INTERVAL: Duration = Duration::from_millis(120);
    const REFRESH_INTERVAL: Duration = Duration::from_secs(3);

    struct MenuHandles {
        menu: Menu,
        status_item: MenuItem,
        alert_item: MenuItem,
        alert_attached: bool,
        pause_item: MenuItem,
        autostart_item: CheckMenuItem,
    }

    fn data_dir() -> Result<PathBuf> {
        let dirs = directories::ProjectDirs::from("", "", "tgtrunk")
            .context("could not determine OS app data directory for tgtrunk")?;
        Ok(dirs.data_local_dir().to_path_buf())
    }

    fn build_menu(model: &TrayMenuModel) -> Result<MenuHandles> {
        let menu = Menu::new();
        let status_item = MenuItem::new(&model.status_line, false, None);
        let alert_item = MenuItem::with_id(
            ID_ALERT,
            model.alert_line.as_deref().unwrap_or(""),
            model.alert_line.is_some(),
            None,
        );
        let open_folder = MenuItem::with_id(ID_OPEN_FOLDER, &model.open_folder_label, true, None);
        let open_dashboard =
            MenuItem::with_id(ID_OPEN_DASHBOARD, &model.open_dashboard_label, true, None);
        let pause_item = MenuItem::with_id(ID_PAUSE_TOGGLE, &model.pause_toggle_label, true, None);
        let autostart_item = CheckMenuItem::with_id(
            ID_AUTOSTART,
            "Start at login",
            true,
            model.autostart_checked,
            None,
        );
        let close_tray = MenuItem::with_id(ID_CLOSE_TRAY, &model.close_tray_label, true, None);
        let stop_daemon = MenuItem::with_id(ID_STOP_DAEMON, &model.stop_daemon_label, true, None);

        menu.append(&status_item)?;
        let alert_attached = model.alert_line.is_some();
        if alert_attached {
            menu.append(&alert_item)?;
        }
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&open_folder)?;
        menu.append(&open_dashboard)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&pause_item)?;
        menu.append(&autostart_item)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&close_tray)?;
        menu.append(&stop_daemon)?;

        Ok(MenuHandles {
            menu,
            status_item,
            alert_item,
            alert_attached,
            pause_item,
            autostart_item,
        })
    }

    fn map_menu_event(id: &str, model: &TrayMenuModel) -> Option<MenuAction> {
        match id {
            ID_OPEN_FOLDER => Some(MenuAction::OpenFolder),
            ID_OPEN_DASHBOARD => Some(MenuAction::OpenDashboard),
            ID_ALERT => Some(MenuAction::ReviewPausedDeletes),
            ID_PAUSE_TOGGLE => Some(MenuAction::TogglePauseAll(!model.all_paused)),
            ID_AUTOSTART => Some(MenuAction::ToggleAutostart(!model.autostart_checked)),
            ID_CLOSE_TRAY => Some(MenuAction::CloseTray),
            ID_STOP_DAEMON => Some(MenuAction::StopDaemon),
            _ => None,
        }
    }

    fn apply_model(handles: &mut MenuHandles, model: &TrayMenuModel) {
        handles.status_item.set_text(&model.status_line);
        if let Some(alert) = &model.alert_line {
            handles.alert_item.set_text(alert);
            handles.alert_item.set_enabled(true);
            if !handles.alert_attached {
                let _ = handles.menu.insert(&handles.alert_item, 1);
                handles.alert_attached = true;
            }
        } else {
            handles.alert_item.set_text("");
            handles.alert_item.set_enabled(false);
            if handles.alert_attached {
                let _ = handles.menu.remove(&handles.alert_item);
                handles.alert_attached = false;
            }
        }
        handles.pause_item.set_text(&model.pause_toggle_label);
        handles.autostart_item.set_checked(model.autostart_checked);
    }

    fn connect_with_retry(
        rt: &tokio::runtime::Runtime,
        endpoint: tgtrunk_ipc::IpcEndpoint,
    ) -> Result<IpcDaemonClient> {
        let mut last_err = None;
        for attempt in 0..5 {
            match rt.block_on(IpcDaemonClient::connect(
                endpoint.clone(),
                env!("CARGO_PKG_VERSION"),
            )) {
                Ok(client) => return Ok(client),
                Err(err) => {
                    last_err = Some(err);
                    if attempt < 4 {
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
            }
        }
        Err(anyhow::anyhow!(
            "tgtrunkd is not running; start it with `tgtrunk daemon start`: {}",
            last_err.map_or_else(|| "unknown error".to_owned(), |e| e.to_string())
        ))
    }

    pub fn run() -> Result<()> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .context("failed to start tray async runtime")?;
        let endpoint = resolve_ipc_endpoint(&data_dir()?)?;
        let client = connect_with_retry(&rt, endpoint)?;

        let status = rt.block_on(client.status())?;
        let mut current_model = build_tray_menu_model(&status);
        let mut handles = build_menu(&current_model)?;
        let initial_icon = render_tray_icon(current_model.icon_state)?;

        let tray = match TrayIconBuilder::new()
            .with_tooltip(format!("TgTrunk · {}", current_model.status_line))
            .with_menu(Box::new(handles.menu.clone()))
            .with_icon(initial_icon)
            .build()
        {
            Ok(tray) => tray,
            #[cfg(target_os = "linux")]
            Err(err) => {
                // Headless Linux or GNOME without an SNI watcher should leave `tgtrunkd` running.
                tracing::info!(
                    "system tray unavailable ({err}); tgtrunkd continues running in the background"
                );
                return Ok(());
            }
            #[cfg(not(target_os = "linux"))]
            Err(err) => return Err(err).context("failed to create OS tray icon"),
        };

        let menu_rx = MenuEvent::receiver();
        let mut last_refresh = std::time::Instant::now();

        loop {
            if let Ok(event) = menu_rx.recv_timeout(POLL_INTERVAL)
                && let Some(action) = map_menu_event(event.id.as_ref(), &current_model)
            {
                match rt.block_on(execute_menu_action(&client, action)) {
                    Ok(res) if res.should_exit_tray => break,
                    Ok(_) => last_refresh = std::time::Instant::now() - REFRESH_INTERVAL,
                    Err(err) => {
                        handles
                            .autostart_item
                            .set_checked(current_model.autostart_checked);
                        warn!("tray action failed: {err}");
                    }
                }
            }

            if last_refresh.elapsed() >= REFRESH_INTERVAL {
                last_refresh = std::time::Instant::now();
                match rt.block_on(client.status()) {
                    Ok(next_status) => {
                        let next_model = build_tray_menu_model(&next_status);
                        if next_model != current_model {
                            apply_model(&mut handles, &next_model);
                            if let Ok(icon) = render_tray_icon(next_model.icon_state) {
                                let _ = tray.set_icon(Some(icon));
                            }
                            let _ = tray
                                .set_tooltip(Some(format!("TgTrunk · {}", next_model.status_line)));
                            current_model = next_model;
                        }
                    }
                    Err(err) => warn!("failed to refresh daemon status: {err}"),
                }
            }
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        desktop::run()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Err(TgTrunkError::UnsupportedOs {
            os: std::env::consts::OS,
            feature: "system tray",
        }
        .into())
    }
}
