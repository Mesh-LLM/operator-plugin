use super::*;
use crate::control::host::{HostFuture, HostRuntime};
use mesh_llm_plugin::proto;
use serde_json::json;
use std::sync::{Arc, Mutex};

/// A host that answers `runtime_control.v1` from a script. The wire path under
/// test is Operator's, so the host is a stand-in: it records what Operator
/// asked for and answers with the snapshot the real host would.
#[derive(Clone, Default)]
struct FakeHost {
    requests: Arc<Mutex<Vec<proto::RuntimeControlRequest>>>,
}

impl FakeHost {
    fn requests(&self) -> Vec<proto::RuntimeControlRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl HostRuntime for FakeHost {
    fn request(&self, request: proto::RuntimeControlRequest) -> HostFuture<'_> {
        self.requests.lock().unwrap().push(request);
        Box::pin(async move {
            Ok(proto::RuntimeControlResponse {
                status: 200,
                body_json: r#"{"revision":3,"config_hash":"0000000000000000000000000000000000000000000000000000000000000000","config":{"version":1}}"#
                    .into(),
            })
        })
    }
}

#[tokio::test]
async fn same_owner_carries_configuration_over_operator_quic() -> Result<()> {
    let host = FakeHost::default();
    let server = bind_endpoint(new_key()?, ([127, 0, 0, 1], 0).into(), true).await?;
    let client = bind_endpoint(new_key()?, ([127, 0, 0, 1], 0).into(), false).await?;
    let target = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
    let owner = OwnerKeypair::generate();
    let trust = TrustStore::default();
    let listener = tokio::spawn(listener::serve(
        server.clone(),
        owner.clone(),
        listener::Trust::Fixed(trust.clone()),
        mesh::LocalMesh::new(host.clone()),
    ));

    let wrong_owner = OwnerKeypair::generate();
    assert!(
        call_remote(
            &client,
            target.clone(),
            &wrong_owner,
            &trust,
            &Request::GetConfig
        )
        .await
        .is_err()
    );
    assert!(
        host.requests().is_empty(),
        "an unauthenticated caller must not reach the host"
    );

    let reply = call_remote(&client, target, &owner, &trust, &Request::GetConfig).await;
    server.close().await;
    client.close().await;
    listener.await??;
    let reply = reply?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["revision"], 3);
    assert_eq!(reply.body["config"], json!({"version":1}));

    // The host answers only the plugin RPC lane: reading configuration is one
    // `read_config` operation, not a local HTTP request.
    let requests = host.requests();
    assert_eq!(requests.len(), 1);
    assert!(matches!(
        requests[0].operation,
        Some(proto::runtime_control_request::Operation::ReadConfig(_))
    ));
    Ok(())
}

#[test]
fn same_owner_certificate_is_checked_against_endpoint_expiry_and_revocation() -> Result<()> {
    let owner = OwnerKeypair::generate();
    let endpoint = new_key()?.public();
    let certificate = certificate(&owner, endpoint)?;
    let other_endpoint = new_key()?.public();
    let mut trust = TrustStore::default();
    assert!(verify_peer(&certificate, endpoint, &owner, &trust).is_ok());
    assert!(verify_peer(&certificate, other_endpoint, &owner, &trust).is_err());
    let expired = sign_node_ownership(
        &owner,
        endpoint.as_bytes(),
        now_ms()?.saturating_sub(60_000),
        None,
        None,
    )?;
    assert!(verify_peer(&expired, endpoint, &owner, &trust).is_err());
    trust.revoke_node_id(hex::encode(endpoint.as_bytes()), None);
    assert!(verify_peer(&certificate, endpoint, &owner, &trust).is_err());
    Ok(())
}

#[derive(Clone)]
struct ScriptedHost {
    delay: Duration,
    answer: serde_json::Value,
    calls: tokio::sync::mpsc::UnboundedSender<proto::RuntimeControlRequest>,
}

