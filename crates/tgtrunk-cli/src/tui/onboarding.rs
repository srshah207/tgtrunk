//! `1B` Onboarding state and event routing built on `rat-widget 4.1.0`, `rat-focus`, and `rat-text`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use rat_event::{HandleEvent, Popup, Regular};
use rat_focus::{Focus, FocusBuilder, HasFocus};
use rat_widget::button::ButtonState;
use rat_widget::checkbox::CheckboxState;
use rat_widget::choice::ChoiceState;
use rat_widget::event::{ButtonOutcome, ChoiceOutcome};
use rat_widget::radio::RadioState;
use rat_widget::text::clipboard::Clipboard;
use rat_widget::text_input::TextInputState;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui_explorer::{FileExplorer, Input as EInput};
use tgtrunk_model::{ChannelId, DeletePolicy, DryRunPreview, RelPath, SyncMode};
use throbber_widgets_tui::ThrobberState;

use super::add_folder::build_dir_explorer;
use super::first_sync::{
    ChannelPick, MappingPreviewState, PendingMapping, Step3HitRects, Step3Overlay,
    auto_suggest_subfolder, group_mappings_in_place, normalize_remote_prefix,
    suggested_channel_title, validate_against_pending, validate_new_channel_title,
};
use super::onboarding_port::{
    AuthMethod, CodeDeliveryKind, FirstSyncDraft, OnboardingIntent, PreviewStatus, RenderClock,
    ViewLoadState, WaitCodeMeta,
};
use super::onboarding_render;
use super::theme::ThemeTokens;

pub const MAX_AUTH_ATTEMPTS: usize = 3;
pub const TELEGRAM_APPS_URL: &str = "https://my.telegram.org/apps";
pub const PREVIEW_QR_LINK: &str = "tg://login?token=PREVIEW_ONLY_DO_NOT_SCAN";
const API_HASH_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthSubStep {
    #[default]
    Phone,
    QrPreview,
    Code,
    Password,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingChannel {
    pub channel_id: ChannelId,
    pub title: String,
}

/// Owns all `rat-widget` component states for Screen 1 without touching `TDLib` or SQLite.
#[derive(Debug)]
pub struct OnboardingState {
    pub step: u8,
    pub auth_step: AuthSubStep,
    pub close_dot_area: Rect,
    close_dot_armed: bool,

    pub api_id: TextInputState,
    pub api_hash: TextInputState,
    pub reveal_api_hash: bool,
    pub auth_method: RadioState<AuthMethod>,
    pub paste_api_id: ButtonState,
    pub paste_api_hash: ButtonState,
    pub toggle_hash: ButtonState,
    pub open_browser: ButtonState,
    pub continue_btn: ButtonState,

    pub qr_link: String,
    pub copy_link_btn: ButtonState,
    pub use_phone_btn: ButtonState,

    pub phone: TextInputState,
    pub code: TextInputState,
    pub password: TextInputState,
    pub password_hint: Option<String>,
    pub reveal_password: bool,
    pub paste_auth: ButtonState,
    pub toggle_pw: ButtonState,
    pub resend_btn: ButtonState,
    pub change_number_btn: ButtonState,
    pub use_qr_btn: ButtonState,
    pub submit_auth_btn: ButtonState,
    pub back_btn: ButtonState,

    pub code_meta: Option<WaitCodeMeta>,
    pub resend_ready_at: Option<Instant>,
    pub resend_in_flight: bool,
    pub resend_status: Option<(String, bool)>,

    pub auth_attempts: usize,
    pub auth_error: Option<String>,
    pub notice: Option<String>,

    pub channels: Vec<OnboardingChannel>,
    pub channels_load: ViewLoadState,
    pub selected_channel: usize,
    pub default_sync_mode: SyncMode,
    pub default_delete_policy: DeletePolicy,
    pub mappings: Vec<PendingMapping>,
    pub selected_mapping: usize,
    pub list_scroll: usize,
    pub last_visible_slots: usize,
    pub row_hits: Step3HitRects,
    pub overlay: Step3Overlay,
    pub prev_overlay: Step3Overlay,
    pub settings_focus: usize,
    pub folder_input: TextInputState,
    pub browse_btn: ButtonState,
    pub explorer: Option<FileExplorer>,
    pub channel_choice: ChoiceState<ChannelPick>,
    pub subfolder_input: TextInputState,
    pub add_folder_btn: ButtonState,
    pub overlay_done_btn: ButtonState,
    pub customize_btn: ButtonState,
    pub sync_mode_radio: RadioState<SyncMode>,
    pub delete_policy_radio: RadioState<DeletePolicy>,
    pub preview_status: PreviewStatus,
    pub new_channel_title: TextInputState,
    pub new_channel_btn: ButtonState,
    pub channel_cooldown_until: Option<Instant>,
    last_preview_key: Option<(String, Option<usize>, String, SyncMode, DeletePolicy)>,
    pub autostart: CheckboxState,
    pub finish_btn: ButtonState,
    pub skip_btn: ButtonState,

    pub busy: bool,
    pub busy_label: String,
    pub throbber: ThrobberState,
    focus: Option<Focus>,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self::new()
    }
}

impl OnboardingState {
    pub fn new() -> Self {
        let api_id = TextInputState::new();
        api_id.focus.set(true);
        let mut auth_method = RadioState::new();
        auth_method.set_value(AuthMethod::Phone);
        let mut autostart = CheckboxState::new();
        autostart.checked = true;
        let mut sync_mode_radio = RadioState::new();
        sync_mode_radio.set_value(SyncMode::Mirror);
        let mut delete_policy_radio = RadioState::new();
        delete_policy_radio.set_value(DeletePolicy::KeepRemote);
        Self {
            step: 1,
            auth_step: AuthSubStep::Phone,
            close_dot_area: Rect::default(),
            close_dot_armed: false,
            api_id,
            api_hash: TextInputState::new(),
            reveal_api_hash: false,
            auth_method,
            paste_api_id: ButtonState::default(),
            paste_api_hash: ButtonState::default(),
            toggle_hash: ButtonState::default(),
            open_browser: ButtonState::default(),
            continue_btn: ButtonState::default(),
            qr_link: PREVIEW_QR_LINK.to_owned(),
            copy_link_btn: ButtonState::default(),
            use_phone_btn: ButtonState::default(),
            phone: TextInputState::new(),
            code: TextInputState::new(),
            password: TextInputState::new(),
            password_hint: None,
            reveal_password: false,
            paste_auth: ButtonState::default(),
            toggle_pw: ButtonState::default(),
            resend_btn: ButtonState::default(),
            change_number_btn: ButtonState::default(),
            use_qr_btn: ButtonState::default(),
            submit_auth_btn: ButtonState::default(),
            back_btn: ButtonState::default(),
            code_meta: None,
            resend_ready_at: None,
            resend_in_flight: false,
            resend_status: None,
            auth_attempts: 0,
            auth_error: None,
            notice: None,
            channels: Vec::new(),
            channels_load: ViewLoadState::Ready,
            selected_channel: 0,
            default_sync_mode: SyncMode::Mirror,
            default_delete_policy: DeletePolicy::KeepRemote,
            mappings: Vec::new(),
            selected_mapping: 0,
            list_scroll: 0,
            last_visible_slots: 4,
            row_hits: Step3HitRects::default(),
            overlay: Step3Overlay::None,
            prev_overlay: Step3Overlay::None,
            settings_focus: 0,
            folder_input: TextInputState::new(),
            browse_btn: ButtonState::default(),
            explorer: None,
            channel_choice: ChoiceState::default(),
            subfolder_input: TextInputState::new(),
            add_folder_btn: ButtonState::default(),
            overlay_done_btn: ButtonState::default(),
            customize_btn: ButtonState::default(),
            sync_mode_radio,
            delete_policy_radio,
            preview_status: PreviewStatus::Incomplete,
            new_channel_title: TextInputState::new(),
            new_channel_btn: ButtonState::default(),
            channel_cooldown_until: None,
            last_preview_key: None,
            autostart,
            finish_btn: ButtonState::default(),
            skip_btn: ButtonState::default(),
            busy: false,
            busy_label: String::new(),
            throbber: ThrobberState::default(),
            focus: None,
        }
    }

