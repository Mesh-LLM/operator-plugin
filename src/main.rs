use anyhow::Result;
use clap::Parser;

#[tokio::main]
async fn main() -> Result<()> {
    // The host inherits the plugin process's stderr, so these lines land in
    // the node's log stream next to its own events. Info by default; an
    // operator narrows it by setting RUST_LOG before starting the node.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    mesh_operator::run(mesh_operator::Args::parse()).await
}
