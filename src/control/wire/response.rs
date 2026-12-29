use super::{Request, config, envelope, proto, request::model_ref};
use crate::control::{CacheAction, ModelAction};
use anyhow::{Context, Result, bail, ensure};
use iroh::EndpointId;
use serde_json::{Value, json};

pub(in crate::control) struct Reply {
    pub(in crate::control) status: u16,
    pub(in crate::control) body: Value,
}

pub(in crate::control) enum Responder {
    Config,
    Apply,
    Inventory,
    NodeStatus,
    Load(proto::OwnerControlModelRef),
    Ensure(proto::OwnerControlModelRef),
    Unload(proto::OwnerControlModelRef),
    Drain(proto::OwnerControlModelRef),
    Cache,
}

impl Responder {
    pub(in crate::control) fn for_request(request: &Request) -> Result<Self> {
        Ok(match request {
            Request::GetConfig => Self::Config,
            Request::NodeStatus => Self::NodeStatus,
            Request::ApplyConfig { .. } => Self::Apply,
            Request::ScanInventory => Self::Inventory,
            Request::KvCache { .. } => Self::Cache,
            Request::Watch { .. } => bail!("watch uses streaming responses"),
            Request::ModelIntent { intent } => match intent {
                ModelAction::Load { model, .. } => Self::Load(model_ref(Some(model), None)),
                ModelAction::Ensure { model, .. } => Self::Ensure(model_ref(Some(model), None)),
                ModelAction::Unload { model, instance_id } => {
                    Self::Unload(model_ref(model.as_deref(), instance_id.clone()))
                }
                ModelAction::Drain {
                    model, instance_id, ..
                } => Self::Drain(model_ref(model.as_deref(), instance_id.clone())),
            },
        })
    }

    pub(in crate::control) fn encode(
        self,
        id: u64,
        endpoint: EndpointId,
        reply: Reply,
    ) -> Result<proto::OwnerControlEnvelope> {
        let mut response = proto::OwnerControlResponse {
            request_id: id,
            ..Default::default()
        };
        let body = reply.body;
        if !(200..300).contains(&reply.status)
            && !(matches!(self, Self::Apply) && body.get("config_hash").is_some())
        {
            return Ok(encode_error(
                Some(id),
                error_code(reply.status, &self),
                body["error"]
                    .as_str()
                    .unwrap_or("local Mesh request failed"),
                body["current_revision"].as_u64(),
            ));
        }
        macro_rules! accepted {
            ($name:ident, $target:expr) => {
                Some(proto::$name {
                    intent_id: text(&body, "intent_id")?,
                    accepted_state: text(&body, "accepted_state")?,
                    target: Some($target),
                })
            };
        }
        match self {
            Self::NodeStatus => {
                response.node_status = Some(proto::OperatorNodeStatus {
                    endpoint_id: endpoint.as_bytes().to_vec(),
                    sample_json: serde_json::to_string(&body)?,
                });
            }
            Self::Config => {
                response.get_config = Some(proto::OwnerControlGetConfigResponse {
                    snapshot: Some(snapshot(body, endpoint)?),
                })
            }
            Self::Apply => response.apply_config = Some(apply(body)?),
            Self::Inventory => response.refresh_inventory = Some(inventory(body, endpoint)?),
            Self::Load(target) => {
                response.load_model = accepted!(OwnerControlLoadModelResponse, target)
            }
            Self::Ensure(target) => {
                response.ensure_model = accepted!(OwnerControlEnsureModelResponse, target)
            }
            Self::Unload(target) => {
                response.unload_model = accepted!(OwnerControlUnloadModelResponse, target)
            }
            Self::Drain(target) => {
                response.drain_model = accepted!(OwnerControlDrainModelResponse, target)
            }
            Self::Cache => {
                let freed_bytes = body["freed_bytes"].as_u64();
                let status = if freed_bytes.is_some() {
                    &body["status"]
                } else {
                    &body
                };
                response.kv_cache = Some(proto::OwnerControlKvCacheResponse {
                    status_json: serde_json::to_vec(status)?,
                    freed_bytes,
                });
            }
        }
        Ok(proto::OwnerControlEnvelope {
            response: Some(response),
            ..envelope()
        })
    }
}

pub(in crate::control) fn encode_error(
    request_id: Option<u64>,
    code: proto::OwnerControlErrorCode,
    message: &str,
    current_revision: Option<u64>,
) -> proto::OwnerControlEnvelope {
    proto::OwnerControlEnvelope {
        error: Some(proto::OwnerControlError {
            code: code as i32,
            message: message.to_owned(),
            request_id,
            current_revision,
        }),
        ..envelope()
    }
}

