//! `LoroMetadataStore` implementation over `loro::LoroDoc` and `LoroTree`.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard};

use loro::{
    ExportMode, LoroDoc, LoroMap, LoroTree, LoroValue, TreeID, TreeNode, TreeParentId,
    ValueOrContainer, VersionVector,
};
use tgtrunk_model::{
    DeviceId, DirEntry, FileEntry, MessageId, MetadataStore, NodeId, RelPath, Sha256Hex,
    TgTrunkError, TreeSnapshot,
};

const TREE_CONTAINER: &str = "fs_tree";
const KIND_DIR: &str = "dir";
const KIND_FILE: &str = "file";

struct StoreState {
    doc: LoroDoc,
    // Keeps NodeId -> TreeID lookups O(1) across mutations and snapshots.
    node_index: HashMap<NodeId, TreeID>,
}

/// CRDT-backed metadata store using `loro::LoroTree` under container `"fs_tree"`.
pub struct LoroMetadataStore {
    // Mutex serializes multi-step tree queries/mutations across `&self` port calls.
    state: Mutex<StoreState>,
}

impl LoroMetadataStore {
    pub fn new(peer_id: u64) -> Result<Self, TgTrunkError> {
        let doc = LoroDoc::new();
        doc.set_peer_id(peer_id).map_err(meta_err)?;
        Ok(Self {
            state: Mutex::new(StoreState {
                doc,
                node_index: HashMap::new(),
            }),
        })
    }

    pub fn from_snapshot(peer_id: u64, bytes: &[u8]) -> Result<Self, TgTrunkError> {
        let doc = LoroDoc::new();
        doc.set_peer_id(peer_id).map_err(meta_err)?;
        doc.import(bytes).map_err(meta_err)?;
        let node_index = rebuild_node_index(&doc)?;
        Ok(Self {
            state: Mutex::new(StoreState { doc, node_index }),
        })
    }

    fn lock_state(&self) -> Result<MutexGuard<'_, StoreState>, TgTrunkError> {
        self.state
            .lock()
            .map_err(|err| TgTrunkError::Metadata(format!("metadata lock poisoned: {err}")))
    }
}

impl MetadataStore for LoroMetadataStore {
    fn export_snapshot(&self) -> Result<Vec<u8>, TgTrunkError> {
        self.lock_state()?
            .doc
            .export(ExportMode::Snapshot)
            .map_err(meta_err)
    }

    fn export_delta_since(&self, vv_bytes: &[u8]) -> Result<Vec<u8>, TgTrunkError> {
        let vv = VersionVector::decode(vv_bytes).map_err(meta_err)?;
        self.lock_state()?
            .doc
            .export(ExportMode::updates(&vv))
            .map_err(meta_err)
    }

    fn version_vector(&self) -> Vec<u8> {
        self.lock_state()
            .map(|state| state.doc.oplog_vv().encode())
            .unwrap_or_default()
    }

    fn vv_strictly_dominates(
        &self,
        newer_vv: &[u8],
        older_vv: &[u8],
    ) -> Result<bool, TgTrunkError> {
        let newer = VersionVector::decode(newer_vv).map_err(meta_err)?;
        let older = VersionVector::decode(older_vv).map_err(meta_err)?;
        Ok(newer.partial_cmp(&older) == Some(std::cmp::Ordering::Greater))
    }

    fn import_bytes(&self, bytes: &[u8]) -> Result<(), TgTrunkError> {
        let mut state = self.lock_state()?;
        state.doc.import(bytes).map_err(meta_err)?;
        state.node_index = rebuild_node_index(&state.doc)?;
        Ok(())
    }

    fn upsert_dir(&self, rel_path: &RelPath) -> Result<NodeId, TgTrunkError> {
        let mut state = self.lock_state()?;
        let StoreState { doc, node_index } = &mut *state;
        let tree = doc.get_tree(TREE_CONTAINER);
        let segments: Vec<&str> = rel_path.segments().collect();
        let (_, last_id) = ensure_dir_chain(&tree, node_index, &segments)?;
        last_id.ok_or_else(|| TgTrunkError::Metadata("empty directory path".to_owned()))
    }

