//! GOAL: Cross-OS desktop notifications behind a mockable DIP port (`Off | Silent | Sound`).
//! FLOW: App event -> `NotifierPort::notify(title, body, mode)` -> OS-native toast (no sound when `Silent`).
//! INVARIANT: Explicit `windows` / `macos` / `linux` / `UnsupportedOs` branches; zero secrets or raw IDs.

#[cfg(test)]
use std::sync::{Arc, Mutex};

use tgtrunk_model::TgTrunkError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DesktopNotifyMode {
    Off,
    #[default]
    Silent,
    Sound,
}

impl DesktopNotifyMode {
    pub const fn cycle(self) -> Self {
        match self {
            Self::Silent => Self::Sound,
            Self::Sound => Self::Off,
            Self::Off => Self::Silent,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Silent => "Silent banner",
            Self::Sound => "Sound",
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Mockable cross-platform desktop notification port.
pub trait NotifierPort: Send + Sync {
    fn notify(&self, title: &str, body: &str, mode: DesktopNotifyMode) -> Result<(), TgTrunkError>;
}

/// No-op/recording notifier used in tests so CI and local tests never pop real OS banners.
#[cfg(test)]
#[derive(Default, Clone)]
pub struct FakeNotifier {
    pub sent: Arc<Mutex<Vec<(String, String, DesktopNotifyMode)>>>,
}

#[cfg(test)]
impl NotifierPort for FakeNotifier {
    fn notify(&self, title: &str, body: &str, mode: DesktopNotifyMode) -> Result<(), TgTrunkError> {
        if mode == DesktopNotifyMode::Off {
            return Ok(());
        }
        if let Ok(mut guard) = self.sent.lock() {
            guard.push((title.to_owned(), body.to_owned(), mode));
        }
        Ok(())
    }
}

/// Production desktop notifier dispatching explicitly per target OS (`docs/os-matrix.md`).
#[cfg(not(test))]
#[derive(Default, Clone, Copy)]
pub struct NativeNotifier;

#[cfg(not(test))]
impl NotifierPort for NativeNotifier {
    fn notify(&self, title: &str, body: &str, mode: DesktopNotifyMode) -> Result<(), TgTrunkError> {
        if mode == DesktopNotifyMode::Off {
            return Ok(());
        }
        dispatch_os_notification(title, body, mode == DesktopNotifyMode::Silent)
    }
}

#[cfg(any(test, target_os = "windows"))]
fn escape_xml(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(any(test, target_os = "windows"))]
fn build_windows_toast_script(title: &str, body: &str, silent: bool) -> String {
    let t = escape_xml(title);
    let b = escape_xml(body);
    let audio = if silent {
        r#"<audio silent="true"/>"#
    } else {
        r#"<audio src="ms-winsoundevent:Notification.Default"/>"#
    };
    format!(
        "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
         $xml = '<toast><visual><binding template=\"ToastGeneric\"><text>{t}</text><text>{b}</text></binding></visual>{audio}</toast>'; \
         $doc = New-Object Windows.Data.Xml.Dom.XmlDocument; \
         $doc.LoadXml($xml); \
         $toast = [Windows.UI.Notifications.ToastNotification]::new($doc); \
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('TgTrunk').Show($toast)"
    )
}

#[cfg(all(not(test), target_os = "windows"))]
fn dispatch_os_notification(title: &str, body: &str, silent: bool) -> Result<(), TgTrunkError> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = build_windows_toast_script(title, body, silent);
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| TgTrunkError::Transport(format!("toast spawn failed: {err}")))?;
    Ok(())
}

#[cfg(all(not(test), target_os = "macos"))]
fn dispatch_os_notification(title: &str, body: &str, silent: bool) -> Result<(), TgTrunkError> {
    use std::process::{Command, Stdio};
    let sound_clause = if silent {
        ""
    } else {
        r#" sound name "default""#
    };
    let body_line =
        format!("display notification (item 2 of argv) with title (item 1 of argv){sound_clause}");
    let _ = Command::new("osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            &body_line,
            "-e",
            "end run",
            "--",
            title,
            body,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| TgTrunkError::Transport(format!("osascript spawn failed: {err}")))?;
    Ok(())
}

#[cfg(all(not(test), target_os = "linux"))]
fn dispatch_os_notification(title: &str, body: &str, silent: bool) -> Result<(), TgTrunkError> {
    use std::process::{Command, Stdio};
    // Skip silently in headless/SSH sessions with no GUI notification daemon.
    if std::env::var_os("SSH_CONNECTION").is_some()
        || (std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none())
    {
        return Ok(());
    }
    let mut cmd = Command::new("notify-send");
    cmd.arg("--app-name=TgTrunk");
    if silent {
        cmd.arg("--hint=int:suppress-sound:1");
    }
    let _ = cmd
        .args(["--", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    Ok(())
}

#[cfg(all(
    not(test),
    not(any(target_os = "windows", target_os = "macos", target_os = "linux"))
))]
fn dispatch_os_notification(_title: &str, _body: &str, _silent: bool) -> Result<(), TgTrunkError> {
    // M4+: Android / iOS native notification bridges.
    Err(TgTrunkError::UnsupportedOs {
        os: std::env::consts::OS,
        feature: "desktop_notifications",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_notify_mode_defaults_to_silent_and_cycles_cleanly() {
        assert_eq!(DesktopNotifyMode::default(), DesktopNotifyMode::Silent);
        assert_eq!(DesktopNotifyMode::Silent.cycle(), DesktopNotifyMode::Sound);
        assert_eq!(DesktopNotifyMode::Sound.cycle(), DesktopNotifyMode::Off);
        assert_eq!(DesktopNotifyMode::Off.cycle(), DesktopNotifyMode::Silent);
        assert!(!DesktopNotifyMode::Off.is_enabled());
        assert!(DesktopNotifyMode::Silent.is_enabled());
    }

    #[test]
    fn fake_notifier_suppresses_when_off_and_records_silent_or_sound() {
        let fake = FakeNotifier::default();
        fake.notify("TgTrunk", "Hidden", DesktopNotifyMode::Off)
            .expect("off");
        fake.notify("TgTrunk", "Done", DesktopNotifyMode::Silent)
            .expect("silent");
        let sent = fake.sent.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, "Done");
        assert_eq!(sent[0].2, DesktopNotifyMode::Silent);
    }

    #[test]
    fn windows_toast_script_escapes_xml_and_honors_silent_flag() {
        let silent = build_windows_toast_script("TgTrunk", "A <B> & \"C\"", true);
        assert!(silent.contains(r#"<audio silent="true"/>"#));
        assert!(silent.contains("A &lt;B&gt; &amp; &quot;C&quot;"));
        let loud = build_windows_toast_script("TgTrunk", "Done", false);
        assert!(!loud.contains(r#"silent="true""#));
        assert!(loud.contains("Notification.Default"));
    }
}