pub(in crate::control) fn decode_reply(
    frame: proto::OwnerControlEnvelope,
    id: u64,
    endpoint: EndpointId,
    expected: &Request,
) -> Result<Reply> {
    if let Some(error) = frame.error {
        return decode_error(error, id);
    }
    let mut response = checked_response(frame, id)?;
    macro_rules! accepted {
        ($field:ident, $state:expr, $model:expr, $instance:expr) => {{
            let accepted = response.$field.take().context("missing lifecycle result")?;
            let target = accepted.target.context("missing accepted target")?;
            ensure!(target == model_ref($model, $instance), "owner-control response identifies a different model target");
            ensure!(!accepted.intent_id.trim().is_empty() && accepted.accepted_state == $state, "invalid lifecycle acceptance");
            ok(json!({ "intent_id": accepted.intent_id, "accepted_state": accepted.accepted_state }))
        }};
    }
    match expected {
        Request::NodeStatus => {
            let sample = response.node_status.context("missing node status")?;
            ensure!(
                sample.endpoint_id == endpoint.as_bytes(),
                "wrong status endpoint"
            );
            let value: Value = serde_json::from_str(&sample.sample_json)?;
            ensure!(value["node_id"].is_string(), "missing node identity");
            ok(value)
        }
        Request::GetConfig => {
            let snapshot = response
                .get_config
                .and_then(|result| result.snapshot)
                .context("missing configuration snapshot")?;
            ok(decode_snapshot(snapshot, endpoint)?)
        }
        Request::ApplyConfig { .. } => {
            decode_apply(response.apply_config.context("missing apply result")?)
        }
        Request::ScanInventory => {
            let result = response
                .refresh_inventory
                .context("missing inventory result")?;
            let snapshot = result.snapshot.context("missing inventory snapshot")?;
            ensure!(
                snapshot.node_id == endpoint.as_bytes(),
                "inventory snapshot identifies a different endpoint"
            );
            let inventory = result.inventory.context("missing inventory entries")?;
            let disposition = match proto::OwnerControlRefreshInventoryDisposition::try_from(
                inventory.disposition,
            )? {
                proto::OwnerControlRefreshInventoryDisposition::Executed => "executed",
                proto::OwnerControlRefreshInventoryDisposition::Coalesced => "coalesced",
                _ => bail!("missing inventory disposition"),
            };
            let entries: Vec<_> = inventory.entries.into_iter().map(|entry| json!({
                "canonical_model_ref": entry.canonical_model_ref, "display_name": entry.display_name,
                "total_size_bytes": entry.total_size_bytes, "metadata": entry.metadata,
            })).collect();
            ok(json!({ "disposition": disposition, "entries": entries }))
        }
        Request::KvCache { action } => {
            let result = response.kv_cache.context("missing cache result")?;
            let status: Value = serde_json::from_slice(&result.status_json)?;
            match action {
                CacheAction::Status => ok(status),
                _ => ok(
                    json!({ "freed_bytes": result.freed_bytes.context("missing freed bytes")?, "status": status }),
                ),
            }
        }
        Request::ModelIntent { intent } => match intent {
            ModelAction::Load { model, .. } => accepted!(load_model, "present", Some(model), None),
            ModelAction::Ensure { model, .. } => {
                accepted!(ensure_model, "present", Some(model), None)
            }
            ModelAction::Unload { model, instance_id } => accepted!(
                unload_model,
                "absent",
                model.as_deref(),
                instance_id.clone()
            ),
            ModelAction::Drain {
                model, instance_id, ..
            } => accepted!(
                drain_model,
                "draining",
                model.as_deref(),
                instance_id.clone()
            ),
        },
        Request::Watch { .. } => bail!("expected a unary owner-control response"),
    }
}

pub(in crate::control) fn encode_watch(
    id: u64,
    endpoint: EndpointId,
    value: Option<Value>,
    update: bool,
) -> Result<proto::OwnerControlEnvelope> {
    let mut watch = proto::OwnerControlWatchConfigResponse::default();
    if let Some(value) = value {
        let snapshot = snapshot(value, endpoint)?;
        if update {
            watch.update = Some(proto::OwnerControlConfigUpdate {
                node_id: snapshot.node_id,
                revision: snapshot.revision,
                config_hash: snapshot.config_hash,
                config: snapshot.config,
            });
        } else {
            watch.snapshot = Some(snapshot);
        }
    } else {
        watch.accepted = Some(proto::OwnerControlWatchAccepted {
            target_node_id: endpoint.as_bytes().to_vec(),
        });
    }
    Ok(proto::OwnerControlEnvelope {
        response: Some(proto::OwnerControlResponse {
            request_id: id,
            watch_config: Some(watch),
            ..Default::default()
        }),
        ..envelope()
    })
}

