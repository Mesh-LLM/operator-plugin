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
    endpoint::{Incoming, SendStream},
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
        let connection = tokio::time::timeout(CONNECTION_TIMEOUT, async {
            Ok::<_, anyhow::Error>(incoming.accept()?.await?)
        })
        .await
        .context("Operator connection timed out")??;
        let handshake = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            let (mut send, mut recv) = connection.accept_bi().await?;
            let trust = self.trust.load().await?;
            let certificate_in = authenticate(&connection, &mut recv, &self.owner, &trust).await?;
            wire::write(
                &mut send,
                &wire::encode_certificate(certificate(&self.owner, self.id)?)?,
                wire::MAX_CERTIFICATE,
            )
            .await?;
            Ok::<_, anyhow::Error>((send, recv, certificate_in))
        })
        .await;
        let handshake = match handshake {
            Ok(inner) => inner.context("Operator authentication failed"),
            Err(_) => Err(anyhow::anyhow!("Operator authentication timed out")),
        };
        let (mut send, mut recv, peer) = match handshake {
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
        super::verify_peer(&peer, remote, &self.owner, &self.trust.load().await?)?;
        match Request::decode(request, remote, self.id) {
            Ok(Request::Watch { include_snapshot }) => {
                // Keep reading the peer even during a slow initial snapshot or refresh.
                tokio::select! {
                    inbound = recv.read_chunk(1) => {
                        ensure!(inbound?.is_none(), "unexpected data on owner-control watch");
                        Ok(())
                    }
                    result = self.watch(id, include_snapshot, &mut send, remote, &peer) => result,
                }
            }
            Ok(request) => {
                let response = self.dispatch(id, remote, request).await;
                super::verify_peer(&peer, remote, &self.owner, &self.trust.load().await?)?;
                finish(&mut send, &response).await.inspect_err(|error| {
                    tracing::warn!(target: "operator::listener", %remote, request_id = id, %error,
                        "Operator could not deliver a completed response");
                })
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
            Request::ApplyConfig { .. } => super::APPLY_TIMEOUT,
            Request::ScanInventory | Request::KvCache { .. } => Duration::from_secs(35),
            _ => Duration::from_secs(5),
        };
        let operation = request_label(&request);
        tracing::info!(target:"operator::listener", %remote, request_id=id, operation, "Operator received authenticated request");
        let unavailable = wire::encode_error(
            Some(id),
            proto::OwnerControlErrorCode::ControlUnavailable,
            if matches!(request, Request::ApplyConfig { .. }) {
                "Apply outcome unknown. Read the current configuration and revision before retrying."
            } else {
                "the local MeshLLM host did not answer the runtime control request"
            },
            None,
        );
        // Arm the absolute deadline before reserving. An abandoned reservation
        // still expires, but cannot expire inside the dispatch window.
        let until = tokio::time::Instant::now() + deadline;
        let reservation = matches!(request, Request::ModelIntent { .. }).then(|| {
            self.lifecycle.reserve_with_fallback(
                remote,
                id,
                unavailable.clone(),
                deadline + RESPONSE_WRITE_TIMEOUT,
            )
        });
        let leader = match reservation {
            Some(OwnerLifecycleResponseReservation::Ready(response)) => return response,
            Some(OwnerLifecycleResponseReservation::Follower(follower)) => {
                return tokio::time::timeout_at(until, follower.wait())
                    .await
                    .unwrap_or(unavailable);
            }
            Some(OwnerLifecycleResponseReservation::Leader(leader)) => Some(leader),
            None => None,
        };
        if tokio::time::Instant::now() >= until {
            return unavailable;
        }
        let response = match tokio::time::timeout_at(until, self.reply(id, remote, request)).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                tracing::warn!(target:"operator::listener", %remote, request_id=id, operation, %error, "Operator could not call its local Mesh instance");
                unavailable
            }
            Err(_) => {
                tracing::warn!(target:"operator::listener", %remote, request_id=id, operation, "Operator host request timed out");
                unavailable
            }
        };
        if let Some(leader) = leader {
            leader.publish(response.clone());
        }
        response
    }

    async fn reply(
        &self,
        id: u64,
        remote: EndpointId,
        request: Request,
    ) -> Result<proto::OwnerControlEnvelope> {
        let responder = wire::Responder::for_request(&request)?;
        let operation = request_label(&request);
        let reply = self.host.run(request).await?;
        tracing::info!(
            target: "operator::listener",
            %remote,
            request_id = id,
            operation,
            status = reply.status,
            "Operator served a host operation"
        );
        responder.encode(id, self.id, reply)
    }

    async fn watch(
        &self,
        id: u64,
        include_snapshot: bool,
        send: &mut SendStream,
        remote: EndpointId,
        peer: &mesh_llm_identity::SignedNodeOwnership,
    ) -> Result<()> {
        let mut revision = None;
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            super::verify_peer(peer, remote, &self.owner, &self.trust.load().await?)?;
            let snapshot = tokio::time::timeout(Duration::from_secs(5), self.host.snapshot())
                .await
                .context("Operator watch snapshot timed out")??;
            super::verify_peer(peer, remote, &self.owner, &self.trust.load().await?)?;
            let current = snapshot["revision"]
                .as_u64()
                .context("missing configuration revision")?;
            if revision != Some(current) {
                let update = revision.is_some();
                let body = (update || include_snapshot).then_some(snapshot);
                let frame = wire::encode_watch(id, self.id, body, update)?;
                if let std::borrow::Cow::Owned(error) = bounded_reply(&frame) {
                    return finish(send, &error).await;
                }
                write_response(send, &frame).await?;
                tracing::info!(target:"operator::listener", %remote, request_id=id, operation="watch_config", revision=current);
                revision = Some(current);
            }
        }
    }
}

