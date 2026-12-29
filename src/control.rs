//! Operator's versioned remote management protocol.

mod fleet;
mod host;
mod lifecycle_cache;
mod listener;
mod mesh;
pub(crate) mod pages;
mod wire;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
pub(crate) use host::HostControl;
use iroh::{Endpoint, EndpointAddr, SecretKey, endpoint::Connection};
use mesh_llm_identity::{
    OwnerKeypair, SignedNodeOwnership, TrustPolicy, TrustStore, load_keystore,
    load_node_key_bytes_from_path, load_owner_keypair_from_keychain, load_trust_store,
    save_node_key_bytes_to_path, sign_node_ownership, verify_node_ownership,
};
use std::{
    net::SocketAddr,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use wire::{Reply, Request};

const ALPN: &[u8] = b"mesh-operator/1";
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
// The SDK allows 30 seconds to attach and 60 for the host RPC. Leave
// room to encode the answer, then another five seconds for delivery.
const APPLY_TIMEOUT: Duration = Duration::from_secs(95);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const RESPONSE_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const CERTIFICATE_LIFETIME_MS: u64 = 300_000;

#[derive(Debug, Args)]
pub(crate) struct ListenerArgs {
    /// Bind an Operator endpoint. Omit to load only the dashboard.
    #[arg(long, requires_all = ["admin_identity", "owner_key"])]
    admin_bind: Option<SocketAddr>,
    /// Path to the dedicated Operator endpoint key.
    #[arg(long, requires = "admin_bind")]
    admin_identity: Option<PathBuf>,
    /// Path to the Mesh owner keystore.
    #[arg(long, requires = "admin_bind")]
    owner_key: Option<PathBuf>,
    /// Optional trusted-owner revocation store.
    #[arg(long, requires = "admin_bind")]
    trust_store: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Enroll, list and manage named nodes.
    Fleet(fleet::Fleet),
    /// Read local capacity and models on one authenticated node.
    Status {
        #[command(flatten)]
        target: Target,
        /// Refresh every two seconds until interrupted.
        #[arg(long)]
        watch: bool,
    },
    /// Generate a new key for an Operator listener or client.
    Keygen { path: PathBuf },
    /// Print an endpoint token for the address clients should dial.
    Endpoint {
        identity: PathBuf,
        address: SocketAddr,
    },
    /// Print the current configuration of a remote node.
    GetConfig {
        #[command(flatten)]
        target: Target,
        /// Print a new snapshot each time its revision changes.
        #[arg(long)]
        follow: bool,
    },
    /// Replace configuration at the revision returned by GetConfig.
    ApplyConfig {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        expected_revision: u64,
        /// JSON document holding config and optional plugin_command_approvals.
        config: PathBuf,
    },
    /// Rescan the target's local model inventory.
    ScanInventory {
        #[command(flatten)]
        target: Target,
    },
    /// Submit a model lifecycle intent on the target.
    Model {
        #[command(flatten)]
        target: Target,
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Inspect or manage the target's disk KV cache.
    KvCache {
        #[command(flatten)]
        target: Target,
        /// Confirm cache eviction for clear or prune.
        #[arg(long, global = true)]
        yes: bool,
        #[command(subcommand)]
        action: CacheAction,
    },
}

#[derive(Debug, Clone, Subcommand, serde::Deserialize, serde::Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ModelAction {
    Load {
        #[arg(long)]
        model: String,
        #[arg(long)]
        profile: Option<String>,
    },
    Ensure {
        #[arg(long)]
        model: String,
        #[arg(long)]
        profile: Option<String>,
    },
    Unload {
        #[arg(
            long,
            conflicts_with = "instance_id",
            required_unless_present = "instance_id"
        )]
        model: Option<String>,
        #[arg(long)]
        instance_id: Option<String>,
    },
    Drain {
        #[arg(
            long,
            conflicts_with = "instance_id",
            required_unless_present = "instance_id"
        )]
        model: Option<String>,
        #[arg(long)]
        instance_id: Option<String>,
        #[arg(long)]
        drain_timeout_secs: Option<u64>,
    },
}

#[derive(Debug, Clone, Subcommand, serde::Deserialize, serde::Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum CacheAction {
    Status,
    Prune {
        #[arg(long)]
        target_bytes: Option<u64>,
        #[arg(long)]
        model_identity: Option<String>,
    },
    Clear {
        #[arg(long)]
        model_identity: Option<String>,
    },
}