    /// Sample state for `--preview-onboarding` so users can test every step without touching creds.
    pub fn preview_sample_state() -> Self {
        let mut ui = Self::new();
        ui.set_channels(
            [
                "Personal Vault",
                "Work Backups",
                "Photos Archive",
                "Study Notes",
                "Project Assets",
                "Media Vault",
            ]
            .into_iter()
            .enumerate()
            .map(|(i, title)| OnboardingChannel {
                channel_id: ChannelId::new(-9_000_000 - i as i64),
                title: title.to_owned(),
            })
            .collect(),
        );
        ui.folder_input
            .set_text(crate::default_folder_placeholder());
        ui.preview_status = PreviewStatus::Ready(DryRunPreview {
            uploads: 142,
            upload_bytes: 1_100_000_000,
            downloads: 0,
            download_bytes: 0,
            cloud_only: 0,
            cloud_bytes: 0,
            skipped_too_large: RelPath::parse("raw-cut.mov")
                .ok()
                .into_iter()
                .map(|p| (p, 2_500_000_000))
                .collect(),
            skipped_os: Vec::new(),
            will_namespace_existing_root: None,
        });
        ui
    }

    pub fn selected_auth_method(&self) -> AuthMethod {
        self.auth_method.value()
    }

    pub fn api_id_valid(&self) -> bool {
        self.api_id
            .text()
            .trim()
            .parse::<i32>()
            .is_ok_and(|v| v > 0)
    }

    pub fn api_hash_valid(&self) -> bool {
        let r = self.api_hash.text().trim();
        r.len() == API_HASH_LEN && r.bytes().all(|b| b.is_ascii_hexdigit())
    }

    pub fn can_continue_step1(&self) -> bool {
        !self.busy && self.api_id_valid() && self.api_hash_valid()
    }

    pub fn can_submit_step2(&self) -> bool {
        !self.busy && !self.active_auth_text().trim().is_empty()
    }

    pub fn can_finish_step3(&self) -> bool {
        if self.busy {
            return false;
        }
        if !self.mappings.is_empty() {
            return true;
        }
        self.can_add_draft()
    }

    pub fn can_add_draft(&self) -> bool {
        !self.busy
            && !self.folder_input.text().trim().is_empty()
            && self.selected_channel < self.channels.len()
            && !matches!(self.preview_status, PreviewStatus::Blocked(_))
    }

    pub fn group_mappings(&mut self) {
        group_mappings_in_place(&mut self.mappings);
        if self.mappings.is_empty() {
            self.selected_mapping = 0;
            self.list_scroll = 0;
        } else {
            self.selected_mapping = self.selected_mapping.min(self.mappings.len() - 1);
        }
    }

    pub fn clamp_scroll(&mut self, visible_slots: usize) {
        let max_scroll = self.mappings.len().saturating_sub(visible_slots);
        self.list_scroll = self.list_scroll.min(max_scroll);
    }

    pub fn scroll_list_by(&mut self, delta: isize, visible_slots: usize) {
        let max_scroll = self.mappings.len().saturating_sub(visible_slots);
        self.list_scroll = self
            .list_scroll
            .saturating_add_signed(delta)
            .min(max_scroll);
    }

    pub fn remove_mapping_at(&mut self, idx: usize) {
        if idx >= self.mappings.len() {
            return;
        }
        self.mappings.remove(idx);
        if self.mappings.is_empty() {
            self.selected_mapping = 0;
            self.list_scroll = 0;
        } else {
            self.selected_mapping = self.selected_mapping.min(self.mappings.len() - 1);
            self.clamp_scroll(self.last_visible_slots.max(1));
        }
    }

    pub fn open_global_settings(&mut self) {
        self.sync_mode_radio.set_value(self.default_sync_mode);
        self.delete_policy_radio
            .set_value(self.default_delete_policy);
        self.settings_focus = 0;
        self.auth_error = None;
        self.overlay = Step3Overlay::SyncSettingsGlobal;
    }

    pub fn open_row_settings(&mut self, idx: usize) {
        let Some(m) = self.mappings.get(idx) else {
            return;
        };
        self.sync_mode_radio.set_value(m.sync_mode);
        self.delete_policy_radio.set_value(m.delete_policy);
        self.subfolder_input.set_text(
            m.remote_prefix
                .as_ref()
                .map_or("", RelPath::as_str)
                .to_owned(),
        );
        self.settings_focus = 0;
        self.auth_error = None;
        self.overlay = Step3Overlay::SyncSettingsRow(idx);
    }

    pub fn open_add_folder_sheet(&mut self) {
        if self.mappings.is_empty() && self.can_add_draft() {
            self.promote_inline_draft();
        }
        self.folder_input.set_text("");
        self.subfolder_input.set_text("");
        self.preview_status = PreviewStatus::Incomplete;
        self.auth_error = None;
        self.last_preview_key = None;
        self.folder_input.focus.set(true);
        self.overlay = Step3Overlay::AddFolderSheet;
    }

