//! Pure 3-tree diff (Local vs Remote vs Synced) and safety policy planning.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use jiff::Timestamp;
use tgtrunk_model::{
    DeletePolicy, DeviceId, FileEntry, MessageId, NodeId, RelPath, Sha256Hex, SyncMode,
    TreeSnapshot,
};

/// Exact Telegram `MTProto` standard single-file upload limit (`4,000 * 512 KiB = 2,000 MiB`).
pub const MAX_FILE_BYTES_FREE: u64 = 2_000 * 1024 * 1024;

/// Exact Telegram `MTProto` Premium single-file upload limit (`8,000 * 512 KiB = 4,000 MiB`).
pub const MAX_FILE_BYTES_PREMIUM: u64 = 4_000 * 1024 * 1024;

/// Local file observation passed into the pure planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFileInput {
    pub rel_path: RelPath,
    pub size: u64,
    pub mtime: i64,
    /// `None` only when `size` and `mtime` match `synced` (fast-scan optimization).
    pub sha256: Option<Sha256Hex>,
}

/// Complete local filesystem snapshot and per-machine suppression sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalState {
    pub dirs: Vec<RelPath>,
    pub files: Vec<LocalFileInput>,
    pub os_skipped_nodes: HashSet<NodeId>,
    pub local_dismissed_nodes: HashSet<NodeId>,
    /// Paths the user cancelled this session — leave local and remote untouched.
    pub skipped_paths: HashSet<RelPath>,
}

/// Policy and clock inputs governing one planning pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanOptions {
    pub mode: SyncMode,
    pub delete_policy: DeletePolicy,
    pub device_id: DeviceId,
    pub is_premium: bool,
    pub now_unix: i64,
}

/// Output of `plan_sync`: non-blocked actions, human-readable warnings, and gated deletes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPlan {
    pub actions: Vec<SyncAction>,
    pub warnings: Vec<String>,
    pub blocked_deletes: Vec<SyncAction>,
}

/// Planned operation returned to `tgtrunk-engine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncAction {
    CreateLocalDir(RelPath),
    CreateRemoteDir(RelPath),
    UploadNew {
        rel_path: RelPath,
        size: u64,
        mtime: i64,
        sha256: Sha256Hex,
    },
    UploadZeroByteMeta {
        node_id: Option<NodeId>,
        rel_path: RelPath,
        old_msg_id: Option<MessageId>,
        mtime: i64,
    },
    UploadEdit {
        node_id: NodeId,
        rel_path: RelPath,
        old_msg_id: Option<MessageId>,
        size: u64,
        mtime: i64,
        sha256: Sha256Hex,
    },
    Download {
        node_id: NodeId,
        rel_path: RelPath,
        msg_id: MessageId,
        remote_file_id: Option<String>,
        sha256: Sha256Hex,
    },
    WriteZeroByteLocal {
        node_id: NodeId,
        rel_path: RelPath,
    },
    DeleteLocal {
        node_id: NodeId,
        rel_path: RelPath,
    },
    DeleteRemote {
        node_id: NodeId,
        rel_path: RelPath,
        msg_id: Option<MessageId>,
    },
    SkipTooLarge {
        rel_path: RelPath,
        size: u64,
        limit: u64,
    },
    ConflictKeepBoth {
        node_id: NodeId,
        rel_path: RelPath,
        conflict_path: RelPath,
        remote_msg_id: Option<MessageId>,
        remote_file_id: Option<String>,
        remote_sha256: Sha256Hex,
    },
}

/// Computes `name (conflict <short-device> <YYYY-MM-DD_HHMM>).ext` in UTC.
pub fn conflict_path(rel_path: &RelPath, device: &DeviceId, unix_secs: i64) -> RelPath {
    let device_hex = device.to_string();
    let short_device = &device_hex[..8];
    let ts = Timestamp::from_second(unix_secs).unwrap_or(Timestamp::UNIX_EPOCH);
    let stamp = ts.strftime("%Y-%m-%d_%H%M");

    let file_name = rel_path.file_name().unwrap_or_else(|| rel_path.as_str());
    let (stem, ext) = split_file_name(file_name);
    let conflict_name = match ext {
        Some(ext) => format!("{stem} (conflict {short_device} {stamp}).{ext}"),
        None => format!("{stem} (conflict {short_device} {stamp})"),
    };

    let joined = match rel_path.parent() {
        Some(parent) => parent.join_segment(&conflict_name),
        None => RelPath::parse(&conflict_name),
    };
    joined.unwrap_or_else(|_| rel_path.clone())
}

