use tgtrunk_model::TgTrunkError;

const WINDOWS_RESERVED_STEMS: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Returns `true` when `name` violates Windows filename rules (forbidden chars, trailing dot/space, or reserved device name).
pub fn is_windows_invalid_segment(name: &str) -> bool {
    if name.is_empty() || name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    if name.chars().any(|ch| {
        matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control()
    }) {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(name);
    WINDOWS_RESERVED_STEMS
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
}

/// Validates one filename segment against the current target OS rules.
pub fn validate_segment_for_current_os(name: &str) -> Result<(), TgTrunkError> {
    #[cfg(target_os = "windows")]
    {
        if is_windows_invalid_segment(name) {
            return Err(TgTrunkError::InvalidPath {
                path: name.to_owned(),
                reason: "invalid Windows filename segment".to_owned(),
            });
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        if name.is_empty() || name.contains(['/', '\0']) {
            return Err(TgTrunkError::InvalidPath {
                path: name.to_owned(),
                reason: "invalid macOS filename segment".to_owned(),
            });
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        if name.is_empty() || name.contains(['/', '\0']) {
            return Err(TgTrunkError::InvalidPath {
                path: name.to_owned(),
                reason: "invalid Linux filename segment".to_owned(),
            });
        }
        Ok(())
    }

    #[cfg(any(
        target_os = "android",
        target_os = "ios",
        not(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux",
            target_os = "android",
            target_os = "ios"
        ))
    ))]
    {
        let _ = name;
        Err(TgTrunkError::UnsupportedOs {
            os: std::env::consts::OS,
            feature: "filename validation",
        })
    }
}
