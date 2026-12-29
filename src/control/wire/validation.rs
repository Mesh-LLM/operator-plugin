use super::{NODE_PROTOCOL_GENERATION, proto};

#[derive(Debug)]
pub(super) enum ControlFrameError {
    BadGeneration { got: u32 },
    InvalidEndpointId { got: usize },
    MissingControlOwnerId,
    InvalidConfigHashLength { got: usize },
    InvalidPublicKeyLength { got: usize },
    MissingSignature,
    InvalidSignatureLength { got: usize },
    MissingConfig,
    MissingControlEnvelope,
    MissingControlCommand,
    MissingControlResult,
    MissingControlOwnership,
    MissingRequestId,
    InvalidOwnerControlErrorCode { got: i32 },
    InvalidInventoryDisposition { got: i32 },
    MissingInventoryModelRef,
    MissingModelRef,
    InvalidModelRefCombination,
    InvalidInventoryOrder,
    InvalidKvCacheOperation { got: i32 },
    MissingKvCacheStatus,
}

impl std::fmt::Display for ControlFrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadGeneration { got } => write!(f, "unsupported owner-control generation {got}"),
            Self::InvalidEndpointId { got } => write!(f, "invalid endpoint ID length {got}"),
            Self::InvalidConfigHashLength { got } => {
                write!(f, "invalid configuration hash length {got}")
            }
            Self::InvalidPublicKeyLength { got } => write!(f, "invalid signing key length {got}"),
            Self::InvalidSignatureLength { got } => write!(f, "invalid signature length {got}"),
            Self::InvalidOwnerControlErrorCode { got } => {
                write!(f, "invalid owner-control error code {got}")
            }
            Self::InvalidInventoryDisposition { got } => {
                write!(f, "invalid inventory disposition {got}")
            }
            Self::InvalidKvCacheOperation { got } => write!(f, "invalid cache operation {got}"),
            error => write!(f, "invalid owner-control frame: {error:?}"),
        }
    }
}

impl std::error::Error for ControlFrameError {}

pub(super) trait ValidateControlFrame {
    fn validate_frame(&self) -> Result<(), ControlFrameError>;
}

