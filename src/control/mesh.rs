//! Operator's view of the local node.
//!
//! Each operation forwarded to Mesh becomes one `runtime_control.v1` call, and the host's
//! answer becomes the reply the operator protocol carries. The translation
//! lives here once so the owner listener and the plugin's own pages cannot
//! drift apart: both call [`call`] and see the host's HTTP-equivalent status
//! and JSON body unchanged.

use super::CacheAction;
use super::host::HostRuntime;
use super::wire::{Reply, Request};
use anyhow::{Context, Result, bail, ensure};
use mesh_llm_plugin::{PluginContext, proto};
use serde_json::json;

/// The local node, reached only through the plugin RPC lane.
#[derive(Clone)]
pub(super) struct LocalMesh<H> {
    host: H,
}

impl<H: HostRuntime> LocalMesh<H> {
    pub(super) fn new(host: H) -> Self {
        Self { host }
    }

    pub(super) async fn run(&self, request: Request) -> Result<Reply> {
        let response = self.host.request(runtime_control(&request)?).await?;
        reply(response)
    }

    pub(super) async fn snapshot(&self) -> Result<serde_json::Value> {
        let reply = self.run(Request::GetConfig).await?;
        ensure!(
            reply.status == 200,
            "could not read local configuration snapshot"
        );
        Ok(reply.body)
    }
}

/// Run one operation from the plugin's own page routes, which already hold a
/// context for the duration of the call.
pub(super) async fn call(context: &mut PluginContext<'_>, request: Request) -> Result<Reply> {
    reply(
        context
            .request_runtime_control(runtime_control(&request)?)
            .await?,
    )
}

fn runtime_control(request: &Request) -> Result<proto::RuntimeControlRequest> {
    use proto::runtime_control_request::Operation;
    let operation = match request {
        Request::NodeStatus => Operation::NodeStatus(proto::ReadNodeStatusRequest {}),
        Request::GetConfig => Operation::ReadConfig(proto::ReadRuntimeConfigRequest {}),
        Request::Watch { .. } => bail!("watch must be dispatched by Operator"),
        Request::ScanInventory => Operation::ScanInventory(proto::ScanModelInventoryRequest {}),
        Request::ApplyConfig {
            expected_revision,
            input,
        } => Operation::ApplyConfig(proto::ApplyRuntimeConfigRequest {
            config_json: serde_json::to_string(&input.config)?,
            expected_revision: *expected_revision,
            plugin_command_approvals_json: serde_json::to_string(&input.plugin_command_approvals)?,
        }),
        Request::ModelIntent { intent } => {
            Operation::ModelIntent(proto::SubmitModelIntentRequest {
                intent_json: serde_json::to_string(intent)?,
            })
        }
        Request::KvCache { action } => {
            let (operation, params_json) = kv_cache(action);
            Operation::KvCache(proto::KvCacheControlRequest {
                operation: operation as i32,
                params_json,
            })
        }
    };
    Ok(proto::RuntimeControlRequest {
        operation: Some(operation),
    })
}

fn kv_cache(action: &CacheAction) -> (proto::kv_cache_control_request::Operation, String) {
    use proto::kv_cache_control_request::Operation;
    match action {
        CacheAction::Status => (Operation::KvCacheOperationStatus, String::new()),
        CacheAction::Prune {
            target_bytes,
            model_identity,
        } => (
            Operation::KvCacheOperationPrune,
            json!({ "target_bytes": target_bytes, "model_identity": model_identity }).to_string(),
        ),
        CacheAction::Clear { model_identity } => (
            Operation::KvCacheOperationClear,
            json!({ "model_identity": model_identity }).to_string(),
        ),
    }
}