    pub fn promote_inline_draft(&mut self) -> bool {
        let Some(draft) = self.current_draft() else {
            return false;
        };
        let preview = match &self.preview_status {
            PreviewStatus::Ready(p) => MappingPreviewState::Ready(p.clone()),
            PreviewStatus::Computing => MappingPreviewState::Computing,
            PreviewStatus::Blocked(e) => MappingPreviewState::Error(e.clone()),
            PreviewStatus::Incomplete => MappingPreviewState::Ready(DryRunPreview::default()),
        };
        self.mappings.push(PendingMapping {
            local_root: draft.local_root,
            channel_id: draft.channel_id,
            channel_title: draft.channel_title,
            remote_prefix: draft.remote_prefix,
            sync_mode: draft.sync_mode,
            delete_policy: draft.delete_policy,
            preview,
        });
        self.group_mappings();
        true
    }

    fn commit_add_draft(&mut self) -> Option<OnboardingIntent> {
        let Some(ch) = self.channels.get(self.selected_channel).cloned() else {
            self.auth_error = Some("Pick or create a private Telegram channel".to_owned());
            return None;
        };
        if self.folder_input.text().trim().is_empty() {
            self.auth_error = Some("Pick a folder on this device first".to_owned());
            return None;
        }
        let root = self.resolved_folder_path();
        if let Err(msg) = validate_against_pending(&root, ch.channel_id, &ch.title, &self.mappings)
        {
            self.preview_status = PreviewStatus::Blocked(msg.clone());
            self.auth_error = Some(msg);
            return None;
        }
        let norm_sub = normalize_remote_prefix(self.subfolder_input.text());
        let remote_prefix = if norm_sub.is_empty() {
            auto_suggest_subfolder(&root, ch.channel_id, &self.mappings)
        } else {
            RelPath::parse(&norm_sub).ok()
        };
        let preview = match &self.preview_status {
            PreviewStatus::Ready(p) => MappingPreviewState::Ready(p.clone()),
            PreviewStatus::Computing => MappingPreviewState::Computing,
            _ => MappingPreviewState::Ready(DryRunPreview::default()),
        };
        self.mappings.push(PendingMapping {
            local_root: root,
            channel_id: ch.channel_id,
            channel_title: ch.title,
            remote_prefix,
            sync_mode: self.default_sync_mode,
            delete_policy: self.default_delete_policy,
            preview,
        });
        self.group_mappings();
        self.overlay = Step3Overlay::None;
        self.auth_error = None;
        self.preview_status = PreviewStatus::Incomplete;
        self.folder_input.set_text("");
        self.subfolder_input.set_text("");
        None
    }

    fn apply_settings_done(&mut self) -> Option<OnboardingIntent> {
        match self.overlay {
            Step3Overlay::SyncSettingsGlobal => {
                self.default_sync_mode = self.sync_mode_radio.value();
                self.default_delete_policy = self.delete_policy_radio.value();
                self.overlay = Step3Overlay::None;
                None
            }
            Step3Overlay::SyncSettingsRow(idx) => {
                let norm = normalize_remote_prefix(self.subfolder_input.text());
                let parsed = if norm.is_empty() {
                    None
                } else {
                    match RelPath::parse(&norm) {
                        Ok(p) => Some(p),
                        Err(e) => {
                            self.auth_error = Some(format!("Invalid subfolder: {e}"));
                            return None;
                        }
                    }
                };
                if let Some(m) = self.mappings.get_mut(idx) {
                    m.sync_mode = self.sync_mode_radio.value();
                    m.delete_policy = self.delete_policy_radio.value();
                    m.remote_prefix = parsed;
                    let draft = m.to_draft();
                    self.overlay = Step3Overlay::None;
                    self.auth_error = None;
                    return Some(OnboardingIntent::PreviewChanged(draft));
                }
                self.overlay = Step3Overlay::None;
                None
            }
            _ => None,
        }
    }

    pub fn channel_cooldown_remaining_secs(&self, now: Instant) -> u64 {
        self.channel_cooldown_until
            .and_then(|at| at.checked_duration_since(now))
            .map_or(0, |d| {
                d.as_secs().saturating_add(u64::from(d.subsec_millis() > 0))
            })
    }

    #[allow(dead_code)] // Called when live TDLib returns FLOOD_WAIT during channel creation.
    pub fn set_channel_cooldown(&mut self, secs: u32) {
        self.channel_cooldown_until =
            (secs > 0).then(|| Instant::now() + Duration::from_secs(u64::from(secs)));
    }

    pub fn set_selected_channel(&mut self, idx: usize) {
        if self.channels.is_empty() {
            self.selected_channel = 0;
            self.channel_choice.set_value(ChannelPick::None);
        } else {
            self.selected_channel = idx.min(self.channels.len() - 1);
            self.channel_choice
                .set_value(ChannelPick::Existing(self.selected_channel));
        }
    }

    pub fn open_create_channel(&mut self) {
        self.prev_overlay = if self.overlay == Step3Overlay::CreateChannelSheet {
            Step3Overlay::None
        } else {
            self.overlay
        };
        self.overlay = Step3Overlay::CreateChannelSheet;
        self.channel_choice.set_popup_active(false);
        self.auth_error = None;
        let suggested = suggested_channel_title(self.folder_input.text());
        self.new_channel_title.set_text(suggested);
        self.new_channel_title.select_all();
        self.new_channel_title.focus.set(true);
    }

    pub fn open_folder_picker(&mut self, t: &ThemeTokens) {
        let preferred = self.resolved_folder_path();
        match build_dir_explorer(preferred, t) {
            Ok(exp) => {
                self.prev_overlay = if self.overlay == Step3Overlay::BrowseFolderModal {
                    Step3Overlay::None
                } else {
                    self.overlay
                };
                self.explorer = Some(exp);
                self.overlay = Step3Overlay::BrowseFolderModal;
                self.auth_error = None;
            }
            Err(_) => {
                self.auth_error = Some("Could not open folder picker".to_owned());
            }
        }
    }

    pub fn resolved_folder_path(&self) -> PathBuf {
        let raw = self.folder_input.text().trim().trim_matches('"');
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
        crate::expand_home_dir(raw, home.as_deref())
    }

    pub fn current_draft(&self) -> Option<FirstSyncDraft> {
        let raw = self.folder_input.text().trim();
        let ch = self.channels.get(self.selected_channel)?;
        if raw.is_empty() {
            return None;
        }
        let root = self.resolved_folder_path();
        let norm_sub = normalize_remote_prefix(self.subfolder_input.text());
        let remote_prefix = if norm_sub.is_empty() {
            auto_suggest_subfolder(&root, ch.channel_id, &self.mappings)
        } else {
            RelPath::parse(&norm_sub).ok()
        };
        Some(FirstSyncDraft {
            local_root: root,
            channel_id: ch.channel_id,
            channel_title: ch.title.clone(),
            remote_prefix,
            sync_mode: self.default_sync_mode,
            delete_policy: self.default_delete_policy,
        })
    }

    pub fn active_auth_text(&self) -> &str {
        match self.auth_step {
            AuthSubStep::Phone => self.phone.text(),
            AuthSubStep::Code => self.code.text(),
            AuthSubStep::Password => self.password.text(),
            AuthSubStep::QrPreview => "",
        }
    }

