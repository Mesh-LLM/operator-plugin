//! Operator's handle on `runtime_control.v1`, the host's privileged plugin RPC.
//!
//! Mesh owns the mechanism behind remote administration and the invariants it
//! must keep; Operator owns the protocol toward its owner. This module is the
//! whole boundary between the two: the plugin runtime hands its context to
//! [`HostControl::attach`] once at startup, and every later operation is one
//! native RPC over that context. Nothing here names a port, a token file, or a
//! route, because the host no longer serves an administration API.

use anyhow::{Context, Result};
use mesh_llm_plugin::{PluginContext, proto};
use std::{future::Future, pin::Pin, time::Duration};
use tokio::sync::watch;

/// How long a request waits for the plugin runtime to hand over its context.
/// The listener only starts after the plugin runtime does, so this covers a
/// host that never initializes the plugin rather than a normal race.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) type HostReply = proto::RuntimeControlResponse;
pub(super) type HostFuture<'a> = Pin<Box<dyn Future<Output = Result<HostReply>> + Send + 'a>>;

/// One privileged operation, answered by the MeshLLM host that installed this
/// plugin. Implementations are cheap to clone and safe to share across the
/// listener's request tasks.
pub(super) trait HostRuntime: Clone + Send + Sync + 'static {
    fn request(&self, request: proto::RuntimeControlRequest) -> HostFuture<'_>;
}

/// The live `runtime_control.v1` handle: the context the runtime attached, or a
/// wait for it to arrive.
#[derive(Clone)]
pub(crate) struct HostControl {
    context: watch::Sender<Option<PluginContext<'static>>>,
}

impl Default for HostControl {
    fn default() -> Self {
        Self {
            context: watch::channel(None).0,
        }
    }
}

impl HostControl {
    /// Keep the context the runtime hands to `on_initialized`. The plugin calls
    /// this once, before the host routes any page or listener request to it.
    pub(crate) fn attach(&self, context: &PluginContext<'_>) {
        self.context.send_replace(Some(context.owned()));
    }

    async fn attached(&self) -> Result<PluginContext<'static>> {
        let mut receiver = self.context.subscribe();
        if let Some(context) = receiver.borrow().clone() {
            return Ok(context);
        }
        tokio::time::timeout(ATTACH_TIMEOUT, async {
            loop {
                receiver
                    .changed()
                    .await
                    .context("the Operator plugin stopped before MeshLLM initialized it")?;
                if let Some(context) = receiver.borrow().clone() {
                    return Ok(context);
                }
            }
        })
        .await
        .context("MeshLLM did not initialize the Operator plugin")?
    }
}

impl HostRuntime for HostControl {
    fn request(&self, request: proto::RuntimeControlRequest) -> HostFuture<'_> {
        Box::pin(async move {
            let mut context = self.attached().await?;
            context.request_runtime_control(request).await
        })
    }
}
