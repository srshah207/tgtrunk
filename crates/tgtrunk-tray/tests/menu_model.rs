//! Menu model, icon state, numeric-ID hygiene, and close-tray-vs-stop-daemon tests for `tgtrunk-tray`.

use tgtrunk_ipc::FakeDaemonClient;
use tgtrunk_model::{
    DaemonAuthStep, DaemonHealth, DaemonProtocolVersion, DaemonStatus, SyncDaemonClient,
};
use tgtrunk_tray::{MenuAction, TrayIconState, build_tray_menu_model, execute_menu_action};

fn status(health: DaemonHealth, paused_deletes: usize, active_transfers: usize) -> DaemonStatus {
    DaemonStatus {
        protocol_version: DaemonProtocolVersion::CURRENT,
        daemon_version: "0.1.0".to_owned(),
        pid: 1234,
        health,
        auth_step: DaemonAuthStep::Ready,
        autostart_enabled: true,
        account_info: None,
        bindings_count: 1,
        active_transfers,
        paused_deletes_total: paused_deletes,
        tdlib_cache_bytes: 0,
        flood_wait_secs: None,
    }
}

#[test]
fn icon_state_maps_all_four_visual_states() {
    let idle = build_tray_menu_model(&status(DaemonHealth::Running, 0, 0));
    assert_eq!(idle.icon_state, TrayIconState::Idle);
    assert!(idle.alert_line.is_none());

    let syncing = build_tray_menu_model(&status(DaemonHealth::Syncing, 0, 2));
    assert_eq!(syncing.icon_state, TrayIconState::Syncing);
    assert!(syncing.status_line.contains("2"));

    let paused = build_tray_menu_model(&status(DaemonHealth::Paused, 0, 0));
    assert_eq!(paused.icon_state, TrayIconState::Paused);
    assert_eq!(paused.pause_toggle_label, "Resume all syncing");

    let warning = build_tray_menu_model(&status(DaemonHealth::Running, 3, 0));
    assert_eq!(warning.icon_state, TrayIconState::Warning);
    assert_eq!(
        warning.alert_line.as_deref(),
        Some("3 deletes paused · Review")
    );
    assert!(!warning.status_line.contains("-100"));
}

#[tokio::test]
async fn close_tray_leaves_daemon_running_while_stop_daemon_shuts_it_down() {
    let fake = FakeDaemonClient::new(env!("CARGO_PKG_VERSION"));
    let close_res = execute_menu_action(&fake, MenuAction::CloseTray)
        .await
        .expect("close tray ok");
    assert!(close_res.should_exit_tray);
    assert_eq!(fake.shutdown_calls().await, 0);

    let stop_res = execute_menu_action(&fake, MenuAction::StopDaemon)
        .await
        .expect("stop daemon ok");
    assert!(stop_res.should_exit_tray);
    assert_eq!(fake.shutdown_calls().await, 1);

    let _ = fake.set_autostart(false).await.expect("autostart ok");
    assert_eq!(fake.set_autostart_calls().await, vec![false]);
}
