//! Transitional single-binding dashboard view kept until Task 11 wires `MultiBindingCoordinator`.

use indicatif::HumanBytes;
use ratatui::Frame;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use tgtrunk_engine::EngineStatus;
use tgtrunk_model::{BindingId, BindingStatus, ChannelId, DeletePolicy, SyncBinding, SyncMode};

use super::state::{AppState, HitRegistry};
use super::theme::ThemeTokens;
use super::widgets::{StatusTone, render_progress_track, render_shell, render_status_dot};

pub(crate) fn status_from_engine(binding_id: BindingId, status: EngineStatus) -> BindingStatus {
    BindingStatus {
        binding: SyncBinding {
            binding_id,
            channel_id: status.channel_id.unwrap_or(ChannelId::new(0)),
            local_root: status.sync_root.unwrap_or_default(),
            remote_prefix: None,
            sync_mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::KeepRemote,
            paused: status.paused,
            created_at: 0,
        },
        channel_title: "Sync channel".to_owned(),
        checkpoint_msg_id: status.checkpoint_msg_id,
        pending_jobs: status.pending_jobs,
        blocked_deletes: status.blocked_deletes,
        index_unavailable: status.index_unavailable,
        active_transfers: 0,
        synced_count: 0,
        sync_in_flight: false,
    }
}

pub(crate) fn sync_first_status(state: &mut AppState, binding_id: BindingId, status: EngineStatus) {
    if let Some(slot) = state.bindings.first_mut() {
        let mut updated = status_from_engine(binding_id, status);
        updated.sync_in_flight = slot.sync_in_flight;
        *slot = updated;
    }
}

pub(crate) fn render_transitional_dashboard(
    frame: &mut Frame<'_>,
    state: &AppState,
    theme: &ThemeTokens,
    hits: &mut HitRegistry,
) {
    hits.clear();
    let hints = [
        ("p", "Pause"),
        ("s", "Sync"),
        ("j/k", "Scroll"),
        ("q", "Quit"),
    ];
    render_shell(
        frame,
        frame.area(),
        state,
        theme,
        hits,
        &hints,
        |frame, body, _| {
            let st = state.bindings.first();
            let folder = st
                .filter(|s| !s.binding.local_root.as_os_str().is_empty())
                .map_or_else(
                    || "Not configured".to_owned(),
                    |s| crate::display_path(&s.binding.local_root),
                );
            let (badge, tone) = match st {
                Some(s) if s.index_unavailable => ("INDEX UNAVAILABLE", StatusTone::Danger),
                Some(s) if s.blocked_deletes > 0 => ("DELETE GUARD", StatusTone::Warn),
                _ if state.all_paused() => ("PAUSED", StatusTone::Warn),
                _ if state.any_sync_in_flight() => ("SYNCING", StatusTone::Accent),
                _ => ("IDLE", StatusTone::Ok),
            };
            let mut lines = vec![
                render_status_dot(badge, tone, theme),
                Line::from(Span::styled(
                    format!("Folder: {folder}"),
                    theme.muted_style(),
                )),
                Line::from(""),
            ];
            for item in state.active_transfers.values().take(4) {
                let ratio = (item.done as f64 / item.total.max(1) as f64).clamp(0.0, 1.0);
                let mut spans = vec![Span::styled(
                    format!("{} ", item.rel_path),
                    theme.text_style(),
                )];
                spans.extend(render_progress_track(ratio, 16, theme));
                spans.push(Span::styled(
                    format!(" {}/{}", HumanBytes(item.done), HumanBytes(item.total)),
                    theme.muted_style(),
                ));
                lines.push(Line::from(spans));
            }
            let rem = usize::from(body.height.saturating_sub(2)).saturating_sub(lines.len());
            let end = state.events.len().saturating_sub(state.scroll_offset);
            for entry in state.events.iter().skip(end.saturating_sub(rem)).take(rem) {
                let color = if entry.starts_with("[WARN] error:") {
                    theme.danger
                } else if entry.starts_with("[WARN]") {
                    theme.warn
                } else {
                    theme.text
                };
                lines.push(Line::from(Span::styled(
                    entry.as_str(),
                    Style::default().fg(color),
                )));
            }
            let block = theme.panel_block().title("Sync status");
            frame.render_widget(
                Paragraph::new(lines)
                    .block(block)
                    .wrap(Wrap { trim: false }),
                body,
            );
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;
    use termprofile::TermProfile;
    use tgtrunk_model::{BindingEvent, MessageId, RelPath, SyncEvent, UiPreferences};

    #[test]
    fn transitional_dashboard_renders_without_raw_ids_at_80x24() {
        let root = if cfg!(target_os = "windows") {
            r"\\?\D:\Courses\Sync"
        } else {
            "/tmp/courses-sync"
        };
        let (binding_id, channel_id, mut state) =
            (BindingId::new(), ChannelId::new(-100_123), AppState::new());
        state.online = true;
        let ev = |event| BindingEvent {
            binding_id,
            channel_id,
            event,
        };
        state.bindings.push(status_from_engine(
            binding_id,
            EngineStatus {
                channel_id: Some(channel_id),
                sync_root: Some(PathBuf::from(root)),
                checkpoint_msg_id: Some(MessageId::new(10)),
                pending_jobs: 0,
                blocked_deletes: 0,
                paused: false,
                index_unavailable: false,
            },
        ));
        state.apply_binding_event(
            &ev(SyncEvent::Progress {
                rel_path: RelPath::parse("docs/notes.md").expect("path"),
                done: 512,
                total: 1024,
            }),
            100,
        );
        state.apply_binding_event(
            &ev(SyncEvent::DeleteGuardPaused {
                count: 2,
                total_synced: 3,
            }),
            101,
        );
        let theme =
            ThemeTokens::from_preferences(&UiPreferences::default(), TermProfile::TrueColor);
        let (mut hits, mut terminal) = (
            HitRegistry::default(),
            Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        );
        terminal
            .draw(|f| render_transitional_dashboard(f, &state, &theme, &mut hits))
            .expect("render");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            rendered.contains("TgTrunk")
                && rendered.contains("DELETE GUARD")
                && rendered.contains("docs/notes.md")
                && rendered.contains("[q] Quit")
                && !rendered.contains("-100123")
        );
        #[cfg(target_os = "windows")]
        assert!(rendered.contains(r"D:\Courses\Sync") && !rendered.contains(r"\\?\"));
    }
}
