use super::{ApplyInput, PluginApproval, PluginArguments, config, envelope, proto};
use crate::control::{CacheAction, ModelAction};
use anyhow::{Context, Result, bail, ensure};
use iroh::EndpointId;

#[derive(Debug)]
pub(in crate::control) struct TargetNodeMismatch;

impl std::fmt::Display for TargetNodeMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("request targets a different Operator endpoint")
    }
}

impl std::error::Error for TargetNodeMismatch {}

#[derive(Clone, Debug)]
pub(in crate::control) enum Request {
    GetConfig,
    NodeStatus,
    Watch {
        include_snapshot: bool,
    },
    ScanInventory,
    ModelIntent {
        intent: ModelAction,
    },
    KvCache {
        action: CacheAction,
    },
    ApplyConfig {
        expected_revision: u64,
        input: ApplyInput,
    },
}

impl Request {
    pub(in crate::control) fn encode(
        &self,
        id: u64,
        requester: EndpointId,
        target: EndpointId,
    ) -> Result<proto::OwnerControlEnvelope> {
        macro_rules! with_ids {
            ($name:ident $($fields:tt)*) => {
                Some(proto::$name {
                    requester_node_id: requester.as_bytes().to_vec(),
                    target_node_id: target.as_bytes().to_vec(),
                    $($fields)*
                })
            };
        }
        let mut request = proto::OwnerControlRequest {
            request_id: id,
            ..Default::default()
        };
        match self {
            Self::NodeStatus => request.node_status = with_ids!(OwnerControlGetConfigRequest),
            Self::GetConfig => request.get_config = with_ids!(OwnerControlGetConfigRequest),
            Self::Watch { include_snapshot } => {
                request.watch_config =
                    with_ids!(OwnerControlWatchConfigRequest include_snapshot: *include_snapshot);
            }
            Self::ScanInventory => {
                request.refresh_inventory = with_ids!(OwnerControlRefreshInventoryRequest)
            }
            Self::ApplyConfig {
                expected_revision,
                input,
            } => {
                request.apply_config = with_ids!(
                    OwnerControlApplyConfigRequest
                    expected_revision: *expected_revision,
                    config: Some(config::encode(input.config.clone())?),
                    plugin_command_approvals: input.plugin_command_approvals.iter().map(proto::OwnerControlPluginCommandApproval::from).collect()
                );
            }
            Self::KvCache { action } => {
                let (operation, target_bytes, model_identity) = cache_operation(action);
                request.kv_cache = with_ids!(OwnerControlKvCacheRequest operation: operation as i32, target_bytes, model_identity);
            }
            Self::ModelIntent { intent } => match intent {
                ModelAction::Load { model, profile } => {
                    request.load_model = with_ids!(OwnerControlLoadModelRequest model: Some(model_ref(Some(model), None)), profile: profile.clone());
                }
                ModelAction::Ensure { model, profile } => {
                    request.ensure_model = with_ids!(OwnerControlEnsureModelRequest model: Some(model_ref(Some(model), None)), profile: profile.clone());
                }
                ModelAction::Unload { model, instance_id } => {
                    request.unload_model = with_ids!(OwnerControlUnloadModelRequest model: Some(model_ref(model.as_deref(), instance_id.clone())));
                }
                ModelAction::Drain {
                    model,
                    instance_id,
                    drain_timeout_secs,
                } => {
                    request.drain_model = with_ids!(OwnerControlDrainModelRequest model: Some(model_ref(model.as_deref(), instance_id.clone())), drain_timeout_secs: *drain_timeout_secs);
                }
            },
        }
        Ok(proto::OwnerControlEnvelope {
            request: Some(request),
            ..envelope()
        })
    }