pub(in crate::control) fn decode_watch(
    frame: proto::OwnerControlEnvelope,
    id: u64,
    endpoint: EndpointId,
) -> Result<Option<Value>> {
    if let Some(error) = frame.error {
        let error = decode_error(error, id)?;
        bail!("owner-control watch failed: {}", error.body["error"]);
    }
    let watch = checked_response(frame, id)?
        .watch_config
        .context("missing watch result")?;
    if let Some(accepted) = watch.accepted {
        ensure!(
            accepted.target_node_id == endpoint.as_bytes(),
            "watch response identifies a different endpoint"
        );
        return Ok(None);
    }
    let state = match (watch.snapshot, watch.update) {
        (Some(snapshot), _) => snapshot,
        (_, Some(update)) => proto::OwnerControlConfigSnapshot {
            node_id: update.node_id,
            revision: update.revision,
            config_hash: update.config_hash,
            config: update.config,
            hostname: None,
        },
        _ => bail!("missing watch snapshot or update"),
    };
    Ok(Some(decode_snapshot(state, endpoint)?))
}

fn checked_response(
    frame: proto::OwnerControlEnvelope,
    id: u64,
) -> Result<proto::OwnerControlResponse> {
    let response = frame
        .response
        .context("expected an owner-control response")?;
    ensure!(
        response.request_id == id,
        "owner-control response has the wrong request ID"
    );
    Ok(response)
}

fn snapshot(mut body: Value, endpoint: EndpointId) -> Result<proto::OwnerControlConfigSnapshot> {
    Ok(proto::OwnerControlConfigSnapshot {
        node_id: endpoint.as_bytes().to_vec(),
        revision: body["revision"]
            .as_u64()
            .context("missing configuration revision")?,
        config_hash: hex::decode(text(&body, "config_hash")?)?,
        hostname: body["hostname"].as_str().map(str::to_owned),
        config: Some(config::encode(body["config"].take())?),
    })
}

fn decode_snapshot(
    state: proto::OwnerControlConfigSnapshot,
    endpoint: EndpointId,
) -> Result<Value> {
    ensure!(
        state.node_id == endpoint.as_bytes(),
        "configuration snapshot identifies a different endpoint"
    );
    Ok(json!({
        "node_id": hex::encode(state.node_id),
        "revision": state.revision,
        "config_hash": hex::encode(state.config_hash),
        "hostname": state.hostname,
        "config": config::decode(state.config.context("missing configuration")?)?,
    }))
}

#[derive(serde::Deserialize)]
struct LocalInventoryEntry {
    canonical_model_ref: String,
    display_name: Option<String>,
    total_size_bytes: u64,
    metadata: Option<proto::CompactModelMetadata>,
}

fn inventory(
    mut body: Value,
    endpoint: EndpointId,
) -> Result<proto::OwnerControlRefreshInventoryResponse> {
    let entries: Vec<LocalInventoryEntry> = serde_json::from_value(body["entries"].take())?;
    let disposition = match body["disposition"].as_str() {
        Some("executed") => proto::OwnerControlRefreshInventoryDisposition::Executed,
        Some("coalesced") => proto::OwnerControlRefreshInventoryDisposition::Coalesced,
        _ => bail!("invalid local inventory disposition"),
    };
    Ok(proto::OwnerControlRefreshInventoryResponse {
        snapshot: Some(snapshot(body["snapshot"].take(), endpoint)?),
        inventory: Some(proto::OwnerControlRefreshInventory {
            disposition: disposition as i32,
            entries: entries
                .into_iter()
                .map(|entry| proto::OwnerControlInventoryEntry {
                    canonical_model_ref: entry.canonical_model_ref,
                    display_name: entry.display_name,
                    total_size_bytes: entry.total_size_bytes,
                    metadata: entry.metadata,
                })
                .collect(),
        }),
    })
}