impl HostRuntime for ScriptedHost {
    fn request(&self, request: proto::RuntimeControlRequest) -> HostFuture<'_> {
        self.calls.send(request).unwrap();
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            Ok(proto::RuntimeControlResponse {
                status: 200,
                body_json: self.answer.to_string(),
            })
        })
    }
}

#[tokio::test]
async fn scan_uses_embedded_snapshot_without_a_follow_up_read() -> Result<()> {
    let (calls, mut received) = tokio::sync::mpsc::unbounded_channel();
    let host = mesh::LocalMesh::new(ScriptedHost {
        calls,
        delay: Duration::ZERO,
        answer: json!({"disposition":"executed","entries":[],"snapshot":{"revision":7,"config_hash":"00".repeat(32),"config":{"version":1}}}),
    });
    let reply = host.run(Request::ScanInventory).await?;
    let response = wire::Responder::Inventory.encode(12, new_key()?.public(), reply)?;
    let scan = response.response.unwrap().refresh_inventory.unwrap();
    assert_eq!(scan.snapshot.unwrap().revision, 7);
    assert!(matches!(
        received.try_recv()?.operation,
        Some(proto::runtime_control_request::Operation::ScanInventory(_))
    ));
    assert!(received.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn slow_apply_survives_the_read_deadline() -> Result<()> {
    let (calls, mut received) = tokio::sync::mpsc::unbounded_channel();
    let host = mesh::LocalMesh::new(ScriptedHost {
        calls,
        delay: Duration::from_millis(5100),
        answer: json!({"success":true,"current_revision":4,"config_hash":"00".repeat(32),"apply_mode":"live"}),
    });
    let server = bind_endpoint(new_key()?, ([127, 0, 0, 1], 0).into(), true).await?;
    let client = bind_endpoint(new_key()?, ([127, 0, 0, 1], 0).into(), false).await?;
    let target = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
    let owner = OwnerKeypair::generate();
    let trust = TrustStore::default();
    let listener = tokio::spawn(listener::serve(
        server.clone(),
        owner.clone(),
        listener::Trust::Fixed(trust.clone()),
        host,
    ));
    let reply = call_remote(
        &client,
        target,
        &owner,
        &trust,
        &Request::ApplyConfig {
            expected_revision: 3,
            input: wire::ApplyInput {
                config: json!({"version":1}),
                plugin_command_approvals: vec![],
            },
        },
    )
    .await;
    server.close().await;
    client.close().await;
    listener.await??;
    assert!(matches!(
        received.try_recv()?.operation,
        Some(proto::runtime_control_request::Operation::ApplyConfig(_))
    ));
    assert_eq!(reply?.body["current_revision"], 4);
    Ok(())
}

#[tokio::test]
async fn disconnect_cancels_initial_watch_snapshot() -> Result<()> {
    #[derive(Clone, Default)]
    struct BlockedHost {
        started: Arc<tokio::sync::Notify>,
        cancelled: Arc<tokio::sync::Notify>,
    }
    struct OnDrop(Arc<tokio::sync::Notify>);
    impl Drop for OnDrop {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    impl HostRuntime for BlockedHost {
        fn request(&self, _: proto::RuntimeControlRequest) -> HostFuture<'_> {
            Box::pin(async move {
                let _guard = OnDrop(self.cancelled.clone());
                self.started.notify_one();
                std::future::pending().await
            })
        }
    }
    let host = BlockedHost::default();
    let server = bind_endpoint(new_key()?, ([127, 0, 0, 1], 0).into(), true).await?;
    let client = bind_endpoint(new_key()?, ([127, 0, 0, 1], 0).into(), false).await?;
    let target = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
    let owner = OwnerKeypair::generate();
    let trust = TrustStore::default();
    let listener = tokio::spawn(listener::serve(
        server.clone(),
        owner.clone(),
        listener::Trust::Fixed(trust.clone()),
        mesh::LocalMesh::new(host.clone()),
    ));
    let (connection, mut send, _recv) =
        open_authenticated_stream(&client, target, &owner, &trust).await?;
    let frame = Request::Watch {
        include_snapshot: true,
    }
    .encode(55, client.id(), server.id())?;
    wire::write(&mut send, &frame, wire::MAX_MESSAGE).await?;
    tokio::time::timeout(Duration::from_secs(3), host.started.notified()).await?;
    connection.close(0u32.into(), b"leaving");
    tokio::time::timeout(Duration::from_secs(2), host.cancelled.notified()).await?;
    client.close().await;
    server.close().await;
    listener.await??;
    Ok(())
}

#[tokio::test]
async fn follow_renews_skips_duplicates_and_honors_revocation() -> Result<()> {
    use mesh_llm_identity::{save_keystore, save_trust_store};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone, Default)]
    struct Revisions(Arc<AtomicUsize>);
    impl HostRuntime for Revisions {
        fn request(&self, _: proto::RuntimeControlRequest) -> HostFuture<'_> {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let revision = if n < 2 { 3 } else { 4 };
                Ok(proto::RuntimeControlResponse {
                    status:200,
                    body_json:json!({"revision":revision,"config_hash":"00".repeat(32),"config":{"version":1}}).to_string(),
                })
            })
        }
    }

    let server = bind_endpoint(new_key()?, ([127, 0, 0, 1], 0).into(), true).await?;
    let owner = OwnerKeypair::generate();
    let dir = tempfile::tempdir()?;
    let trust_path = dir.path().join("trust.json");
    let target = Target {
        endpoint: format!("{}@{}", server.id(), server.bound_sockets()[0]),
        owner_key: dir.path().join("owner.json"),
        identity: dir.path().join("client.key"),
        trust_store: Some(trust_path.clone()),
    };
    save_keystore(&target.owner_key, &owner, None, false)?;
    save_node_key_bytes_to_path(&target.identity, &new_key()?.to_bytes())?;
    let mut trust = TrustStore::default();
    save_trust_store(&trust_path, &trust)?;
    let host = Revisions::default();
    let listener = tokio::spawn(listener::serve(
        server.clone(),
        owner,
        listener::Trust::Fixed(trust.clone()),
        mesh::LocalMesh::new(host.clone()),
    ));
    let mut seen = vec![];
    // Renew after each initial snapshot, before the listener's next poll.
    let result = tokio::time::timeout(
        Duration::from_secs(12),
        follow_with_renewal(target, Duration::ZERO, |snapshot| {
            seen.push(snapshot["revision"].as_u64().unwrap());
            if seen.last() == Some(&4) {
                trust.revoke_node_id(hex::encode(server.id().as_bytes()), None);
                save_trust_store(&trust_path, &trust)?;
            }
            Ok(())
        }),
    )
    .await;
    server.close().await;
    listener.await??;
    assert!(
        result?
            .unwrap_err()
            .to_string()
            .contains("does not belong to the same owner")
    );
    assert_eq!(seen, [3, 4]);
    assert_eq!(host.0.load(Ordering::SeqCst), 3);
    Ok(())
}

#[test]
fn config_files_saved_by_powershell_are_read() {
    let json = r#"{"config":{"version":1,"name":"é"}}"#;
    let utf16 = |mark: [u8; 2], bytes: fn(u16) -> [u8; 2]| -> Vec<u8> {
        mark.into_iter()
            .chain(json.encode_utf16().flat_map(bytes))
            .collect()
    };
    let with_mark = [b"\xef\xbb\xbf", json.as_bytes()].concat();
    for file in [
        json.as_bytes().to_vec(),
        with_mark,
        utf16([0xff, 0xfe], u16::to_le_bytes),
        utf16([0xfe, 0xff], u16::to_be_bytes),
    ] {
        assert_eq!(super::decode_text(&file).unwrap(), json);
    }
    assert!(super::decode_text(b"\xff\xfe{").is_err());
    assert!(super::decode_text(b"\xe9").is_err());
}
