use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tgtrunk_model::{Sha256Hex, TgTrunkError};

/// Bounded 512 KiB read buffer so hashing multi-GB files keeps RAM flat.
pub const HASH_BUFFER_BYTES: usize = 512 * 1024;
const HASH_PROGRESS_STRIDE_BYTES: u64 = 16 * 1024 * 1024;
const HASH_PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

fn stream_and_hash(
    path: &Path,
    mut dst: Option<&mut File>,
    mut on_progress: Option<&mut (dyn FnMut(u64, u64) + Send)>,
) -> Result<Sha256Hex, TgTrunkError> {
    let mut file = File::open(path).map_err(|err| {
        TgTrunkError::Filesystem(format!(
            "failed to open '{}' for hashing: {err}",
            path.display()
        ))
    })?;
    let total = file.metadata().map_or(0, |m| m.len());
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; HASH_BUFFER_BYTES];
    let mut done = 0_u64;
    let mut last_emit_bytes = 0_u64;
    let mut last_emit_at = Instant::now();

    if let Some(cb) = on_progress.as_deref_mut() {
        cb(0, total);
    }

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
        done = done.saturating_add(read as u64);
        if let Some(cb) = on_progress.as_deref_mut() {
            let now = Instant::now();
            if done.saturating_sub(last_emit_bytes) >= HASH_PROGRESS_STRIDE_BYTES
                || now.saturating_duration_since(last_emit_at) >= HASH_PROGRESS_INTERVAL
            {
                cb(done, total);
                last_emit_bytes = done;
                last_emit_at = now;
            }
        }
    }

    if let Some(out) = dst {
        out.flush()
            .map_err(|err| TgTrunkError::Filesystem(format!("failed to flush temp file: {err}")))?;
    }
    if let Some(cb) = on_progress
        && (done != last_emit_bytes || total == 0)
    {
        cb(done, total);
    }

    let digest = hex::encode(hasher.finalize());
    Sha256Hex::parse(&digest)
}

/// Computes the lowercase SHA-256 hex digest of `path` using a fixed 512 KiB streaming buffer.
pub fn sha256_path(path: &Path) -> Result<Sha256Hex, TgTrunkError> {
    stream_and_hash(path, None, None)
}

/// Computes the SHA-256 digest while reporting `(done, total)` every `~16 MiB` or `200 ms`.
pub fn sha256_path_with_progress(
    path: &Path,
    on_progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Sha256Hex, TgTrunkError> {
    stream_and_hash(path, None, Some(on_progress))
}

/// Streams `src` into `dst` in 512 KiB chunks while computing its SHA-256 digest in a single pass.
pub fn copy_and_hash_file(src: &Path, dst: &mut File) -> Result<Sha256Hex, TgTrunkError> {
    stream_and_hash(src, Some(dst), None)
}
