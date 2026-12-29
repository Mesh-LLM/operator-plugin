//! An explicit local address book. Commands never discover or select targets implicitly.
use super::{ModelAction, Request, Target, parse_target};
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Duration,
};

type Nodes = BTreeMap<String, String>;

#[derive(Debug, Args)]
pub(crate) struct Fleet {
    /// TOML mapping names to pinned Operator endpoint tokens.
    #[arg(long)]
    file: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print the configured names and endpoints without dialing them.
    List,
    /// Check same-owner access and append one entry to the address book.
    Enroll {
        name: String,
        #[command(flatten)]
        target: Target,
    },
    /// Read status on selected nodes. --watch refreshes every two seconds.
    Status {
        #[command(flatten)]
        selection: Selection,
        #[arg(long)]
        watch: bool,
    },
    /// Submit the same model intent to selected nodes.
    Model {
        #[command(flatten)]
        selection: Selection,
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Refresh inventory on selected nodes.
    ScanInventory {
        #[command(flatten)]
        selection: Selection,
    },
}

#[derive(Debug, Args)]
struct Selection {
    #[arg(long)]
    identity: PathBuf,
    #[arg(long)]
    owner_key: PathBuf,
    #[arg(long)]
    trust_store: Option<PathBuf>,
    /// Select a name. Repeat for multiple nodes.
    #[arg(long, required_unless_present = "all", conflicts_with = "all")]
    target: Vec<String>,
    #[arg(long)]
    all: bool,
}

fn select(nodes: &Nodes, names: &[String], all: bool) -> Result<Nodes> {
    ensure!(all == names.is_empty(), "select names or --all");
    let selected = if all {
        nodes.clone()
    } else {
        names
            .iter()
            .map(|name| {
                let token = nodes
                    .get(name)
                    .with_context(|| format!("unknown node {name}"))?;
                Ok((name.clone(), token.clone()))
            })
            .collect::<Result<Nodes>>()?
    };
    ensure!(!selected.is_empty(), "empty fleet");
    let mut ids = BTreeSet::new();
    for (name, token) in &selected {
        ensure!(!name.trim().is_empty(), "empty node name");
        ensure!(
            ids.insert(parse_target(token)?.id),
            "duplicate endpoint at {name}"
        );
    }
    Ok(selected)
}

impl Fleet {
    pub(super) async fn run(self) -> Result<()> {
        let mut nodes: Nodes = match std::fs::read_to_string(&self.file) {
            Ok(contents) => toml::from_str(&contents)?,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && matches!(self.command, Command::Enroll { .. }) =>
            {
                Nodes::new()
            }
            Err(error) => return Err(error.into()),
        };
        let (selection, request, watch) = match self.command {
            Command::List => {
                println!("{}", serde_json::to_string_pretty(&nodes)?);
                return Ok(());
            }
            Command::Enroll { name, target } => {
                ensure!(!nodes.contains_key(&name), "name already enrolled");
                let new_entry = Nodes::from([(name.clone(), target.endpoint.clone())]);
                nodes.insert(name.clone(), target.endpoint.clone());
                select(&nodes, &[], true)?;
                let reply = target.call(Request::NodeStatus).await?;
                ensure!(reply.status == 200, "status refused ({})", reply.status);
                // Do not overwrite an existing address book or discard its comments.
                let mut output = std::fs::OpenOptions::new()
                    .create(true)
                    .read(true)
                    .append(true)
                    .open(&self.file)?;
                use std::io::{Read, Write};
                output.try_lock().context("address book in use")?;
                let mut current = String::new();
                output.read_to_string(&mut current)?;
                nodes.remove(&name);
                ensure!(
                    toml::from_str::<Nodes>(&current)? == nodes,
                    "address book changed during enrollment, retry"
                );
                writeln!(output, "\n{}", toml::to_string(&new_entry)?)?;
                return Ok(());
            }
            Command::Status { selection, watch } => (selection, Request::NodeStatus, watch),
            Command::ScanInventory { selection } => (selection, Request::ScanInventory, false),
            Command::Model { selection, action } => {
                (selection, Request::ModelIntent { intent: action }, false)
            }
        };
        let targets = select(&nodes, &selection.target, selection.all)?;
        loop {
            let mut results = BTreeMap::new();
            let mut pending = tokio::task::JoinSet::new();
            let mut batch = targets.iter();
            let mut failed = false;
            loop {
                while pending.len() < 8 {
                    let Some((name, token)) = batch.next() else {
                        break;
                    };
                    let name = name.clone();
                    let target = Target {
                        endpoint: token.clone(),
                        identity: selection.identity.clone(),
                        owner_key: selection.owner_key.clone(),
                        trust_store: selection.trust_store.clone(),
                    };
                    let request = request.clone();
                    pending.spawn(async move { (name, target.call(request).await) });
                }
                let Some(outcome) = pending.join_next().await else {
                    break;
                };
                let (name, result) = outcome?;
                let value = match result {
                    Ok(reply) => {
                        failed |= !(200..300).contains(&reply.status);
                        json!({"status":reply.status,"body":reply.body})
                    }
                    Err(error) => {
                        failed = true;
                        json!({"error":format!("{error:#}")})
                    }
                };
                results.insert(name, value);
            }
            println!("{}", serde_json::to_string(&results)?);
            if !watch {
                ensure!(!failed, "at least one node failed");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mutations_require_explicit_distinct_targets() {
        let id = iroh::SecretKey::from_bytes(&[9; 32]).public();
        let nodes = Nodes::from([
            ("a".into(), format!("{id}@127.0.0.1:9999")),
            ("b".into(), format!("{id}@127.0.0.1:9998")),
        ]);
        assert!(select(&nodes, &[], false).is_err());
        assert!(select(&nodes, &[], true).is_err());
        assert!(select(&nodes, &["unknown".into()], false).is_err());
        assert_eq!(select(&nodes, &["a".into()], false).unwrap().len(), 1);
    }
}
