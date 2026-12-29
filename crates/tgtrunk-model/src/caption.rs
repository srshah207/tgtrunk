//! Versioned human-readable Telegram caption codecs (`CaptionV1`, `SnapshotCaptionV1`).

use serde::{Deserialize, Serialize};

use crate::types::{DeviceId, MessageId, NodeId, RelPath, Sha256Hex};

/// Telegram's non-Premium caption length cap (UTF-8 characters).
pub const CAPTION_MAX_CHARS: usize = 1024;

/// Per-file metadata embedded in a raw Telegram document caption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionV1 {
    pub node_id: NodeId,
    pub name: String,
    pub size: u64,
    pub sha256: Sha256Hex,
    pub mtime: i64,
    pub device_id: DeviceId,
    pub path: Option<RelPath>,
}

const CAPTION_HEADER: &str = "tgtrunk: 1";
const SNAPSHOT_HEADER: &str = "tgtrunk-snapshot: 1";
const PATH_LINE_PREFIX: &str = "\npath: ";

/// Kind discriminator embedded in immutable epoch snapshot JSON captions.
pub const IMMUTABLE_SNAPSHOT_KIND: &str = "snapshot";
const IMMUTABLE_SNAPSHOT_PREFIX: &str = "snapshot-";
const IMMUTABLE_SNAPSHOT_SUFFIX: &str = ".loro";

fn parse_versioned_kv<'a>(
    raw: &'a str,
    expected_header: &str,
) -> Option<impl Iterator<Item = (&'a str, &'a str)>> {
    let mut lines = raw.lines();
    if lines.next()? != expected_header {
        return None;
    }
    Some(lines.filter_map(|line| line.split_once(": ")))
}

impl CaptionV1 {
    /// Encodes metadata within Telegram's 1,024-char cap, omitting `path:` if too long.
    pub fn encode(&self) -> String {
        let mut out = format!(
            "{CAPTION_HEADER}\nnode: {}\nname: {}\nsize: {}\nsha256: {}\nmtime: {}\ndevice: {}",
            self.node_id, self.name, self.size, self.sha256, self.mtime, self.device_id
        );
        if let Some(path) = &self.path {
            // Omit `path:` cleanly rather than truncating mid-segment; LoroTree is authoritative.
            let projected_chars =
                out.chars().count() + PATH_LINE_PREFIX.len() + path.as_str().chars().count();
            if projected_chars <= CAPTION_MAX_CHARS {
                out.push_str(PATH_LINE_PREFIX);
                out.push_str(path.as_str());
            }
        }
        out
    }

    /// Parses a `tgtrunk: 1` caption; returns `None` for non-TgTrunk or malformed messages.
    pub fn decode(raw: &str) -> Option<Self> {
        let mut node_id = None;
        let mut name = None;
        let mut size = None;
        let mut sha256 = None;
        let mut mtime = None;
        let mut device_id = None;
        let mut path = None;

        for (key, value) in parse_versioned_kv(raw, CAPTION_HEADER)? {
            match key {
                "node" => node_id = value.parse().ok(),
                "name" => name = Some(value.to_owned()),
                "size" => size = value.parse().ok(),
                "sha256" => sha256 = Sha256Hex::parse(value).ok(),
                "mtime" => mtime = value.parse().ok(),
                "device" => device_id = value.parse().ok(),
                "path" => path = RelPath::parse(value).ok(),
                _ => {}
            }
        }

        Some(Self {
            node_id: node_id?,
            name: name?,
            size: size?,
            sha256: sha256?,
            mtime: mtime?,
            device_id: device_id?,
            path,
        })
    }
}

/// Metadata embedded in the pinned `snapshot.loro` channel message caption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCaptionV1 {
    pub checkpoint_msg_id: MessageId,
    pub device_id: DeviceId,
    pub created_unix: i64,
}

impl SnapshotCaptionV1 {
    pub fn encode(&self) -> String {
        format!(
            "{SNAPSHOT_HEADER}\ncheckpoint_msg_id: {}\ndevice: {}\ncreated: {}",
            self.checkpoint_msg_id, self.device_id, self.created_unix
        )
    }

    /// Parses a `tgtrunk-snapshot: 1` caption; returns `None` for non-snapshot messages.
    pub fn decode(raw: &str) -> Option<Self> {
        let mut checkpoint_msg_id = None;
        let mut device_id = None;
        let mut created_unix = None;

        for (key, value) in parse_versioned_kv(raw, SNAPSHOT_HEADER)? {
            match key {
                "checkpoint_msg_id" => {
                    checkpoint_msg_id = value.parse::<i64>().ok().map(MessageId::new);
                }
                "device" => device_id = value.parse().ok(),
                "created" => created_unix = value.parse().ok(),
                _ => {}
            }
        }

        Some(Self {
            checkpoint_msg_id: checkpoint_msg_id?,
            device_id: device_id?,
            created_unix: created_unix?,
        })
    }
}

/// JSON caption for conflict-free immutable `snapshot-<epoch>-<dev8>.loro` messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmutableSnapshotCaption {
    pub v: u32,
    pub kind: String,
    pub base_max_msg_id: MessageId,
    pub vv_sha256: Sha256Hex,
    #[serde(rename = "device")]
    pub device_id: DeviceId,
    #[serde(rename = "created")]
    pub created_unix: i64,
}

