//! Segment-safe remote subtree filtering and `MetadataStore` prefix wrapper.

use std::sync::Arc;

use tgtrunk_model::{FileEntry, MetadataStore, NodeId, RelPath, TgTrunkError, TreeSnapshot};

/// Maps between channel-root paths and binding-local paths when a binding pins a subfolder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubtreeFilter {
    pub prefix: Option<RelPath>,
}

impl SubtreeFilter {
    pub fn new(prefix: Option<RelPath>) -> Self {
        Self { prefix }
    }

    /// Strips `prefix/` on segment boundaries; returns `None` for the prefix dir itself and siblings.
    pub fn strip(&self, remote: &RelPath) -> Option<RelPath> {
        let Some(ref prefix) = self.prefix else {
            return Some(remote.clone());
        };
        let mut remote_segs = remote.segments();
        for prefix_seg in prefix.segments() {
            if remote_segs.next()? != prefix_seg {
                return None;
            }
        }
        let remainder: Vec<&str> = remote_segs.collect();
        if remainder.is_empty() {
            return None;
        }
        RelPath::parse(&remainder.join("/")).ok()
    }

    /// Prepends `prefix/` to a binding-local path for channel CRDT and caption writes.
    pub fn apply(&self, local: &RelPath) -> Result<RelPath, TgTrunkError> {
        let Some(ref prefix) = self.prefix else {
            return Ok(local.clone());
        };
        let mut combined = prefix.clone();
        for seg in local.segments() {
            combined = combined.join_segment(seg)?;
        }
        Ok(combined)
    }

    /// Filters a channel-root `TreeSnapshot` down to entries strictly inside `prefix/`.
    pub fn filter_snapshot(&self, snap: &TreeSnapshot) -> TreeSnapshot {
        if self.prefix.is_none() {
            return snap.clone();
        }
        let dirs = snap
            .dirs
            .iter()
            .filter_map(|dir| {
                let rel_path = self.strip(&dir.rel_path)?;
                let mut entry = dir.clone();
                entry.rel_path = rel_path;
                Some(entry)
            })
            .collect();
        let files = snap
            .files
            .iter()
            .filter_map(|file| {
                let rel_path = self.strip(&file.rel_path)?;
                let mut entry = file.clone();
                entry.rel_path = rel_path;
                Some(entry)
            })
            .collect();
        TreeSnapshot { dirs, files }
    }
}

/// Scopes a shared channel `MetadataStore` to one binding's `remote_prefix` subtree.
pub struct SubtreeMetadataStore<M: ?Sized> {
    inner: Arc<M>,
    filter: SubtreeFilter,
}

impl<M: ?Sized> SubtreeMetadataStore<M> {
    pub fn new(inner: Arc<M>, filter: SubtreeFilter) -> Self {
        Self { inner, filter }
    }
}

impl<M: MetadataStore + ?Sized> MetadataStore for SubtreeMetadataStore<M> {
    fn export_snapshot(&self) -> Result<Vec<u8>, TgTrunkError> {
        self.inner.export_snapshot()
    }

    fn export_delta_since(&self, vv_bytes: &[u8]) -> Result<Vec<u8>, TgTrunkError> {
        self.inner.export_delta_since(vv_bytes)
    }

    fn version_vector(&self) -> Vec<u8> {
        self.inner.version_vector()
    }

    fn vv_strictly_dominates(
        &self,
        newer_vv: &[u8],
        older_vv: &[u8],
    ) -> Result<bool, TgTrunkError> {
        self.inner.vv_strictly_dominates(newer_vv, older_vv)
    }

    fn import_bytes(&self, bytes: &[u8]) -> Result<(), TgTrunkError> {
        self.inner.import_bytes(bytes)
    }

    fn upsert_dir(&self, rel_path: &RelPath) -> Result<NodeId, TgTrunkError> {
        let remote_path = self.filter.apply(rel_path)?;
        self.inner.upsert_dir(&remote_path)
    }

    fn upsert_file(&self, entry: &FileEntry) -> Result<NodeId, TgTrunkError> {
        let mut remote_entry = entry.clone();
        remote_entry.rel_path = self.filter.apply(&entry.rel_path)?;
        self.inner.upsert_file(&remote_entry)
    }

    fn move_node(
        &self,
        node_id: &NodeId,
        new_parent: Option<&NodeId>,
        new_name: &str,
    ) -> Result<(), TgTrunkError> {
        let Some(ref prefix) = self.filter.prefix else {
            return self.inner.move_node(node_id, new_parent, new_name);
        };
        let scoped = self.to_tree_snapshot()?;
        if !snapshot_contains_node(&scoped, node_id) {
            return Err(TgTrunkError::NotFound(format!(
                "node '{node_id}' is outside subtree '{prefix}'"
            )));
        }
        let resolved_parent = match new_parent {
            Some(parent_id) => {
                if !snapshot_contains_node(&scoped, parent_id) {
                    return Err(TgTrunkError::NotFound(format!(
                        "parent node '{parent_id}' is outside subtree '{prefix}'"
                    )));
                }
                *parent_id
            }
            // Pin root moves to `prefix/` so nodes cannot escape into the channel root.
            None => self.inner.upsert_dir(prefix)?,
        };
        self.inner
            .move_node(node_id, Some(&resolved_parent), new_name)
    }