    fn upsert_file(&self, entry: &FileEntry) -> Result<NodeId, TgTrunkError> {
        let mut state = self.lock_state()?;
        let StoreState { doc, node_index } = &mut *state;
        let tree = doc.get_tree(TREE_CONTAINER);
        let segments: Vec<&str> = entry.rel_path.segments().collect();
        let (file_name, parent_segments) = segments
            .split_last()
            .ok_or_else(|| TgTrunkError::Metadata("empty file path".to_owned()))?;

        let (parent_tree_id, _) = ensure_dir_chain(&tree, node_index, parent_segments)?;

        if let Some(&existing_tree_id) = node_index.get(&entry.node_id) {
            let meta = tree.get_meta(existing_tree_id).map_err(meta_err)?;
            if read_string(&meta, "kind")? != KIND_FILE {
                return Err(TgTrunkError::Metadata(format!(
                    "node '{}' is not a file",
                    entry.node_id
                )));
            }
            if tree.parent(existing_tree_id) != Some(parent_tree_id) {
                tree.mov(existing_tree_id, parent_tree_id)
                    .map_err(meta_err)?;
            }
            write_file_meta(&meta, entry, file_name)?;
            return Ok(entry.node_id);
        }

        if let Some(existing_at_path) = find_child_by_name(&tree, parent_tree_id, file_name)? {
            let meta = tree.get_meta(existing_at_path).map_err(meta_err)?;
            if read_string(&meta, "kind")? != KIND_FILE {
                return Err(TgTrunkError::Metadata(format!(
                    "path '{}' already exists as a directory",
                    entry.rel_path
                )));
            }
            if let Some(old_id) = read_opt_string(&meta, "node_id")?
                .map(|raw| parse_node_id(&raw))
                .transpose()?
                && old_id != entry.node_id
            {
                node_index.remove(&old_id);
            }
            write_file_meta(&meta, entry, file_name)?;
            node_index.insert(entry.node_id, existing_at_path);
            return Ok(entry.node_id);
        }

        let tree_id = tree.create(parent_tree_id).map_err(meta_err)?;
        let meta = tree.get_meta(tree_id).map_err(meta_err)?;
        write_file_meta(&meta, entry, file_name)?;
        node_index.insert(entry.node_id, tree_id);
        Ok(entry.node_id)
    }

    fn move_node(
        &self,
        node_id: &NodeId,
        new_parent: Option<&NodeId>,
        new_name: &str,
    ) -> Result<(), TgTrunkError> {
        validate_segment(new_name)?;
        let state = self.lock_state()?;
        let tree = state.doc.get_tree(TREE_CONTAINER);

        let target_tree_id = state
            .node_index
            .get(node_id)
            .copied()
            .ok_or_else(|| TgTrunkError::NotFound(format!("node {node_id}")))?;

        let parent_tree_id = match new_parent {
            None => TreeParentId::Root,
            Some(parent_id) => {
                let id =
                    state.node_index.get(parent_id).copied().ok_or_else(|| {
                        TgTrunkError::NotFound(format!("parent node {parent_id}"))
                    })?;
                let parent_meta = tree.get_meta(id).map_err(meta_err)?;
                if read_string(&parent_meta, "kind")? != KIND_DIR {
                    return Err(TgTrunkError::Metadata(format!(
                        "move target parent '{parent_id}' is not a directory"
                    )));
                }
                TreeParentId::Node(id)
            }
        };

        tree.mov(target_tree_id, parent_tree_id).map_err(meta_err)?;
        let meta = tree.get_meta(target_tree_id).map_err(meta_err)?;
        meta.insert("name", new_name).map_err(meta_err)?;
        Ok(())
    }

    fn delete_node(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let mut state = self.lock_state()?;
        let tree = state.doc.get_tree(TREE_CONTAINER);
        let target_tree_id = state
            .node_index
            .get(node_id)
            .copied()
            .ok_or_else(|| TgTrunkError::NotFound(format!("node {node_id}")))?;
        let subtree_node_ids = collect_subtree_node_ids(&tree, target_tree_id)?;
        tree.delete(target_tree_id).map_err(meta_err)?;
        for id in subtree_node_ids {
            state.node_index.remove(&id);
        }
        Ok(())
    }