#[derive(Debug, Args, Clone)]
pub(crate) struct Target {
    /// Operator endpoint token, in the form ID@IP:PORT.
    #[arg(long)]
    endpoint: String,
    #[arg(long)]
    identity: PathBuf,
    #[arg(long)]
    owner_key: PathBuf,
    #[arg(long)]
    trust_store: Option<PathBuf>,
}

impl Command {
    pub(crate) async fn run(self) -> Result<()> {
        let reply = match self {
            Self::Fleet(fleet) => return fleet.run().await,
            Self::Status { target, watch } => loop {
                let reply = target.clone().call(Request::NodeStatus).await?;
                if !watch || reply.status != 200 {
                    break reply;
                }
                println!("{}", serde_json::to_string(&reply.body)?);
                tokio::time::sleep(Duration::from_secs(2)).await;
            },
            Self::Keygen { path } => {
                ensure!(!path.try_exists()?, "identity file already exists");
                save_node_key_bytes_to_path(&path, &new_key()?.to_bytes())?;
                return Ok(());
            }
            Self::Endpoint { identity, address } => {
                ensure!(
                    !address.ip().is_unspecified() && address.port() != 0,
                    "supply a concrete advertised endpoint"
                );
                let key = read_identity(&identity)?;
                println!("{}@{address}", key.public());
                return Ok(());
            }
            Self::GetConfig {
                target,
                follow: true,
            } => return follow_config(target).await,
            Self::GetConfig {
                target,
                follow: false,
            } => target.call(Request::GetConfig).await?,
            Self::ApplyConfig {
                target,
                expected_revision,
                config,
            } => {
                let input: wire::ApplyInput =
                    serde_json::from_str(&decode_text(&std::fs::read(config)?)?)?;
                target
                    .call(Request::ApplyConfig {
                        expected_revision,
                        input,
                    })
                    .await?
            }
            Self::ScanInventory { target } => target.call(Request::ScanInventory).await?,
            Self::Model { target, action } => {
                target.call(Request::ModelIntent { intent: action }).await?
            }
            Self::KvCache {
                target,
                action,
                yes,
            } => {
                ensure!(
                    yes || matches!(action, CacheAction::Status),
                    "cache eviction requires --yes"
                );
                target.call(Request::KvCache { action }).await?
            }
        };
        println!("{}", serde_json::to_string_pretty(&reply.body)?);
        ensure!(
            (200..300).contains(&reply.status),
            "request returned HTTP {}",
            reply.status
        );
        Ok(())
    }
}

/// Windows PowerShell saves `get-config > config.json` as UTF-16, and
/// `-Encoding utf8` starts the file with a byte order mark.
fn decode_text(bytes: &[u8]) -> Result<String> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, odd) = rest.as_chunks::<2>();
        ensure!(odd.is_empty(), "truncated UTF-16 file");
        let units: Vec<u16> = pairs.iter().copied().map(unit).collect();
        String::from_utf16(&units).context("invalid UTF-16 file")
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] | rest => {
            String::from_utf8(rest.to_vec()).context("the file is not UTF-8")
        }
    }
}

async fn follow_config(target: Target) -> Result<()> {
    // Leave a minute for clock skew and connection setup.
    let renew_after = Duration::from_millis(CERTIFICATE_LIFETIME_MS) - Duration::from_secs(60);
    follow_with_renewal(target, renew_after, |snapshot| {
        println!("{}", serde_json::to_string(snapshot)?);
        Ok(())
    })
    .await
}

async fn follow_with_renewal(
    target: Target,
    renew_after: Duration,
    mut emit: impl FnMut(&serde_json::Value) -> Result<()>,
) -> Result<()> {
    // Each new watch includes a snapshot so changes during renewal are visible.
    // An update and a snapshot can have different hostname metadata.
    let mut last = None;
    let mut changed = |snapshot: serde_json::Value| -> Result<()> {
        let key = (
            snapshot["revision"].clone(),
            snapshot["config_hash"].clone(),
        );
        if last.as_ref() != Some(&key) {
            emit(&snapshot)?;
            last = Some(key);
        }
        Ok(())
    };
    loop {
        // Reload keys and the trust store. Only scheduled renewals reconnect.
        let (endpoint, address, owner, trust) = target.clone().open().await?;
        let renew_at = tokio::time::Instant::now() + renew_after;
        let result = watch_remote(&endpoint, address, &owner, &trust, renew_at, &mut changed).await;
        endpoint.close().await;
        result?;
    }
}