    fn delete_node(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        if let Some(ref prefix) = self.filter.prefix {
            let scoped = self.to_tree_snapshot()?;
            if !snapshot_contains_node(&scoped, node_id) {
                return Err(TgTrunkError::NotFound(format!(
                    "node '{node_id}' is outside subtree '{prefix}'"
                )));
            }
        }
        self.inner.delete_node(node_id)
    }

    fn to_tree_snapshot(&self) -> Result<TreeSnapshot, TgTrunkError> {
        Ok(self.filter.filter_snapshot(&self.inner.to_tree_snapshot()?))
    }
}

fn snapshot_contains_node(snap: &TreeSnapshot, node_id: &NodeId) -> bool {
    snap.dirs.iter().any(|dir| dir.node_id == *node_id)
        || snap.files.iter().any(|file| file.node_id == *node_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tgtrunk_model::{DeviceId, DirEntry, Sha256Hex};

    fn rel(raw: &str) -> RelPath {
        RelPath::parse(raw).expect("valid rel path")
    }

    fn file_entry(raw: &str) -> FileEntry {
        FileEntry {
            node_id: NodeId::new(),
            rel_path: rel(raw),
            name: rel(raw).file_name().unwrap_or(raw).to_owned(),
            size: 12,
            mtime: 100,
            sha256: Sha256Hex::parse(
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            )
            .expect("valid hash"),
            msg_id: None,
            remote_file_id: None,
            device_id: DeviceId::new(),
        }
    }

    #[test]
    fn subtree_filter_strips_and_prefixes_cleanly() {
        let math_filter = SubtreeFilter::new(Some(rel("Math")));

        assert_eq!(math_filter.strip(&rel("Math")), None);
        assert_eq!(math_filter.strip(&rel("Math2/doc.txt")), None);
        assert_eq!(math_filter.strip(&rel("Notes/summary.md")), None);
        assert_eq!(
            math_filter.strip(&rel("Math/algebra.pdf")),
            Some(rel("algebra.pdf"))
        );
        assert_eq!(
            math_filter.strip(&rel("Math/2026/calc.pdf")),
            Some(rel("2026/calc.pdf"))
        );
        assert_eq!(
            math_filter.apply(&rel("2026/calc.pdf")).expect("apply"),
            rel("Math/2026/calc.pdf")
        );

        let nested = SubtreeFilter::new(Some(rel("Courses/Math")));
        assert_eq!(nested.strip(&rel("Courses/Math")), None);
        assert_eq!(nested.strip(&rel("Courses/Math2/a.txt")), None);
        assert_eq!(
            nested.strip(&rel("Courses/Math/ch1/intro.pdf")),
            Some(rel("ch1/intro.pdf"))
        );
        assert_eq!(
            nested.apply(&rel("ch1/intro.pdf")).expect("apply nested"),
            rel("Courses/Math/ch1/intro.pdf")
        );

        let snap = TreeSnapshot {
            dirs: vec![
                DirEntry {
                    node_id: NodeId::new(),
                    rel_path: rel("Math"),
                    name: "Math".to_owned(),
                },
                DirEntry {
                    node_id: NodeId::new(),
                    rel_path: rel("Math/2026"),
                    name: "2026".to_owned(),
                },
                DirEntry {
                    node_id: NodeId::new(),
                    rel_path: rel("Math2/2026"),
                    name: "2026".to_owned(),
                },
            ],
            files: vec![
                file_entry("Math/algebra.pdf"),
                file_entry("Math/2026/calc.pdf"),
                file_entry("Math2/doc.txt"),
                file_entry("Notes/summary.md"),
            ],
        };
        let filtered = math_filter.filter_snapshot(&snap);
        assert_eq!(
            filtered
                .dirs
                .iter()
                .map(|d| d.rel_path.as_str())
                .collect::<Vec<_>>(),
            vec!["2026"]
        );
        assert_eq!(
            filtered
                .files
                .iter()
                .map(|f| f.rel_path.as_str())
                .collect::<Vec<_>>(),
            vec!["algebra.pdf", "2026/calc.pdf"]
        );

        let identity = SubtreeFilter::new(None);
        assert_eq!(
            identity.strip(&rel("Math2/doc.txt")),
            Some(rel("Math2/doc.txt"))
        );
        assert_eq!(
            identity
                .apply(&rel("Math2/doc.txt"))
                .expect("identity apply"),
            rel("Math2/doc.txt")
        );
        assert_eq!(identity.filter_snapshot(&snap), snap);
    }

    #[test]
    fn subtree_metadata_store_blocks_out_of_prefix_mutations_and_pins_move_root() {
        use std::sync::Mutex;

        struct RecordingMeta {
            dirs: Mutex<Vec<(NodeId, RelPath)>>,
            files: Mutex<Vec<FileEntry>>,
            moves: Mutex<Vec<(NodeId, Option<NodeId>, String)>>,
            deletes: Mutex<Vec<NodeId>>,
        }

        impl MetadataStore for RecordingMeta {
            fn export_snapshot(&self) -> Result<Vec<u8>, TgTrunkError> {
                Ok(Vec::new())
            }
            fn export_delta_since(&self, _vv: &[u8]) -> Result<Vec<u8>, TgTrunkError> {
                Ok(Vec::new())
            }
            fn version_vector(&self) -> Vec<u8> {
                Vec::new()
            }
            fn vv_strictly_dominates(
                &self,
                _newer_vv: &[u8],
                _older_vv: &[u8],
            ) -> Result<bool, TgTrunkError> {
                Ok(false)
            }
            fn import_bytes(&self, _bytes: &[u8]) -> Result<(), TgTrunkError> {
                Ok(())
            }
            fn upsert_dir(&self, rel_path: &RelPath) -> Result<NodeId, TgTrunkError> {
                let mut dirs = self.dirs.lock().expect("dirs lock");
                if let Some((id, _)) = dirs.iter().find(|(_, p)| p == rel_path) {
                    return Ok(*id);
                }
                let id = NodeId::new();
                dirs.push((id, rel_path.clone()));
                Ok(id)
            }
            fn upsert_file(&self, entry: &FileEntry) -> Result<NodeId, TgTrunkError> {
                self.files.lock().expect("files lock").push(entry.clone());
                Ok(entry.node_id)
            }
            fn move_node(
                &self,
                node_id: &NodeId,
                new_parent: Option<&NodeId>,
                new_name: &str,
            ) -> Result<(), TgTrunkError> {
                self.moves.lock().expect("moves lock").push((
                    *node_id,
                    new_parent.copied(),
                    new_name.to_owned(),
                ));
                Ok(())
            }
            fn delete_node(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
                self.deletes.lock().expect("deletes lock").push(*node_id);
                Ok(())
            }
            fn to_tree_snapshot(&self) -> Result<TreeSnapshot, TgTrunkError> {
                let dirs = self
                    .dirs
                    .lock()
                    .expect("dirs lock")
                    .iter()
                    .map(|(node_id, rel_path)| DirEntry {
                        node_id: *node_id,
                        rel_path: rel_path.clone(),
                        name: rel_path.file_name().unwrap_or(rel_path.as_str()).to_owned(),
                    })
                    .collect();
                let files = self.files.lock().expect("files lock").clone();
                Ok(TreeSnapshot { dirs, files })
            }
        }

        let math_file = file_entry("Math/algebra.pdf");
        let math_file_id = math_file.node_id;
        let sibling_file = file_entry("Notes/todo.md");
        let sibling_file_id = sibling_file.node_id;
        let sibling_dir_id = NodeId::new();
        let inner = Arc::new(RecordingMeta {
            dirs: Mutex::new(vec![(sibling_dir_id, rel("Notes"))]),
            files: Mutex::new(vec![math_file, sibling_file]),
            moves: Mutex::new(Vec::new()),
            deletes: Mutex::new(Vec::new()),
        });
        let scoped =
            SubtreeMetadataStore::new(Arc::clone(&inner), SubtreeFilter::new(Some(rel("Math"))));

        assert!(scoped.delete_node(&sibling_file_id).is_err());
        assert!(
            scoped
                .move_node(&sibling_file_id, None, "stolen.md")
                .is_err()
        );
        assert!(
            scoped
                .move_node(&math_file_id, Some(&sibling_dir_id), "escaped.pdf")
                .is_err()
        );
        assert!(inner.deletes.lock().expect("deletes").is_empty());
        assert!(inner.moves.lock().expect("moves").is_empty());

        // Moving to `None` inside a prefixed store pins the parent to `Math/`.
        scoped
            .move_node(&math_file_id, None, "renamed.pdf")
            .expect("in-prefix move");
        let math_dir_id = inner
            .dirs
            .lock()
            .expect("dirs")
            .iter()
            .find(|(_, p)| p == &rel("Math"))
            .map(|(id, _)| *id)
            .expect("Math dir created");
        assert_eq!(
            *inner.moves.lock().expect("moves"),
            vec![(math_file_id, Some(math_dir_id), "renamed.pdf".to_owned())]
        );
    }
}
