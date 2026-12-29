use super::*;
use crate::control::{CacheAction, ModelAction};
use anyhow::Result;
use iroh::{EndpointId, SecretKey};
use serde_json::json;

fn endpoints() -> (EndpointId, EndpointId) {
    (
        SecretKey::from_bytes(&[1; 32]).public(),
        SecretKey::from_bytes(&[2; 32]).public(),
    )
}

#[test]
fn owner_control_get_preserves_original_protobuf_field_numbers() -> Result<()> {
    let (requester, target) = endpoints();
    let frame = Request::GetConfig.encode(7, requester, target)?;
    let mut golden = vec![0x08, 0x01, 0x1a, 0x48, 0x08, 0x07, 0x12, 0x44, 0x0a, 0x20];
    golden.extend_from_slice(requester.as_bytes());
    golden.extend_from_slice(&[0x12, 0x20]);
    golden.extend_from_slice(target.as_bytes());
    assert_eq!(frame.encode_to_vec(), golden);
    let decoded = proto::OwnerControlEnvelope::decode(golden.as_slice())?;
    decoded.validate_frame()?;
    Ok(())
}

#[test]
fn wrong_requester_target_and_multiple_commands_are_rejected() -> Result<()> {
    let (requester, target) = endpoints();
    let frame = Request::GetConfig.encode(7, requester, target)?;
    let request = frame.request.clone().unwrap();
    assert!(Request::decode(request.clone(), target, target).is_err());
    assert!(Request::decode(request.clone(), requester, requester).is_err());

    let mut mixed = frame;
    mixed.request.as_mut().unwrap().watch_config = Some(proto::OwnerControlWatchConfigRequest {
        requester_node_id: requester.as_bytes().to_vec(),
        target_node_id: target.as_bytes().to_vec(),
        include_snapshot: true,
    });
    assert!(mixed.validate_frame().is_err());
    assert!(
        proto::OwnerControlEnvelope::decode(br#"{"operation":"get_config"}"#.as_slice()).is_err()
    );
    Ok(())
}

#[test]
fn configuration_and_exact_command_approvals_round_trip() -> Result<()> {
    let (requester, target) = endpoints();
    let input: ApplyInput = serde_json::from_value(json!({
        "config": { "version": 1, "runtime": {"debug": true}, "telemetry": {"headers":{"Authorization":{"value_env":"API_KEY"}}} },
        "plugin_command_approvals": [
            {"plugin":"operator","command":"operator","invocation":{"args":["--mesh-port","3131"]}}
        ]
    }))?;
    let expected = serde_json::to_value(&input)?;
    let frame = Request::ApplyConfig {
        expected_revision: 4,
        input,
    }
    .encode(7, requester, target)?;
    frame.validate_frame()?;
    let Request::ApplyConfig {
        expected_revision,
        input,
    } = Request::decode(frame.request.unwrap(), requester, target)?
    else {
        panic!("expected application");
    };
    assert_eq!(expected_revision, 4);
    assert_eq!(serde_json::to_value(input)?, expected);
    Ok(())
}

#[test]
fn decodes_lifecycle_and_cache_replies_only_for_the_matching_request() -> Result<()> {
    let (_, target) = endpoints();
    let request = Request::ModelIntent {
        intent: ModelAction::Unload {
            model: None,
            instance_id: Some("instance-7".into()),
        },
    };
    let response = Responder::for_request(&request)?.encode(
        9,
        target,
        Reply {
            status: 200,
            body: json!({"intent_id":"local-1","accepted_state":"absent"}),
        },
    )?;
    response.validate_frame()?;
    assert!(decode_reply(response.clone(), 10, target, &request).is_err());
    assert_eq!(
        decode_reply(response, 9, target, &request)?.body["intent_id"],
        "local-1"
    );

    let cache = Request::KvCache {
        action: CacheAction::Clear {
            model_identity: None,
        },
    };
    let response = Responder::for_request(&cache)?.encode(
        18,
        target,
        Reply {
            status: 200,
            body: json!({"freed_bytes":1024,"status":{"activity":{}}}),
        },
    )?;
    response.validate_frame()?;
    assert_eq!(
        decode_reply(response, 18, target, &cache)?.body["freed_bytes"],
        1024
    );
    Ok(())
}

#[test]
fn inactive_cache_is_not_a_revision_conflict() -> Result<()> {
    let (_, endpoint) = endpoints();
    let request = Request::KvCache {
        action: CacheAction::Status,
    };
    let frame = Responder::for_request(&request)?.encode(
        17,
        endpoint,
        Reply {
            status: 409,
            body: json!({"error":"cache inactive"}),
        },
    )?;
    assert_eq!(
        frame.error.as_ref().unwrap().code,
        proto::OwnerControlErrorCode::CacheInactive as i32
    );
    let reply = decode_reply(frame, 17, endpoint, &request)?;
    assert_eq!(reply.status, 409);
    assert_eq!(reply.body["error"], "cache inactive");
    Ok(())
}
