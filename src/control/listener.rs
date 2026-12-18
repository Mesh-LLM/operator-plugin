use super::{
    CONNECTION_TIMEOUT, HANDSHAKE_TIMEOUT, REQUEST_READ_TIMEOUT, RESPONSE_WRITE_TIMEOUT,
    authenticate, certificate,
    host::HostRuntime,
    lifecycle_cache::{OwnerLifecycleResponseCache, OwnerLifecycleResponseReservation},
    mesh::LocalMesh,
    wire::{self, Request, proto},
};
use anyhow::{Context, Result, ensure};
use iroh::{
    Endpoint, EndpointId,
    endpoint::{Incoming, RecvStream, SendStream},
};
use mesh_llm_identity::{OwnerKeypair, TrustStore, load_trust_store};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{sync::Semaphore, task::JoinSet};

pub(super) enum Trust {
    File(PathBuf),
    #[cfg(test)]
    Fixed(TrustStore),
}

impl Trust {
    async fn load(&self) -> Result<TrustStore> {
        match self {
            Self::File(path) => {
                let path = path.clone();
                Ok(tokio::task::spawn_blocking(move || load_trust_store(&path)).await??)
            }
            #[cfg(test)]
            Self::Fixed(store) => Ok(store.clone()),
        }
    }
}

struct Listener<H: HostRuntime> {
    id: EndpointId,
    owner: OwnerKeypair,
    trust: Trust,
    host: LocalMesh<H>,
    lifecycle: OwnerLifecycleResponseCache,
}

pub(super) async fn serve<H: HostRuntime>(
    endpoint: Endpoint,
    owner: OwnerKeypair,
    trust: Trust,
    host: LocalMesh<H>,
) -> Result<()> {
    let permits = Arc::new(Semaphore::new(32));
    let listener = Arc::new(Listener {
        id: endpoint.id(),
        owner,
        trust,
        host,
        lifecycle: Default::default(),
    });
    let mut workers = JoinSet::new();
    loop {
        tokio::select! {
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else { return Ok(()); };
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    tracing::info!(
                        target: "operator::listener",
                        "Operator listener refused a connection: at the concurrent-request limit"
                    );
                    incoming.refuse();
                    continue;
                };
                let listener = listener.clone();
                workers.spawn(async move {
                    let _permit = permit;
                    if let Err(error) = listener.handle(incoming).await {
                        tracing::debug!(%error, "Operator request ended");
                    }
                });
            }
            _ = workers.join_next(), if !workers.is_empty() => {}
        }
    }
}

impl<H: HostRuntime> Listener<H> {
    async fn handle(&self, incoming: Incoming) -> Result<()> {
        match self.handle_inner(incoming).await {
            Ok(()) => Ok(()),
            Err(error) => {
                tracing::info!(
                    target: "operator::listener",
                    %error,
                    "Operator listener connection ended without a served request"
                );
                Err(error)
            }
        }
    }

