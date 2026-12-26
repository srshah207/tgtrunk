use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};
use tgtrunk_model::{Sha256Hex, TgTrunkError};

/// Bounded 512 KiB read buffer so hashing multi-GB files keeps RAM flat.
pub const HASH_BUFFER_BYTES: usize = 512 * 1024;

fn stream_and_hash(path: &Path, mut dst: Option<&mut File>) -> Result<Sha256Hex, TgTrunkError> {
    let mut file = File::open(path).map_err(|err| {
        TgTrunkError::Filesystem(format!(
            "failed to open '{}' for hashing: {err}",
            path.display()
        ))
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; HASH_BUFFER_BYTES];

    loop {
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(TgTrunkError::Filesystem(format!(
                    "failed to read '{}' for hashing: {err}",
                    path.display()
                )));
            }
        };
        hasher.update(&buffer[..read]);
        if let Some(out) = dst.as_deref_mut() {
            out.write_all(&buffer[..read]).map_err(|err| {
                TgTrunkError::Filesystem(format!("failed to write temp file: {err}"))
            })?;
        }
    }

    if let Some(out) = dst {
        out.flush()
            .map_err(|err| TgTrunkError::Filesystem(format!("failed to flush temp file: {err}")))?;
    }

    let digest = hex::encode(hasher.finalize());
    Sha256Hex::parse(&digest)
}

/// Computes the lowercase SHA-256 hex digest of `path` using a fixed 512 KiB streaming buffer.
pub fn sha256_path(path: &Path) -> Result<Sha256Hex, TgTrunkError> {
    stream_and_hash(path, None)
}

/// Streams `src` into `dst` in 512 KiB chunks while computing its SHA-256 digest in a single pass.
pub fn copy_and_hash_file(src: &Path, dst: &mut File) -> Result<Sha256Hex, TgTrunkError> {
    stream_and_hash(src, Some(dst))
}