impl ValidateControlFrame for proto::OwnerControlEnvelope {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        if self.r#gen != NODE_PROTOCOL_GENERATION {
            return Err(ControlFrameError::BadGeneration { got: self.r#gen });
        }
        let payloads = [
            self.handshake.is_some(),
            self.request.is_some(),
            self.response.is_some(),
            self.error.is_some(),
        ];
        if payloads.into_iter().filter(|present| *present).count() != 1 {
            return Err(ControlFrameError::MissingControlEnvelope);
        }
        if let Some(handshake) = &self.handshake {
            handshake.validate_frame()?;
        }
        if let Some(request) = &self.request {
            request.validate_frame()?;
        }
        if let Some(response) = &self.response {
            response.validate_frame()?;
        }
        if let Some(error) = &self.error {
            error.validate_frame()?;
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlHandshake {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        let ownership = self
            .ownership
            .as_ref()
            .ok_or(ControlFrameError::MissingControlOwnership)?;
        if ownership.owner_id.trim().is_empty() {
            return Err(ControlFrameError::MissingControlOwnerId);
        }
        validate_public_key_length(ownership.owner_sign_public_key.len())?;
        validate_endpoint_id_length(ownership.node_endpoint_id.len())?;
        if ownership.signature.is_empty() {
            return Err(ControlFrameError::MissingSignature);
        }
        if ownership.signature.len() != 64 {
            return Err(ControlFrameError::InvalidSignatureLength {
                got: ownership.signature.len(),
            });
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        if self.request_id == 0 {
            return Err(ControlFrameError::MissingRequestId);
        }
        let commands = [
            self.get_config.is_some(),
            self.watch_config.is_some(),
            self.apply_config.is_some(),
            self.refresh_inventory.is_some(),
            self.load_model.is_some(),
            self.unload_model.is_some(),
            self.ensure_model.is_some(),
            self.drain_model.is_some(),
            self.kv_cache.is_some(),
            self.node_status.is_some(),
        ];
        if commands.into_iter().filter(|present| *present).count() != 1 {
            return Err(ControlFrameError::MissingControlCommand);
        }
        if let Some(request) = &self.get_config {
            request.validate_frame()?;
        }
        if let Some(request) = &self.watch_config {
            request.validate_frame()?;
        }
        if let Some(request) = &self.apply_config {
            request.validate_frame()?;
        }
        if let Some(request) = &self.refresh_inventory {
            request.validate_frame()?;
        }
        if let Some(request) = &self.load_model {
            request.validate_frame()?;
        }
        if let Some(request) = &self.unload_model {
            request.validate_frame()?;
        }
        if let Some(request) = &self.ensure_model {
            request.validate_frame()?;
        }
        if let Some(request) = &self.drain_model {
            request.validate_frame()?;
        }
        if let Some(status) = &self.node_status {
            status.validate_frame()?;
        }
        if let Some(request) = &self.kv_cache {
            request.validate_frame()?;
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        if self.request_id == 0 {
            return Err(ControlFrameError::MissingRequestId);
        }
        let results = [
            self.get_config.is_some(),
            self.watch_config.is_some(),
            self.apply_config.is_some(),
            self.refresh_inventory.is_some(),
            self.load_model.is_some(),
            self.unload_model.is_some(),
            self.ensure_model.is_some(),
            self.drain_model.is_some(),
            self.kv_cache.is_some(),
            self.node_status.is_some(),
        ];
        if results.into_iter().filter(|present| *present).count() != 1 {
            return Err(ControlFrameError::MissingControlResult);
        }
        if let Some(response) = &self.get_config {
            response.validate_frame()?;
        }
        if let Some(response) = &self.watch_config {
            response.validate_frame()?;
        }
        if let Some(response) = &self.apply_config {
            response.validate_frame()?;
        }
        if let Some(response) = &self.refresh_inventory {
            response.validate_frame()?;
        }
        if let Some(response) = &self.load_model {
            response.validate_frame()?;
        }
        if let Some(response) = &self.unload_model {
            response.validate_frame()?;
        }
        if let Some(response) = &self.ensure_model {
            response.validate_frame()?;
        }
        if let Some(response) = &self.drain_model {
            response.validate_frame()?;
        }
        if let Some(status) = &self.node_status {
            validate_endpoint_id_length(status.endpoint_id.len())?;
        }
        if let Some(response) = &self.kv_cache {
            response.validate_frame()?;
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlError {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        if matches!(
            proto::OwnerControlErrorCode::try_from(self.code),
            Err(_) | Ok(proto::OwnerControlErrorCode::Unspecified)
        ) {
            return Err(ControlFrameError::InvalidOwnerControlErrorCode { got: self.code });
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlGetConfigRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlGetConfigResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        self.snapshot
            .as_ref()
            .ok_or(ControlFrameError::MissingConfig)?
            .validate_frame()
    }
}

impl ValidateControlFrame for proto::OwnerControlWatchConfigRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlWatchConfigResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        let results = [
            self.accepted.is_some(),
            self.snapshot.is_some(),
            self.update.is_some(),
        ];
        if results.into_iter().filter(|present| *present).count() != 1 {
            return Err(ControlFrameError::MissingControlResult);
        }
        if let Some(accepted) = &self.accepted {
            accepted.validate_frame()?;
        }
        if let Some(snapshot) = &self.snapshot {
            snapshot.validate_frame()?;
        }
        if let Some(update) = &self.update {
            update.validate_frame()?;
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlWatchAccepted {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.target_node_id.len())?;
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlApplyConfigRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        if self.config.is_none() {
            return Err(ControlFrameError::MissingConfig);
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlApplyConfigResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        if self.success || !self.config_hash.is_empty() {
            validate_config_hash_length(self.config_hash.len())?;
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlRefreshInventoryRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlRefreshInventoryResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        self.snapshot
            .as_ref()
            .ok_or(ControlFrameError::MissingConfig)?
            .validate_frame()?;
        if let Some(inventory) = &self.inventory {
            inventory.validate_frame()?;
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlLoadModelRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        let model = self
            .model
            .as_ref()
            .ok_or(ControlFrameError::MissingModelRef)?;
        validate_owner_control_model_for_load_or_ensure(model)
    }
}

impl ValidateControlFrame for proto::OwnerControlUnloadModelRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        let model = self
            .model
            .as_ref()
            .ok_or(ControlFrameError::MissingModelRef)?;
        validate_owner_control_model_for_unload_or_drain(model)
    }
}

impl ValidateControlFrame for proto::OwnerControlEnsureModelRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        let model = self
            .model
            .as_ref()
            .ok_or(ControlFrameError::MissingModelRef)?;
        validate_owner_control_model_for_load_or_ensure(model)
    }
}

impl ValidateControlFrame for proto::OwnerControlDrainModelRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        let model = self
            .model
            .as_ref()
            .ok_or(ControlFrameError::MissingModelRef)?;
        validate_owner_control_model_for_unload_or_drain(model)
    }
}

impl ValidateControlFrame for proto::OwnerControlKvCacheRequest {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.requester_node_id.len())?;
        validate_endpoint_id_length(self.target_node_id.len())?;
        match proto::OwnerControlKvCacheOperation::try_from(self.operation) {
            Ok(proto::OwnerControlKvCacheOperation::Status)
            | Ok(proto::OwnerControlKvCacheOperation::Prune)
            | Ok(proto::OwnerControlKvCacheOperation::Clear) => Ok(()),
            Ok(proto::OwnerControlKvCacheOperation::Unspecified) | Err(_) => {
                Err(ControlFrameError::InvalidKvCacheOperation {
                    got: self.operation,
                })
            }
        }
    }
}

impl ValidateControlFrame for proto::OwnerControlLoadModelResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_owner_control_model_for_load_or_ensure(
            self.target
                .as_ref()
                .ok_or(ControlFrameError::MissingModelRef)?,
        )
    }
}

