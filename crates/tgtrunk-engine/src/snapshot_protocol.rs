//! Immutable epoch snapshot retention, recovery planning, and grace-period GC rules.

use std::collections::HashSet;

use sha2::{Digest, Sha256};
use tgtrunk_model::{
    ImmutableSnapshotCaption, MessageId, RemoteMessage, Sha256Hex, SnapshotCaptionV1,
    is_immutable_snapshot_filename,
};

/// Grace period (7 days) required before deleting superseded snapshots or deltas.
pub const SNAPSHOT_GC_GRACE_SECS: i64 = 7 * 24 * 60 * 60;
/// Number of latest immutable snapshots merged on recovery/join to survive pin races.
pub const RETAINED_SNAPSHOT_COUNT: usize = 3;
/// Minimum number of strictly dominating newer snapshots required before GC deletes a candidate.
pub const MIN_DOMINATING_SNAPSHOTS: usize = 2;
/// Maximum messages deleted per GC tick so cleanup never trips Telegram FloodWait limits.
pub const MAX_GC_DELETES_PER_TICK: usize = 5;
/// Background interval between automatic immutable-snapshot GC passes.
pub const SNAPSHOT_GC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// Parsed snapshot descriptor unifying immutable JSON snapshots and legacy pinned `snapshot.loro`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotDescriptor {
    pub msg_id: MessageId,
    pub base_max_msg_id: MessageId,
    pub created_unix: i64,
    pub is_immutable: bool,
}

/// Snapshot metadata paired with its encoded Loro `VersionVector` for GC dominance checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcSnapshot {
    pub msg_id: MessageId,
    pub base_max_msg_id: MessageId,
    pub created_unix: i64,
    pub vv: Vec<u8>,
}

/// Candidate old delta or snapshot evaluated for grace-period GC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcCandidate {
    pub msg_id: MessageId,
    pub created_unix: i64,
    pub vv: Vec<u8>,
}

/// Computes lowercase SHA-256 hex for an encoded Loro `VersionVector`.
#[expect(
    clippy::expect_used,
    reason = "hex::encode of a 32-byte Sha256 digest is always 64 lowercase hex chars"
)]
pub fn hash_version_vector(vv_bytes: &[u8]) -> Sha256Hex {
    let digest = Sha256::digest(vv_bytes);
    let hex_str = hex::encode(digest);
    Sha256Hex::parse(&hex_str).expect("sha256 digest is always valid 64-char hex")
}

/// Classifies a channel message as either an immutable epoch snapshot or legacy pinned `snapshot.loro`.
/// Always uses Telegram server-assigned `msg.date` (never sender `caption.created`) to defeat clock skew.
pub fn classify_snapshot_message(msg: &RemoteMessage) -> Option<SnapshotDescriptor> {
    let caption = msg.caption.as_deref()?;
    if let Some(imm) = ImmutableSnapshotCaption::decode(caption)
        && msg
            .file_name
            .as_deref()
            .is_some_and(is_immutable_snapshot_filename)
    {
        return Some(SnapshotDescriptor {
            msg_id: msg.msg_id,
            base_max_msg_id: imm.base_max_msg_id,
            created_unix: msg.date,
            is_immutable: true,
        });
    }
    if let Some(legacy) = SnapshotCaptionV1::decode(caption) {
        return Some(SnapshotDescriptor {
            msg_id: msg.msg_id,
            base_max_msg_id: legacy.checkpoint_msg_id,
            created_unix: msg.date,
            is_immutable: false,
        });
    }
    None
}

/// Returns up to the latest 3 snapshots (newest first) and the earliest `base_max_msg_id` to scan deltas after.
pub fn select_recovery_snapshots(snaps: &[GcSnapshot]) -> (Vec<GcSnapshot>, MessageId) {
    let mut ordered = snaps.to_vec();
    ordered.sort_by_key(|s| std::cmp::Reverse((s.created_unix, s.msg_id)));
    ordered.truncate(RETAINED_SNAPSHOT_COUNT);
    let replay_after = ordered
        .iter()
        .map(|s| s.base_max_msg_id)
        .min()
        .unwrap_or_else(|| MessageId::new(0));
    (ordered, replay_after)
}