    fn to_tree_snapshot(&self) -> Result<TreeSnapshot, TgTrunkError> {
        let state = self.lock_state()?;
        let tree = state.doc.get_tree(TREE_CONTAINER);
        let nodes = tree.get_nodes(false);
        let node_map: HashMap<TreeID, &TreeNode> = nodes.iter().map(|n| (n.id, n)).collect();
        let mut path_cache: HashMap<TreeID, RelPath> = HashMap::with_capacity(nodes.len());

        let mut dirs = Vec::new();
        let mut files = Vec::new();

        for node in &nodes {
            let mut visited = HashSet::new();
            let rel_path =
                reconstruct_rel_path(&tree, &node_map, &mut path_cache, &mut visited, node.id)?;
            let meta = tree.get_meta(node.id).map_err(meta_err)?;
            let node_id = parse_node_id(&read_string(&meta, "node_id")?)?;
            let name = read_string(&meta, "name")?;
            let kind = read_string(&meta, "kind")?;

            match kind.as_str() {
                KIND_DIR => dirs.push(DirEntry {
                    node_id,
                    rel_path,
                    name,
                }),
                KIND_FILE => {
                    let size_i64 = read_i64(&meta, "size")?;
                    let size = u64::try_from(size_i64).map_err(|_| {
                        TgTrunkError::Metadata(format!("negative file size {size_i64}"))
                    })?;
                    let mtime = read_i64(&meta, "mtime")?;
                    let sha256 = Sha256Hex::parse(&read_string(&meta, "sha256")?)?;
                    let msg_id = read_opt_i64(&meta, "msg_id")?.map(MessageId::new);
                    let remote_file_id = read_opt_string(&meta, "remote_file_id")?;
                    let device_id = parse_device_id(&read_string(&meta, "device_id")?)?;

                    files.push(FileEntry {
                        node_id,
                        rel_path,
                        name,
                        size,
                        mtime,
                        sha256,
                        msg_id,
                        remote_file_id,
                        device_id,
                    });
                }
                other => {
                    return Err(TgTrunkError::Metadata(format!(
                        "unknown node kind '{other}'"
                    )));
                }
            }
        }

        // Deterministic ordering ensures snapshot equality across peers regardless of TreeID order.
        dirs.sort_by(|a, b| a.rel_path.cmp(&b.rel_path).then(a.node_id.cmp(&b.node_id)));
        files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path).then(a.node_id.cmp(&b.node_id)));

        Ok(TreeSnapshot { dirs, files })
    }
}

fn meta_err(err: impl std::fmt::Display) -> TgTrunkError {
    TgTrunkError::Metadata(err.to_string())
}

fn rebuild_node_index(doc: &LoroDoc) -> Result<HashMap<NodeId, TreeID>, TgTrunkError> {
    let tree = doc.get_tree(TREE_CONTAINER);
    let nodes = tree.get_nodes(false);
    let mut index = HashMap::with_capacity(nodes.len());
    for node in nodes {
        let meta = tree.get_meta(node.id).map_err(meta_err)?;
        let node_id = parse_node_id(&read_string(&meta, "node_id")?)?;
        index.insert(node_id, node.id);
    }
    Ok(index)
}

fn validate_segment(segment: &str) -> Result<(), TgTrunkError> {
    if segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.contains(['/', '\\', '\0'])
    {
        return Err(TgTrunkError::InvalidPath {
            path: segment.to_owned(),
            reason: "expected a single path segment".to_owned(),
        });
    }
    Ok(())
}

