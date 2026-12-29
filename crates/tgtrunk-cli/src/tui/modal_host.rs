//! GOAL: Single LIFO `ModalHost` stack owning 100% of modal/popover/menu event precedence.
//! FLOW: Terminal event -> `ModalHost` (when non-empty) -> Close on `Esc` / `Esc ×` / `Cancel` / backdrop.
//! INVARIANT: Child `TextInput` widgets can NEVER swallow `Esc`; background Home never receives leaks.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tgtrunk_model::BindingId;

use super::mac_sheet::ModalChromeHitbox;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalKind {
    AddSyncSheet,
    SyncSettingsGlobal,
    #[cfg_attr(not(test), allow(dead_code))]
    SyncSettingsRow(BindingId),
    CreateChannelSheet,
    Spotlight,
    QuickLook,
    TransfersPopover,
    ContextMenu,
    ConfirmDialog(BindingId),
    ShortcutsHud,
    InspectorSheet,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ModalEntry {
    pub kind: Option<ModalKind>,
    pub chrome: ModalChromeHitbox,
    pub dropdown_open: bool,
    pub close_hovered: bool,
    pub close_pressed: bool,
    pub cancel_pressed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalKeyDecision {
    NotHandled,
    Consumed,
    Quit,
    Popped(ModalKind),
    ForwardToTop(ModalKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalMouseDecision {
    NotHandled,
    Consumed,
    Popped(ModalKind),
    ForwardToTop(ModalKind),
}

#[derive(Debug, Default)]
pub struct ModalHost {
    stack: Vec<ModalEntry>,
}

impl ModalHost {
    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    pub fn top(&self) -> Option<ModalKind> {
        self.stack.last().and_then(|e| e.kind)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.stack.len()
    }

    pub fn push(&mut self, kind: ModalKind) {
        if self.top() == Some(kind) {
            return;
        }
        self.stack.push(ModalEntry {
            kind: Some(kind),
            ..ModalEntry::default()
        });
    }

    pub fn pop(&mut self) -> Option<ModalKind> {
        self.stack.pop().and_then(|e| e.kind)
    }

    pub fn clear(&mut self) {
        self.stack.clear();
    }

    pub fn set_chrome(&mut self, kind: ModalKind, chrome: ModalChromeHitbox) {
        if let Some(entry) = self.stack.iter_mut().rev().find(|e| e.kind == Some(kind)) {
            entry.chrome = chrome;
        }
    }

    pub fn is_close_hovered(&self, kind: ModalKind) -> bool {
        self.stack
            .iter()
            .rev()
            .find(|e| e.kind == Some(kind))
            .is_some_and(|e| e.close_hovered)
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub fn chrome_of(&self, kind: ModalKind) -> Option<ModalChromeHitbox> {
        self.stack
            .iter()
            .rev()
            .find(|e| e.kind == Some(kind))
            .map(|e| e.chrome)
    }

    #[cfg(test)]
    pub fn set_dropdown_open(&mut self, open: bool) {
        if let Some(top) = self.stack.last_mut() {
            top.dropdown_open = open;
        }
    }

    /// Enforces unconditional `Ctrl+C`/`Ctrl+Q` quit and `Esc` pop precedence.
    pub fn handle_key(&mut self, key: KeyEvent) -> ModalKeyDecision {
        let Some(top) = self.stack.last_mut() else {
            return ModalKeyDecision::NotHandled;
        };
        let Some(kind) = top.kind else {
            return ModalKeyDecision::NotHandled;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'q')) {
            return ModalKeyDecision::Quit;
        }
        if key.code == KeyCode::Esc {
            if top.dropdown_open {
                top.dropdown_open = false;
                return ModalKeyDecision::Consumed;
            }
            let popped = self.pop().unwrap_or(kind);
            return ModalKeyDecision::Popped(popped);
        }
        ModalKeyDecision::ForwardToTop(kind)
    }

    /// Routes pointer clicks to `close_x`, `cancel_btn`, backdrop pop, or strictly to top modal.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> ModalMouseDecision {
        let Some(top) = self.stack.last_mut() else {
            return ModalMouseDecision::NotHandled;
        };
        let Some(kind) = top.kind else {
            return ModalMouseDecision::NotHandled;
        };
        let pos = (mouse.column, mouse.row).into();
        let in_close = top.chrome.close_x.width > 0 && top.chrome.close_x.contains(pos);
        let in_cancel = top.chrome.cancel_btn.width > 0 && top.chrome.cancel_btn.contains(pos);
        let has_outer = top.chrome.outer.width > 0 && top.chrome.outer.height > 0;
        let in_outer = has_outer && top.chrome.outer.contains(pos);

        match mouse.kind {
            MouseEventKind::Moved => {
                top.close_hovered = in_close;
                ModalMouseDecision::ForwardToTop(kind)
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if in_close {
                    top.close_pressed = true;
                    return ModalMouseDecision::Consumed;
                }
                if in_cancel {
                    top.cancel_pressed = true;
                    return ModalMouseDecision::Consumed;
                }
                if has_outer && !in_outer {
                    let popped = self.pop().unwrap_or(kind);
                    return ModalMouseDecision::Popped(popped);
                }
                ModalMouseDecision::ForwardToTop(kind)
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let close_hit = top.close_pressed && in_close;
                let cancel_hit = top.cancel_pressed && in_cancel;
                top.close_pressed = false;
                top.cancel_pressed = false;
                if close_hit || cancel_hit {
                    let popped = self.pop().unwrap_or(kind);
                    return ModalMouseDecision::Popped(popped);
                }
                ModalMouseDecision::ForwardToTop(kind)
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                ModalMouseDecision::ForwardToTop(kind)
            }
            _ => ModalMouseDecision::ForwardToTop(kind),
        }
    }
}
