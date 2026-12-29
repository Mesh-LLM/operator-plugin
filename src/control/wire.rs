mod config;
mod request;
mod response;
mod validation;

use anyhow::{Context, Result, ensure};
use iroh::endpoint::{RecvStream, SendStream};
use mesh_llm_identity::{NodeOwnershipClaim, SignedNodeOwnership};
use prost::Message as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use validation::ValidateControlFrame as _;

pub(super) mod proto {
    include!(concat!(env!("OUT_DIR"), "/meshllm.node.v1.rs"));
}

pub(super) const MAX_CERTIFICATE: usize = 64 * 1024;
pub(super) const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const NODE_PROTOCOL_GENERATION: u32 = 1;

pub(super) use request::{Request, TargetNodeMismatch};
pub(super) use response::{
    Reply, Responder, decode_reply, decode_watch, encode_error, encode_watch,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApplyInput {
    pub(super) config: Value,
    #[serde(default)]
    pub(super) plugin_command_approvals: Vec<PluginApproval>,
}

/// The body a page sends to apply configuration: the same JSON object the
/// retired `PUT /api/runtime/config` route took, so the editor keeps one shape
/// for its writes.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApplyRequestBody {
    expected_revision: u64,
    config: Value,
    #[serde(default)]
    plugin_command_approvals: Vec<PluginApproval>,
}

impl ApplyRequestBody {
    pub(super) fn into_parts(self) -> (u64, ApplyInput) {
        (
            self.expected_revision,
            ApplyInput {
                config: self.config,
                plugin_command_approvals: self.plugin_command_approvals,
            },
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PluginApproval {
    pub(super) plugin: String,
    pub(super) command: String,
    pub(super) invocation: Option<PluginArguments>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PluginArguments {
    pub(super) args: Vec<String>,
}

fn envelope() -> proto::OwnerControlEnvelope {
    proto::OwnerControlEnvelope {
        r#gen: NODE_PROTOCOL_GENERATION,
        ..Default::default()
    }
}

pub(super) fn encode_certificate(
    certificate: SignedNodeOwnership,
) -> Result<proto::OwnerControlEnvelope> {
    let claim = certificate.claim;
    Ok(proto::OwnerControlEnvelope {
        handshake: Some(proto::OwnerControlHandshake {
            ownership: Some(proto::SignedNodeOwnership {
                version: claim.version,
                cert_id: claim.cert_id,
                owner_id: claim.owner_id,
                owner_sign_public_key: hex::decode(claim.owner_sign_public_key)?,
                node_endpoint_id: hex::decode(claim.node_endpoint_id)?,
                issued_at_unix_ms: claim.issued_at_unix_ms,
                expires_at_unix_ms: claim.expires_at_unix_ms,
                node_label: claim.node_label,
                hostname_hint: claim.hostname_hint,
                signature: hex::decode(certificate.signature)?,
            }),
        }),
        ..envelope()
    })
}

pub(super) fn decode_certificate(
    frame: proto::OwnerControlEnvelope,
) -> Result<SignedNodeOwnership> {
    let certificate = frame
        .handshake
        .and_then(|handshake| handshake.ownership)
        .context("expected a signed owner-control handshake")?;
    Ok(SignedNodeOwnership {
        claim: NodeOwnershipClaim {
            version: certificate.version,
            cert_id: certificate.cert_id,
            owner_id: certificate.owner_id,
            owner_sign_public_key: hex::encode(certificate.owner_sign_public_key),
            node_endpoint_id: hex::encode(certificate.node_endpoint_id),
            issued_at_unix_ms: certificate.issued_at_unix_ms,
            expires_at_unix_ms: certificate.expires_at_unix_ms,
            node_label: certificate.node_label,
            hostname_hint: certificate.hostname_hint,
        },
        signature: hex::encode(certificate.signature),
    })
}

pub(super) async fn read(
    recv: &mut RecvStream,
    limit: usize,
) -> Result<proto::OwnerControlEnvelope> {
    let mut size = [0; 4];
    recv.read_exact(&mut size).await?;
    let size = u32::from_be_bytes(size) as usize;
    ensure!(size <= limit, "owner-control frame exceeds {limit} bytes");
    let mut payload = vec![0; size];
    recv.read_exact(&mut payload).await?;
    let frame = proto::OwnerControlEnvelope::decode(payload.as_slice())?;
    frame.validate_frame()?;
    Ok(frame)
}

pub(super) async fn write(
    send: &mut SendStream,
    frame: &proto::OwnerControlEnvelope,
    limit: usize,
) -> Result<()> {
    frame.validate_frame()?;
    let size = frame.encoded_len();
    ensure!(size <= limit, "owner-control frame exceeds {limit} bytes");
    send.write_all(&u32::try_from(size)?.to_be_bytes()).await?;
    send.write_all(&frame.encode_to_vec()).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