fn ensure_dir_chain(
    tree: &LoroTree,
    node_index: &mut HashMap<NodeId, TreeID>,
    segments: &[&str],
) -> Result<(TreeParentId, Option<NodeId>), TgTrunkError> {
    let mut current_parent = TreeParentId::Root;
    let mut last_node_id = None;

    for &seg in segments {
        if let Some(child_id) = find_child_by_name(tree, current_parent, seg)? {
            let meta = tree.get_meta(child_id).map_err(meta_err)?;
            if read_string(&meta, "kind")? != KIND_DIR {
                return Err(TgTrunkError::Metadata(format!(
                    "segment '{seg}' already exists as a file"
                )));
            }
            let node_id = parse_node_id(&read_string(&meta, "node_id")?)?;
            node_index.insert(node_id, child_id);
            last_node_id = Some(node_id);
            current_parent = TreeParentId::Node(child_id);
        } else {
            let node_id = NodeId::new();
            let child_id = tree.create(current_parent).map_err(meta_err)?;
            let meta = tree.get_meta(child_id).map_err(meta_err)?;
            meta.insert("node_id", node_id.to_string())
                .map_err(meta_err)?;
            meta.insert("kind", KIND_DIR).map_err(meta_err)?;
            meta.insert("name", seg).map_err(meta_err)?;
            node_index.insert(node_id, child_id);
            last_node_id = Some(node_id);
            current_parent = TreeParentId::Node(child_id);
        }
    }

    Ok((current_parent, last_node_id))
}

fn write_file_meta(meta: &LoroMap, entry: &FileEntry, file_name: &str) -> Result<(), TgTrunkError> {
    let size = i64::try_from(entry.size).map_err(|_| {
        TgTrunkError::Metadata(format!("file size {} exceeds i64::MAX", entry.size))
    })?;

    meta.insert("node_id", entry.node_id.to_string())
        .map_err(meta_err)?;
    meta.insert("kind", KIND_FILE).map_err(meta_err)?;
    meta.insert("name", file_name).map_err(meta_err)?;
    meta.insert("size", size).map_err(meta_err)?;
    meta.insert("mtime", entry.mtime).map_err(meta_err)?;
    meta.insert("sha256", entry.sha256.as_str())
        .map_err(meta_err)?;
    meta.insert("device_id", entry.device_id.to_string())
        .map_err(meta_err)?;

    match entry.msg_id {
        Some(id) => meta.insert("msg_id", id.get()).map_err(meta_err)?,
        None => meta.insert("msg_id", LoroValue::Null).map_err(meta_err)?,
    }
    match &entry.remote_file_id {
        Some(id) => meta
            .insert("remote_file_id", id.as_str())
            .map_err(meta_err)?,
        None => meta
            .insert("remote_file_id", LoroValue::Null)
            .map_err(meta_err)?,
    }
    Ok(())
}

fn collect_subtree_node_ids(tree: &LoroTree, root: TreeID) -> Result<Vec<NodeId>, TgTrunkError> {
    let mut node_ids = Vec::new();
    let mut stack = vec![root];
    while let Some(tree_id) = stack.pop() {
        let meta = tree.get_meta(tree_id).map_err(meta_err)?;
        if let Some(raw) = read_opt_string(&meta, "node_id")? {
            node_ids.push(parse_node_id(&raw)?);
        }
        if let Some(children) = tree.children(tree_id) {
            stack.extend(children);
        }
    }
    Ok(node_ids)
}

fn find_child_by_name(
    tree: &LoroTree,
    parent: TreeParentId,
    name: &str,
) -> Result<Option<TreeID>, TgTrunkError> {
    let children = match parent {
        TreeParentId::Root => tree.roots(),
        TreeParentId::Node(id) => tree.children(id).unwrap_or_default(),
        TreeParentId::Deleted | TreeParentId::Unexist => Vec::new(),
    };
    for child_id in children {
        let meta = tree.get_meta(child_id).map_err(meta_err)?;
        if read_opt_string(&meta, "name")?.as_deref() == Some(name) {
            return Ok(Some(child_id));
        }
    }
    Ok(None)
}