    pub fn set_busy(&mut self, label: impl Into<String>) {
        self.busy = true;
        self.busy_label = label.into();
        self.auth_error = None;
    }

    pub fn clear_busy(&mut self) {
        self.busy = false;
        self.busy_label.clear();
    }

    pub fn set_wait_code_meta(&mut self, meta: WaitCodeMeta) {
        self.resend_ready_at = if meta.timeout_secs > 0 {
            Some(Instant::now() + Duration::from_secs(u64::from(meta.timeout_secs)))
        } else {
            None
        };
        self.resend_in_flight = false;
        self.code_meta = Some(meta);
    }

    pub fn resend_remaining_secs(&self, now: Instant) -> u64 {
        self.resend_ready_at
            .and_then(|at| at.checked_duration_since(now))
            .map_or(0, |d| {
                d.as_secs().saturating_add(u64::from(d.subsec_millis() > 0))
            })
    }

    #[cfg(test)]
    pub fn expire_resend_countdown(&mut self) {
        self.resend_ready_at = None;
    }

    pub fn mark_resend_ok(&mut self, next_timeout_secs: u32) {
        self.resend_in_flight = false;
        self.resend_status = Some(("✓ New code sent".to_owned(), true));
        self.resend_ready_at = if next_timeout_secs > 0 {
            Some(Instant::now() + Duration::from_secs(u64::from(next_timeout_secs)))
        } else {
            None
        };
    }

    pub fn mark_resend_err(&mut self, err: impl Into<String>) {
        self.resend_in_flight = false;
        self.resend_status = Some((err.into(), false));
    }

    pub fn can_resend_now(&self, now: Instant) -> bool {
        !self.busy
            && !self.resend_in_flight
            && self.resend_remaining_secs(now) == 0
            && self
                .code_meta
                .as_ref()
                .is_some_and(|m| m.next_delivery.is_some())
    }

    pub fn resend_button_label(&self, now: Instant) -> Option<String> {
        if self.resend_in_flight {
            return Some("Sending…".to_owned());
        }
        let next = self.code_meta.as_ref()?.next_delivery?;
        let rem = self.resend_remaining_secs(now);
        if rem > 0 {
            return Some(format!("Resend in {rem}s"));
        }
        Some(match next {
            CodeDeliveryKind::Sms => "Resend via SMS".to_owned(),
            CodeDeliveryKind::Call => "Call with code".to_owned(),
            CodeDeliveryKind::Email => "Resend email".to_owned(),
            CodeDeliveryKind::TelegramMessage | CodeDeliveryKind::Unknown => {
                "Resend Code".to_owned()
            }
        })
    }

    pub fn otp_delivery_hint(&self) -> String {
        let Some(meta) = &self.code_meta else {
            return "Check your Telegram app — code sent to the \"Telegram\" chat.".to_owned();
        };
        match meta.delivery {
            CodeDeliveryKind::TelegramMessage => {
                "Check your Telegram app — we sent a 5-digit code to the \"Telegram\" chat."
                    .to_owned()
            }
            CodeDeliveryKind::Sms => match &meta.masked_target {
                Some(t) => format!("We texted a 5-digit code to {t}."),
                None => "We texted a 5-digit code to your phone.".to_owned(),
            },
            CodeDeliveryKind::Call => "Telegram will call your phone with the code.".to_owned(),
            CodeDeliveryKind::Email => match &meta.masked_target {
                Some(t) => format!("We emailed a verification code to {t}."),
                None => "We emailed a verification code.".to_owned(),
            },
            CodeDeliveryKind::Unknown => {
                "Check your Telegram app or SMS for your verification code.".to_owned()
            }
        }
    }

    pub fn set_channels(&mut self, list: Vec<OnboardingChannel>) {
        self.channels = list;
        self.set_selected_channel(self.selected_channel);
    }

    pub fn is_animating(&self) -> bool {
        self.busy
            || self.resend_in_flight
            || self.channels_load == ViewLoadState::Loading
            || (self.step == 2 && self.auth_step == AuthSubStep::QrPreview)
    }

    pub fn has_countdown(&self) -> bool {
        (self.step == 2
            && self.auth_step == AuthSubStep::Code
            && self.resend_remaining_secs(Instant::now()) > 0)
            || (self.step == 3
                && self.overlay == Step3Overlay::CreateChannelSheet
                && self.channel_cooldown_remaining_secs(Instant::now()) > 0)
    }

    pub fn tick_throbber(&mut self) {
        self.throbber.calc_next();
    }

    /// Inserts pasted text into the currently focused `TextInputState`.
    pub fn paste_into_active(&mut self, text: &str) -> bool {
        let Some((input, strip_ws, strip_nl)) = self.focused_input_mut() else {
            return false;
        };
        insert_cleaned(input, text, strip_ws, strip_nl)
    }

    fn focused_input_mut(&mut self) -> Option<(&mut TextInputState, bool, bool)> {
        match (self.step, self.auth_step) {
            (1, _) if self.api_id.is_focused() => Some((&mut self.api_id, true, true)),
            (1, _) if self.api_hash.is_focused() => Some((&mut self.api_hash, true, true)),
            (2, AuthSubStep::Phone) => Some((&mut self.phone, false, true)),
            (2, AuthSubStep::Code) => Some((&mut self.code, true, true)),
            (2, AuthSubStep::Password) => Some((&mut self.password, false, true)),
            (3, _) if self.overlay == Step3Overlay::CreateChannelSheet => {
                Some((&mut self.new_channel_title, false, true))
            }
            (3, _) if matches!(self.overlay, Step3Overlay::SyncSettingsRow(_)) => {
                Some((&mut self.subfolder_input, false, true))
            }
            (3, _) if self.folder_input.is_focused() => Some((&mut self.folder_input, false, true)),
            _ => None,
        }
    }