/// Computes a deterministic 3-tree sync plan without performing any I/O.
pub fn plan_sync(
    local: &LocalState,
    remote: &TreeSnapshot,
    synced: &[FileEntry],
    opts: &PlanOptions,
) -> SyncPlan {
    let size_limit = if opts.is_premium {
        MAX_FILE_BYTES_PREMIUM
    } else {
        MAX_FILE_BYTES_FREE
    };
    let mut plan = SyncPlan::default();

    let suppressed_prefixes = plan_dirs(local, remote, opts.mode, &mut plan);

    let local_files: BTreeMap<&RelPath, &LocalFileInput> = local
        .files
        .iter()
        .map(|entry| (&entry.rel_path, entry))
        .collect();
    let remote_files = index_by_rel_path(
        &remote.files,
        "remote file",
        |entry| &entry.rel_path,
        &mut plan.warnings,
    );
    let synced_files = index_by_rel_path(
        synced,
        "synced file",
        |entry| &entry.rel_path,
        &mut plan.warnings,
    );

    let all_paths: BTreeSet<&RelPath> = local_files
        .keys()
        .chain(remote_files.keys())
        .chain(synced_files.keys())
        .copied()
        .collect();

    for rel_path in all_paths {
        if is_under_suppressed_prefix(rel_path, &suppressed_prefixes)
            || local.skipped_paths.contains(rel_path)
        {
            continue;
        }
        match (
            local_files.get(rel_path).copied(),
            remote_files.get(rel_path).copied(),
            synced_files.get(rel_path).copied(),
        ) {
            (Some(loc), None, None) => {
                plan_local_write(rel_path, loc, None, size_limit, &mut plan);
            }
            (None, Some(rem), None) => {
                // On-demand leaves remote-only files cloud-only until explicitly fetched.
                if opts.mode != SyncMode::OnDemand && !is_suppressed(rem.node_id, local) {
                    plan_remote_fetch(rel_path, rem, &mut plan);
                }
            }
            (Some(loc), Some(rem), None) => {
                if !local.os_skipped_nodes.contains(&rem.node_id) {
                    plan_conflict(rel_path, loc, rem, opts, size_limit, &mut plan);
                }
            }
            (Some(loc), Some(rem), Some(syn)) => {
                if local.os_skipped_nodes.contains(&rem.node_id) {
                    continue;
                }
                let local_changed = is_local_changed(loc, syn);
                let remote_changed = is_remote_changed(rem, syn);
                match (local_changed, remote_changed) {
                    (false, false) => {}
                    (true, false) => {
                        let existing = Some((rem.node_id, effective_msg_id(rem, syn)));
                        plan_local_write(rel_path, loc, existing, size_limit, &mut plan);
                    }
                    (false, true) => {
                        if !local.local_dismissed_nodes.contains(&rem.node_id) {
                            plan_remote_fetch(rel_path, rem, &mut plan);
                        }
                    }
                    (true, true) => {
                        plan_conflict(rel_path, loc, rem, opts, size_limit, &mut plan);
                    }
                }
            }
            (Some(loc), None, Some(syn)) => {
                // Edit vs delete: local edit wins by re-uploading modified bytes.
                if is_local_changed(loc, syn) {
                    plan_local_write(rel_path, loc, None, size_limit, &mut plan);
                } else {
                    plan.actions.push(SyncAction::DeleteLocal {
                        node_id: syn.node_id,
                        rel_path: rel_path.clone(),
                    });
                }
            }
            (None, Some(rem), Some(syn)) => {
                if is_suppressed(rem.node_id, local) || is_suppressed(syn.node_id, local) {
                    continue;
                }
                if opts.mode == SyncMode::OnDemand {
                    continue;
                }
                // Edit vs delete: remote edit wins even in Mirror delete policy.
                if is_remote_changed(rem, syn) {
                    plan_remote_fetch(rel_path, rem, &mut plan);
                } else if opts.delete_policy == DeletePolicy::Mirror {
                    plan.actions.push(SyncAction::DeleteRemote {
                        node_id: rem.node_id,
                        rel_path: rel_path.clone(),
                        msg_id: effective_msg_id(rem, syn),
                    });
                }
            }
            (None, None, Some(_) | None) => {}
        }
    }

    apply_mass_delete_guard(&mut plan, synced_files.len());
    plan
}

fn index_by_rel_path<'a, T>(
    entries: &'a [T],
    kind: &str,
    rel_path_of: impl Fn(&'a T) -> &'a RelPath,
    warnings: &mut Vec<String>,
) -> BTreeMap<&'a RelPath, &'a T> {
    let mut map = BTreeMap::new();
    for entry in entries {
        let path = rel_path_of(entry);
        if map.contains_key(path) {
            warnings.push(format!(
                "duplicate {kind} entry for {path}; keeping first entry"
            ));
            continue;
        }
        map.insert(path, entry);
    }
    map
}

fn split_file_name(file_name: &str) -> (&str, Option<&str>) {
    match file_name.rsplit_once('.') {
        // Keep dotfiles without a second dot (e.g. `.gitignore`) and trailing-dot names intact.
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, Some(ext)),
        _ => (file_name, None),
    }
}

fn plan_dirs<'a>(
    local: &LocalState,
    remote: &'a TreeSnapshot,
    mode: SyncMode,
    plan: &mut SyncPlan,
) -> Vec<&'a RelPath> {
    let local_dirs: BTreeSet<&RelPath> = local.dirs.iter().collect();
    // Retain suppressed remote dir paths so matching local paths do not trigger CreateRemoteDir.
    let remote_dirs = index_by_rel_path(
        &remote.dirs,
        "remote dir",
        |dir| &dir.rel_path,
        &mut plan.warnings,
    );
    let suppressed_prefixes: Vec<&RelPath> = remote_dirs
        .values()
        .copied()
        .filter(|dir| is_suppressed(dir.node_id, local))
        .map(|dir| &dir.rel_path)
        .collect();

    if mode != SyncMode::OnDemand {
        for (dir, entry) in &remote_dirs {
            if !local_dirs.contains(dir)
                && !is_suppressed(entry.node_id, local)
                && !is_under_suppressed_prefix(dir, &suppressed_prefixes)
            {
                plan.actions
                    .push(SyncAction::CreateLocalDir((*dir).clone()));
            }
        }
    }
    for dir in &local_dirs {
        if !remote_dirs.contains_key(dir) && !is_under_suppressed_prefix(dir, &suppressed_prefixes)
        {
            plan.actions
                .push(SyncAction::CreateRemoteDir((*dir).clone()));
        }
    }
    suppressed_prefixes
}

