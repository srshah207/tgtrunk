//! Length-prefixed (`u32` LE) JSON wire framing capped at 16 MiB.

use serde::Serialize;
use serde::de::DeserializeOwned;
use tgtrunk_model::TgTrunkError;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

pub async fn write_frame<W, T>(writer: &mut W, value: &T) -> Result<(), TgTrunkError>
where
    W: AsyncWrite + Unpin + Send,
    T: Serialize + Sync,
{
    let payload = serde_json::to_vec(value)
        .map_err(|err| TgTrunkError::InvalidState(format!("ipc encode failed: {err}")))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(TgTrunkError::InvalidState(format!(
            "ipc frame too large: {} bytes (max {MAX_FRAME_BYTES})",
            payload.len()
        )));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| TgTrunkError::InvalidState("ipc frame length overflow".to_owned()))?;
    writer
        .write_all(&len.to_le_bytes())
        .await
        .map_err(|err| TgTrunkError::DaemonUnavailable(format!("ipc write failed: {err}")))?;
    writer
        .write_all(&payload)
        .await
        .map_err(|err| TgTrunkError::DaemonUnavailable(format!("ipc write failed: {err}")))?;
    writer
        .flush()
        .await
        .map_err(|err| TgTrunkError::DaemonUnavailable(format!("ipc flush failed: {err}")))?;
    Ok(())
}

pub async fn read_frame<R, T>(reader: &mut R) -> Result<T, TgTrunkError>
where
    R: AsyncRead + Unpin + Send,
    T: DeserializeOwned,
{
    let mut len_buf = [0_u8; 4];
    reader
        .read_exact(&mut len_buf)
        .await
        .map_err(|err| TgTrunkError::DaemonUnavailable(format!("ipc read failed: {err}")))?;
    let frame_len = usize::try_from(u32::from_le_bytes(len_buf))
        .map_err(|_| TgTrunkError::InvalidState("ipc frame length overflow".to_owned()))?;
    if frame_len == 0 || frame_len > MAX_FRAME_BYTES {
        return Err(TgTrunkError::InvalidState(format!(
            "ipc invalid frame length: {frame_len} bytes (max {MAX_FRAME_BYTES})"
        )));
    }
    let mut payload = vec![0_u8; frame_len];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|err| TgTrunkError::DaemonUnavailable(format!("ipc read failed: {err}")))?;
    serde_json::from_slice(&payload)
        .map_err(|err| TgTrunkError::InvalidState(format!("ipc decode failed: {err}")))
}
