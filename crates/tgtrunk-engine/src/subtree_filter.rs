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
        self.inner.move_node(node_id, new_parent, new_name)
    }

    fn delete_node(&self, node_id: &NodeId) -> Result<(), TgTrunkError> {
        self.inner.delete_node(node_id)
    }

    fn to_tree_snapshot(&self) -> Result<TreeSnapshot, TgTrunkError> {
        Ok(self.filter.filter_snapshot(&self.inner.to_tree_snapshot()?))
    }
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
}