fn reconstruct_rel_path(
    tree: &LoroTree,
    node_map: &HashMap<TreeID, &TreeNode>,
    path_cache: &mut HashMap<TreeID, RelPath>,
    visited: &mut HashSet<TreeID>,
    tree_id: TreeID,
) -> Result<RelPath, TgTrunkError> {
    if let Some(cached) = path_cache.get(&tree_id) {
        return Ok(cached.clone());
    }
    if !visited.insert(tree_id) {
        return Err(TgTrunkError::Metadata("cycle detected in tree".to_owned()));
    }

    let meta = tree.get_meta(tree_id).map_err(meta_err)?;
    let name = read_string(&meta, "name")?;
    let node = node_map
        .get(&tree_id)
        .ok_or_else(|| TgTrunkError::Metadata(format!("missing tree node {tree_id:?}")))?;

    let rel_path = match node.parent {
        TreeParentId::Root => RelPath::parse(&name)?,
        TreeParentId::Node(parent_id) => {
            let parent_path = reconstruct_rel_path(tree, node_map, path_cache, visited, parent_id)?;
            parent_path.join_segment(&name)?
        }
        TreeParentId::Deleted | TreeParentId::Unexist => {
            return Err(TgTrunkError::Metadata(format!(
                "active node {tree_id:?} has non-active parent"
            )));
        }
    };

    path_cache.insert(tree_id, rel_path.clone());
    Ok(rel_path)
}

fn read_string(meta: &LoroMap, key: &str) -> Result<String, TgTrunkError> {
    read_opt_string(meta, key)?
        .ok_or_else(|| TgTrunkError::Metadata(format!("missing string field '{key}'")))
}

fn read_opt_string(meta: &LoroMap, key: &str) -> Result<Option<String>, TgTrunkError> {
    match meta.get(key) {
        None | Some(ValueOrContainer::Value(LoroValue::Null)) => Ok(None),
        Some(ValueOrContainer::Value(LoroValue::String(s))) => Ok(Some(s.to_string())),
        Some(_) => Err(TgTrunkError::Metadata(format!(
            "expected string for field '{key}'"
        ))),
    }
}

fn read_i64(meta: &LoroMap, key: &str) -> Result<i64, TgTrunkError> {
    read_opt_i64(meta, key)?
        .ok_or_else(|| TgTrunkError::Metadata(format!("missing i64 field '{key}'")))
}

fn read_opt_i64(meta: &LoroMap, key: &str) -> Result<Option<i64>, TgTrunkError> {
    match meta.get(key) {
        None | Some(ValueOrContainer::Value(LoroValue::Null)) => Ok(None),
        Some(ValueOrContainer::Value(LoroValue::I64(v))) => Ok(Some(v)),
        Some(_) => Err(TgTrunkError::Metadata(format!(
            "expected i64 for field '{key}'"
        ))),
    }
}

fn parse_node_id(raw: &str) -> Result<NodeId, TgTrunkError> {
    NodeId::from_str(raw).map_err(|err| TgTrunkError::Metadata(format!("invalid node_id: {err}")))
}

