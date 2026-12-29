//! GOAL: Host-OS-accurate path normalization, overlap detection, leaf extraction, and display formatting.
//! FLOW: Raw path string -> `normalize_display_for_os(HostOs::current())` -> overlap/leaf/display helpers.
//! INVARIANT: Local paths obey `HostOs` rules; virtual Telegram subfolders (`RelPath`) always use `/`.

use std::path::{Path, PathBuf};

use tgtrunk_model::RelPath;

use super::text_fit::{display_width, truncate_end};

#[allow(dead_code)] // All 3 variants are exercised on their target OS and cross-OS unit tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOs {
    Windows,
    MacOs,
    Linux,
}

impl HostOs {
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Self::Linux
        }
    }

    pub const fn is_case_insensitive(self) -> bool {
        matches!(self, Self::Windows | Self::MacOs)
    }
}

/// Strips Windows verbatim prefixes (`\\?\UNC\`, `\\?\`); leaves POSIX paths untouched.
pub fn strip_verbatim_for_os(raw: &str, os: HostOs) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if os != HostOs::Windows {
        return trimmed.to_owned();
    }
    if let Some(rest) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Normalizes separators, duplicate slashes, drive casing, and trailing separators for display.
pub fn normalize_display_for_os(raw: &str, os: HostOs) -> String {
    let stripped = strip_verbatim_for_os(raw, os);
    if stripped.is_empty() {
        return String::new();
    }
    match os {
        HostOs::Windows => normalize_windows_display(&stripped),
        HostOs::MacOs | HostOs::Linux => normalize_posix_display(&stripped),
    }
}

