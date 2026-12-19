//! The requests the Operator pages make.
//!
//! A page is served by the Mesh console under `/api/plugins/*`, which the
//! listener already restricts to the local user, so a page reaches the node's
//! privileged operations through this plugin rather than a credential its
//! operator has to paste in. Remote owners never come through here: they
//! authenticate at the Operator listener.
//!
//! Both routes are declared as `LOCAL` HTTP bindings in the plugin manifest and
//! answer with the host's own JSON, so a page sees exactly what the retired
//! `/api/runtime/config` route returned.

use super::mesh;
use super::wire::{ApplyRequestBody, Request};
use mesh_llm_plugin::{JsonOperationFuture, PluginContext, PluginError};
use serde_json::{Value, json};

/// `GET /api/plugins/operator/http/config`: the snapshot the editor starts from.
pub(crate) fn read_config<'a, 'ctx>(
    context: &'a mut PluginContext<'ctx>,
) -> JsonOperationFuture<'a, Value> {
    Box::pin(async move {
        let reply = mesh::call(context, Request::GetConfig).await?;
        match reply.status {
            200 => Ok(reply.body),
            status => Err(PluginError::internal(format!(
                "the node did not return its configuration: {}",
                describe(status, &reply.body)
            ))),
        }
    })
}

/// `PUT /api/plugins/operator/http/config`: a revision-checked write.
///
/// Answers `{"status": <http-equivalent>, "body": <json>}` so a page can branch
/// on `409` (the revision moved) and `422` (validation failed) without the
/// plugin HTTP layer flattening every outcome into one status.
pub(crate) fn apply_config<'a, 'ctx>(
    args: Value,
    context: &'a mut PluginContext<'ctx>,
) -> JsonOperationFuture<'a, Value> {
    Box::pin(async move {
        let body: ApplyRequestBody = serde_json::from_value(args).map_err(|error| {
            PluginError::invalid_params(format!("invalid configuration apply body: {error}"))
        })?;
        let (expected_revision, input) = body.into_parts();
        let reply = mesh::call(
            context,
            Request::ApplyConfig {
                expected_revision,
                input,
            },
        )
        .await?;
        Ok(json!({ "status": reply.status, "body": reply.body }))
    })
}

fn describe(status: u16, body: &Value) -> String {
    let detail = body
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("no detail");
    format!("HTTP {status}: {detail}")
}