fn is_under_suppressed_prefix(path: &RelPath, prefixes: &[&RelPath]) -> bool {
    let path_str = path.as_str();
    prefixes.iter().any(|prefix| {
        let prefix_str = prefix.as_str();
        // Match full segment boundaries so "CON" never suppresses sibling "CONTROL".
        path_str == prefix_str
            || path_str
                .strip_prefix(prefix_str)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn is_suppressed(node_id: NodeId, local: &LocalState) -> bool {
    local.os_skipped_nodes.contains(&node_id) || local.local_dismissed_nodes.contains(&node_id)
}

fn effective_msg_id(rem: &FileEntry, syn: &FileEntry) -> Option<MessageId> {
    rem.msg_id
        .or_else(|| (rem.node_id == syn.node_id).then_some(syn.msg_id).flatten())
}

fn is_local_changed(loc: &LocalFileInput, syn: &FileEntry) -> bool {
    if loc.size != syn.size {
        return true;
    }
    loc.sha256.as_ref().is_some_and(|hash| hash != &syn.sha256)
}

fn is_remote_changed(rem: &FileEntry, syn: &FileEntry) -> bool {
    rem.sha256 != syn.sha256 || rem.size != syn.size
}

fn push_skip_too_large(rel_path: &RelPath, size: u64, limit: u64, plan: &mut SyncPlan) {
    plan.actions.push(SyncAction::SkipTooLarge {
        rel_path: rel_path.clone(),
        size,
        limit,
    });
    plan.warnings.push(format!(
        "skipped {rel_path}: {size} bytes exceeds {limit}-byte Telegram limit"
    ));
}

fn plan_local_write(
    rel_path: &RelPath,
    loc: &LocalFileInput,
    existing_node: Option<(NodeId, Option<MessageId>)>,
    size_limit: u64,
    plan: &mut SyncPlan,
) {
    if loc.size == 0 {
        let (node_id, old_msg_id) = match existing_node {
            Some((node_id, old_msg_id)) => (Some(node_id), old_msg_id),
            None => (None, None),
        };
        plan.actions.push(SyncAction::UploadZeroByteMeta {
            node_id,
            rel_path: rel_path.clone(),
            old_msg_id,
            mtime: loc.mtime,
        });
        return;
    }
    if loc.size > size_limit {
        push_skip_too_large(rel_path, loc.size, size_limit, plan);
        return;
    }
    let Some(sha256) = &loc.sha256 else {
        plan.warnings.push(format!(
            "skipped {rel_path}: missing SHA-256 hash for local file change"
        ));
        return;
    };
    match existing_node {
        Some((node_id, old_msg_id)) => plan.actions.push(SyncAction::UploadEdit {
            node_id,
            rel_path: rel_path.clone(),
            old_msg_id,
            size: loc.size,
            mtime: loc.mtime,
            sha256: sha256.clone(),
        }),
        None => plan.actions.push(SyncAction::UploadNew {
            rel_path: rel_path.clone(),
            size: loc.size,
            mtime: loc.mtime,
            sha256: sha256.clone(),
        }),
    }
}

fn plan_remote_fetch(rel_path: &RelPath, rem: &FileEntry, plan: &mut SyncPlan) {
    if rem.size == 0 && rem.msg_id.is_none() {
        plan.actions.push(SyncAction::WriteZeroByteLocal {
            node_id: rem.node_id,
            rel_path: rel_path.clone(),
        });
        return;
    }
    let Some(msg_id) = rem.msg_id else {
        plan.warnings.push(format!(
            "skipped {rel_path}: remote entry has {} bytes but no message id",
            rem.size
        ));
        return;
    };
    plan.actions.push(SyncAction::Download {
        node_id: rem.node_id,
        rel_path: rel_path.clone(),
        msg_id,
        remote_file_id: rem.remote_file_id.clone(),
        sha256: rem.sha256.clone(),
    });
}

fn plan_conflict(
    rel_path: &RelPath,
    loc: &LocalFileInput,
    rem: &FileEntry,
    opts: &PlanOptions,
    size_limit: u64,
    plan: &mut SyncPlan,
) {
    if loc.size == 0 && rem.size == 0 {
        return;
    }
    if loc.sha256.as_ref() == Some(&rem.sha256) {
        return;
    }
    if loc.size > 0 && loc.sha256.is_none() {
        plan.warnings.push(format!(
            "skipped conflict check for {rel_path}: missing SHA-256 hash for local file"
        ));
        return;
    }
    if loc.size > size_limit {
        push_skip_too_large(rel_path, loc.size, size_limit, plan);
        return;
    }
    if rem.size > 0 && rem.msg_id.is_none() {
        plan.warnings.push(format!(
            "conflict on {rel_path}: remote entry has {} bytes but no message id; left both sides untouched",
            rem.size
        ));
        return;
    }
    let conflict = conflict_path(rel_path, &opts.device_id, opts.now_unix);
    plan.warnings.push(format!(
        "conflict on {rel_path}: keeping remote as {rel_path} and local as {conflict}"
    ));
    plan.actions.push(SyncAction::ConflictKeepBoth {
        node_id: rem.node_id,
        rel_path: rel_path.clone(),
        conflict_path: conflict,
        remote_msg_id: rem.msg_id,
        remote_file_id: rem.remote_file_id.clone(),
        remote_sha256: rem.sha256.clone(),
    });
}

fn apply_mass_delete_guard(plan: &mut SyncPlan, synced_count: usize) {
    let delete_count = plan
        .actions
        .iter()
        .filter(|action| is_delete(action))
        .count();
    // Strictly > 50% using integer math to avoid floating-point rounding drift.
    if delete_count < 2 || delete_count.saturating_mul(2) <= synced_count {
        return;
    }
    let mut kept = Vec::with_capacity(plan.actions.len() - delete_count);
    for action in plan.actions.drain(..) {
        if is_delete(&action) {
            plan.blocked_deletes.push(action);
        } else {
            kept.push(action);
        }
    }
    plan.actions = kept;
    plan.warnings.push(format!(
        "mass-delete guard paused {delete_count} deletes out of {synced_count} synced files (> 50%); confirm deletes to proceed"
    ));
}

fn is_delete(action: &SyncAction) -> bool {
    matches!(
        action,
        SyncAction::DeleteLocal { .. } | SyncAction::DeleteRemote { .. }
    )
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;
    use tgtrunk_model::DirEntry;

    const DEVICE_HEX: &str = "12345678-9abc-4def-8000-000000000001";
    const NOW_UNIX: i64 = 1_798_287_900; // 2026-12-26T12:25:00Z

    fn test_device() -> DeviceId {
        DeviceId::from_str(DEVICE_HEX).expect("valid device id")
    }

    fn test_node(seed: u128) -> NodeId {
        NodeId::from_str(&format!("00000000-0000-0000-0000-{seed:012x}")).expect("valid node id")
    }

    fn test_sha(fill: char) -> Sha256Hex {
        Sha256Hex::parse(&fill.to_string().repeat(64)).expect("valid sha256")
    }

    fn rel(path: &str) -> RelPath {
        RelPath::parse(path).expect("valid rel path")
    }

    fn default_opts() -> PlanOptions {
        PlanOptions {
            mode: SyncMode::Mirror,
            delete_policy: DeletePolicy::Mirror,
            device_id: test_device(),
            is_premium: false,
            now_unix: NOW_UNIX,
        }
    }

    fn file_entry(
        node_id: NodeId,
        path: &str,
        size: u64,
        mtime: i64,
        sha: Sha256Hex,
        msg_id: Option<MessageId>,
    ) -> FileEntry {
        let rel_path = rel(path);
        let name = rel_path.file_name().expect("file name").to_owned();
        FileEntry {
            node_id,
            rel_path,
            name,
            size,
            mtime,
            sha256: sha,
            msg_id,
            remote_file_id: msg_id.map(|id| format!("rf_{}", id.get())),
            device_id: test_device(),
        }
    }

    fn local_file(path: &str, size: u64, mtime: i64, sha256: Option<Sha256Hex>) -> LocalFileInput {
        LocalFileInput {
            rel_path: rel(path),
            size,
            mtime,
            sha256,
        }
    }

    #[test]
    fn local_new_file_plans_upload_new() {
        let local = LocalState {
            files: vec![local_file("docs/notes.txt", 42, 100, Some(test_sha('a')))],
            ..LocalState::default()
        };
        let plan = plan_sync(&local, &TreeSnapshot::default(), &[], &default_opts());

        assert_eq!(
            plan.actions,
            vec![SyncAction::UploadNew {
                rel_path: rel("docs/notes.txt"),
                size: 42,
                mtime: 100,
                sha256: test_sha('a'),
            }]
        );
        assert_eq!(plan.warnings, Vec::<String>::new());
        assert_eq!(plan.blocked_deletes, Vec::<SyncAction>::new());
    }

    #[test]
    fn remote_new_file_plans_download() {
        let node = test_node(1);
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![file_entry(
                node,
                "pics/cat.jpg",
                512,
                200,
                test_sha('b'),
                Some(MessageId::new(10)),
            )],
        };
        let plan = plan_sync(&LocalState::default(), &remote, &[], &default_opts());

        assert_eq!(
            plan.actions,
            vec![SyncAction::Download {
                node_id: node,
                rel_path: rel("pics/cat.jpg"),
                msg_id: MessageId::new(10),
                remote_file_id: Some("rf_10".to_owned()),
                sha256: test_sha('b'),
            }]
        );
        assert_eq!(plan.warnings, Vec::<String>::new());
    }

    #[test]
    fn zero_byte_file_plans_metadata_only_no_upload() {
        let remote_node = test_node(2);
        let local = LocalState {
            files: vec![local_file(".gitkeep", 0, 123, Some(test_sha('e')))],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![file_entry(
                remote_node,
                "pkg/__init__.py",
                0,
                124,
                test_sha('e'),
                None,
            )],
        };
        let plan = plan_sync(&local, &remote, &[], &default_opts());

        assert_eq!(
            plan.actions,
            vec![
                SyncAction::UploadZeroByteMeta {
                    node_id: None,
                    rel_path: rel(".gitkeep"),
                    old_msg_id: None,
                    mtime: 123,
                },
                SyncAction::WriteZeroByteLocal {
                    node_id: remote_node,
                    rel_path: rel("pkg/__init__.py"),
                },
            ]
        );
    }

    #[test]
    fn upload_caps_match_exact_telegram_mtproto_part_limits() {
        assert_eq!(MAX_FILE_BYTES_FREE, 2_000 * 1024 * 1024);
        assert_eq!(MAX_FILE_BYTES_PREMIUM, 4_000 * 1024 * 1024);
    }

    #[test]
    fn file_over_limit_plans_skip_too_large() {
        let over_free = MAX_FILE_BYTES_FREE + 1;
        let local = LocalState {
            files: vec![local_file("video.mkv", over_free, 50, Some(test_sha('c')))],
            ..LocalState::default()
        };

        let free_plan = plan_sync(&local, &TreeSnapshot::default(), &[], &default_opts());
        assert_eq!(
            free_plan.actions,
            vec![SyncAction::SkipTooLarge {
                rel_path: rel("video.mkv"),
                size: over_free,
                limit: MAX_FILE_BYTES_FREE,
            }]
        );
        assert_eq!(free_plan.warnings.len(), 1);

        let premium_opts = PlanOptions {
            is_premium: true,
            ..default_opts()
        };
        let premium_plan = plan_sync(&local, &TreeSnapshot::default(), &[], &premium_opts);
        assert_eq!(
            premium_plan.actions,
            vec![SyncAction::UploadNew {
                rel_path: rel("video.mkv"),
                size: over_free,
                mtime: 50,
                sha256: test_sha('c'),
            }]
        );
        assert_eq!(premium_plan.warnings, Vec::<String>::new());

        let over_premium = LocalState {
            files: vec![local_file(
                "huge.iso",
                MAX_FILE_BYTES_PREMIUM + 1,
                50,
                Some(test_sha('d')),
            )],
            ..LocalState::default()
        };
        let over_premium_plan =
            plan_sync(&over_premium, &TreeSnapshot::default(), &[], &premium_opts);
        assert_eq!(
            over_premium_plan.actions,
            vec![SyncAction::SkipTooLarge {
                rel_path: rel("huge.iso"),
                size: MAX_FILE_BYTES_PREMIUM + 1,
                limit: MAX_FILE_BYTES_PREMIUM,
            }]
        );
    }

    #[test]
    fn local_edit_plans_upload_edit_with_old_msg_id() {
        let node = test_node(3);
        let synced_entry = file_entry(
            node,
            "report.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(77)),
        );
        let local = LocalState {
            files: vec![local_file("report.txt", 25, 200, Some(test_sha('2')))],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![synced_entry.clone()],
        };

        let plan = plan_sync(&local, &remote, &[synced_entry], &default_opts());
        assert_eq!(
            plan.actions,
            vec![SyncAction::UploadEdit {
                node_id: node,
                rel_path: rel("report.txt"),
                old_msg_id: Some(MessageId::new(77)),
                size: 25,
                mtime: 200,
                sha256: test_sha('2'),
            }]
        );
    }

    #[test]
    fn on_demand_mode_never_plans_delete_remote_for_absent_local() {
        let node = test_node(4);
        let entry = file_entry(
            node,
            "archive/data.bin",
            100,
            100,
            test_sha('3'),
            Some(MessageId::new(12)),
        );
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![entry.clone()],
        };
        let opts = PlanOptions {
            mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::Mirror,
            ..default_opts()
        };

        let plan = plan_sync(&LocalState::default(), &remote, &[entry], &opts);
        assert_eq!(plan.actions, Vec::<SyncAction>::new());
        assert_eq!(plan.blocked_deletes, Vec::<SyncAction>::new());
    }

    #[test]
    fn on_demand_leaves_remote_only_files_and_dirs_cloud() {
        let remote_file_node = test_node(41);
        let remote_zero_node = test_node(42);
        let edited_node = test_node(43);
        let deleted_node = test_node(44);

        let remote_file = file_entry(
            remote_file_node,
            "remote_only/doc.pdf",
            256,
            120,
            test_sha('a'),
            Some(MessageId::new(41)),
        );
        let remote_zero = file_entry(
            remote_zero_node,
            "remote_only/.gitkeep",
            0,
            121,
            test_sha('e'),
            None,
        );
        let synced_edited = file_entry(
            edited_node,
            "local_edited.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(43)),
        );
        let synced_deleted = file_entry(
            deleted_node,
            "deleted_locally.txt",
            15,
            100,
            test_sha('2'),
            Some(MessageId::new(44)),
        );

        let local = LocalState {
            dirs: vec![rel("local_only")],
            files: vec![
                local_file("local_edited.txt", 20, 200, Some(test_sha('9'))),
                local_file("local_new.txt", 30, 201, Some(test_sha('8'))),
            ],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![DirEntry {
                node_id: test_node(40),
                rel_path: rel("remote_only"),
                name: "remote_only".to_owned(),
            }],
            files: vec![
                remote_file,
                remote_zero,
                synced_edited.clone(),
                synced_deleted.clone(),
            ],
        };
        let synced = vec![synced_edited, synced_deleted];

        let on_demand_opts = PlanOptions {
            mode: SyncMode::OnDemand,
            delete_policy: DeletePolicy::Mirror,
            ..default_opts()
        };
        let on_demand = plan_sync(&local, &remote, &synced, &on_demand_opts);
        assert_eq!(
            on_demand.actions,
            vec![
                SyncAction::CreateRemoteDir(rel("local_only")),
                SyncAction::UploadEdit {
                    node_id: edited_node,
                    rel_path: rel("local_edited.txt"),
                    old_msg_id: Some(MessageId::new(43)),
                    size: 20,
                    mtime: 200,
                    sha256: test_sha('9'),
                },
                SyncAction::UploadNew {
                    rel_path: rel("local_new.txt"),
                    size: 30,
                    mtime: 201,
                    sha256: test_sha('8'),
                },
            ]
        );
        assert_eq!(on_demand.blocked_deletes, Vec::<SyncAction>::new());

        let mirror = plan_sync(&local, &remote, &synced, &default_opts());
        assert!(
            mirror
                .actions
                .contains(&SyncAction::CreateLocalDir(rel("remote_only")))
        );
        assert!(mirror.actions.contains(&SyncAction::Download {
            node_id: remote_file_node,
            rel_path: rel("remote_only/doc.pdf"),
            msg_id: MessageId::new(41),
            remote_file_id: Some("rf_41".to_owned()),
            sha256: test_sha('a'),
        }));
        assert!(mirror.actions.contains(&SyncAction::WriteZeroByteLocal {
            node_id: remote_zero_node,
            rel_path: rel("remote_only/.gitkeep"),
        }));
    }

    #[test]
    fn concurrent_edit_plans_conflict_keep_both() {
        let node = test_node(5);
        let synced_entry = file_entry(
            node,
            "docs/spec.md",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(50)),
        );
        let remote_entry = file_entry(
            node,
            "docs/spec.md",
            15,
            150,
            test_sha('2'),
            Some(MessageId::new(51)),
        );
        let local = LocalState {
            files: vec![local_file("docs/spec.md", 20, 160, Some(test_sha('3')))],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![remote_entry],
        };

        let plan = plan_sync(&local, &remote, &[synced_entry], &default_opts());
        assert_eq!(
            plan.actions,
            vec![SyncAction::ConflictKeepBoth {
                node_id: node,
                rel_path: rel("docs/spec.md"),
                conflict_path: rel("docs/spec (conflict 12345678 2026-12-26_1225).md"),
                remote_msg_id: Some(MessageId::new(51)),
                remote_file_id: Some("rf_51".to_owned()),
                remote_sha256: test_sha('2'),
            }]
        );
        assert_eq!(plan.warnings.len(), 1);
    }

    #[test]
    fn conflict_path_handles_extensionless_and_dotfiles() {
        let device = test_device();
        assert_eq!(
            conflict_path(&rel("README"), &device, NOW_UNIX),
            rel("README (conflict 12345678 2026-12-26_1225)")
        );
        assert_eq!(
            conflict_path(&rel(".gitignore"), &device, NOW_UNIX),
            rel(".gitignore (conflict 12345678 2026-12-26_1225)")
        );
        assert_eq!(
            conflict_path(&rel("dir/.env.local"), &device, NOW_UNIX),
            rel("dir/.env (conflict 12345678 2026-12-26_1225).local")
        );
        assert_eq!(
            conflict_path(&rel("archive.tar.gz"), &device, NOW_UNIX),
            rel("archive.tar (conflict 12345678 2026-12-26_1225).gz")
        );
    }

    #[test]
    fn concurrent_edit_and_create_with_identical_sha_adopt_silently() {
        let node = test_node(6);
        let synced_entry = file_entry(
            node,
            "same.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(60)),
        );
        let remote_entry = file_entry(
            node,
            "same.txt",
            12,
            150,
            test_sha('9'),
            Some(MessageId::new(61)),
        );
        let local = LocalState {
            files: vec![local_file("same.txt", 12, 155, Some(test_sha('9')))],
            ..LocalState::default()
        };
        let edit_plan = plan_sync(
            &local,
            &TreeSnapshot {
                dirs: vec![],
                files: vec![remote_entry.clone()],
            },
            &[synced_entry],
            &default_opts(),
        );
        assert_eq!(edit_plan.actions, Vec::<SyncAction>::new());

        let create_plan = plan_sync(
            &local,
            &TreeSnapshot {
                dirs: vec![],
                files: vec![remote_entry],
            },
            &[],
            &default_opts(),
        );
        assert_eq!(create_plan.actions, Vec::<SyncAction>::new());
    }

    #[test]
    fn local_deleted_keeps_remote_when_policy_is_keep_remote() {
        let node = test_node(7);
        let entry = file_entry(
            node,
            "photos/keep.png",
            200,
            100,
            test_sha('a'),
            Some(MessageId::new(70)),
        );
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![entry.clone()],
        };
        let opts = PlanOptions {
            delete_policy: DeletePolicy::KeepRemote,
            ..default_opts()
        };

        let undismissed_plan = plan_sync(
            &LocalState::default(),
            &remote,
            std::slice::from_ref(&entry),
            &opts,
        );
        assert_eq!(undismissed_plan.actions, Vec::<SyncAction>::new());
        assert_eq!(undismissed_plan.blocked_deletes, Vec::<SyncAction>::new());

        let mut local = LocalState::default();
        local.local_dismissed_nodes.insert(node);

        let dismissed_plan = plan_sync(&local, &remote, std::slice::from_ref(&entry), &opts);
        assert_eq!(dismissed_plan.actions, Vec::<SyncAction>::new());
        assert_eq!(dismissed_plan.blocked_deletes, Vec::<SyncAction>::new());

        // Dismissed node stays suppressed even if remote updates or policy is Mirror.
        let edited_remote = TreeSnapshot {
            dirs: vec![],
            files: vec![file_entry(
                node,
                "photos/keep.png",
                250,
                300,
                test_sha('b'),
                Some(MessageId::new(71)),
            )],
        };
        let dismissed_mirror_plan = plan_sync(&local, &edited_remote, &[entry], &default_opts());
        assert_eq!(dismissed_mirror_plan.actions, Vec::<SyncAction>::new());
        assert_eq!(
            dismissed_mirror_plan.blocked_deletes,
            Vec::<SyncAction>::new()
        );

        // Remote-new dismissed node is also not re-downloaded.
        let remote_new_dismissed = plan_sync(&local, &remote, &[], &opts);
        assert_eq!(remote_new_dismissed.actions, Vec::<SyncAction>::new());
    }

    #[test]
    fn mass_delete_guard_blocks_only_deletes() {
        let entries: Vec<FileEntry> = (1..=5_u128)
            .map(|i| {
                let fill = char::from_digit(i as u32, 16).expect("hex digit");
                file_entry(
                    test_node(100 + i),
                    &format!("f{i}.txt"),
                    10,
                    100,
                    test_sha(fill),
                    Some(MessageId::new(i as i64)),
                )
            })
            .collect();

        // Delete f1, f2 (local missing -> DeleteRemote) and f3 (remote missing -> DeleteLocal).
        // Keep f4, f5 synced, add new local f6, and add new remote f7.
        let remote_new = file_entry(
            test_node(107),
            "f7.txt",
            30,
            200,
            test_sha('7'),
            Some(MessageId::new(7)),
        );
        let local = LocalState {
            files: vec![
                local_file("f3.txt", 10, 100, None),
                local_file("f4.txt", 10, 100, None),
                local_file("f5.txt", 10, 100, None),
                local_file("f6.txt", 20, 200, Some(test_sha('6'))),
            ],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![
                entries[0].clone(),
                entries[1].clone(),
                entries[3].clone(),
                entries[4].clone(),
                remote_new,
            ],
        };

        let plan = plan_sync(&local, &remote, &entries, &default_opts());
        assert_eq!(plan.blocked_deletes.len(), 3);
        assert!(plan.blocked_deletes.iter().all(|action| matches!(
            action,
            SyncAction::DeleteLocal { .. } | SyncAction::DeleteRemote { .. }
        )));
        assert_eq!(
            plan.actions,
            vec![
                SyncAction::UploadNew {
                    rel_path: rel("f6.txt"),
                    size: 20,
                    mtime: 200,
                    sha256: test_sha('6'),
                },
                SyncAction::Download {
                    node_id: test_node(107),
                    rel_path: rel("f7.txt"),
                    msg_id: MessageId::new(7),
                    remote_file_id: Some("rf_7".to_owned()),
                    sha256: test_sha('7'),
                },
            ]
        );
        assert_eq!(plan.warnings.len(), 1);
    }

    #[test]
    fn mass_delete_guard_boundary_is_strictly_over_half() {
        let entries: Vec<FileEntry> = (1..=4_u128)
            .map(|i| {
                let fill = char::from_digit(i as u32, 16).expect("hex digit");
                file_entry(
                    test_node(200 + i),
                    &format!("b{i}.txt"),
                    10,
                    100,
                    test_sha(fill),
                    Some(MessageId::new(i as i64)),
                )
            })
            .collect();
        // 2 deletes out of 4 synced files = exactly 50%, not > 50%.
        let local = LocalState {
            files: vec![
                local_file("b3.txt", 10, 100, None),
                local_file("b4.txt", 10, 100, None),
            ],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: entries.clone(),
        };
        let plan = plan_sync(&local, &remote, &entries, &default_opts());
        assert_eq!(plan.actions.len(), 2);
        assert_eq!(plan.blocked_deletes, Vec::<SyncAction>::new());
        assert_eq!(plan.warnings, Vec::<String>::new());
    }

    #[test]
    fn edit_vs_delete_prefers_edit_on_both_sides() {
        let node_local_edit = test_node(301);
        let node_remote_edit = test_node(302);
        let synced_local_edit = file_entry(
            node_local_edit,
            "edited_local.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(1)),
        );
        let synced_remote_edit = file_entry(
            node_remote_edit,
            "edited_remote.txt",
            10,
            100,
            test_sha('2'),
            Some(MessageId::new(2)),
        );
        let remote_edited = file_entry(
            node_remote_edit,
            "edited_remote.txt",
            22,
            250,
            test_sha('b'),
            Some(MessageId::new(22)),
        );
        let local = LocalState {
            files: vec![local_file("edited_local.txt", 18, 220, Some(test_sha('a')))],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![remote_edited],
        };

        let plan = plan_sync(
            &local,
            &remote,
            &[synced_local_edit, synced_remote_edit],
            &default_opts(),
        );
        assert_eq!(
            plan.actions,
            vec![
                SyncAction::UploadNew {
                    rel_path: rel("edited_local.txt"),
                    size: 18,
                    mtime: 220,
                    sha256: test_sha('a'),
                },
                SyncAction::Download {
                    node_id: node_remote_edit,
                    rel_path: rel("edited_remote.txt"),
                    msg_id: MessageId::new(22),
                    remote_file_id: Some("rf_22".to_owned()),
                    sha256: test_sha('b'),
                },
            ]
        );
    }

    #[test]
    fn os_skipped_nodes_are_not_deleted_or_redownloaded() {
        let skipped_new = test_node(401);
        let skipped_synced = test_node(402);
        let synced_entry = file_entry(
            skipped_synced,
            "CON.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(10)),
        );
        let mut local = LocalState::default();
        local.os_skipped_nodes.insert(skipped_new);
        local.os_skipped_nodes.insert(skipped_synced);
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![
                file_entry(
                    skipped_new,
                    "bad:name.txt",
                    10,
                    100,
                    test_sha('2'),
                    Some(MessageId::new(11)),
                ),
                file_entry(
                    skipped_synced,
                    "CON.txt",
                    20,
                    200,
                    test_sha('3'),
                    Some(MessageId::new(12)),
                ),
            ],
        };

        let plan = plan_sync(&local, &remote, &[synced_entry], &default_opts());
        assert_eq!(plan.actions, Vec::<SyncAction>::new());
        assert_eq!(plan.blocked_deletes, Vec::<SyncAction>::new());
    }

    #[test]
    fn dirs_create_missing_local_and_remote_counterparts() {
        let local = LocalState {
            dirs: vec![rel("local_only")],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![DirEntry {
                node_id: test_node(501),
                rel_path: rel("remote_only"),
                name: "remote_only".to_owned(),
            }],
            files: vec![],
        };
        let plan = plan_sync(&local, &remote, &[], &default_opts());
        assert_eq!(
            plan.actions,
            vec![
                SyncAction::CreateLocalDir(rel("remote_only")),
                SyncAction::CreateRemoteDir(rel("local_only")),
            ]
        );
    }

    #[test]
    fn suppressed_dirs_are_not_created_locally_or_remotely() {
        let os_skipped_dir = test_node(510);
        let dismissed_dir = test_node(511);
        let matched_suppressed_dir = test_node(512);
        let active_dir = test_node(513);

        let mut local = LocalState {
            dirs: vec![rel("matched_dismissed")],
            ..LocalState::default()
        };
        local.os_skipped_nodes.insert(os_skipped_dir);
        local.local_dismissed_nodes.insert(dismissed_dir);
        local.local_dismissed_nodes.insert(matched_suppressed_dir);

        let remote = TreeSnapshot {
            dirs: vec![
                DirEntry {
                    node_id: os_skipped_dir,
                    rel_path: rel("CON"),
                    name: "CON".to_owned(),
                },
                DirEntry {
                    node_id: dismissed_dir,
                    rel_path: rel("dismissed"),
                    name: "dismissed".to_owned(),
                },
                DirEntry {
                    node_id: matched_suppressed_dir,
                    rel_path: rel("matched_dismissed"),
                    name: "matched_dismissed".to_owned(),
                },
                DirEntry {
                    node_id: active_dir,
                    rel_path: rel("active"),
                    name: "active".to_owned(),
                },
            ],
            files: vec![],
        };

        let plan = plan_sync(&local, &remote, &[], &default_opts());
        assert_eq!(
            plan.actions,
            vec![SyncAction::CreateLocalDir(rel("active"))]
        );
    }

    #[test]
    fn replaced_remote_node_does_not_inherit_previous_msg_id() {
        let old_node = test_node(520);
        let new_node = test_node(521);

        let syn_edit = file_entry(
            old_node,
            "edit.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(80)),
        );
        let rem_edit = file_entry(new_node, "edit.txt", 10, 100, test_sha('1'), None);
        let local_edit = LocalState {
            files: vec![local_file("edit.txt", 12, 200, Some(test_sha('2')))],
            ..LocalState::default()
        };
        let edit_plan = plan_sync(
            &local_edit,
            &TreeSnapshot {
                dirs: vec![],
                files: vec![rem_edit],
            },
            std::slice::from_ref(&syn_edit),
            &default_opts(),
        );
        assert_eq!(
            edit_plan.actions,
            vec![SyncAction::UploadEdit {
                node_id: new_node,
                rel_path: rel("edit.txt"),
                old_msg_id: None,
                size: 12,
                mtime: 200,
                sha256: test_sha('2'),
            }]
        );

        let syn_del = file_entry(
            old_node,
            "gone.txt",
            10,
            100,
            test_sha('3'),
            Some(MessageId::new(81)),
        );
        let rem_del = file_entry(new_node, "gone.txt", 10, 100, test_sha('3'), None);
        let del_plan = plan_sync(
            &LocalState::default(),
            &TreeSnapshot {
                dirs: vec![],
                files: vec![rem_del],
            },
            std::slice::from_ref(&syn_del),
            &default_opts(),
        );
        assert_eq!(
            del_plan.actions,
            vec![SyncAction::DeleteRemote {
                node_id: new_node,
                rel_path: rel("gone.txt"),
                msg_id: None,
            }]
        );
    }

    #[test]
    fn local_size_change_without_sha256_is_treated_as_changed() {
        let node = test_node(530);
        let syn = file_entry(
            node,
            "resized.bin",
            10,
            100,
            test_sha('a'),
            Some(MessageId::new(90)),
        );
        let local = LocalState {
            files: vec![local_file("resized.bin", 20, 100, None)],
            ..LocalState::default()
        };
        let plan = plan_sync(
            &local,
            &TreeSnapshot::default(),
            std::slice::from_ref(&syn),
            &default_opts(),
        );
        assert_eq!(plan.actions, Vec::<SyncAction>::new());
        assert_eq!(plan.warnings.len(), 1);
    }

    #[test]
    fn duplicate_rel_paths_warn_and_use_deduped_mass_delete_denominator() {
        let dir_first = test_node(601);
        let dir_dup = test_node(602);
        let file_first = test_node(603);
        let file_dup = test_node(604);
        let keep_node = test_node(605);
        let remote_new_first = test_node(606);
        let remote_new_dup = test_node(607);

        let syn_del_one = file_entry(
            file_first,
            "dup.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(1)),
        );
        let syn_del_one_dup = file_entry(
            file_dup,
            "dup.txt",
            10,
            100,
            test_sha('2'),
            Some(MessageId::new(2)),
        );
        let syn_del_two = file_entry(
            test_node(608),
            "gone2.txt",
            10,
            100,
            test_sha('3'),
            Some(MessageId::new(3)),
        );
        let syn_keep = file_entry(
            keep_node,
            "keep.txt",
            10,
            100,
            test_sha('4'),
            Some(MessageId::new(4)),
        );

        let remote_dir_first = DirEntry {
            node_id: dir_first,
            rel_path: rel("dup_dir"),
            name: "dup_dir".to_owned(),
        };
        let remote_dir_dup = DirEntry {
            node_id: dir_dup,
            rel_path: rel("dup_dir"),
            name: "dup_dir".to_owned(),
        };
        let new_file_first = file_entry(
            remote_new_first,
            "new.txt",
            10,
            200,
            test_sha('5'),
            Some(MessageId::new(5)),
        );
        let new_file_dup = file_entry(
            remote_new_dup,
            "new.txt",
            20,
            200,
            test_sha('6'),
            Some(MessageId::new(6)),
        );

        let local = LocalState {
            files: vec![local_file("keep.txt", 10, 100, None)],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![remote_dir_first, remote_dir_dup],
            files: vec![
                syn_del_one.clone(),
                syn_del_two.clone(),
                syn_keep.clone(),
                new_file_first,
                new_file_dup,
            ],
        };
        // 4 raw synced rows, 3 unique paths: 2 deletes / 3 unique (> 50%) MUST trigger guard.
        let synced = vec![syn_del_one, syn_del_one_dup, syn_del_two, syn_keep];
        let plan = plan_sync(&local, &remote, &synced, &default_opts());

        assert_eq!(plan.blocked_deletes.len(), 2);
        assert!(plan.blocked_deletes.contains(&SyncAction::DeleteRemote {
            node_id: file_first,
            rel_path: rel("dup.txt"),
            msg_id: Some(MessageId::new(1)),
        }));
        assert_eq!(
            plan.actions,
            vec![
                SyncAction::CreateLocalDir(rel("dup_dir")),
                SyncAction::Download {
                    node_id: remote_new_first,
                    rel_path: rel("new.txt"),
                    msg_id: MessageId::new(5),
                    remote_file_id: Some("rf_5".to_owned()),
                    sha256: test_sha('5'),
                },
            ]
        );
        // 3 duplicate warnings (dir, remote file, synced file) + 1 mass-delete guard warning.
        assert_eq!(plan.warnings.len(), 4);
    }

    #[test]
    fn descendants_of_suppressed_dir_are_suppressed_without_prefix_collision() {
        let skipped_root = test_node(620);
        let synced_child = file_entry(
            test_node(624),
            "CON/old.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(10)),
        );
        let synced_remote_deleted = file_entry(
            test_node(627),
            "CON/remote_deleted.txt",
            10,
            100,
            test_sha('3'),
            Some(MessageId::new(13)),
        );
        let control_file = file_entry(
            test_node(626),
            "CONTROL/ok.txt",
            15,
            100,
            test_sha('2'),
            Some(MessageId::new(11)),
        );

        let mut local = LocalState {
            dirs: vec![rel("CON/local_sub")],
            files: vec![
                local_file("CON/new_local.txt", 12, 200, Some(test_sha('c'))),
                local_file("CON/remote_deleted.txt", 10, 100, None),
            ],
            ..LocalState::default()
        };
        local.os_skipped_nodes.insert(skipped_root);

        let remote = TreeSnapshot {
            dirs: vec![
                DirEntry {
                    node_id: skipped_root,
                    rel_path: rel("CON"),
                    name: "CON".to_owned(),
                },
                DirEntry {
                    node_id: test_node(621),
                    rel_path: rel("CON/nested"),
                    name: "nested".to_owned(),
                },
                DirEntry {
                    node_id: test_node(625),
                    rel_path: rel("CONTROL"),
                    name: "CONTROL".to_owned(),
                },
            ],
            files: vec![
                file_entry(
                    test_node(622),
                    "CON/a.txt",
                    10,
                    100,
                    test_sha('a'),
                    Some(MessageId::new(12)),
                ),
                file_entry(test_node(623), "CON/empty", 0, 100, test_sha('e'), None),
                synced_child.clone(),
                control_file,
            ],
        };

        let plan = plan_sync(
            &local,
            &remote,
            &[synced_child, synced_remote_deleted],
            &default_opts(),
        );
        assert_eq!(
            plan.actions,
            vec![
                SyncAction::CreateLocalDir(rel("CONTROL")),
                SyncAction::Download {
                    node_id: test_node(626),
                    rel_path: rel("CONTROL/ok.txt"),
                    msg_id: MessageId::new(11),
                    remote_file_id: Some("rf_11".to_owned()),
                    sha256: test_sha('2'),
                },
            ]
        );
        assert_eq!(plan.blocked_deletes, Vec::<SyncAction>::new());
    }

    #[test]
    fn truncate_to_zero_carries_node_id_and_old_msg_id() {
        let node = test_node(630);
        let synced = file_entry(
            node,
            "notes.txt",
            100,
            100,
            test_sha('1'),
            Some(MessageId::new(77)),
        );
        let local = LocalState {
            files: vec![local_file("notes.txt", 0, 250, Some(test_sha('e')))],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![synced.clone()],
        };

        let plan = plan_sync(
            &local,
            &remote,
            std::slice::from_ref(&synced),
            &default_opts(),
        );
        assert_eq!(
            plan.actions,
            vec![SyncAction::UploadZeroByteMeta {
                node_id: Some(node),
                rel_path: rel("notes.txt"),
                old_msg_id: Some(MessageId::new(77)),
                mtime: 250,
            }]
        );
    }

    #[test]
    fn conflict_with_zero_byte_remote_emits_keep_both_without_msg_id() {
        let node = test_node(640);
        let synced = file_entry(
            node,
            "draft.txt",
            10,
            100,
            test_sha('1'),
            Some(MessageId::new(88)),
        );
        let remote_zero = file_entry(node, "draft.txt", 0, 200, test_sha('e'), None);
        let local = LocalState {
            files: vec![local_file("draft.txt", 18, 210, Some(test_sha('2')))],
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![remote_zero],
        };

        let plan = plan_sync(
            &local,
            &remote,
            std::slice::from_ref(&synced),
            &default_opts(),
        );
        assert_eq!(
            plan.actions,
            vec![SyncAction::ConflictKeepBoth {
                node_id: node,
                rel_path: rel("draft.txt"),
                conflict_path: rel("draft (conflict 12345678 2026-12-26_1225).txt"),
                remote_msg_id: None,
                remote_file_id: None,
                remote_sha256: test_sha('e'),
            }]
        );
        assert_eq!(plan.warnings.len(), 1);
    }

    #[test]
    fn skipped_paths_suppresses_remote_delete_under_mirror_policy() {
        let node = test_node(641);
        let synced = file_entry(
            node,
            "notes.txt",
            9,
            100,
            test_sha('1'),
            Some(MessageId::new(90)),
        );
        let mut skipped_paths = HashSet::new();
        skipped_paths.insert(rel("notes.txt"));
        let local = LocalState {
            skipped_paths,
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![synced.clone()],
        };
        let opts = PlanOptions {
            delete_policy: DeletePolicy::Mirror,
            ..default_opts()
        };

        let plan = plan_sync(&local, &remote, &[synced], &opts);
        assert_eq!(plan.actions, Vec::<SyncAction>::new());
        assert_eq!(plan.blocked_deletes, Vec::<SyncAction>::new());
    }

    #[test]
    fn skipped_paths_suppresses_remote_edit_overwrite_and_remote_delete_local() {
        let node_edited = test_node(642);
        let node_deleted = test_node(643);
        let syn_edited = file_entry(
            node_edited,
            "edited.txt",
            10,
            100,
            test_sha('a'),
            Some(MessageId::new(91)),
        );
        let rem_edited = file_entry(
            node_edited,
            "edited.txt",
            15,
            200,
            test_sha('b'),
            Some(MessageId::new(92)),
        );
        let syn_deleted = file_entry(
            node_deleted,
            "gone.txt",
            10,
            100,
            test_sha('c'),
            Some(MessageId::new(93)),
        );
        let mut skipped_paths = HashSet::new();
        skipped_paths.insert(rel("edited.txt"));
        skipped_paths.insert(rel("gone.txt"));
        let local = LocalState {
            files: vec![local_file("gone.txt", 10, 100, Some(test_sha('c')))],
            skipped_paths,
            ..LocalState::default()
        };
        let remote = TreeSnapshot {
            dirs: vec![],
            files: vec![rem_edited],
        };

        let plan = plan_sync(&local, &remote, &[syn_edited, syn_deleted], &default_opts());
        assert_eq!(plan.actions, Vec::<SyncAction>::new());
        assert_eq!(plan.blocked_deletes, Vec::<SyncAction>::new());
    }
}
