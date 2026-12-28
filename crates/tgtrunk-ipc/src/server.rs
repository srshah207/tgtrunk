//! Tokio local-socket server serving RPC commands and dedicated push-event streams.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use interprocess::local_socket::tokio::Listener as TokioListener;
use interprocess::local_socket::tokio::Stream as TokioStream;
use interprocess::local_socket::traits::tokio::Listener as _;
use interprocess::local_socket::{GenericFilePath, ListenerOptions, Name, ToFsName};
use serde::{Deserialize, Serialize};
use tgtrunk_model::{
    DaemonCommand, DaemonEvent, DaemonHandshake, DaemonProtocolVersion, DaemonResponse,
    TgTrunkError,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::endpoint::IpcEndpoint;
use crate::framing::{read_frame, write_frame};

/// First frame sent on every connection so push events never interleave with RPC replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ConnectionRole {
    Rpc,
    Events,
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

#[cfg(unix)]
fn prepare_unix_socket_dir(endpoint: &IpcEndpoint) -> Result<(), TgTrunkError> {
    use std::os::unix::fs::PermissionsExt;
    let Some(path) = endpoint.unix_socket_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| TgTrunkError::Filesystem(err.to_string()))?;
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
        #[cfg(unix)]
        prepare_unix_socket_dir(&endpoint)?;

        let name = endpoint_to_name(&endpoint)?;
        let opts = ListenerOptions::new().name(name);
        #[cfg(unix)]
        let opts = {
            use interprocess::os::unix::local_socket::ListenerOptionsExt;
            opts.mode(0o600)
        };
        let listener = opts
            .create_tokio()
            .map_err(|err| TgTrunkError::DaemonUnavailable(format!("ipc bind failed: {err}")))?;

        Ok(Self {
            endpoint,
            listener,
            handler,
            cancel,
        })
    }

    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Runs the accept loop until `cancel` is triggered, then removes any Unix socket file.
    pub async fn run(self) -> Result<(), TgTrunkError> {
        loop {
            tokio::select! {
                () = self.cancel.cancelled() => break,
                accepted = self.listener.accept() => {
                    match accepted {
                        Ok(stream) => {
                            let handler = Arc::clone(&self.handler);
                            let cancel = self.cancel.child_token();
                            tokio::spawn(async move {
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
        #[cfg(unix)]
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
    let role: ConnectionRole = match read_frame(&mut stream).await {
        Ok(role) => role,
        Err(err) => {
            debug!("ipc client disconnected before role frame: {err}");
            return;
        }
    };
    match role {
        ConnectionRole::Rpc => serve_rpc(stream, handler, cancel).await,
        ConnectionRole::Events => serve_events(stream, handler, cancel).await,
    }
}

async fn serve_rpc(
    mut stream: TokioStream,
    handler: Arc<dyn DaemonRequestHandler>,
    cancel: CancellationToken,
) {
    let mut handshaked = false;
    loop {
        let cmd: DaemonCommand = tokio::select! {
            () = cancel.cancelled() => break,
            res = read_frame(&mut stream) => match res {
                Ok(cmd) => cmd,
                Err(_) => break,
            }
        };
        let response = match cmd {
            DaemonCommand::Handshake(client_hs) => {
                let server_reply = handler
                    .handle_command(DaemonCommand::Handshake(client_hs.clone()))
                    .await;
                if let DaemonResponse::Handshake(server_hs) = &server_reply {
                    if let Some(err) = validate_protocol(client_hs.protocol_version, server_hs) {
                        let _ = write_frame(&mut stream, &err).await;
                        break;
                    }
                    handshaked = true;
                }
                server_reply
            }
            other if !handshaked => DaemonResponse::Error {
                message: format!("handshake required before {other:?}"),
                version_mismatch: None,
            },
            other => handler.handle_command(other).await,
        };
        if write_frame(&mut stream, &response).await.is_err() {
            break;
        }
    }
}

fn validate_protocol(
    client_proto: DaemonProtocolVersion,
    server_hs: &DaemonHandshake,
) -> Option<DaemonResponse> {
    if client_proto != server_hs.protocol_version {
        return Some(DaemonResponse::Error {
            message: format!(
                "protocol mismatch: client {:?}, daemon {:?}",
                client_proto, server_hs.protocol_version
            ),
            version_mismatch: Some((
                server_hs.daemon_version.clone(),
                env!("CARGO_PKG_VERSION").to_owned(),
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
