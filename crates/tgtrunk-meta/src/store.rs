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

/// CRDT-backed metadata store using `loro::LoroTree` under container `"fs_tree"`.
pub struct LoroMetadataStore {
    // Mutex serializes multi-step tree queries/mutations across `&self` port calls.
    doc: Mutex<LoroDoc>,
}

impl LoroMetadataStore {
    pub fn new(peer_id: u64) -> Result<Self, TgTrunkError> {
        let doc = LoroDoc::new();
        doc.set_peer_id(peer_id).map_err(meta_err)?;
        Ok(Self {
            doc: Mutex::new(doc),
        })
    }

    pub fn from_snapshot(peer_id: u64, bytes: &[u8]) -> Result<Self, TgTrunkError> {
        let doc = LoroDoc::new();
        doc.set_peer_id(peer_id).map_err(meta_err)?;
        doc.import(bytes).map_err(meta_err)?;
        Ok(Self {
            doc: Mutex::new(doc),
        })
    }

    fn lock_doc(&self) -> Result<MutexGuard<'_, LoroDoc>, TgTrunkError> {
        self.doc
            .lock()
            .map_err(|err| TgTrunkError::Metadata(format!("metadata lock poisoned: {err}")))
    }
}

impl MetadataStore for LoroMetadataStore {
    fn export_snapshot(&self) -> Result<Vec<u8>, TgTrunkError> {
        self.lock_doc()?
            .export(ExportMode::Snapshot)
            .map_err(meta_err)
    }

    fn export_delta_since(&self, vv_bytes: &[u8]) -> Result<Vec<u8>, TgTrunkError> {
        let vv = VersionVector::decode(vv_bytes).map_err(meta_err)?;
        self.lock_doc()?
            .export(ExportMode::updates(&vv))
            .map_err(meta_err)
    }

    fn version_vector(&self) -> Vec<u8> {
        self.lock_doc()
            .map(|doc| doc.oplog_vv().encode())
            .unwrap_or_default()
    }

    fn import_bytes(&self, bytes: &[u8]) -> Result<(), TgTrunkError> {
        self.lock_doc()?.import(bytes).map(|_| ()).map_err(meta_err)
    }

    fn upsert_dir(&self, rel_path: &RelPath) -> Result<NodeId, TgTrunkError> {
        let doc = self.lock_doc()?;
        let tree = doc.get_tree(TREE_CONTAINER);
        let segments: Vec<&str> = rel_path.segments().collect();
        let (_, last_id) = ensure_dir_chain(&tree, &segments)?;
        last_id.ok_or_else(|| TgTrunkError::Metadata("empty directory path".to_owned()))
    }

    fn upsert_file(&self, entry: &FileEntry) -> Result<NodeId, TgTrunkError> {
        let doc = self.lock_doc()?;
        let tree = doc.get_tree(TREE_CONTAINER);
        let segments: Vec<&str> = entry.rel_path.segments().collect();
        let (file_name, parent_segments) = segments
            .split_last()
            .ok_or_else(|| TgTrunkError::Metadata("empty file path".to_owned()))?;

        let (parent_tree_id, _) = ensure_dir_chain(&tree, parent_segments)?;

        if let Some(existing_tree_id) = find_tree_id_by_node_id(&tree, &entry.node_id)? {
            if tree.parent(existing_tree_id) != Some(parent_tree_id) {
                tree.mov(existing_tree_id, parent_tree_id)
                    .map_err(meta_err)?;
            }
            let meta = tree.get_meta(existing_tree_id).map_err(meta_err)?;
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
            write_file_meta(&meta, entry, file_name)?;
            return Ok(entry.node_id);
        }

        let tree_id = tree.create(parent_tree_id).map_err(meta_err)?;
        let meta = tree.get_meta(tree_id).map_err(meta_err)?;
        write_file_meta(&meta, entry, file_name)?;
        Ok(entry.node_id)
    }