impl ValidateControlFrame for proto::OwnerControlUnloadModelResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_owner_control_model_for_unload_or_drain(
            self.target
                .as_ref()
                .ok_or(ControlFrameError::MissingModelRef)?,
        )
    }
}

impl ValidateControlFrame for proto::OwnerControlEnsureModelResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_owner_control_model_for_load_or_ensure(
            self.target
                .as_ref()
                .ok_or(ControlFrameError::MissingModelRef)?,
        )
    }
}

impl ValidateControlFrame for proto::OwnerControlDrainModelResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_owner_control_model_for_unload_or_drain(
            self.target
                .as_ref()
                .ok_or(ControlFrameError::MissingModelRef)?,
        )
    }
}

impl ValidateControlFrame for proto::OwnerControlKvCacheResponse {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        if self.status_json.is_empty() {
            return Err(ControlFrameError::MissingKvCacheStatus);
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlRefreshInventory {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        use proto::OwnerControlRefreshInventoryDisposition;

        if !matches!(
            OwnerControlRefreshInventoryDisposition::try_from(self.disposition),
            Ok(OwnerControlRefreshInventoryDisposition::Executed)
                | Ok(OwnerControlRefreshInventoryDisposition::Coalesced)
        ) {
            return Err(ControlFrameError::InvalidInventoryDisposition {
                got: self.disposition,
            });
        }
        let mut previous = None;
        for entry in &self.entries {
            let canonical = entry.canonical_model_ref.trim();
            if canonical.is_empty() {
                return Err(ControlFrameError::MissingInventoryModelRef);
            }
            if previous.is_some_and(|value| value >= canonical) {
                return Err(ControlFrameError::InvalidInventoryOrder);
            }
            previous = Some(canonical);
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlConfigSnapshot {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.node_id.len())?;
        validate_config_hash_length(self.config_hash.len())?;
        if self.config.is_none() {
            return Err(ControlFrameError::MissingConfig);
        }
        Ok(())
    }
}

impl ValidateControlFrame for proto::OwnerControlConfigUpdate {
    fn validate_frame(&self) -> Result<(), ControlFrameError> {
        validate_endpoint_id_length(self.node_id.len())?;
        validate_config_hash_length(self.config_hash.len())?;
        if self.config.is_none() {
            return Err(ControlFrameError::MissingConfig);
        }
        Ok(())
    }
}

fn validate_endpoint_id_length(len: usize) -> Result<(), ControlFrameError> {
    if len != 32 {
        return Err(ControlFrameError::InvalidEndpointId { got: len });
    }
    Ok(())
}

fn validate_config_hash_length(len: usize) -> Result<(), ControlFrameError> {
    if len != 32 {
        return Err(ControlFrameError::InvalidConfigHashLength { got: len });
    }
    Ok(())
}

pub fn validate_owner_control_model_for_load_or_ensure(
    model: &proto::OwnerControlModelRef,
) -> Result<(), ControlFrameError> {
    let canonical = !model.canonical_model_ref.trim().is_empty();
    let instance = model
        .instance_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty());
    match (canonical, instance) {
        (true, false) => Ok(()),
        (false, false) => Err(ControlFrameError::MissingModelRef),
        _ => Err(ControlFrameError::InvalidModelRefCombination),
    }
}

pub fn validate_owner_control_model_for_unload_or_drain(
    model: &proto::OwnerControlModelRef,
) -> Result<(), ControlFrameError> {
    let canonical = !model.canonical_model_ref.trim().is_empty();
    let instance = model
        .instance_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty());
    if canonical ^ instance {
        Ok(())
    } else if canonical || instance {
        Err(ControlFrameError::InvalidModelRefCombination)
    } else {
        Err(ControlFrameError::MissingModelRef)
    }
}

fn validate_public_key_length(len: usize) -> Result<(), ControlFrameError> {
    if len != 32 {
        return Err(ControlFrameError::InvalidPublicKeyLength { got: len });
    }
    Ok(())
}