/// A stable name for the operation a connection asked for, for the listener log.
fn request_label(request: &Request) -> &'static str {
    match request {
        Request::NodeStatus => "node_status",
        Request::GetConfig | Request::Watch { .. } => "read_config",
        Request::ApplyConfig { .. } => "apply_config",
        Request::ScanInventory => "scan_inventory",
        Request::ModelIntent { .. } => "model_intent",
        Request::KvCache { .. } => "kv_cache",
    }
}

fn bounded_reply(
    frame: &proto::OwnerControlEnvelope,
) -> std::borrow::Cow<'_, proto::OwnerControlEnvelope> {
    use prost::Message;
    if frame.encoded_len() <= wire::MAX_MESSAGE {
        return std::borrow::Cow::Borrowed(frame);
    }
    let id = frame
        .response
        .as_ref()
        .map(|r| r.request_id)
        .or_else(|| frame.error.as_ref().and_then(|e| e.request_id));
    std::borrow::Cow::Owned(wire::encode_error(
        id,
        proto::OwnerControlErrorCode::ControlUnavailable,
        "response exceeds the Operator frame limit",
        None,
    ))
}

async fn write_response(send: &mut SendStream, frame: &proto::OwnerControlEnvelope) -> Result<()> {
    let outgoing = bounded_reply(frame);
    tokio::time::timeout(
        RESPONSE_WRITE_TIMEOUT,
        wire::write(send, &outgoing, wire::MAX_MESSAGE),
    )
    .await
    .context("owner-control response write timed out")?
}

async fn finish(send: &mut SendStream, frame: &proto::OwnerControlEnvelope) -> Result<()> {
    write_response(send, frame).await?;
    send.finish()?;
    let stopped = tokio::time::timeout(RESPONSE_WRITE_TIMEOUT, send.stopped())
        .await
        .context("owner-control response completion timed out")??;
    ensure!(stopped.is_none(), "peer stopped receiving the response");
    Ok(())
}

#[test]
fn oversize_error_including_envelope_is_replaced_with_correlated_failure() {
    use prost::Message;
    let frame = wire::encode_error(
        Some(37),
        proto::OwnerControlErrorCode::BadRequest,
        &"x".repeat(wire::MAX_MESSAGE),
        None,
    );
    assert!(frame.encoded_len() > wire::MAX_MESSAGE);
    let outgoing = bounded_reply(&frame);
    assert!(outgoing.encoded_len() < wire::MAX_MESSAGE);
    let error = outgoing.error.as_ref().unwrap();
    assert_eq!(error.request_id, Some(37));
    assert_eq!(
        error.code,
        proto::OwnerControlErrorCode::ControlUnavailable as i32
    );
}