    fn move_node(
        &self,
        node_id: &NodeId,
        new_parent: Option<&NodeId>,
        new_name: &str,
    ) -> Result<(), TgTrunkError> {
        validate_segment(new_name)?;
        let doc = self.lock_doc()?;
        let tree = doc.get_tree(TREE_CONTAINER);

        let target_tree_id = find_tree_id_by_node_id(&tree, node_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("node {node_id}")))?;

        let parent_tree_id = match new_parent {
            None => TreeParentId::Root,
            Some(parent_id) => {
                let id = find_tree_id_by_node_id(&tree, parent_id)?
                    .ok_or_else(|| TgTrunkError::NotFound(format!("parent node {parent_id}")))?;
                TreeParentId::Node(id)
            }
        };

        tree.mov(target_tree_id, parent_tree_id).map_err(meta_err)?;
        let meta = tree.get_meta(target_tree_id).map_err(meta_err)?;
        meta.insert("name", new_name).map_err(meta_err)?;
        Ok(())
    }

    fn delete_node(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        let doc = self.lock_doc()?;
        let tree = doc.get_tree(TREE_CONTAINER);
        let target_tree_id = find_tree_id_by_node_id(&tree, node_id)?
            .ok_or_else(|| TgTrunkError::NotFound(format!("node {node_id}")))?;
        tree.delete(target_tree_id).map_err(meta_err)
    }

    fn to_tree_snapshot(&self) -> Result<TreeSnapshot, TgTrunkError> {
        let doc = self.lock_doc()?;
        let tree = doc.get_tree(TREE_CONTAINER);
        let nodes = tree.get_nodes(false);
        let node_map: HashMap<TreeID, &TreeNode> = nodes.iter().map(|n| (n.id, n)).collect();

        let mut dirs = Vec::new();
        let mut files = Vec::new();

        for node in &nodes {
            let rel_path = reconstruct_rel_path(&tree, &node_map, node.id)?;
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
            last_node_id = Some(parse_node_id(&read_string(&meta, "node_id")?)?);
            current_parent = TreeParentId::Node(child_id);
        } else {
            let node_id = NodeId::new();
            let child_id = tree.create(current_parent).map_err(meta_err)?;
            let meta = tree.get_meta(child_id).map_err(meta_err)?;
            meta.insert("node_id", node_id.to_string())
                .map_err(meta_err)?;
            meta.insert("kind", KIND_DIR).map_err(meta_err)?;
            meta.insert("name", seg).map_err(meta_err)?;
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

fn find_tree_id_by_node_id(
    tree: &LoroTree,
    target: &NodeId,
) -> Result<Option<TreeID>, TgTrunkError> {
    let target_str = target.to_string();
    for node in tree.get_nodes(false) {
        let meta = tree.get_meta(node.id).map_err(meta_err)?;
        if read_opt_string(&meta, "node_id")?.as_deref() == Some(target_str.as_str()) {
            return Ok(Some(node.id));
        }
    }
    Ok(None)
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
    start: TreeID,
) -> Result<RelPath, TgTrunkError> {
    let mut segments = Vec::new();
    let mut visited = HashSet::new();
    let mut cursor = Some(start);

    while let Some(tree_id) = cursor {
        if !visited.insert(tree_id) {
            return Err(TgTrunkError::Metadata("cycle detected in tree".to_owned()));
        }
        let meta = tree.get_meta(tree_id).map_err(meta_err)?;
        segments.push(read_string(&meta, "name")?);

        let node = node_map
            .get(&tree_id)
            .ok_or_else(|| TgTrunkError::Metadata(format!("missing tree node {tree_id:?}")))?;
        cursor = match node.parent {
            TreeParentId::Root => None,
            TreeParentId::Node(parent_id) => Some(parent_id),
            TreeParentId::Deleted | TreeParentId::Unexist => {
                return Err(TgTrunkError::Metadata(format!(
                    "active node {tree_id:?} has non-active parent"
                )));
            }
        };
    }

    segments.reverse();
    RelPath::parse(&segments.join("/"))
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
}