async fn watch_remote(
    endpoint: &Endpoint,
    address: EndpointAddr,
    owner: &OwnerKeypair,
    trust: &TrustStore,
    renew_at: tokio::time::Instant,
    emit: &mut impl FnMut(serde_json::Value) -> Result<()>,
) -> Result<()> {
    let (_connection, mut send, mut recv) =
        open_authenticated_stream(endpoint, address.clone(), owner, trust).await?;
    let id = request_id()?;
    let frame = Request::Watch {
        include_snapshot: true,
    }
    .encode(id, endpoint.id(), address.id)?;
    tokio::time::timeout(
        REQUEST_READ_TIMEOUT,
        wire::write(&mut send, &frame, wire::MAX_MESSAGE),
    )
    .await
    .context("owner-control watch request timed out")??;
    let first = tokio::time::timeout(REQUEST_TIMEOUT, wire::read(&mut recv, wire::MAX_MESSAGE))
        .await
        .context("owner-control watch acceptance timed out")??;
    if let Some(snapshot) = wire::decode_watch(first, id, address.id)? {
        emit(snapshot)?;
    }
    while tokio::time::Instant::now() < renew_at {
        let Ok(frame) =
            tokio::time::timeout_at(renew_at, wire::read(&mut recv, wire::MAX_MESSAGE)).await
        else {
            break;
        };
        if let Some(snapshot) = wire::decode_watch(frame?, id, address.id)? {
            emit(snapshot)?;
        }
    }
    Ok(())
}

pub(crate) async fn with_listener(
    args: ListenerArgs,
    host: HostControl,
    plugin: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    let Some(address) = args.admin_bind else {
        return plugin.await;
    };
    let identity = read_identity(&args.admin_identity.context("missing --admin-identity")?)?;
    let owner = load_owner(&args.owner_key.context("missing --owner-key")?)?;
    let trust = trust_store_path(args.trust_store)?;
    load_trust_store(&trust)?;
    let host = mesh::LocalMesh::new(host);
    let endpoint = bind_endpoint(identity, address, true).await?;
    let result = tokio::select! {
        result = plugin => result,
        result = listener::serve(endpoint.clone(), owner, listener::Trust::File(trust), host) => result,
    };
    endpoint.close().await;
    result
}

async fn bind_endpoint(identity: SecretKey, address: SocketAddr, listen: bool) -> Result<Endpoint> {
    let builder = Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(identity)
        .relay_mode(iroh::endpoint::RelayMode::Disabled);
    let builder = if listen {
        builder.alpns(vec![ALPN.to_vec()])
    } else {
        builder
    };
    Ok(builder
        .clear_ip_transports()
        .bind_addr(address)?
        .bind()
        .await?)
}

impl Target {
    async fn open(self) -> Result<(Endpoint, EndpointAddr, OwnerKeypair, TrustStore)> {
        let address = parse_target(&self.endpoint)?;
        let identity = read_identity(&self.identity)?;
        let owner = load_owner(&self.owner_key)?;
        let trust = read_trust(self.trust_store)?;
        let bind = if address.ip_addrs().any(|ip| ip.is_ipv4()) {
            SocketAddr::from(([0, 0, 0, 0], 0))
        } else {
            SocketAddr::from(([0_u16; 8], 0))
        };
        let endpoint = bind_endpoint(identity, bind, false).await?;
        Ok((endpoint, address, owner, trust))
    }

    async fn call(self, request: Request) -> Result<Reply> {
        let (endpoint, address, owner, trust) = self.open().await?;
        let result = call_remote(&endpoint, address, &owner, &trust, &request).await;
        endpoint.close().await;
        result
    }
}

async fn open_authenticated_stream(
    endpoint: &Endpoint,
    address: EndpointAddr,
    owner: &OwnerKeypair,
    trust: &TrustStore,
) -> Result<(
    Connection,
    iroh::endpoint::SendStream,
    iroh::endpoint::RecvStream,
)> {
    let server_id = address.id;
    let connection = tokio::time::timeout(CONNECTION_TIMEOUT, endpoint.connect(address, ALPN))
        .await
        .context("Operator connection timed out")??;
    ensure!(
        connection.remote_id() == server_id,
        "Operator endpoint key does not match the token"
    );
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let (mut send, mut recv) = connection.open_bi().await?;
        wire::write(
            &mut send,
            &wire::encode_certificate(certificate(owner, endpoint.id())?)?,
            wire::MAX_CERTIFICATE,
        )
        .await?;
        authenticate(&connection, &mut recv, owner, trust).await?;
        Ok((connection, send, recv))
    })
    .await
    .context("Operator authentication timed out")?
}