    async fn handle_inner(&self, incoming: Incoming) -> Result<()> {
        let connection = tokio::time::timeout(CONNECTION_TIMEOUT, async {
            Ok::<_, anyhow::Error>(incoming.accept()?.await?)
        })
        .await
        .context("Operator connection timed out")??;
        let handshake = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            let (mut send, mut recv) = connection.accept_bi().await?;
            let trust = self.trust.load().await?;
            authenticate(&connection, &mut recv, &self.owner, &trust).await?;
            wire::write(
                &mut send,
                &wire::encode_certificate(certificate(&self.owner, self.id)?)?,
                wire::MAX_CERTIFICATE,
            )
            .await?;
            Ok::<_, anyhow::Error>((send, recv))
        })
        .await;
        let handshake = match handshake {
            Ok(inner) => inner.context("Operator authentication failed"),
            Err(_) => Err(anyhow::anyhow!("Operator authentication timed out")),
        };
        let (mut send, mut recv) = match handshake {
            Ok(pair) => pair,
            Err(error) => {
                tracing::info!(
                    target: "operator::listener",
                    remote = %connection.remote_id(),
                    %error,
                    "Operator listener rejected a connection before authentication completed"
                );
                return Err(error);
            }
        };
        tracing::info!(
            target: "operator::listener",
            remote = %connection.remote_id(),
            "Operator listener accepted an authenticated connection"
        );
        let frame = tokio::time::timeout(
            REQUEST_READ_TIMEOUT,
            wire::read(&mut recv, wire::MAX_MESSAGE),
        )
        .await
        .context("owner-control request read timed out")??;
        let request = frame
            .request
            .context("expected an authenticated owner-control request")?;
        let id = request.request_id;
        let remote = connection.remote_id();
        match Request::decode(request, remote, self.id) {
            Ok(Request::Watch { include_snapshot }) => {
                self.watch(id, include_snapshot, &mut send, &mut recv).await
            }
            Ok(request) => {
                let response = self.dispatch(id, remote, request).await;
                finish(&mut send, &response).await
            }
            Err(error) => {
                tracing::info!(
                    target: "operator::listener",
                    remote = %remote,
                    %error,
                    "Operator listener rejected a request"
                );
                let code = if error.is::<wire::TargetNodeMismatch>() {
                    proto::OwnerControlErrorCode::TargetNodeMismatch
                } else {
                    proto::OwnerControlErrorCode::BadRequest
                };
                let response = wire::encode_error(Some(id), code, &error.to_string(), None);
                finish(&mut send, &response).await
            }
        }
    }

    async fn dispatch(
        &self,
        id: u64,
        remote: EndpointId,
        request: Request,
    ) -> proto::OwnerControlEnvelope {
        let deadline = match &request {
            Request::ScanInventory | Request::KvCache { .. } => Duration::from_secs(30),
            _ => Duration::from_secs(5),
        };
        let unavailable = wire::encode_error(
            Some(id),
            proto::OwnerControlErrorCode::ControlUnavailable,
            "the local MeshLLM host did not answer the runtime control request",
            None,
        );
        let reservation = matches!(request, Request::ModelIntent { .. }).then(|| {
            self.lifecycle
                .reserve_with_fallback(remote, id, unavailable.clone(), deadline)
        });
        let leader = match reservation {
            Some(OwnerLifecycleResponseReservation::Ready(response)) => return response,
            Some(OwnerLifecycleResponseReservation::Follower(follower)) => {
                return tokio::time::timeout(deadline, follower.wait())
                    .await
                    .unwrap_or(unavailable);
            }
            Some(OwnerLifecycleResponseReservation::Leader(leader)) => Some(leader),
            None => None,
        };
        let response = match tokio::time::timeout(deadline, self.reply(id, request)).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                tracing::debug!(%error, "Operator could not call its local Mesh instance");
                unavailable
            }
            Err(_) => unavailable,
        };
        if let Some(leader) = leader {
            leader.publish(response.clone());
        }
        response
    }

    async fn reply(&self, id: u64, request: Request) -> Result<proto::OwnerControlEnvelope> {
        let responder = wire::Responder::for_request(&request)?;
        let operation = request_label(&request);
        let mut reply = self.host.run(request).await?;
        tracing::info!(
            target: "operator::listener",
            request_id = id,
            operation,
            status = reply.status,
            "Operator served a host operation"
        );
        if matches!(responder, wire::Responder::Inventory) && (200..300).contains(&reply.status) {
            reply.body["snapshot"] = self.host.snapshot().await?;
        }
        responder.encode(id, self.id, reply)
    }

    async fn watch(
        &self,
        id: u64,
        include_snapshot: bool,
        send: &mut SendStream,
        recv: &mut RecvStream,
    ) -> Result<()> {
        let snapshot = self.host.snapshot().await?;
        let mut revision = snapshot["revision"]
            .as_u64()
            .context("missing configuration revision")?;
        write_response(
            send,
            &wire::encode_watch(id, self.id, include_snapshot.then_some(snapshot), false)?,
        )
        .await?;
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await;
        loop {
            tokio::select! {
                inbound = recv.read_chunk(1) => {
                    ensure!(inbound?.is_none(), "unexpected data on owner-control watch");
                    return Ok(());
                }
                _ = interval.tick() => {
                    let snapshot = self.host.snapshot().await?;
                    let current = snapshot["revision"].as_u64().context("missing configuration revision")?;
                    if current != revision {
                        write_response(send, &wire::encode_watch(id, self.id, Some(snapshot), true)?).await?;
                        revision = current;
                    }
                }
            }
        }
    }
}

/// A stable name for the operation a connection asked for, for the listener log.
fn request_label(request: &Request) -> &'static str {
    match request {
        Request::GetConfig | Request::Watch { .. } => "read_config",
        Request::ApplyConfig { .. } => "apply_config",
        Request::ScanInventory => "scan_inventory",
        Request::ModelIntent { .. } => "model_intent",
        Request::KvCache { .. } => "kv_cache",
    }
}

async fn write_response(send: &mut SendStream, frame: &proto::OwnerControlEnvelope) -> Result<()> {
    tokio::time::timeout(
        RESPONSE_WRITE_TIMEOUT,
        wire::write(send, frame, wire::MAX_MESSAGE),
    )
    .await
    .context("owner-control response write timed out")?
}

async fn finish(send: &mut SendStream, frame: &proto::OwnerControlEnvelope) -> Result<()> {
    write_response(send, frame).await?;
    send.finish()?;
    tokio::time::timeout(RESPONSE_WRITE_TIMEOUT, send.stopped())
        .await
        .context("owner-control response completion timed out")??;
    Ok(())
}
