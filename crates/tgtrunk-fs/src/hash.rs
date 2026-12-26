use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};
use tgtrunk_model::{Sha256Hex, TgTrunkError};

/// Bounded 512 KiB read buffer so hashing multi-GB files keeps RAM flat.
pub const HASH_BUFFER_BYTES: usize = 512 * 1024;

/// Computes the lowercase SHA-256 hex digest of `path` using a fixed 512 KiB streaming buffer.
pub fn sha256_path(path: &Path) -> Result<Sha256Hex, TgTrunkError> {
    let mut file = File::open(path).map_err(|err| {
        TgTrunkError::Filesystem(format!(
            "failed to open '{}' for hashing: {err}",
            path.display()
        ))
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; HASH_BUFFER_BYTES];

    loop {
        let read = file.read(&mut buffer).map_err(|err| {
            TgTrunkError::Filesystem(format!(
                "failed to read '{}' for hashing: {err}",
                path.display()
            ))
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    let digest = hex::encode(hasher.finalize());
    Sha256Hex::parse(&digest)
}