impl ImmutableSnapshotCaption {
    /// Encodes as compact JSON within Telegram's 1,024-char caption cap.
    pub fn encode(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Parses only `{ "v": 1, "kind": "snapshot", ... }`; rejects other versions/kinds.
    pub fn decode(raw: &str) -> Option<Self> {
        let parsed: Self = serde_json::from_str(raw.trim()).ok()?;
        (parsed.v == 1 && parsed.kind == IMMUTABLE_SNAPSHOT_KIND).then_some(parsed)
    }
}

/// Formats an immutable snapshot filename using epoch seconds and 8-char device prefix.
pub fn format_immutable_snapshot_name(epoch_unix: i64, device_id: DeviceId) -> String {
    let dev = device_id.to_string();
    format!(
        "{IMMUTABLE_SNAPSHOT_PREFIX}{epoch_unix}-{}{IMMUTABLE_SNAPSHOT_SUFFIX}",
        &dev[..8]
    )
}

/// Returns `true` for `snapshot-<digits>-<hex>.loro` (excludes legacy `snapshot.loro`).
pub fn is_immutable_snapshot_filename(name: &str) -> bool {
    let Some(mid) = name
        .strip_prefix(IMMUTABLE_SNAPSHOT_PREFIX)
        .and_then(|s| s.strip_suffix(IMMUTABLE_SNAPSHOT_SUFFIX))
    else {
        return false;
    };
    let Some((epoch, dev)) = mid.split_once('-') else {
        return false;
    };
    !epoch.is_empty()
        && epoch.bytes().all(|b| b.is_ascii_digit())
        && dev.len() >= 8
        && dev.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    fn sample_caption(path: Option<RelPath>) -> CaptionV1 {
        CaptionV1 {
            node_id: NodeId::from_uuid(Uuid::from_u128(1)),
            name: "budget.xlsx".to_owned(),
            size: 42_000,
            sha256: Sha256Hex::parse(
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            )
            .expect("valid sha256"),
            mtime: 1_766_780_000,
            device_id: DeviceId::from_uuid(Uuid::from_u128(2)),
            path,
        }
    }

    #[test]
    fn caption_v1_round_trips_all_fields() {
        let caption = sample_caption(Some(
            RelPath::parse("Finance/2026/budget.xlsx").expect("valid path"),
        ));
        let encoded = caption.encode();
        assert!(encoded.starts_with("tgtrunk: 1\n"));
        assert!(encoded.chars().count() <= CAPTION_MAX_CHARS);
        assert_eq!(CaptionV1::decode(&encoded), Some(caption));
    }

    #[test]
    fn caption_v1_trims_or_omits_path_at_1024_chars() {
        let deep_segments = (0..150)
            .map(|i| format!("folder_{i:03}"))
            .collect::<Vec<_>>();
        let deep_path = RelPath::parse(&format!("{}/budget.xlsx", deep_segments.join("/")))
            .expect("valid path");
        assert!(deep_path.as_str().chars().count() > 1_500);

        let caption = sample_caption(Some(deep_path));
        let encoded = caption.encode();
        assert!(encoded.chars().count() <= CAPTION_MAX_CHARS);
        assert!(!encoded.contains("\npath: "));

        let decoded = CaptionV1::decode(&encoded).expect("required fields should decode");
        assert_eq!(decoded.node_id, caption.node_id);
        assert_eq!(decoded.name, caption.name);
        assert_eq!(decoded.size, caption.size);
        assert_eq!(decoded.sha256, caption.sha256);
        assert_eq!(decoded.mtime, caption.mtime);
        assert_eq!(decoded.device_id, caption.device_id);
        assert_eq!(decoded.path, None);
    }

    #[test]
    fn caption_v1_ignores_non_tgtrunk_messages() {
        assert_eq!(CaptionV1::decode("hello world"), None);
        assert_eq!(CaptionV1::decode(""), None);
        assert_eq!(CaptionV1::decode("tgtrunk: 2\nnode: 1"), None);
        assert_eq!(SnapshotCaptionV1::decode("hello world"), None);
    }

    #[test]
    fn snapshot_caption_v1_round_trips() {
        let caption = SnapshotCaptionV1 {
            checkpoint_msg_id: MessageId::new(105),
            device_id: DeviceId::from_uuid(Uuid::from_u128(9)),
            created_unix: 1_766_780_123,
        };
        let encoded = caption.encode();
        assert!(encoded.starts_with("tgtrunk-snapshot: 1\n"));
        assert_eq!(SnapshotCaptionV1::decode(&encoded), Some(caption));
    }

    #[test]
    fn immutable_snapshot_caption_round_trips_and_validates_filename() {
        let dev = DeviceId::from_uuid(Uuid::from_u128(0xdead_beef));
        let vv_sha = Sha256Hex::parse(&"f".repeat(64)).expect("sha");
        let cap = ImmutableSnapshotCaption {
            v: 1,
            kind: IMMUTABLE_SNAPSHOT_KIND.to_owned(),
            base_max_msg_id: MessageId::new(42),
            vv_sha256: vv_sha,
            device_id: dev,
            created_unix: 1_766_780_500,
        };
        let encoded = cap.encode().expect("encode json");
        assert!(encoded.chars().count() <= CAPTION_MAX_CHARS);
        assert_eq!(ImmutableSnapshotCaption::decode(&encoded), Some(cap));
        assert_eq!(
            ImmutableSnapshotCaption::decode(r#"{"v":2,"kind":"snapshot"}"#),
            None
        );
        assert_eq!(
            ImmutableSnapshotCaption::decode(r#"{"v":1,"kind":"delta"}"#),
            None
        );
        assert_eq!(ImmutableSnapshotCaption::decode("not json"), None);

        let name = format_immutable_snapshot_name(1_766_780_500, dev);
        assert!(is_immutable_snapshot_filename(&name));
        assert!(!is_immutable_snapshot_filename("snapshot.loro"));
        assert!(!is_immutable_snapshot_filename("delta-12345678-1.loro"));
    }
}
