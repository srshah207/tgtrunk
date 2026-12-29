//! `rat-text::clipboard::Clipboard` adapter backed by `arboard 3.7.0`.

use std::fmt::{self, Debug};
use std::sync::{Arc, Mutex};

use arboard::Clipboard as OsClipboard;
use rat_widget::text::clipboard::{Clipboard, ClipboardError, set_global_clipboard};

/// Lazy-initialized OS clipboard adapter so headless CI/tests never panic on construction.
#[derive(Clone, Default)]
pub struct ArboardClipboard {
    inner: Arc<Mutex<Option<OsClipboard>>>,
}

impl Debug for ArboardClipboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArboardClipboard").finish_non_exhaustive()
    }
}

impl ArboardClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    fn with_os<T>(
        &self,
        op: impl FnOnce(&mut OsClipboard) -> Result<T, arboard::Error>,
    ) -> Result<T, ClipboardError> {
        let mut guard = self.inner.lock().map_err(|_| ClipboardError)?;
        if guard.is_none() {
            *guard = Some(OsClipboard::new().map_err(|_| ClipboardError)?);
        }
        let cb = guard.as_mut().ok_or(ClipboardError)?;
        op(cb).map_err(|_| ClipboardError)
    }
}

impl Clipboard for ArboardClipboard {
    fn get_string(&self) -> Result<String, ClipboardError> {
        self.with_os(OsClipboard::get_text)
    }

    fn set_string(&self, s: &str) -> Result<(), ClipboardError> {
        self.with_os(|cb| cb.set_text(s.to_owned()))
    }
}

/// Registers `ArboardClipboard` once so `rat-text` `Ctrl+V` and `[Paste]` buttons share one path.
pub fn install_global_clipboard() {
    set_global_clipboard(ArboardClipboard::new());
}
