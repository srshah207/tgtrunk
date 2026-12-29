//! Side-effect-free Screen 1 preview (`tgtrunk tui --preview-onboarding`) with adaptive tick & `tachyonfx`.

use std::io::{self, IsTerminal};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use crossterm::event::{Event, EventStream, KeyCode, KeyEventKind, KeyModifiers};
use rat_widget::text::clipboard::global_clipboard;
use tachyonfx::{EffectManager, Interpolation, fx};
use tgtrunk_model::UiPreferences;
use tokio::time;
use tokio_util::sync::CancellationToken;

use super::clipboard::install_global_clipboard;
use super::onboarding::{self, AuthSubStep, OnboardingChannel, OnboardingState};
use super::onboarding_port::{
    AuthMethod, CodeDeliveryKind, OnboardingIntent, PreviewStatus, RenderClock, WaitCodeMeta,
};
use super::theme::{ThemeTokens, detect_term_profile};
use super::{TerminalGuard, next_terminal_event};
use tgtrunk_model::{ChannelId, DryRunPreview};

const TRANSITION_MS: u32 = 180;

/// Runs Onboarding steps 1-3 with sample channels without touching `TDLib`, keyring, or `local.db`.
pub async fn run_tui_preview_onboarding(cancel: CancellationToken) -> anyhow::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("onboarding preview requires an interactive terminal");
    }
    install_global_clipboard();
    let clip = global_clipboard();
    let theme = ThemeTokens::from_preferences(&UiPreferences::default(), detect_term_profile());
    let mut ui = Box::new(OnboardingState::preview_sample_state());
    let mut effects: EffectManager<&'static str> = EffectManager::default();
    let started_at = Instant::now();
    let mut last_frame = started_at;
    let (_guard, mut terminal) =
        TerminalGuard::enter().context("failed to initialize terminal preview")?;
    let mut event_stream = EventStream::new();
    let mut dirty = true;
    let mut resend_done_at: Option<Instant> = None;

    loop {
        let now = Instant::now();
        if let Some(done_at) = resend_done_at
            && now >= done_at
        {
            resend_done_at = None;
            ui.mark_resend_ok(10);
            dirty = true;
        }
        let animating = effects.is_running() || ui.is_animating();
        let ticking = animating || ui.has_countdown();
        if dirty || ticking {
            let delta = tachyonfx::Duration::from_millis(
                u32::try_from(now.saturating_duration_since(last_frame).as_millis()).unwrap_or(16),
            );
            last_frame = now;
            let clock = RenderClock {
                elapsed_ms: u64::try_from(now.saturating_duration_since(started_at).as_millis())
                    .unwrap_or(0),
            };
            terminal.draw(|f| {
                let area = f.area();
                onboarding::render(f, area, &mut ui, &theme, clock);
                effects.process_effects(delta, f.buffer_mut(), area);
            })?;
            dirty = false;
        }

        let tick = if animating {
            tui_skeleton::TICK_ANIMATED
        } else {
            tui_skeleton::TICK_IDLE
        };
        let sleep = time::sleep(tick);
        tokio::select! {
            () = cancel.cancelled() => break,
            () = sleep => {
                if ui.is_animating() {
                    ui.tick_throbber();
                }
            }
            ev = next_terminal_event(&mut event_stream) => match ev {
                Some(Ok(Event::Key(k))) if k.kind == KeyEventKind::Press
                    && k.modifiers.contains(KeyModifiers::CONTROL)
                    && k.code == KeyCode::Char('c') => break,
                Some(Ok(Event::Key(k))) if k.kind == KeyEventKind::Press
                    && k.modifiers.contains(KeyModifiers::CONTROL)
                    && k.code == KeyCode::Char('l') => {
                    let _ = terminal.clear();
                    dirty = true;
                }
                Some(Ok(ev)) => {
                    let prev_step = (ui.step, ui.auth_step);
                    if let Some(intent) = ui.handle_event(&ev, clip.as_ref())
                        && apply_preview_intent(intent, &mut ui, &theme, &mut resend_done_at)
                    {
                        break;
                    }
                    if (ui.step, ui.auth_step) != prev_step {
                        effects.add_unique_effect(
                            "step",
                            fx::fade_from_fg(theme.base, (TRANSITION_MS, Interpolation::QuadOut)),
                        );
                    }
                    dirty = true;
                }
                Some(Err(_)) | None => break,
            }
        }
    }
    let _ = Duration::from_millis(0);
    Ok(())
}

fn apply_preview_intent(
    intent: OnboardingIntent,
    ui: &mut OnboardingState,
    theme: &ThemeTokens,
    resend_done_at: &mut Option<Instant>,
) -> bool {
    match intent {
        OnboardingIntent::Quit | OnboardingIntent::Finish { .. } => return true,
        OnboardingIntent::OpenExternal(url) => {
            let _ = open::that_detached(&url);
        }
        OnboardingIntent::CopyText(_) => {}
        OnboardingIntent::ConnectApi { method, .. } => {
            ui.step = 2;
            ui.auth_step = match method {
                AuthMethod::Phone => AuthSubStep::Phone,
                AuthMethod::QrPreview => AuthSubStep::QrPreview,
            };
        }
        OnboardingIntent::SubmitPhone(_) => {
            ui.auth_step = AuthSubStep::Code;
            ui.set_wait_code_meta(WaitCodeMeta {
                delivery: CodeDeliveryKind::TelegramMessage,
                next_delivery: Some(CodeDeliveryKind::Sms),
                timeout_secs: 8,
                masked_target: None,
            });
        }
        OnboardingIntent::SubmitCode(_) => ui.auth_step = AuthSubStep::Password,
        OnboardingIntent::SubmitPassword(_) => ui.step = 3,
        OnboardingIntent::ResendCode => {
            *resend_done_at = Some(Instant::now() + Duration::from_millis(600));
        }
        OnboardingIntent::SwitchAuthMethod(method) => {
            ui.auth_step = match method {
                AuthMethod::Phone => AuthSubStep::Phone,
                AuthMethod::QrPreview => AuthSubStep::QrPreview,
            };
        }
        OnboardingIntent::OpenFolderPicker => ui.open_folder_picker(theme),
        OnboardingIntent::CreateChannel { title } => {
            let idx = ui.channels.len();
            let mut list = ui.channels.clone();
            list.push(OnboardingChannel {
                channel_id: ChannelId::new(-9_500_000 - idx as i64),
                title,
            });
            ui.overlay = ui.prev_overlay;
            ui.set_channels(list);
            ui.set_selected_channel(idx);
        }
        OnboardingIntent::PreviewChanged(_) => {
            ui.preview_status = PreviewStatus::Ready(DryRunPreview {
                uploads: 142,
                upload_bytes: 1_100_000_000,
                downloads: 0,
                download_bytes: 0,
                cloud_only: 0,
                cloud_bytes: 0,
                skipped_too_large: Vec::new(),
                skipped_os: Vec::new(),
                will_namespace_existing_root: None,
            });
        }
        OnboardingIntent::CancelBusy => ui.clear_busy(),
    }
    false
}