    fn build_focus(&mut self) -> Focus {
        let mut fb = FocusBuilder::new(self.focus.take());
        match (self.step, self.auth_step) {
            (1, _) => {
                fb.widget(&self.open_browser);
                fb.widget(&self.api_id);
                fb.widget(&self.paste_api_id);
                fb.widget(&self.api_hash);
                fb.widget(&self.toggle_hash);
                fb.widget(&self.paste_api_hash);
                fb.widget(&self.auth_method);
                fb.widget(&self.continue_btn);
            }
            (2, AuthSubStep::QrPreview) => {
                fb.widget(&self.copy_link_btn);
                fb.widget(&self.use_phone_btn);
                fb.widget(&self.back_btn);
            }
            (2, AuthSubStep::Phone) => {
                fb.widget(&self.phone);
                fb.widget(&self.paste_auth);
                fb.widget(&self.use_qr_btn);
                fb.widget(&self.back_btn);
                fb.widget(&self.submit_auth_btn);
            }
            (2, AuthSubStep::Code) => {
                fb.widget(&self.code);
                fb.widget(&self.paste_auth);
                fb.widget(&self.resend_btn);
                fb.widget(&self.change_number_btn);
                fb.widget(&self.back_btn);
                fb.widget(&self.submit_auth_btn);
            }
            (2, AuthSubStep::Password) => {
                fb.widget(&self.password);
                fb.widget(&self.toggle_pw);
                fb.widget(&self.paste_auth);
                fb.widget(&self.back_btn);
                fb.widget(&self.submit_auth_btn);
            }
            _ => match self.overlay {
                Step3Overlay::CreateChannelSheet => {
                    fb.widget(&self.new_channel_title);
                    fb.widget(&self.back_btn);
                    fb.widget(&self.overlay_done_btn);
                }
                Step3Overlay::AddFolderSheet => {
                    fb.widget(&self.folder_input);
                    fb.widget(&self.browse_btn);
                    fb.widget(&self.new_channel_btn);
                    fb.widget(&self.channel_choice);
                    fb.widget(&self.back_btn);
                    fb.widget(&self.overlay_done_btn);
                }
                Step3Overlay::SyncSettingsGlobal | Step3Overlay::SyncSettingsRow(_) => {
                    if matches!(self.overlay, Step3Overlay::SyncSettingsRow(_)) {
                        fb.widget(&self.subfolder_input);
                    }
                    fb.widget(&self.back_btn);
                    fb.widget(&self.overlay_done_btn);
                }
                Step3Overlay::BrowseFolderModal => {}
                Step3Overlay::None if self.mappings.is_empty() => {
                    fb.widget(&self.folder_input);
                    fb.widget(&self.browse_btn);
                    fb.widget(&self.new_channel_btn);
                    fb.widget(&self.channel_choice);
                    fb.widget(&self.customize_btn);
                    fb.widget(&self.add_folder_btn);
                    fb.widget(&self.autostart);
                    fb.widget(&self.back_btn);
                    fb.widget(&self.skip_btn);
                    fb.widget(&self.finish_btn);
                }
                Step3Overlay::None => {
                    fb.widget(&self.add_folder_btn);
                    fb.widget(&self.new_channel_btn);
                    fb.widget(&self.customize_btn);
                    fb.widget(&self.autostart);
                    fb.widget(&self.back_btn);
                    fb.widget(&self.skip_btn);
                    fb.widget(&self.finish_btn);
                }
            },
        }
        fb.build()
    }

    /// Processes keyboard, mouse, hover, traffic-light, and paste events uniformly.
    pub fn handle_event(
        &mut self,
        event: &Event,
        clip: &dyn Clipboard,
    ) -> Option<OnboardingIntent> {
        if let Event::Mouse(m) = event {
            let inside_red = self.close_dot_area.contains((m.column, m.row).into());
            match m.kind {
                MouseEventKind::Down(MouseButton::Left) if inside_red => {
                    self.close_dot_armed = true;
                    return None;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    let was_armed = std::mem::take(&mut self.close_dot_armed);
                    if was_armed && inside_red {
                        return Some(OnboardingIntent::Quit);
                    }
                }
                _ => {}
            }
        }
        if let Event::Paste(text) = event {
            self.paste_into_active(text);
            return None;
        }
        if self.step == 3 && self.overlay == Step3Overlay::BrowseFolderModal {
            return self.handle_explorer_event(event);
        }
        if self.step == 3
            && matches!(
                self.overlay,
                Step3Overlay::None | Step3Overlay::AddFolderSheet
            )
            && self.channel_choice.popup.is_active()
        {
            let _ = self.channel_choice.handle(event, Popup);
            return self.consume_channel_pick();
        }
        if let Event::Key(k) = event
            && k.kind == KeyEventKind::Press
            && k.code == KeyCode::Char('n')
            && k.modifiers.contains(KeyModifiers::CONTROL)
            && self.step == 3
            && self.overlay != Step3Overlay::CreateChannelSheet
            && !self.busy
        {
            self.open_create_channel();
            return None;
        }
        // Global `Esc` always works even while busy so Cancel/Back never locks up.
        if let Event::Key(k) = event
            && k.kind == KeyEventKind::Press
            && k.code == KeyCode::Esc
        {
            return self.handle_back();
        }
        if let Event::Key(k) = event
            && k.kind == KeyEventKind::Press
            && k.code == KeyCode::Char('s')
            && k.modifiers == KeyModifiers::ALT
        {
            if self.step == 1 {
                self.reveal_api_hash = !self.reveal_api_hash;
            } else if self.step == 2 && self.auth_step == AuthSubStep::Password {
                self.reveal_password = !self.reveal_password;
            } else if self.step == 3 && self.overlay == Step3Overlay::None {
                self.open_global_settings();
            }
            return None;
        }
        if let Event::Key(k) = event
            && k.kind == KeyEventKind::Press
            && k.code == KeyCode::Char('v')
            && k.modifiers.contains(KeyModifiers::CONTROL)
        {
            if let Ok(text) = clip.get_string() {
                self.paste_into_active(&text);
            }
            return None;
        }

        let mut focus = self.build_focus();
        let _focus_out = focus.handle(event, Regular);
        self.focus = Some(focus);

        if self.busy {
            if self.back_btn.handle(event, Regular) == ButtonOutcome::Pressed {
                return self.handle_back();
            }
            return None;
        }

        match self.step {
            1 => self.handle_step1_event(event, clip),
            2 => self.handle_step2_event(event, clip),
            _ => self.handle_step3_event(event),
        }
    }

    fn handle_step1_event(
        &mut self,
        event: &Event,
        clip: &dyn Clipboard,
    ) -> Option<OnboardingIntent> {
        if self.open_browser.handle(event, Regular) == ButtonOutcome::Pressed {
            return Some(OnboardingIntent::OpenExternal(TELEGRAM_APPS_URL.to_owned()));
        }
        if self.paste_api_id.handle(event, Regular) == ButtonOutcome::Pressed {
            self.paste_field_from_clip(1, clip);
            return None;
        }
        if self.paste_api_hash.handle(event, Regular) == ButtonOutcome::Pressed {
            self.paste_field_from_clip(2, clip);
            return None;
        }
        if self.toggle_hash.handle(event, Regular) == ButtonOutcome::Pressed {
            self.reveal_api_hash = !self.reveal_api_hash;
            return None;
        }
        let _ = self.auth_method.handle(event, Regular);
        let _ = self.api_id.handle(event, Regular);
        let _ = self.api_hash.handle(event, Regular);

        let submit_key = matches!(
            event,
            Event::Key(k) if k.kind == KeyEventKind::Press && k.code == KeyCode::Enter
        ) && !self.open_browser.is_focused()
            && !self.paste_api_id.is_focused()
            && !self.paste_api_hash.is_focused()
            && !self.toggle_hash.is_focused();
        if self.continue_btn.handle(event, Regular) == ButtonOutcome::Pressed || submit_key {
            return self.try_submit_step1();
        }
        None
    }