async fn call_remote(
    endpoint: &Endpoint,
    address: EndpointAddr,
    owner: &OwnerKeypair,
    trust: &TrustStore,
    request: &Request,
) -> Result<Reply> {
    let remote = address.id;
    let (_connection, mut send, mut recv) =
        open_authenticated_stream(endpoint, address, owner, trust).await?;
    let id = request_id()?;
    let applying = matches!(request, Request::ApplyConfig { .. });
    let deadline = if applying {
        APPLY_TIMEOUT + Duration::from_secs(5)
    } else {
        REQUEST_TIMEOUT
    };
    tokio::time::timeout(deadline, async {
        let frame = request.encode(id, endpoint.id(), remote)?;
        wire::write(&mut send, &frame, wire::MAX_MESSAGE).await?;
        send.finish()?;
        wire::decode_reply(
            wire::read(&mut recv, wire::MAX_MESSAGE).await?,
            id,
            remote,
            request,
        )
    })
    .await
    .context(if applying {
        "Operator apply timed out. Outcome unknown. Read the current revision before retrying."
    } else {
        "Operator request timed out"
    })?
    .with_context(|| {
        if applying {
            "Apply outcome unknown. Read the current revision before retrying."
        } else {
            "Operator request failed"
        }
    })
}

fn request_id() -> Result<u64> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("generate owner-control request ID"))?;
    Ok(u64::from_ne_bytes(bytes).max(1))
}

fn parse_target(token: &str) -> Result<EndpointAddr> {
    let (id, address) = token
        .split_once('@')
        .context("expected an Operator endpoint token ID@IP:PORT")?;
    let address: SocketAddr = address.parse().context("invalid Operator address")?;
    ensure!(
        !address.ip().is_unspecified() && address.port() != 0,
        "Operator address must be concrete"
    );
    Ok(EndpointAddr::new(id.parse()?).with_ip_addr(address))
}

fn read_identity(path: &std::path::Path) -> Result<SecretKey> {
    Ok(SecretKey::from_bytes(&load_node_key_bytes_from_path(path)?))
}

fn new_key() -> Result<SecretKey> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("generate Operator endpoint key"))?;
    Ok(SecretKey::from_bytes(&bytes))
}

fn load_owner(path: &std::path::Path) -> Result<OwnerKeypair> {
    if !mesh_llm_identity::keystore_metadata(path)?.encrypted {
        return Ok(load_keystore(path, None)?);
    }
    if let Ok(passphrase) = std::env::var("OPERATOR_OWNER_PASSPHRASE") {
        let passphrase = zeroize::Zeroizing::new(passphrase);
        return Ok(load_keystore(path, Some(passphrase.as_str()))?);
    }
    load_owner_keypair_from_keychain(path).map_err(|error| {
        anyhow::anyhow!(
            "unlock owner key through the keychain or OPERATOR_OWNER_PASSPHRASE: {error:?}"
        )
    })
}

fn trust_store_path(path: Option<PathBuf>) -> Result<PathBuf> {
    Ok(path
        .map(Ok)
        .unwrap_or_else(mesh_llm_identity::default_trust_store_path)?)
}

fn read_trust(path: Option<PathBuf>) -> Result<TrustStore> {
    Ok(load_trust_store(&trust_store_path(path)?)?)
}

fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn certificate(owner: &OwnerKeypair, id: iroh::EndpointId) -> Result<SignedNodeOwnership> {
    Ok(sign_node_ownership(
        owner,
        id.as_bytes(),
        now_ms()? + CERTIFICATE_LIFETIME_MS,
        None,
        None,
    )?)
}

async fn authenticate(
    connection: &Connection,
    recv: &mut iroh::endpoint::RecvStream,
    owner: &OwnerKeypair,
    trust: &TrustStore,
) -> Result<SignedNodeOwnership> {
    let certificate = wire::decode_certificate(wire::read(recv, wire::MAX_CERTIFICATE).await?)?;
    verify_peer(&certificate, connection.remote_id(), owner, trust)?;
    Ok(certificate)
}

fn verify_peer(
    certificate: &SignedNodeOwnership,
    endpoint: iroh::EndpointId,
    owner: &OwnerKeypair,
    trust: &TrustStore,
) -> Result<()> {
    ensure!(
        trust.policy != TrustPolicy::Allowlist,
        "owner control requires same-owner trust"
    );
    let verdict = verify_node_ownership(
        Some(certificate),
        endpoint.as_bytes(),
        trust,
        TrustPolicy::RequireOwned,
        now_ms()?,
    );
    if !verdict.verified || verdict.owner_id.as_deref() != Some(owner.owner_id().as_str()) {
        bail!("Operator endpoint does not belong to the same owner");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
