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
