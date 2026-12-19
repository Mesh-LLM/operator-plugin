use super::proto;
use anyhow::{Context, Result};
use serde_json::{Value, json};

pub(super) fn encode(value: Value) -> Result<proto::NodeConfigSnapshot> {
    let value = omit_null_fields(value);
    let config_toml =
        toml::to_string(&value).context("encode owner-control configuration as TOML")?;
    let gpu = value.get("gpu").map(|gpu| proto::NodeGpuConfig {
        assignment: if gpu["assignment"] == "pinned" {
            proto::GpuAssignment::Pinned as i32
        } else {
            proto::GpuAssignment::Auto as i32
        },
    });
    let models = array(&value, "models")
        .iter()
        .map(|model| {
            let declared_ref = model["model"].as_str().unwrap_or_default();
            let hardware = &model["hardware"];
            let mmproj = hardware["mmproj"]
                .as_str()
                .or_else(|| model["mmproj"].as_str())
                .map(str::to_owned);
            proto::NodeModelEntry {
                model: declared_ref.to_owned(),
                ctx_size: number(&model["model_fit"], "ctx_size")
                    .or_else(|| number(model, "ctx_size")),
                gpu_id: hardware["gpu_id"]
                    .as_str()
                    .or_else(|| model["gpu_id"].as_str())
                    .map(str::to_owned),
                model_ref: Some(model_ref(declared_ref)),
                mmproj_ref: mmproj.as_deref().map(model_ref),
                mmproj,
            }
        })
        .collect();
    let plugins = array(&value, "plugin")
        .iter()
        .map(|plugin| proto::NodePluginEntry {
            name: text(plugin, "name"),
            enabled: plugin["enabled"].as_bool(),
            command: plugin["command"].as_str().map(str::to_owned),
            args: strings(plugin, "args"),
        })
        .collect();
    let requirements = &value["mesh_requirements"];
    let mesh_requirements = (!requirements.is_null()).then(|| proto::MeshRequirements {
        node_version: Some(proto::NodeVersionBounds {
            min: requirements["min_node_version"].as_str().map(str::to_owned),
            max: requirements["max_node_version"].as_str().map(str::to_owned),
        }),
        protocol_generation: Some(proto::ProtocolGenerationBounds {
            min: number(requirements, "min_protocol_version"),
            max: number(requirements, "max_protocol_version"),
        }),
        release_attestation: Some(proto::ReleaseAttestationRequirement {
            required: requirements["require_release_attestation"].as_bool(),
            allowed_signer_keys: strings(requirements, "release_signer_keys"),
        }),
        require_signed_gossip: requirements["require_signed_gossip"]
            .as_bool()
            .unwrap_or_default(),
    });
    Ok(proto::NodeConfigSnapshot {
        version: number(&value, "version").unwrap_or(1),
        gpu,
        models,
        plugins,
        config_toml: Some(config_toml),
        mesh_requirements,
        lifecycle_log_parser: value["runtime"]["lifecycle_log_parser"]
            .as_str()
            .map(str::to_owned),
    })
}

pub(super) fn decode(snapshot: proto::NodeConfigSnapshot) -> Result<Value> {
    if let Some(raw) = snapshot.config_toml {
        let table: toml::Table =
            toml::from_str(&raw).context("invalid owner-control configuration TOML")?;
        return Ok(serde_json::to_value(table)?);
    }
    let mut config = json!({
        "version": snapshot.version,
        "models": snapshot.models.into_iter().map(|entry| json!({
            "model": declared(entry.model_ref, entry.model),
            "mmproj": entry.mmproj_ref.map(|reference| reference.declared_ref).or(entry.mmproj),
            "ctx_size": entry.ctx_size,
            "gpu_id": entry.gpu_id,
        })).collect::<Vec<_>>(),
        "plugin": snapshot.plugins.into_iter().map(|entry| json!({
            "name": entry.name, "enabled": entry.enabled, "command": entry.command, "args": entry.args,
        })).collect::<Vec<_>>(),
    });
    if let Some(gpu) = snapshot.gpu {
        config["gpu"]["assignment"] =
            json!(if gpu.assignment == proto::GpuAssignment::Pinned as i32 {
                "pinned"
            } else {
                "auto"
            });
    }
    if let Some(requirements) = snapshot.mesh_requirements {
        let node = requirements.node_version.unwrap_or_default();
        let protocol = requirements.protocol_generation.unwrap_or_default();
        let release = requirements.release_attestation.unwrap_or_default();
        config["mesh_requirements"] = json!({
            "min_node_version": node.min, "max_node_version": node.max,
            "min_protocol_version": protocol.min, "max_protocol_version": protocol.max,
            "require_release_attestation": release.required.unwrap_or(false),
            "release_signer_keys": release.allowed_signer_keys,
            "require_signed_gossip": requirements.require_signed_gossip,
        });
    }
    if let Some(parser) = snapshot.lifecycle_log_parser {
        config["runtime"]["lifecycle_log_parser"] = json!(parser);
    }
    Ok(omit_null_fields(config))
}

fn omit_null_fields(value: Value) -> Value {
    match value {
        Value::Object(entries) => Value::Object(
            entries
                .into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key, omit_null_fields(value)))
                .collect(),
        ),
        Value::Array(entries) => Value::Array(entries.into_iter().map(omit_null_fields).collect()),
        value => value,
    }
}

fn model_ref(declared_ref: &str) -> proto::ConfiguredModelRef {
    proto::ConfiguredModelRef {
        declared_ref: declared_ref.to_owned(),
        ..Default::default()
    }
}

fn declared(reference: Option<proto::ConfiguredModelRef>, fallback: String) -> String {
    reference
        .map(|reference| reference.declared_ref)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback)
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn number(value: &Value, key: &str) -> Option<u32> {
    u32::try_from(value[key].as_u64()?).ok()
}

fn strings(value: &Value, key: &str) -> Vec<String> {
    array(value, key)
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