fn normalize_windows_display(input: &str) -> String {
    let slashed = input.replace('/', r"\");
    let is_unc = slashed.starts_with(r"\\");
    let body = if is_unc {
        slashed.trim_start_matches('\\')
    } else {
        slashed.as_str()
    };
    let mut parts: Vec<&str> = body.split('\\').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return if is_unc {
            r"\\".to_owned()
        } else {
            String::new()
        };
    }
    let first = parts[0];
    let is_drive = first.len() == 2
        && first.as_bytes()[0].is_ascii_alphabetic()
        && first.as_bytes()[1] == b':';
    let mut out = if is_unc {
        format!(r"\\{}", parts.join(r"\"))
    } else if is_drive {
        let drive = format!("{}:", first.as_bytes()[0].to_ascii_uppercase() as char);
        parts.remove(0);
        if parts.is_empty() {
            format!(r"{drive}\")
        } else {
            format!(r"{drive}\{}", parts.join(r"\"))
        }
    } else {
        parts.join(r"\")
    };
    if !is_drive && out.len() > 2 {
        while out.ends_with('\\') {
            out.pop();
        }
    }
    out
}

fn normalize_posix_display(input: &str) -> String {
    let is_abs = input.starts_with('/');
    let parts: Vec<&str> = input.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return if is_abs {
            "/".to_owned()
        } else {
            String::new()
        };
    }
    if is_abs {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    }
}

/// Resolves symlinks on existing paths (handles `/var` -> `/private/var`), else lexical normalize.
pub fn normalize_existing_for_os(path: &Path, os: HostOs) -> PathBuf {
    let resolved = if path.exists() {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    let text = resolved.to_string_lossy();
    PathBuf::from(normalize_display_for_os(&text, os))
}

/// Returns a canonical segment-safe comparison key obeying host OS case sensitivity.
pub fn comparison_key_for_os(raw: &str, os: HostOs) -> String {
    let disp = normalize_display_for_os(raw, os);
    let slashed = disp.replace('\\', "/");
    let trimmed = if slashed.len() > 1 {
        slashed.trim_end_matches('/')
    } else {
        slashed.as_str()
    };
    if os.is_case_insensitive() {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

/// Returns `true` when two local paths are equal or ancestor/descendant under `os` rules.
pub fn paths_overlap_for_os(a: &str, b: &str, os: HostOs) -> bool {
    let ka = comparison_key_for_os(a, os);
    let kb = comparison_key_for_os(b, os);
    if ka.is_empty() || kb.is_empty() {
        return false;
    }
    ka == kb
        || ka.strip_prefix(&kb).is_some_and(|r| r.starts_with('/'))
        || kb.strip_prefix(&ka).is_some_and(|r| r.starts_with('/'))
}

/// Extracts the leaf folder name cleanly across Windows and POSIX separators.
pub fn extract_leaf_name(raw: &str, _os: HostOs) -> Option<&str> {
    raw.trim()
        .trim_matches('"')
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
}

/// Normalizes virtual channel subfolders to clean POSIX `/` paths (empty string = channel root).
pub fn normalize_remote_subfolder(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// Sanitizes a local folder's leaf name into a valid forward-slash `RelPath` for `N→1` fan-in.
pub fn sanitize_leaf_to_rel_path(raw: &str, os: HostOs) -> Option<RelPath> {
    let leaf = extract_leaf_name(raw, os)?;
    let norm = normalize_remote_subfolder(leaf);
    if norm.is_empty() || norm.ends_with(':') {
        return None;
    }
    RelPath::parse(&norm).ok()
}

/// Shortens `$HOME` / `%USERPROFILE%` to `~` when matching `os` separator and casing rules.
pub fn shorten_home_for_os(raw: &str, home: Option<&str>, os: HostOs) -> String {
    let full = normalize_display_for_os(raw, os);
    let Some(home_raw) = home else {
        return full;
    };
    let home_norm = normalize_display_for_os(home_raw, os);
    if home_norm.is_empty() || full.len() < home_norm.len() {
        return full;
    }
    let Some(prefix) = full.get(..home_norm.len()) else {
        return full;
    };
    let matched = if os.is_case_insensitive() {
        prefix.eq_ignore_ascii_case(&home_norm)
    } else {
        prefix == home_norm
    };
    if !matched {
        return full;
    }
    let rest = &full[home_norm.len()..];
    if rest.is_empty() {
        "~".to_owned()
    } else if rest.starts_with(['/', '\\']) {
        format!("~{rest}")
    } else {
        full
    }
}

/// Shortens home prefix and middle-truncates with 1-char `…` so anchor and leaf stay visible.
pub fn format_middle_path_for_os(
    raw: &str,
    home: Option<&str>,
    max_cols: usize,
    os: HostOs,
) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let shortened = shorten_home_for_os(raw, home, os);
    if display_width(&shortened) <= max_cols {
        return shortened;
    }
    if max_cols <= 3 {
        return "…".to_owned();
    }
    let chars: Vec<char> = shortened.chars().collect();
    let keep = max_cols - 1;
    let head_len = (keep / 3).max(2).min(keep - 1);
    let tail_len = keep - head_len;
    let mut out = String::with_capacity(shortened.len());
    out.extend(&chars[..head_len]);
    out.push('…');
    out.extend(&chars[chars.len() - tail_len..]);
    if display_width(&out) > max_cols {
        truncate_end(&out, max_cols)
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_path_normalization_and_overlap_respects_windows_macos_and_linux() {
        // Windows: verbatim strip, slash flip, uppercase drive, case-insensitive overlap.
        assert_eq!(
            normalize_display_for_os(r"\\?\d:/Courses-Telegram/ABC_Java\", HostOs::Windows),
            r"D:\Courses-Telegram\ABC_Java"
        );
        assert!(paths_overlap_for_os(
            r"\\?\D:\Courses-Telegram\ABC_Java",
            r"d:/courses-telegram/abc_java",
            HostOs::Windows
        ));
        assert!(paths_overlap_for_os(
            r"D:\Courses-Telegram",
            r"d:\courses-telegram\abc_java",
            HostOs::Windows
        ));
        assert_eq!(
            extract_leaf_name(r"D:\Courses-Telegram\ABC_Java\", HostOs::Windows),
            Some("ABC_Java")
        );
        assert_eq!(
            shorten_home_for_os(
                r"C:\Users\dev\Documents\Work",
                Some(r"c:\users\dev"),
                HostOs::Windows
            ),
            r"~\Documents\Work"
        );
        assert_eq!(
            shorten_home_for_os(
                r"D:\Courses-Telegram\ABC_Java",
                Some(r"C:\Users\dev"),
                HostOs::Windows
            ),
            r"D:\Courses-Telegram\ABC_Java"
        );

        // macOS: POSIX slashes, APFS case-insensitive overlap, `$HOME` -> `~/`.
        assert_eq!(
            normalize_display_for_os("/Users/dev/Work/", HostOs::MacOs),
            "/Users/dev/Work"
        );
        assert!(paths_overlap_for_os(
            "/Users/dev/Work/",
            "/users/dev/work",
            HostOs::MacOs
        ));
        assert_eq!(
            shorten_home_for_os("/Users/dev/Work", Some("/Users/dev"), HostOs::MacOs),
            "~/Work"
        );
        assert_eq!(
            extract_leaf_name("/Users/dev/Work/", HostOs::MacOs),
            Some("Work")
        );

        // Linux: case-sensitive overlap (`/home/dev/Work` != `/home/dev/work`).
        assert!(!paths_overlap_for_os(
            "/home/dev/Work",
            "/home/dev/work",
            HostOs::Linux
        ));
        assert!(paths_overlap_for_os(
            "/home/dev/Work",
            "/home/dev/Work/Sub",
            HostOs::Linux
        ));
        assert_eq!(
            extract_leaf_name("/home/dev/Work", HostOs::Linux),
            Some("Work")
        );
        assert_eq!(
            shorten_home_for_os("/home/dev/Work", Some("/home/dev"), HostOs::Linux),
            "~/Work"
        );

        // Remote virtual subfolder always uses `/` and never leaks backslashes or drive letters.
        assert_eq!(
            sanitize_leaf_to_rel_path(r"D:\Courses-Telegram\ABC_Java", HostOs::Windows)
                .as_ref()
                .map(RelPath::as_str),
            Some("ABC_Java")
        );
        assert_eq!(sanitize_leaf_to_rel_path(r"D:\", HostOs::Windows), None);
    }
}