    pub(in crate::control) fn decode(
        request: proto::OwnerControlRequest,
        requester: EndpointId,
        target: EndpointId,
    ) -> Result<Self> {
        macro_rules! check_ids {
            ($v:ident) => {
                ensure!(
                    $v.requester_node_id == requester.as_bytes(),
                    "requester node does not match the authenticated endpoint"
                );
                ensure!($v.target_node_id == target.as_bytes(), TargetNodeMismatch);
            };
        }
        if let Some(status) = request.node_status {
            check_ids!(status);
            return Ok(Self::NodeStatus);
        }
        if let Some(get) = request.get_config {
            check_ids!(get);
            return Ok(Self::GetConfig);
        }
        if let Some(watch) = request.watch_config {
            check_ids!(watch);
            return Ok(Self::Watch {
                include_snapshot: watch.include_snapshot,
            });
        }
        if let Some(scan) = request.refresh_inventory {
            check_ids!(scan);
            return Ok(Self::ScanInventory);
        }
        if let Some(apply) = request.apply_config {
            check_ids!(apply);
            return Ok(Self::ApplyConfig {
                expected_revision: apply.expected_revision,
                input: ApplyInput {
                    config: config::decode(apply.config.context("missing configuration")?)?,
                    plugin_command_approvals: apply
                        .plugin_command_approvals
                        .into_iter()
                        .map(PluginApproval::from)
                        .collect(),
                },
            });
        }
        if let Some(cache) = request.kv_cache {
            check_ids!(cache);
            return Ok(Self::KvCache {
                action: decode_cache(cache)?,
            });
        }
        let intent = if let Some(load) = request.load_model {
            check_ids!(load);
            ModelAction::Load {
                model: load
                    .model
                    .context("missing load target")?
                    .canonical_model_ref,
                profile: load.profile,
            }
        } else if let Some(ensure) = request.ensure_model {
            check_ids!(ensure);
            ModelAction::Ensure {
                model: ensure
                    .model
                    .context("missing ensure target")?
                    .canonical_model_ref,
                profile: ensure.profile,
            }
        } else if let Some(unload) = request.unload_model {
            check_ids!(unload);
            let (model, instance_id) = decode_target(unload.model)?;
            ModelAction::Unload { model, instance_id }
        } else if let Some(drain) = request.drain_model {
            check_ids!(drain);
            let (model, instance_id) = decode_target(drain.model)?;
            ModelAction::Drain {
                model,
                instance_id,
                drain_timeout_secs: drain.drain_timeout_secs,
            }
        } else {
            bail!("unknown owner-control command");
        };
        Ok(Self::ModelIntent { intent })
    }
}

pub(super) fn model_ref(
    model: Option<&str>,
    instance_id: Option<String>,
) -> proto::OwnerControlModelRef {
    proto::OwnerControlModelRef {
        canonical_model_ref: model.unwrap_or_default().to_owned(),
        instance_id,
    }
}

fn decode_target(
    target: Option<proto::OwnerControlModelRef>,
) -> Result<(Option<String>, Option<String>)> {
    let target = target.context("missing unload or drain target")?;
    let model =
        (!target.canonical_model_ref.trim().is_empty()).then_some(target.canonical_model_ref);
    let instance = target.instance_id.filter(|id| !id.trim().is_empty());
    Ok((model, instance))
}

fn cache_operation(
    action: &CacheAction,
) -> (
    proto::OwnerControlKvCacheOperation,
    Option<u64>,
    Option<String>,
) {
    use proto::OwnerControlKvCacheOperation as Operation;
    match action {
        CacheAction::Status => (Operation::Status, None, None),
        CacheAction::Prune {
            target_bytes,
            model_identity,
        } => (Operation::Prune, *target_bytes, model_identity.clone()),
        CacheAction::Clear { model_identity } => (Operation::Clear, None, model_identity.clone()),
    }
}

fn decode_cache(cache: proto::OwnerControlKvCacheRequest) -> Result<CacheAction> {
    use proto::OwnerControlKvCacheOperation as Operation;
    match Operation::try_from(cache.operation)? {
        Operation::Status => {
            ensure!(
                cache.target_bytes.is_none() && cache.model_identity.is_none(),
                "cache status does not accept arguments"
            );
            Ok(CacheAction::Status)
        }
        Operation::Prune => Ok(CacheAction::Prune {
            target_bytes: cache.target_bytes,
            model_identity: cache.model_identity,
        }),
        Operation::Clear => {
            ensure!(
                cache.target_bytes.is_none(),
                "cache clear does not accept a target size"
            );
            Ok(CacheAction::Clear {
                model_identity: cache.model_identity,
            })
        }
        Operation::Unspecified => bail!("missing KV cache operation"),
    }
}

impl From<&PluginApproval> for proto::OwnerControlPluginCommandApproval {
    fn from(approval: &PluginApproval) -> Self {
        Self {
            plugin: approval.plugin.clone(),
            command: approval.command.clone(),
            invocation: approval.invocation.as_ref().map(|invocation| {
                proto::OwnerControlPluginArguments {
                    args: invocation.args.clone(),
                }
            }),
        }
    }
}

impl From<proto::OwnerControlPluginCommandApproval> for PluginApproval {
    fn from(approval: proto::OwnerControlPluginCommandApproval) -> Self {
        Self {
            plugin: approval.plugin,
            command: approval.command,
            invocation: approval.invocation.map(|invocation| PluginArguments {
                args: invocation.args,
            }),
        }
    }
}
