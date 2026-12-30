//! Tokio local-socket server serving RPC commands, handshaked event streams, and version-independent shutdown.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use interprocess::local_socket::tokio::{Listener as TokioListener, Stream as TokioStream};
use interprocess::local_socket::traits::tokio::Listener as _;
use interprocess::local_socket::{GenericFilePath, ListenerOptions, Name, ToFsName};
use serde::{Deserialize, Serialize};
use tgtrunk_model::{DaemonCommand, DaemonEvent, DaemonHandshake, DaemonResponse, TgTrunkError};
use tokio::sync::broadcast;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::endpoint::IpcEndpoint;
use crate::framing::{read_frame, write_frame};

const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const RPC_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// First frame sent on every connection so push events never interleave with RPC replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ConnectionRole {
    Rpc,
    Events,
    /// Single-purpose OS-ACL-protected shutdown frame allowing upgrades over mismatched daemons.
    Shutdown,
}

/// Backend contract implemented by `tgtrunkd` (and test fakes) to serve IPC requests.
#[async_trait]
pub trait DaemonRequestHandler: Send + Sync + 'static {
    async fn handle_command(&self, cmd: DaemonCommand) -> DaemonResponse;
    fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent>;
}

pub(crate) fn endpoint_to_name(endpoint: &IpcEndpoint) -> Result<Name<'static>, TgTrunkError> {
    let raw = endpoint.display_label();
    raw.as_str()
        .to_fs_name::<GenericFilePath>()
        .map(Name::into_owned)
        .map_err(|err| TgTrunkError::InvalidPath {
            path: raw,
            reason: format!("invalid local socket name: {err}"),
        })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn reject_if_symlink_dir(parent: &std::path::Path) -> Result<(), TgTrunkError> {
    match std::fs::symlink_metadata(parent) {
        Ok(meta) if meta.file_type().is_symlink() => Err(TgTrunkError::InvalidPath {
            path: parent.display().to_string(),
            reason: "unix socket parent directory must not be a symlink".to_owned(),
        }),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(TgTrunkError::Filesystem(err.to_string())),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn prepare_unix_socket_dir(endpoint: &IpcEndpoint) -> Result<(), TgTrunkError> {
    use std::os::unix::fs::PermissionsExt;
    let Some(path) = endpoint.unix_socket_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        // Reject symlinked dirs and tighten existing ones to 0o700 before bind() (macOS TOCTOU guard).
        reject_if_symlink_dir(parent)?;
        std::fs::create_dir_all(parent).map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
        reject_if_symlink_dir(parent)?;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
    }
    // Caller holds `tgtrunkd.lock` before binding, so any existing file is stale from a crash.
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(TgTrunkError::Filesystem(err.to_string())),
    }
}

#[cfg(target_os = "windows")]
fn current_windows_user_sid() -> Result<String, TgTrunkError> {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::sync::OnceLock;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    static CACHED_SID: OnceLock<Result<String, String>> = OnceLock::new();
    CACHED_SID
        .get_or_init(|| {
            // Invoke System32 explicitly so Git Bash `whoami.exe` on PATH cannot shadow it.
            let sys_root = std::env::var_os("SystemRoot")
                .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
            let whoami = sys_root.join("System32").join("whoami.exe");
            let out = std::process::Command::new(whoami)
                .args(["/user", "/fo", "csv", "/nh"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|err| format!("failed to query current Windows user SID: {err}"))?;
            if !out.status.success() {
                return Err(format!("whoami exited with {}", out.status));
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let sid = text
                .trim()
                .rsplit(',')
                .next()
                .map_or_default(|part| part.trim().trim_matches('"'));
            if !sid.starts_with("S-1-")
                || !sid
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'-' || b == b'S')
            {
                return Err(format!("unexpected Windows SID format: '{sid}'"));
            }
            Ok(sid.to_owned())
        })
        .clone()
        .map_err(TgTrunkError::DaemonUnavailable)
}

#[cfg(target_os = "windows")]
fn current_user_pipe_sd()
-> Result<interprocess::os::windows::security_descriptor::SecurityDescriptor, TgTrunkError> {
    // Protected DACL grants full access strictly to current user SID, Local SYSTEM, and Administrators.
    let sid = current_windows_user_sid()?;
    let sddl = format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)(A;;GA;;;BA)");
    let wide = widestring::U16CString::from_str(&sddl)
        .map_err(|err| TgTrunkError::DaemonUnavailable(format!("invalid SDDL string: {err}")))?;
    interprocess::os::windows::security_descriptor::SecurityDescriptor::deserialize(&wide).map_err(
        |err| TgTrunkError::DaemonUnavailable(format!("failed to build named pipe ACL: {err}")),
    )
}

/// Local-socket IPC server bound to one per-user endpoint.
pub struct IpcDaemonServer {
    endpoint: IpcEndpoint,
    listener: TokioListener,
    handler: Arc<dyn DaemonRequestHandler>,
    cancel: CancellationToken,
}

impl IpcDaemonServer {
    pub async fn bind(
        endpoint: IpcEndpoint,
        handler: Arc<dyn DaemonRequestHandler>,
        cancel: CancellationToken,
    ) -> Result<Self, TgTrunkError> {
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            let _ = (endpoint, handler, cancel);
            return Err(TgTrunkError::UnsupportedOs {
                os: std::env::consts::OS,
                feature: "local_ipc",
            });
        }
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            prepare_unix_socket_dir(&endpoint)?;