fn apply(body: Value) -> Result<proto::OwnerControlApplyConfigResponse> {
    use proto::ConfigApplyMode as Mode;
    let mode = match body["apply_mode"].as_str() {
        Some("staged") => Mode::Staged,
        Some("live") => Mode::Live,
        Some("noop") => Mode::Noop,
        _ => Mode::Unspecified,
    };
    let diagnostics = body["diagnostics"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(encode_diagnostic)
        .collect::<Result<_>>()?;
    Ok(proto::OwnerControlApplyConfigResponse {
        success: body["success"].as_bool().context("missing apply result")?,
        current_revision: body["current_revision"]
            .as_u64()
            .context("missing applied revision")?,
        config_hash: hex::decode(text(&body, "config_hash")?)?,
        error: body["error"].as_str().map(str::to_owned),
        apply_mode: mode as i32,
        diagnostics,
    })
}

fn decode_apply(result: proto::OwnerControlApplyConfigResponse) -> Result<Reply> {
    let mode = proto::ConfigApplyMode::try_from(result.apply_mode)?;
    let status = if result.success {
        200
    } else if mode == proto::ConfigApplyMode::Staged {
        500
    } else {
        422
    };
    let diagnostics = result
        .diagnostics
        .into_iter()
        .map(decode_diagnostic)
        .collect::<Result<Vec<_>>>()?;
    Ok(Reply {
        status,
        body: json!({
            "success": result.success, "current_revision": result.current_revision,
            "config_hash": hex::encode(result.config_hash), "error": result.error,
            "apply_mode": enum_name(mode.as_str_name(), "CONFIG_APPLY_MODE_"), "diagnostics": diagnostics,
        }),
    })
}

macro_rules! diagnostic_enum {
    ($body:expr, $key:literal, $prefix:literal, $name:ident) => {{
        let name = format!("{}{}", $prefix, text($body, $key)?.to_ascii_uppercase());
        proto::$name::from_str_name(&name)
            .with_context(|| format!("invalid diagnostic {}", $key))? as i32
    }};
}

fn encode_diagnostic(body: &Value) -> Result<proto::ConfigDiagnostic> {
    let schema_source = if body["schema_source"].is_null() {
        None
    } else {
        Some(diagnostic_enum!(
            body,
            "schema_source",
            "CONFIG_DIAGNOSTIC_SCHEMA_SOURCE_",
            ConfigDiagnosticSchemaSource
        ))
    };
    Ok(proto::ConfigDiagnostic {
        code: diagnostic_enum!(
            body,
            "code",
            "CONFIG_DIAGNOSTIC_CODE_",
            ConfigDiagnosticCode
        ),
        severity: diagnostic_enum!(
            body,
            "severity",
            "CONFIG_DIAGNOSTIC_SEVERITY_",
            ConfigDiagnosticSeverity
        ),
        source: diagnostic_enum!(
            body,
            "source",
            "CONFIG_DIAGNOSTIC_SOURCE_",
            ConfigDiagnosticSource
        ),
        schema_source,
        path: body["path"].as_str().map(str::to_owned),
        canonical_path: body["canonical_path"].as_str().map(str::to_owned),
        message: text(body, "message")?,
        help: body["help"].as_str().map(str::to_owned),
    })
}

fn decode_diagnostic(diagnostic: proto::ConfigDiagnostic) -> Result<Value> {
    Ok(json!({
        "code": enum_name(proto::ConfigDiagnosticCode::try_from(diagnostic.code)?.as_str_name(), "CONFIG_DIAGNOSTIC_CODE_"),
        "severity": enum_name(proto::ConfigDiagnosticSeverity::try_from(diagnostic.severity)?.as_str_name(), "CONFIG_DIAGNOSTIC_SEVERITY_"),
        "source": enum_name(proto::ConfigDiagnosticSource::try_from(diagnostic.source)?.as_str_name(), "CONFIG_DIAGNOSTIC_SOURCE_"),
        "schema_source": diagnostic.schema_source.map(proto::ConfigDiagnosticSchemaSource::try_from).transpose()?.map(|value| enum_name(value.as_str_name(), "CONFIG_DIAGNOSTIC_SCHEMA_SOURCE_")),
        "path": diagnostic.path, "canonical_path": diagnostic.canonical_path,
        "message": diagnostic.message, "help": diagnostic.help,
    }))
}

fn enum_name(value: &str, prefix: &str) -> String {
    value.trim_start_matches(prefix).to_ascii_lowercase()
}

fn decode_error(error: proto::OwnerControlError, id: u64) -> Result<Reply> {
    use proto::OwnerControlErrorCode as Code;
    ensure!(
        error.request_id.is_none_or(|request_id| request_id == id),
        "owner-control error has the wrong request ID"
    );
    let status = match Code::try_from(error.code)? {
        Code::Unauthorized | Code::InvalidHandshake => 401,
        Code::RevisionConflict | Code::CacheInactive => 409,
        Code::ControlUnavailable => 503,
        Code::ControlUnsupported => 501,
        _ => 400,
    };
    Ok(Reply {
        status,
        body: json!({ "error": error.message, "current_revision": error.current_revision }),
    })
}

fn error_code(status: u16, responder: &Responder) -> proto::OwnerControlErrorCode {
    use proto::OwnerControlErrorCode as Code;
    match status {
        401 | 403 => Code::Unauthorized,
        409 if matches!(responder, Responder::Apply) => Code::RevisionConflict,
        409 if matches!(responder, Responder::Cache) => Code::CacheInactive,
        501 => Code::ControlUnsupported,
        500..=599 => Code::ControlUnavailable,
        _ => Code::BadRequest,
    }
}

fn ok(body: Value) -> Result<Reply> {
    Ok(Reply { status: 200, body })
}

fn text(body: &Value, key: &str) -> Result<String> {
    body[key]
        .as_str()
        .map(str::to_owned)
        .with_context(|| format!("missing response field {key}"))
}
