//! GOAL: Zero-reupload virtual namespace planning and `LoroTree` root promotion for N:M bindings.
//! FLOW: Channel bindings + candidate `(local_root, prefix)` -> `plan_channel_binding` -> `reparent_root_nodes_under_dir`.
//! INVARIANT: Never moves local files or re-uploads Telegram media; preserves every `node_id`, `msg_id`, and `sha256`.

use std::collections::HashSet;
use std::path::Path;

use tgtrunk_model::{
    BindingId, MetadataStore, RelPath, SyncBinding, TgTrunkError, strip_verbatim_prefix,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootPromotionPlan {
    pub existing_binding_id: BindingId,
    pub existing_leaf: RelPath,
    pub new_prefix: RelPath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingNamespacePlan {
    pub effective_prefix: Option<RelPath>,
    pub promotion: Option<RootPromotionPlan>,
}

/// Extracts a sanitized single-segment virtual folder name from a local path across OSes.
pub fn extract_sanitized_leaf(local_root: &Path) -> Option<RelPath> {
    let raw = strip_verbatim_prefix(local_root.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let leaf = raw
        .trim()
        .trim_matches('"')
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())?;
    if leaf.ends_with(':') {
        return None;
    }
    RelPath::parse(leaf).ok()
}

/// Appends `-2`, `-3`, ... case-insensitively until `desired` is unused in `used_prefixes`.
pub fn disambiguate_leaf_prefix(desired: &RelPath, used_prefixes: &HashSet<String>) -> RelPath {
    let base = desired.as_str();
    if !used_prefixes.contains(&base.to_ascii_lowercase()) {
        return desired.clone();
    }
    for suffix in 2..=10_000 {
        let candidate = format!("{base}-{suffix}");
        if !used_prefixes.contains(&candidate.to_ascii_lowercase())
            && let Ok(parsed) = RelPath::parse(&candidate)
        {
            return parsed;
        }
    }
    desired.clone()
}

/// Plans N:M placement for a candidate binding on one channel without mutating state.
pub fn plan_channel_binding(
    channel_bindings: &[SyncBinding],
    candidate_root: &Path,
    requested_prefix: Option<&RelPath>,
) -> Result<BindingNamespacePlan, TgTrunkError> {
    for existing in channel_bindings {
        if let Some(ex_root) = &existing.local_root
            && local_paths_overlap(candidate_root, ex_root)
        {
            return Err(TgTrunkError::InvalidState(format!(
                "folder '{}' overlaps with existing folder '{}' on the same channel",
                candidate_root.display(),
                ex_root.display()
            )));
        }
    }

    let legacy_root = channel_bindings.iter().find(|b| b.remote_prefix.is_none());
    let mut used_non_root: HashSet<String> = channel_bindings
        .iter()
        .filter_map(|b| b.remote_prefix.as_ref())
        .map(|p| p.as_str().to_ascii_lowercase())
        .collect();

    if let Some(legacy) = legacy_root {
        let base_leaf = legacy
            .local_root
            .as_deref()
            .and_then(extract_sanitized_leaf)
            .or_else(|| RelPath::parse("Main").ok())
            .ok_or_else(|| TgTrunkError::InvalidState("invalid fallback folder name".to_owned()))?;
        let existing_leaf = disambiguate_leaf_prefix(&base_leaf, &used_non_root);
        used_non_root.insert(existing_leaf.as_str().to_ascii_lowercase());

        let new_prefix = if let Some(req) = requested_prefix {
            if channel_bindings.iter().any(|b| {
                b.binding_id != legacy.binding_id
                    && b.remote_prefix
                        .as_ref()
                        .is_some_and(|p| prefixes_overlap(req.as_str(), p.as_str()))
            }) {
                return Err(TgTrunkError::InvalidState(format!(
                    "channel subtree '/{req}' overlaps existing binding subtree"
                )));
            }
            if prefixes_overlap(req.as_str(), existing_leaf.as_str()) {
                disambiguate_leaf_prefix(req, &used_non_root)
            } else {
                req.clone()
            }
        } else {
            let cand_leaf = extract_sanitized_leaf(candidate_root)
                .or_else(|| RelPath::parse("Folder").ok())
                .ok_or_else(|| {
                    TgTrunkError::InvalidState("invalid candidate folder name".to_owned())
                })?;
            disambiguate_leaf_prefix(&cand_leaf, &used_non_root)
        };
        return Ok(BindingNamespacePlan {
            effective_prefix: Some(new_prefix.clone()),
            promotion: Some(RootPromotionPlan {
                existing_binding_id: legacy.binding_id,
                existing_leaf,
                new_prefix,
            }),
        });
    }

    if let Some(req) = requested_prefix {
        for existing in channel_bindings {
            if let Some(ex_prefix) = &existing.remote_prefix
                && prefixes_overlap(req.as_str(), ex_prefix.as_str())
            {
                return Err(TgTrunkError::InvalidState(format!(
                    "channel subtree '/{req}' overlaps existing binding subtree '/{ex_prefix}'"
                )));
            }
        }
        return Ok(BindingNamespacePlan {
            effective_prefix: Some(req.clone()),
            promotion: None,
        });
    }

    if channel_bindings.is_empty() {
        return Ok(BindingNamespacePlan {
            effective_prefix: extract_sanitized_leaf(candidate_root),
            promotion: None,
        });
    }

    let cand_leaf = extract_sanitized_leaf(candidate_root)
        .or_else(|| RelPath::parse("Folder").ok())
        .ok_or_else(|| TgTrunkError::InvalidState("invalid candidate folder name".to_owned()))?;
    let effective = disambiguate_leaf_prefix(&cand_leaf, &used_non_root);
    Ok(BindingNamespacePlan {
        effective_prefix: Some(effective),
        promotion: None,
    })
}

/// Reparents every top-level node inside `meta` under `wrapper_dir` without touching payloads.
pub fn reparent_root_nodes_under_dir(
    meta: &dyn MetadataStore,
    wrapper_dir: &RelPath,
) -> Result<usize, TgTrunkError> {
    let snap = meta.to_tree_snapshot()?;
    let mut top_level: Vec<(tgtrunk_model::NodeId, String)> = snap
        .dirs
        .iter()
        .filter(|d| !d.rel_path.as_str().contains('/'))
        .map(|d| (d.node_id, d.name.clone()))
        .chain(
            snap.files
                .iter()
                .filter(|f| !f.rel_path.as_str().contains('/'))
                .map(|f| (f.node_id, f.name.clone())),
        )
        .collect();
    if top_level.is_empty() {
        return Ok(0);
    }
    let dir_node_id = meta.upsert_dir(wrapper_dir)?;
    let mut moved = 0_usize;
    for (node_id, name) in top_level.drain(..) {
        if node_id == dir_node_id {
            continue;
        }
        meta.move_node(&node_id, Some(&dir_node_id), &name)?;
        moved += 1;
    }
    Ok(moved)
}

/// Renames or reparents an existing virtual binding subtree inside `LoroTree` without re-uploading.
pub fn rename_subtree_in_meta(
    meta: &dyn MetadataStore,
    old_prefix: Option<&RelPath>,
    new_prefix: Option<&RelPath>,
) -> Result<usize, TgTrunkError> {
    if old_prefix == new_prefix {
        return Ok(0);
    }
    let Some(old) = old_prefix else {
        return match new_prefix {
            Some(target) => reparent_root_nodes_under_dir(meta, target),
            None => Ok(0),
        };
    };
    let snap = meta.to_tree_snapshot()?;
    let Some(old_dir) = snap.dirs.iter().find(|d| &d.rel_path == old) else {
        return Ok(0);
    };
    let Some(target) = new_prefix else {
        // Moving a namespaced subtree back to channel root reparents its direct children to Root.
        let prefix_s = format!("{}/", old.as_str());
        let mut moved = 0_usize;
        for d in &snap.dirs {
            if let Some(rest) = d.rel_path.as_str().strip_prefix(&prefix_s)
                && !rest.contains('/')
            {
                meta.move_node(&d.node_id, None, &d.name)?;
                moved += 1;
            }
        }
        for f in &snap.files {
            if let Some(rest) = f.rel_path.as_str().strip_prefix(&prefix_s)
                && !rest.contains('/')
            {
                meta.move_node(&f.node_id, None, &f.name)?;
                moved += 1;
            }
        }
        return Ok(moved);
    };
    let segs: Vec<&str> = target.segments().collect();
    let Some((new_leaf, parent_segs)) = segs.split_last() else {
        return Ok(0);
    };
    let new_parent_id = if parent_segs.is_empty() {
        None
    } else {
        let parent_rel = RelPath::parse(&parent_segs.join("/"))?;
        Some(meta.upsert_dir(&parent_rel)?)
    };
    meta.move_node(&old_dir.node_id, new_parent_id.as_ref(), new_leaf)?;
    Ok(1)
}

fn local_paths_overlap(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = strip_verbatim_prefix(p.to_path_buf())
            .to_string_lossy()
            .replace('\\', "/");
        let trimmed = if s.len() > 1 {
            s.trim_end_matches('/')
        } else {
            s.as_str()
        };
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_owned()
        }
    };
    let ka = norm(a);
    let kb = norm(b);
    if ka.is_empty() || kb.is_empty() {
        return false;
    }
    ka == kb
        || ka.strip_prefix(&kb).is_some_and(|r| r.starts_with('/'))
        || kb.strip_prefix(&ka).is_some_and(|r| r.starts_with('/'))
}

fn prefixes_overlap(a: &str, b: &str) -> bool {
    let a = a.trim_matches('/');
    let b = b.trim_matches('/');
    if a.is_empty() || b.is_empty() {
        return true;
    }
    let (la, lb) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    la == lb
        || la.strip_prefix(&lb).is_some_and(|r| r.starts_with('/'))
        || lb.strip_prefix(&la).is_some_and(|r| r.starts_with('/'))
}