fn parse_device_id(raw: &str) -> Result<DeviceId, TgTrunkError> {
    DeviceId::from_str(raw)
        .map_err(|err| TgTrunkError::Metadata(format!("invalid device_id: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tgtrunk_model::{DeviceId, MessageId, Sha256Hex};

    fn dummy_sha(fill: char) -> Sha256Hex {
        Sha256Hex::parse(&std::iter::repeat_n(fill, 64).collect::<String>()).unwrap()
    }

    fn make_file(rel: &str, msg_id: Option<i64>, size: u64, device: DeviceId) -> FileEntry {
        let rel_path = RelPath::parse(rel).unwrap();
        let name = rel_path.file_name().unwrap().to_owned();
        FileEntry {
            node_id: NodeId::new(),
            rel_path,
            name,
            size,
            mtime: 1_700_000_000,
            sha256: dummy_sha('a'),
            msg_id: msg_id.map(MessageId::new),
            remote_file_id: msg_id.map(|m| format!("file_{m}")),
            device_id: device,
        }
    }

    #[test]
    fn upsert_and_export_snapshot_round_trips() {
        let store = LoroMetadataStore::new(1).unwrap();
        let device = DeviceId::new();

        store
            .upsert_dir(&RelPath::parse("Finance/2026").unwrap())
            .unwrap();
        let budget = make_file("Finance/2026/budget.xlsx", Some(102), 4096, device);
        store.upsert_file(&budget).unwrap();
        store
            .upsert_dir(&RelPath::parse("Notes/Archive").unwrap())
            .unwrap();

        let snap_bytes = store.export_snapshot().unwrap();
        let restored = LoroMetadataStore::from_snapshot(2, &snap_bytes).unwrap();

        let original_tree = store.to_tree_snapshot().unwrap();
        let restored_tree = restored.to_tree_snapshot().unwrap();
        assert_eq!(original_tree, restored_tree);
        assert_eq!(restored_tree.files.len(), 1);
        assert_eq!(restored_tree.files[0].msg_id, Some(MessageId::new(102)));
        assert!(
            restored_tree
                .dirs
                .iter()
                .any(|d| d.rel_path.as_str() == "Notes/Archive")
        );
    }

    #[test]
    fn delta_merge_is_order_independent() {
        let peer_a = LoroMetadataStore::new(10).unwrap();
        let peer_b = LoroMetadataStore::new(20).unwrap();
        let empty_vv = peer_a.version_vector();

        let dev_a = DeviceId::new();
        let dev_b = DeviceId::new();
        peer_a
            .upsert_file(&make_file("a.txt", Some(1), 10, dev_a))
            .unwrap();
        peer_b
            .upsert_file(&make_file("b.txt", Some(2), 20, dev_b))
            .unwrap();

        let delta_a = peer_a.export_delta_since(&empty_vv).unwrap();
        let delta_b = peer_b.export_delta_since(&empty_vv).unwrap();

        let peer_c = LoroMetadataStore::new(30).unwrap();
        peer_c.import_bytes(&delta_a).unwrap();
        peer_c.import_bytes(&delta_b).unwrap();

        let peer_d = LoroMetadataStore::new(40).unwrap();
        peer_d.import_bytes(&delta_b).unwrap();
        peer_d.import_bytes(&delta_a).unwrap();

        assert_eq!(
            peer_c.to_tree_snapshot().unwrap(),
            peer_d.to_tree_snapshot().unwrap()
        );
        assert_eq!(peer_c.to_tree_snapshot().unwrap().files.len(), 2);
    }

    #[test]
    fn concurrent_folder_move_has_no_cycle() {
        let peer_a = LoroMetadataStore::new(1).unwrap();
        let dir_a = peer_a.upsert_dir(&RelPath::parse("A").unwrap()).unwrap();
        let dir_b = peer_a.upsert_dir(&RelPath::parse("B").unwrap()).unwrap();
        let snap = peer_a.export_snapshot().unwrap();

        let peer_b = LoroMetadataStore::from_snapshot(2, &snap).unwrap();
        let base_vv = peer_a.version_vector();

        peer_a.move_node(&dir_a, Some(&dir_b), "A").unwrap();
        peer_b.move_node(&dir_b, Some(&dir_a), "B").unwrap();

        let delta_a = peer_a.export_delta_since(&base_vv).unwrap();
        let delta_b = peer_b.export_delta_since(&base_vv).unwrap();

        peer_a.import_bytes(&delta_b).unwrap();
        peer_b.import_bytes(&delta_a).unwrap();

        let snap_a = peer_a.to_tree_snapshot().unwrap();
        let snap_b = peer_b.to_tree_snapshot().unwrap();
        assert_eq!(snap_a, snap_b);
        assert_eq!(snap_a.dirs.len(), 2);
    }

    #[test]
    fn zero_byte_file_keeps_none_msg_id() {
        let store = LoroMetadataStore::new(1).unwrap();
        let dev = DeviceId::new();
        let gitkeep = FileEntry {
            node_id: NodeId::new(),
            rel_path: RelPath::parse(".gitkeep").unwrap(),
            name: ".gitkeep".to_owned(),
            size: 0,
            mtime: 1_700_000_000,
            sha256: dummy_sha('e'),
            msg_id: None,
            remote_file_id: None,
            device_id: dev,
        };
        store.upsert_file(&gitkeep).unwrap();

        let bytes = store.export_snapshot().unwrap();
        let restored = LoroMetadataStore::from_snapshot(2, &bytes).unwrap();
        let tree = restored.to_tree_snapshot().unwrap();
        assert_eq!(tree.files.len(), 1);
        assert_eq!(tree.files[0].size, 0);
        assert_eq!(tree.files[0].msg_id, None);
    }

    #[test]
    fn rename_folder_updates_descendant_paths_without_recreating_nodes() {
        let store = LoroMetadataStore::new(1).unwrap();
        let dev = DeviceId::new();

        let finance_id = store
            .upsert_dir(&RelPath::parse("Finance").unwrap())
            .unwrap();
        let budget = make_file("Finance/budget.xlsx", Some(102), 512, dev);
        let original_file_id = budget.node_id;
        store.upsert_file(&budget).unwrap();

        store.move_node(&finance_id, None, "Accounting").unwrap();

        let tree = store.to_tree_snapshot().unwrap();
        assert_eq!(tree.files.len(), 1);
        assert_eq!(tree.files[0].node_id, original_file_id);
        assert_eq!(tree.files[0].msg_id, Some(MessageId::new(102)));
        assert_eq!(tree.files[0].rel_path.as_str(), "Accounting/budget.xlsx");
    }

    #[test]
    fn delete_node_omits_deleted_entry_after_snapshot_round_trip() {
        let store = LoroMetadataStore::new(1).unwrap();
        let dev = DeviceId::new();
        let keep = make_file("keep.txt", Some(10), 128, dev);
        let gone = make_file("gone.txt", Some(11), 256, dev);
        store.upsert_file(&keep).unwrap();
        store.upsert_file(&gone).unwrap();

        store.delete_node(&gone.node_id).unwrap();

        let snap_bytes = store.export_snapshot().unwrap();
        let restored = LoroMetadataStore::from_snapshot(2, &snap_bytes).unwrap();
        let tree = restored.to_tree_snapshot().unwrap();
        assert_eq!(tree.files.len(), 1);
        assert_eq!(tree.files[0].node_id, keep.node_id);
        assert_eq!(tree.files[0].rel_path.as_str(), "keep.txt");
    }

    #[test]
    fn move_node_into_file_parent_returns_metadata_error() {
        let store = LoroMetadataStore::new(1).unwrap();
        let dev = DeviceId::new();
        let file_parent = make_file("target.txt", Some(1), 64, dev);
        let child = make_file("child.txt", Some(2), 64, dev);
        store.upsert_file(&file_parent).unwrap();
        store.upsert_file(&child).unwrap();

        let err = store
            .move_node(&child.node_id, Some(&file_parent.node_id), "child.txt")
            .unwrap_err();
        assert!(matches!(err, TgTrunkError::Metadata(_)));
    }

    #[test]
    fn delete_non_empty_dir_purges_descendants_from_index() {
        let store = LoroMetadataStore::new(1).unwrap();
        let dev = DeviceId::new();
        let dir_id = store.upsert_dir(&RelPath::parse("Dir").unwrap()).unwrap();
        let child = make_file("Dir/child.txt", Some(1), 64, dev);
        store.upsert_file(&child).unwrap();

        store.delete_node(&dir_id).unwrap();

        assert!(matches!(
            store.move_node(&child.node_id, None, "child.txt"),
            Err(TgTrunkError::NotFound(_))
        ));
        assert!(matches!(
            store.delete_node(&child.node_id),
            Err(TgTrunkError::NotFound(_))
        ));

        let replacement = make_file("Dir/child.txt", Some(2), 128, dev);
        store.upsert_file(&replacement).unwrap();
        let tree = store.to_tree_snapshot().unwrap();
        assert_eq!(tree.files.len(), 1);
        assert_eq!(tree.files[0].node_id, replacement.node_id);
        assert_eq!(tree.files[0].msg_id, Some(MessageId::new(2)));
    }
}