            let name = endpoint_to_name(&endpoint)?;
            let opts = ListenerOptions::new().name(name);
            // macOS rejects `fchmod` on socket fds inside `interprocess::mode`; chmod path below instead.
            #[cfg(target_os = "linux")]
            let opts = {
                use interprocess::os::unix::local_socket::ListenerOptionsExt;
                opts.mode(0o600)
            };
            #[cfg(target_os = "windows")]
            let opts = {
                use interprocess::os::windows::local_socket::ListenerOptionsExt;
                opts.security_descriptor(current_user_pipe_sd()?)
            };
            let listener = opts.create_tokio().map_err(|err| {
                TgTrunkError::DaemonUnavailable(format!("ipc bind failed: {err}"))
            })?;
            #[cfg(target_os = "macos")]
            if let Some(path) = endpoint.unix_socket_path() {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                    .map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
            }

            Ok(Self {
                endpoint,
                listener,
                handler,
                cancel,
            })
        }
    }

    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Runs accept loop until cancelled, drains in-flight responses so `Ack` flushes, and cleans up Unix socket.
    pub async fn run(self) -> Result<(), TgTrunkError> {
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                () = self.cancel.cancelled() => break,
                Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
                accepted = self.listener.accept() => {
                    match accepted {
                        Ok(stream) => {
                            let handler = Arc::clone(&self.handler);
                            let cancel = self.cancel.child_token();
                            tasks.spawn(async move {
                                handle_connection(stream, handler, cancel).await;
                            });
                        }
                        Err(err) => {
                            if err.kind() == io::ErrorKind::WouldBlock {
                                continue;
                            }
                            warn!("ipc accept error: {err}");
                        }
                    }
                }
            }
        }
        // Give active handlers (e.g. ShutdownForUpdate Ack) a bounded chance to flush cleanly.
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
        tasks.abort_all();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(path) = self.endpoint.unix_socket_path() {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }
}

async fn handle_connection(
    mut stream: TokioStream,
    handler: Arc<dyn DaemonRequestHandler>,
    cancel: CancellationToken,
) {
    let role: ConnectionRole =
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, read_frame(&mut stream)).await {
            Ok(Ok(role)) => role,
            Ok(Err(err)) => {
                debug!("ipc client disconnected before role frame: {err}");
                return;
            }
            Err(_) => {
                debug!("ipc client timed out before role frame");
                return;
            }
        };
    match role {
        ConnectionRole::Rpc => serve_rpc(stream, handler, cancel).await,
        ConnectionRole::Events => serve_events(stream, handler, cancel).await,
        ConnectionRole::Shutdown => {
            let reply = handler
                .handle_command(DaemonCommand::ShutdownForUpdate)
                .await;
            let _ = write_frame(&mut stream, &reply).await;
        }
    }
}

async fn perform_handshake(
    stream: &mut TokioStream,
    handler: &Arc<dyn DaemonRequestHandler>,
) -> bool {
    let hs_frame =
        tokio::time::timeout(HANDSHAKE_TIMEOUT, read_frame::<_, DaemonCommand>(stream)).await;
    let Ok(Ok(DaemonCommand::Handshake(client_hs))) = hs_frame else {
        let err = DaemonResponse::Error {
            message: "handshake required".to_owned(),
            version_mismatch: None,
        };
        let _ = write_frame(stream, &err).await;
        return false;
    };
    let server_reply = handler
        .handle_command(DaemonCommand::Handshake(client_hs.clone()))
        .await;
    if let DaemonResponse::Handshake(server_hs) = &server_reply {
        if let Some(err) = validate_protocol(&client_hs, server_hs) {
            let _ = write_frame(stream, &err).await;
            return false;
        }
        return write_frame(stream, &server_reply).await.is_ok();
    }
    let _ = write_frame(stream, &server_reply).await;
    false
}

async fn serve_rpc(
    mut stream: TokioStream,
    handler: Arc<dyn DaemonRequestHandler>,
    cancel: CancellationToken,
) {
    if !perform_handshake(&mut stream, &handler).await {
        return;
    }
    loop {
        let cmd: DaemonCommand = tokio::select! {
            () = cancel.cancelled() => break,
            res = tokio::time::timeout(RPC_IDLE_TIMEOUT, read_frame(&mut stream)) => match res {
                Ok(Ok(cmd)) => cmd,
                Ok(Err(_)) | Err(_) => break,
            }
        };
        let response = handler.handle_command(cmd).await;
        if write_frame(&mut stream, &response).await.is_err() {
            break;
        }
    }
}

fn validate_protocol(
    client_hs: &DaemonHandshake,
    server_hs: &DaemonHandshake,
) -> Option<DaemonResponse> {
    if client_hs.protocol_version != server_hs.protocol_version {
        return Some(DaemonResponse::Error {
            message: format!(
                "protocol mismatch: client {:?}, daemon {:?}",
                client_hs.protocol_version, server_hs.protocol_version
            ),
            version_mismatch: Some((
                server_hs.daemon_version.clone(),
                client_hs.daemon_version.clone(),
            )),
        });
    }
    None
}

async fn serve_events(
    mut stream: TokioStream,
    handler: Arc<dyn DaemonRequestHandler>,
    cancel: CancellationToken,
) {
    if !perform_handshake(&mut stream, &handler).await {
        return;
    }
    let mut rx = handler.subscribe_events();
    loop {
        let event = tokio::select! {
            () = cancel.cancelled() => break,
            res = rx.recv() => match res {
                Ok(ev) => ev,
                Err(broadcast::error::RecvError::Lagged(_)) => DaemonEvent::ResyncRequired,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        };
        if write_frame(&mut stream, &event).await.is_err() {
            break;
        }
    }
}
