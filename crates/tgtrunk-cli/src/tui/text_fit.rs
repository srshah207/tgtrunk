//! GOAL: Single-source Unicode display-width text fitting eliminating mid-word clipping and `...`.
//! FLOW: Renderers pass bounded strings through `truncate_end` / `truncate_middle` / `truncate_filename`.
//! INVARIANT: Uses 1-col `…` (never 3-dot `...`); output display width never exceeds `max_cols`.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Returns terminal display column width for `s`.
pub fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Truncates `s` at the end to fit `max_cols`, appending single-cell `…` when shortened.
pub fn truncate_end(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if display_width(s) <= max_cols {
        return s.to_owned();
    }
    if max_cols == 1 {
        return "…".to_owned();
    }
    let budget = max_cols - 1;
    let mut out = String::new();
    let mut used = 0_usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > budget {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

/// Truncates `s` in the middle to preserve root/drive prefix and trailing leaf name.
pub fn truncate_middle(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if display_width(s) <= max_cols {
        return s.to_owned();
    }
    if max_cols <= 3 {
        return truncate_end(s, max_cols);
    }
    let chars: Vec<char> = s.chars().collect();
    let head_budget = (max_cols - 1) / 2;
    let tail_budget = (max_cols - 1) - head_budget;

    let mut head = String::new();
    let mut hw = 0_usize;
    for &ch in &chars {
        let cw = ch.width().unwrap_or(0);
        if hw + cw > head_budget {
            break;
        }
        head.push(ch);
        hw += cw;
    }

    let mut tail_rev = Vec::new();
    let mut tw = 0_usize;
    for &ch in chars.iter().rev() {
        let cw = ch.width().unwrap_or(0);
        if tw + cw > tail_budget {
            break;
        }
        tail_rev.push(ch);
        tw += cw;
    }
    tail_rev.reverse();
    let mut out = head;
    out.push('…');
    for ch in tail_rev {
        out.push(ch);
    }
    out
}

/// Truncates filenames while preserving the extension (e.g. `Amazon_SDE_…Complete.zip`).
pub fn truncate_filename(name: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if display_width(name) <= max_cols {
        return name.to_owned();
    }
    let Some(dot) = name.rfind('.') else {
        return truncate_middle(name, max_cols);
    };
    if dot == 0 || dot + 1 >= name.len() {
        return truncate_middle(name, max_cols);
    }
    let ext = &name[dot..];
    let ext_w = display_width(ext);
    if ext_w + 4 > max_cols {
        return truncate_end(name, max_cols);
    }
    let stem = &name[..dot];
    let stem_budget = max_cols - ext_w;
    let fitted_stem = truncate_middle(stem, stem_budget);
    format!("{fitted_stem}{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_fit_preserves_extensions_and_uses_single_ellipsis() {
        assert_eq!(truncate_end("abcdef", 4), "abc…");
        assert!(!truncate_end("abcdefghij", 6).contains("..."));
        assert!(display_width(&truncate_end("hello world", 7)) <= 7);

        let mid = truncate_middle(r"D:\Courses-Telegram\Amazon_SDE_Test_Series", 24);
        assert!(mid.starts_with(r"D:\"));
        assert!(mid.contains('…'));
        assert!(display_width(&mid) <= 24);

        let file = truncate_filename("Amazon_SDE_Test_Series_GFG_Complete.zip", 24);
        assert!(file.ends_with(".zip"), "extension lost: {file}");
        assert!(file.contains('…'));
        assert!(!file.contains("..."));
        assert!(display_width(&file) <= 24);
    }
}
