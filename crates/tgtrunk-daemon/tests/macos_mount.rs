//! Tests for `$0` macOS `~/TgTrunk` Finder Tag plist and Spotlight Comment formatting.

use tgtrunk_daemon::macos_mount::{
    format_finder_tags_plist, format_spotlight_comment, format_spotlight_comment_plist,
};

#[test]
fn finder_tags_plist_and_comment_include_channel_title_without_numeric_ids() {
    let plist_bytes = format_finder_tags_plist("Courses", "Online only");
    let plist = std::str::from_utf8(&plist_bytes).expect("utf-8 xml plist");
    assert!(plist.starts_with("<?xml version=\"1.0\""));
    assert!(plist.contains("<array>"));
    assert!(plist.contains("<string>TgTrunk</string>"));
    assert!(plist.contains("<string>Courses</string>"));
    assert!(plist.contains("<string>Online only</string>"));
    assert!(!plist.contains("-100"));

    let comment = format_spotlight_comment("Work & Design", "Available offline");
    assert_eq!(comment, "TgTrunk · Work & Design · Available offline");
    let comment_plist_bytes = format_spotlight_comment_plist("Work & Design", "Available offline");
    let comment_plist = std::str::from_utf8(&comment_plist_bytes).expect("utf8 plist");
    assert!(
        comment_plist.contains("<string>TgTrunk · Work &amp; Design · Available offline</string>")
    );
    let escaped_bytes = format_finder_tags_plist("A & <B>", "Synced");
    let escaped = std::str::from_utf8(&escaped_bytes).expect("utf8");
    assert!(escaped.contains("A &amp; &lt;B&gt;"));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn macos_provider_returns_unsupported_os_outside_macos() {
    use tgtrunk_daemon::macos_mount::MacOsFinderMountProvider;
    use tgtrunk_model::{MountRootConfig, TgTrunkError, VirtualDriveProvider};

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let provider = MacOsFinderMountProvider::new();
    let err = rt
        .block_on(provider.register_root(&MountRootConfig {
            mount_root: std::env::temp_dir().join("TgTrunkMacTest"),
            display_name: "TgTrunk".to_owned(),
            max_cache_bytes: 1024,
        }))
        .expect_err("must reject non-macOS target");
    assert!(matches!(err, TgTrunkError::UnsupportedOs { .. }));
}