fn reply(response: proto::RuntimeControlResponse) -> Result<Reply> {
    let body = serde_json::from_str(&response.body_json)
        .context("the MeshLLM host did not return a JSON runtime control body")?;
    Ok(Reply {
        status: u16::try_from(response.status).unwrap_or(500),
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::super::ModelAction;
    use super::super::wire::{ApplyInput, PluginApproval, PluginArguments};
    use super::*;
    use mesh_llm_plugin::proto::runtime_control_request::Operation;

    fn operation(request: &Request) -> Operation {
        runtime_control(request)
            .expect("translated")
            .operation
            .expect("one operation")
    }

    fn json_of(payload: &str) -> serde_json::Value {
        serde_json::from_str(payload).expect("JSON payload")
    }

    #[test]
    fn reading_configuration_is_one_read_config_operation() {
        assert!(matches!(
            operation(&Request::GetConfig),
            Operation::ReadConfig(_)
        ));
        assert!(matches!(
            operation(&Request::ScanInventory),
            Operation::ScanInventory(_)
        ));
    }

    #[test]
    fn applying_configuration_carries_the_revision_config_and_approvals() {
        let request = Request::ApplyConfig {
            expected_revision: 7,
            input: ApplyInput {
                config: json!({ "version": 1 }),
                plugin_command_approvals: vec![PluginApproval {
                    plugin: "operator".into(),
                    command: "/usr/local/bin/operator".into(),
                    invocation: Some(PluginArguments {
                        args: vec!["--admin-bind".into(), "0.0.0.0:7447".into()],
                    }),
                }],
            },
        };
        let Operation::ApplyConfig(apply) = operation(&request) else {
            panic!("an apply is one apply_config operation");
        };
        assert_eq!(apply.expected_revision, 7);
        assert_eq!(json_of(&apply.config_json), json!({ "version": 1 }));
        assert_eq!(
            json_of(&apply.plugin_command_approvals_json),
            json!([{
                "plugin": "operator",
                "command": "/usr/local/bin/operator",
                "invocation": { "args": ["--admin-bind", "0.0.0.0:7447"] },
            }])
        );
    }

    #[test]
    fn a_model_intent_is_the_operator_action_verbatim() {
        let request = Request::ModelIntent {
            intent: ModelAction::Drain {
                model: Some("org/model".into()),
                instance_id: None,
                drain_timeout_secs: Some(30),
            },
        };
        let Operation::ModelIntent(intent) = operation(&request) else {
            panic!("a model intent is one model_intent operation");
        };
        assert_eq!(
            json_of(&intent.intent_json),
            json!({
                "action": "drain",
                "model": "org/model",
                "instance_id": null,
                "drain_timeout_secs": 30,
            })
        );
    }

    #[test]
    fn cache_operations_carry_only_their_own_parameters() {
        use proto::kv_cache_control_request::Operation as Cache;

        let Operation::KvCache(status) = operation(&Request::KvCache {
            action: CacheAction::Status,
        }) else {
            panic!("status is one kv_cache operation");
        };
        assert_eq!(status.operation, Cache::KvCacheOperationStatus as i32);
        assert!(status.params_json.is_empty());

        let Operation::KvCache(prune) = operation(&Request::KvCache {
            action: CacheAction::Prune {
                target_bytes: Some(4096),
                model_identity: Some("org/model".into()),
            },
        }) else {
            panic!("prune is one kv_cache operation");
        };
        assert_eq!(prune.operation, Cache::KvCacheOperationPrune as i32);
        assert_eq!(
            json_of(&prune.params_json),
            json!({ "target_bytes": 4096, "model_identity": "org/model" })
        );

        let Operation::KvCache(clear) = operation(&Request::KvCache {
            action: CacheAction::Clear {
                model_identity: None,
            },
        }) else {
            panic!("clear is one kv_cache operation");
        };
        assert_eq!(clear.operation, Cache::KvCacheOperationClear as i32);
        assert_eq!(
            json_of(&clear.params_json),
            json!({ "model_identity": null })
        );
    }

    #[test]
    fn a_watch_stream_is_answered_by_operator_not_by_the_host() {
        assert!(
            runtime_control(&Request::Watch {
                include_snapshot: true
            })
            .is_err()
        );
    }
}