    fn handle_step2_event(
        &mut self,
        event: &Event,
        clip: &dyn Clipboard,
    ) -> Option<OnboardingIntent> {
        if self.back_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return self.handle_back();
        }
        match self.auth_step {
            AuthSubStep::QrPreview => {
                if self.copy_link_btn.handle(event, Regular) == ButtonOutcome::Pressed {
                    let _ = clip.set_string(&self.qr_link);
                    self.notice = Some("Login link copied".to_owned());
                    return Some(OnboardingIntent::CopyText(self.qr_link.clone()));
                }
                if self.use_phone_btn.handle(event, Regular) == ButtonOutcome::Pressed {
                    self.auth_step = AuthSubStep::Phone;
                    self.auth_method.set_value(AuthMethod::Phone);
                    return Some(OnboardingIntent::SwitchAuthMethod(AuthMethod::Phone));
                }
                None
            }
            AuthSubStep::Phone | AuthSubStep::Code | AuthSubStep::Password => {
                if self.paste_auth.handle(event, Regular) == ButtonOutcome::Pressed {
                    self.paste_field_from_clip(3, clip);
                    return None;
                }
                if self.auth_step == AuthSubStep::Phone
                    && self.use_qr_btn.handle(event, Regular) == ButtonOutcome::Pressed
                {
                    self.auth_step = AuthSubStep::QrPreview;
                    self.auth_method.set_value(AuthMethod::QrPreview);
                    return Some(OnboardingIntent::SwitchAuthMethod(AuthMethod::QrPreview));
                }
                if self.auth_step == AuthSubStep::Code {
                    if self.change_number_btn.handle(event, Regular) == ButtonOutcome::Pressed {
                        self.auth_step = AuthSubStep::Phone;
                        self.resend_status = None;
                        self.auth_error = None;
                        return None;
                    }
                    if self.resend_btn.handle(event, Regular) == ButtonOutcome::Pressed {
                        let now = Instant::now();
                        if self.can_resend_now(now) {
                            self.resend_in_flight = true;
                            self.resend_status = None;
                            return Some(OnboardingIntent::ResendCode);
                        }
                        let rem = self.resend_remaining_secs(now);
                        if rem > 0 {
                            self.resend_status =
                                Some((format!("Wait {rem}s before resending"), false));
                        }
                        return None;
                    }
                }
                if self.auth_step == AuthSubStep::Password
                    && self.toggle_pw.handle(event, Regular) == ButtonOutcome::Pressed
                {
                    self.reveal_password = !self.reveal_password;
                    return None;
                }
                match self.auth_step {
                    AuthSubStep::Phone => {
                        let _ = self.phone.handle(event, Regular);
                    }
                    AuthSubStep::Code => {
                        let _ = self.code.handle(event, Regular);
                    }
                    AuthSubStep::Password => {
                        let _ = self.password.handle(event, Regular);
                    }
                    AuthSubStep::QrPreview => {}
                }
                let enter = matches!(
                    event,
                    Event::Key(k) if k.kind == KeyEventKind::Press && k.code == KeyCode::Enter
                ) && !self.back_btn.is_focused()
                    && !self.paste_auth.is_focused()
                    && !self.use_qr_btn.is_focused()
                    && !self.resend_btn.is_focused()
                    && !self.change_number_btn.is_focused()
                    && !self.toggle_pw.is_focused();
                if self.submit_auth_btn.handle(event, Regular) == ButtonOutcome::Pressed || enter {
                    return self.try_submit_step2();
                }
                None
            }
        }
    }

    fn handle_explorer_event(&mut self, event: &Event) -> Option<OnboardingIntent> {
        if let Event::Key(k) = event
            && k.kind == KeyEventKind::Press
        {
            match k.code {
                KeyCode::Esc => {
                    self.overlay = self.prev_overlay;
                    return None;
                }
                KeyCode::Enter => {
                    if let Some(exp) = &self.explorer {
                        let p = if exp.current().name == ".." {
                            exp.cwd()
                        } else {
                            &exp.current().path
                        };
                        self.folder_input.set_text(crate::display_path(p));
                    }
                    self.overlay = self.prev_overlay;
                    return self.maybe_emit_preview_changed();
                }
                _ => {}
            }
        }
        if let Some(exp) = &mut self.explorer {
            let _ = exp.handle(EInput::from(event));
        }
        None
    }

    fn consume_channel_pick(&mut self) -> Option<OnboardingIntent> {
        match self.channel_choice.value() {
            ChannelPick::CreateNew => {
                self.set_selected_channel(self.selected_channel);
                self.open_create_channel();
                None
            }
            ChannelPick::Existing(idx) => {
                self.selected_channel = idx.min(self.channels.len().saturating_sub(1));
                if let Some(ch) = self.channels.get(self.selected_channel) {
                    let root = self.resolved_folder_path();
                    if !self.folder_input.text().trim().is_empty() {
                        if let Err(msg) = validate_against_pending(
                            &root,
                            ch.channel_id,
                            &ch.title,
                            &self.mappings,
                        ) {
                            self.preview_status = PreviewStatus::Blocked(msg);
                            return None;
                        }
                        if let Some(sub) =
                            auto_suggest_subfolder(&root, ch.channel_id, &self.mappings)
                            && self.subfolder_input.text().trim().is_empty()
                        {
                            self.subfolder_input.set_text(sub.as_str());
                        }
                    }
                }
                self.maybe_emit_preview_changed()
            }
            ChannelPick::None => None,
        }
    }

    fn maybe_emit_preview_changed(&mut self) -> Option<OnboardingIntent> {
        let draft = self.current_draft()?;
        let key = (
            self.folder_input.text().trim().to_owned(),
            Some(self.selected_channel),
            draft
                .remote_prefix
                .as_ref()
                .map_or_else(String::new, |p| p.as_str().to_owned()),
            draft.sync_mode,
            draft.delete_policy,
        );
        if self.last_preview_key.as_ref() == Some(&key) {
            return None;
        }
        self.last_preview_key = Some(key);
        Some(OnboardingIntent::PreviewChanged(draft))
    }

    fn handle_step3_event(&mut self, event: &Event) -> Option<OnboardingIntent> {
        match self.overlay {
            Step3Overlay::CreateChannelSheet => {
                if self.back_btn.handle(event, Regular) == ButtonOutcome::Pressed {
                    return self.handle_back();
                }
                let _ = self.new_channel_title.handle(event, Regular);
                let enter = matches!(
                    event,
                    Event::Key(k) if k.kind == KeyEventKind::Press && k.code == KeyCode::Enter
                ) && !self.back_btn.is_focused();
                if self.overlay_done_btn.handle(event, Regular) == ButtonOutcome::Pressed || enter {
                    return self.try_create_channel();
                }
                None
            }
            Step3Overlay::SyncSettingsGlobal | Step3Overlay::SyncSettingsRow(_) => {
                self.handle_settings_overlay_event(event)
            }
            Step3Overlay::AddFolderSheet => self.handle_add_folder_sheet_event(event),
            Step3Overlay::BrowseFolderModal => self.handle_explorer_event(event),
            Step3Overlay::None if self.mappings.is_empty() => self.handle_step3_inline_event(event),
            Step3Overlay::None => self.handle_step3_list_event(event),
        }
    }

    fn handle_settings_overlay_event(&mut self, event: &Event) -> Option<OnboardingIntent> {
        if self.back_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return self.handle_back();
        }
        if let Event::Key(k) = event
            && k.kind == KeyEventKind::Press
        {
            match k.code {
                KeyCode::Down => self.settings_focus = (self.settings_focus + 1).min(3),
                KeyCode::Up => self.settings_focus = self.settings_focus.saturating_sub(1),
                KeyCode::Char(' ') => {
                    let _ = match self.settings_focus {
                        0 => self.sync_mode_radio.set_value(SyncMode::Mirror),
                        1 => self.sync_mode_radio.set_value(SyncMode::OnDemand),
                        2 => self.delete_policy_radio.set_value(DeletePolicy::KeepRemote),
                        _ => self.delete_policy_radio.set_value(DeletePolicy::Mirror),
                    };
                }
                KeyCode::Enter if !self.back_btn.is_focused() => {
                    return self.apply_settings_done();
                }
                _ => {}
            }
        }
        if matches!(self.overlay, Step3Overlay::SyncSettingsRow(_)) {
            let _ = self.subfolder_input.handle(event, Regular);
        }
        if self.overlay_done_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return self.apply_settings_done();
        }
        None
    }

    fn handle_add_folder_sheet_event(&mut self, event: &Event) -> Option<OnboardingIntent> {
        if self.back_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return self.handle_back();
        }
        if self.browse_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return Some(OnboardingIntent::OpenFolderPicker);
        }
        if self.new_channel_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            self.open_create_channel();
            return None;
        }
        if self.channel_choice.handle(event, Regular) == ChoiceOutcome::Value
            && let Some(intent) = self.consume_channel_pick()
        {
            return Some(intent);
        }
        let _ = self.folder_input.handle(event, Regular);
        let enter = matches!(
            event,
            Event::Key(k) if k.kind == KeyEventKind::Press && k.code == KeyCode::Enter
        ) && !self.back_btn.is_focused()
            && !self.browse_btn.is_focused()
            && !self.new_channel_btn.is_focused()
            && !self.channel_choice.is_focused();
        if self.overlay_done_btn.handle(event, Regular) == ButtonOutcome::Pressed || enter {
            return self.commit_add_draft();
        }
        self.maybe_emit_preview_changed()
    }

    fn handle_step3_inline_event(&mut self, event: &Event) -> Option<OnboardingIntent> {
        if self.back_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return self.handle_back();
        }
        if self.skip_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return Some(OnboardingIntent::Finish {
                mappings: Vec::new(),
                start_at_login: self.autostart.checked,
            });
        }
        if self.browse_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return Some(OnboardingIntent::OpenFolderPicker);
        }
        if self.new_channel_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            self.open_create_channel();
            return None;
        }
        if self.customize_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            self.open_global_settings();
            return None;
        }
        if self.add_folder_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            self.open_add_folder_sheet();
            return None;
        }
        if self.channel_choice.handle(event, Regular) == ChoiceOutcome::Value
            && let Some(intent) = self.consume_channel_pick()
        {
            return Some(intent);
        }
        let _ = self.folder_input.handle(event, Regular);
        let _ = self.autostart.handle(event, Regular);
        let enter = matches!(
            event,
            Event::Key(k) if k.kind == KeyEventKind::Press && k.code == KeyCode::Enter
        ) && !self.back_btn.is_focused()
            && !self.skip_btn.is_focused()
            && !self.browse_btn.is_focused()
            && !self.new_channel_btn.is_focused()
            && !self.customize_btn.is_focused()
            && !self.add_folder_btn.is_focused()
            && !self.channel_choice.is_focused();
        if self.finish_btn.handle(event, Regular) == ButtonOutcome::Pressed || enter {
            return self.try_finish_step3();
        }
        self.maybe_emit_preview_changed()
    }

    fn handle_step3_list_event(&mut self, event: &Event) -> Option<OnboardingIntent> {
        if let Event::Mouse(m) = event {
            let pos = (m.column, m.row).into();
            let slots = self.last_visible_slots.max(1);
            if self.row_hits.list_area.contains(pos) {
                match m.kind {
                    MouseEventKind::ScrollDown => {
                        self.scroll_list_by(1, slots);
                        return None;
                    }
                    MouseEventKind::ScrollUp => {
                        self.scroll_list_by(-1, slots);
                        return None;
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        if let Some((idx, _row_r, set_r, rem_r)) = self
                            .row_hits
                            .rows
                            .iter()
                            .copied()
                            .find(|(_, r, _, _)| r.contains(pos))
                        {
                            self.selected_mapping = idx;
                            if set_r.contains(pos) {
                                self.open_row_settings(idx);
                            } else if rem_r.contains(pos) {
                                self.remove_mapping_at(idx);
                            }
                            return None;
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Event::Key(k) = event
            && k.kind == KeyEventKind::Press
        {
            match k.code {
                KeyCode::Down if !self.mappings.is_empty() => {
                    let slots = self.last_visible_slots.max(1);
                    self.selected_mapping =
                        (self.selected_mapping + 1).min(self.mappings.len() - 1);
                    if self.selected_mapping >= self.list_scroll + slots {
                        self.list_scroll = self.selected_mapping.saturating_sub(slots - 1);
                    }
                    return None;
                }
                KeyCode::Up if !self.mappings.is_empty() => {
                    self.selected_mapping = self.selected_mapping.saturating_sub(1);
                    if self.selected_mapping < self.list_scroll {
                        self.list_scroll = self.selected_mapping;
                    }
                    return None;
                }
                KeyCode::Delete => {
                    self.remove_mapping_at(self.selected_mapping);
                    return None;
                }
                KeyCode::Char('a' | 'A')
                    if k.modifiers == KeyModifiers::NONE || k.modifiers == KeyModifiers::SHIFT =>
                {
                    self.open_add_folder_sheet();
                    return None;
                }
                KeyCode::Enter if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    return self.try_finish_step3();
                }
                KeyCode::Enter
                    if !self.back_btn.is_focused()
                        && !self.skip_btn.is_focused()
                        && !self.add_folder_btn.is_focused()
                        && !self.new_channel_btn.is_focused()
                        && !self.customize_btn.is_focused()
                        && !self.finish_btn.is_focused() =>
                {
                    self.open_row_settings(self.selected_mapping);
                    return None;
                }
                _ => {}
            }
        }
        if self.back_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return self.handle_back();
        }
        if self.skip_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return Some(OnboardingIntent::Finish {
                mappings: Vec::new(),
                start_at_login: self.autostart.checked,
            });
        }
        if self.add_folder_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            self.open_add_folder_sheet();
            return None;
        }
        if self.new_channel_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            self.open_create_channel();
            return None;
        }
        if self.customize_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            self.open_global_settings();
            return None;
        }
        let _ = self.autostart.handle(event, Regular);
        if self.finish_btn.handle(event, Regular) == ButtonOutcome::Pressed {
            return self.try_finish_step3();
        }
        None
    }

    fn try_create_channel(&mut self) -> Option<OnboardingIntent> {
        let rem = self.channel_cooldown_remaining_secs(Instant::now());
        if rem > 0 {
            self.auth_error = Some(format!(
                "Wait {rem}s before creating another private channel"
            ));
            return None;
        }
        match validate_new_channel_title(self.new_channel_title.text()) {
            Ok(title) => {
                self.auth_error = None;
                Some(OnboardingIntent::CreateChannel { title })
            }
            Err(msg) => {
                self.auth_error = Some(msg.to_owned());
                None
            }
        }
    }

    fn paste_field_from_clip(&mut self, slot: u8, clip: &dyn Clipboard) {
        let Ok(raw) = clip.get_string() else {
            self.auth_error = Some("Clipboard has no text".to_owned());
            return;
        };
        let ok = match slot {
            1 => insert_cleaned(&mut self.api_id, &raw, true, true),
            2 => insert_cleaned(&mut self.api_hash, &raw, true, true),
            _ => match self.auth_step {
                AuthSubStep::Phone => insert_cleaned(&mut self.phone, &raw, false, true),
                AuthSubStep::Code => insert_cleaned(&mut self.code, &raw, true, true),
                AuthSubStep::Password => insert_cleaned(&mut self.password, &raw, false, true),
                AuthSubStep::QrPreview => false,
            },
        };
        if ok {
            self.auth_error = None;
        } else {
            self.auth_error = Some("Clipboard text is empty".to_owned());
        }
    }

    fn try_submit_step1(&mut self) -> Option<OnboardingIntent> {
        if !self.api_id_valid() || !self.api_hash_valid() {
            self.auth_error = Some("Enter a positive API ID and 32-char hex API hash".to_owned());
            return None;
        }
        self.auth_error = None;
        let method = self.selected_auth_method();
        Some(OnboardingIntent::ConnectApi {
            api_id: self.api_id.text().trim().to_owned(),
            api_hash: self.api_hash.text().trim().to_owned(),
            method,
        })
    }

    fn try_submit_step2(&mut self) -> Option<OnboardingIntent> {
        let val = self.active_auth_text().trim().to_owned();
        if val.is_empty() {
            let lbl = match self.auth_step {
                AuthSubStep::Phone => "phone number",
                AuthSubStep::Code => "login code",
                AuthSubStep::Password => "two-step password",
                AuthSubStep::QrPreview => "QR confirmation",
            };
            self.auth_error = Some(format!("Enter your {lbl} first"));
            return None;
        }
        self.auth_error = None;
        match self.auth_step {
            AuthSubStep::Phone => Some(OnboardingIntent::SubmitPhone(normalize_e164(&val))),
            AuthSubStep::Code => Some(OnboardingIntent::SubmitCode(val)),
            AuthSubStep::Password => Some(OnboardingIntent::SubmitPassword(
                self.password.text().to_owned(),
            )),
            AuthSubStep::QrPreview => None,
        }
    }

    fn try_finish_step3(&mut self) -> Option<OnboardingIntent> {
        if !self.mappings.is_empty() {
            self.auth_error = None;
            return Some(OnboardingIntent::Finish {
                mappings: self.mappings.iter().map(PendingMapping::to_draft).collect(),
                start_at_login: self.autostart.checked,
            });
        }
        if self.folder_input.text().trim().is_empty() {
            self.auth_error = Some("Pick a folder on this device first".to_owned());
            return None;
        }
        if self.selected_channel >= self.channels.len() {
            self.auth_error = Some("Pick or create a private Telegram channel".to_owned());
            return None;
        }
        if matches!(self.preview_status, PreviewStatus::Blocked(_)) {
            self.auth_error = Some("Fix the blocked mapping warning first".to_owned());
            return None;
        }
        let Some(draft) = self.current_draft() else {
            self.auth_error = Some("Pick a valid folder and channel".to_owned());
            return None;
        };
        self.auth_error = None;
        Some(OnboardingIntent::Finish {
            mappings: vec![draft],
            start_at_login: self.autostart.checked,
        })
    }

    fn handle_back(&mut self) -> Option<OnboardingIntent> {
        if self.busy {
            self.clear_busy();
            return Some(OnboardingIntent::CancelBusy);
        }
        self.auth_error = None;
        self.notice = None;
        self.resend_status = None;
        if self.step == 3 && self.overlay != Step3Overlay::None {
            self.overlay = match self.overlay {
                Step3Overlay::CreateChannelSheet | Step3Overlay::BrowseFolderModal => {
                    self.prev_overlay
                }
                _ => Step3Overlay::None,
            };
        } else if self.step > 1 {
            self.step = self.step.saturating_sub(1);
        }
        None
    }
}

/// Normalizes phone numbers to strict E.164 (leading `+` + ASCII digits).
pub fn normalize_e164(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut out = String::with_capacity(trimmed.len());
    for (i, ch) in trimmed.chars().enumerate() {
        if (i == 0 && ch == '+') || ch.is_ascii_digit() {
            out.push(ch);
        }
    }
    out
}

fn insert_cleaned(
    input: &mut TextInputState,
    raw: &str,
    strip_all_ws: bool,
    strip_newlines: bool,
) -> bool {
    let cleaned: String = if strip_all_ws {
        raw.chars().filter(|c| !c.is_whitespace()).collect()
    } else if strip_newlines {
        raw.chars().filter(|c| *c != '\r' && *c != '\n').collect()
    } else {
        raw.to_owned()
    };
    if cleaned.is_empty() {
        return false;
    }
    input.insert_str(&cleaned)
}

/// Renders Screen 1 (`Onboarding`) with a deterministic injected clock.
pub fn render(
    f: &mut Frame<'_>,
    area: Rect,
    ui: &mut OnboardingState,
    t: &ThemeTokens,
    clock: RenderClock,
) {
    onboarding_render::render(f, area, ui, t, clock);
}