/// Selects candidate messages safe for GC: aged >= 7 days AND strictly dominated by >= 2 snapshots.
pub fn select_gc_deletions<F>(
    snapshots: &[GcSnapshot],
    candidates: &[GcCandidate],
    now_unix: i64,
    strictly_dominates: F,
) -> Vec<MessageId>
where
    F: Fn(&[u8], &[u8]) -> bool,
{
    let mut out = Vec::new();
    for cand in candidates {
        if now_unix.saturating_sub(cand.created_unix) < SNAPSHOT_GC_GRACE_SECS {
            continue;
        }
        let dominating = snapshots
            .iter()
            .filter(|snap| snap.msg_id != cand.msg_id && strictly_dominates(&snap.vv, &cand.vv))
            .count();
        if dominating >= MIN_DOMINATING_SNAPSHOTS {
            out.push(cand.msg_id);
        }
    }
    out
}

/// Same as [`select_gc_deletions`], skipping entries without VV bytes and capping at [`MAX_GC_DELETES_PER_TICK`].
pub fn select_gc_deletions_capped<F>(
    snapshots: &[GcSnapshot],
    candidates: &[GcCandidate],
    now_unix: i64,
    strictly_dominates: F,
) -> Vec<MessageId>
where
    F: Fn(&[u8], &[u8]) -> bool,
{
    let known_snaps: Vec<GcSnapshot> = snapshots
        .iter()
        .filter(|s| !s.vv.is_empty())
        .cloned()
        .collect();
    let known_cands: Vec<GcCandidate> = candidates
        .iter()
        .filter(|c| !c.vv.is_empty())
        .cloned()
        .collect();
    let mut selected =
        select_gc_deletions(&known_snaps, &known_cands, now_unix, strictly_dominates);
    selected.truncate(MAX_GC_DELETES_PER_TICK);
    selected
}

/// Selects messages to import during recovery: up to 3 latest immutable snapshots (plus legacy if no immutable exists).
pub(crate) fn plan_recovery_messages<'a>(
    pinned: Option<&'a RemoteMessage>,
    history: &'a [RemoteMessage],
) -> (Vec<(&'a RemoteMessage, SnapshotDescriptor)>, MessageId) {
    let mut seen_ids = HashSet::new();
    let mut immutable = Vec::new();
    let mut legacy = Vec::new();

    for msg in pinned.into_iter().chain(history.iter()) {
        if !seen_ids.insert(msg.msg_id) {
            continue;
        }
        if let Some(desc) = classify_snapshot_message(msg) {
            if desc.is_immutable {
                immutable.push((msg, desc));
            } else {
                legacy.push((msg, desc));
            }
        }
    }

    if !immutable.is_empty() {
        immutable.sort_by_key(|(_, d)| std::cmp::Reverse((d.created_unix, d.msg_id)));
        immutable.truncate(RETAINED_SNAPSHOT_COUNT);
        let replay_after = immutable
            .iter()
            .map(|(_, d)| d.base_max_msg_id)
            .min()
            .unwrap_or_else(|| MessageId::new(0));
        // Also merge legacy pinned snapshot during upgrade when fewer than 3 immutable snapshots exist.
        if immutable.len() < RETAINED_SNAPSHOT_COUNT {
            immutable.extend(legacy.into_iter().take(1));
        }
        return (immutable, replay_after);
    }

    legacy.sort_by_key(|(_, d)| std::cmp::Reverse((d.created_unix, d.msg_id)));
    legacy.truncate(1);
    let replay_after = legacy
        .first()
        .map(|(_, d)| d.base_max_msg_id)
        .unwrap_or_else(|| MessageId::new(0));
    (legacy, replay_after)
}
