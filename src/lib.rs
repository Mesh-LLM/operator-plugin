//! Operator's MeshLLM plugin registration and runtime.

mod control;

use anyhow::{Context, Result};
use clap::Parser;
use control::HostControl;
use mesh_llm_plugin::{
    Plugin, PluginContext, PluginMetadata, PluginRuntime, SimplePlugin, capability,
    host_capabilities, http, package_manifest_json, plugin, plugin_server_info, web_ui,
    web_ui_bundle, web_ui_page,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Parser)]
#[command(version, about)]
pub struct Args {
    /// Print the manifest consumed by the MeshLLM plugin installer.
    #[arg(long)]
    print_package_manifest: bool,
    #[command(flatten)]
    listener: control::ListenerArgs,
    #[command(subcommand)]
    command: Option<control::Command>,
}

fn operator_plugin(host: HostControl) -> SimplePlugin {
    let plugin = plugin! {
        metadata: PluginMetadata::new(
            "operator",
            VERSION,
            plugin_server_info(
                "mesh-operator",
                VERSION,
                "Operator",
                "Operator console for MeshLLM",
                None::<String>,
            ),
        ),
        // Remote administration is one privileged host capability: without it
        // this plugin has nothing to do, so a host that cannot serve it must
        // refuse the plugin at startup rather than answer its first click.
        provides: [capability(host_capabilities::RUNTIME_CONTROL)],
        web_ui: [web_ui()
            .bundle(web_ui_bundle("main", "bundle"))
            .page(
                web_ui_page("dashboard", "Operator", "dashboard", "dashboard.js")
                    .bundle_id("main")
                    .primary_placement(),
            )
            .page(
                web_ui_page("configuration", "Node configuration", "configuration", "configuration.js")
                    .bundle_id("main"),
            ),
        ],
        http: [
            http::get("/config")
                .description("Read the node configuration snapshot and its revision")
                .handle(|_args, context| control::pages::read_config(context)),
            http::put("/config")
                .description("Apply a configuration at the revision the caller read")
                .handle(|args, context| control::pages::apply_config(args, context)),
            http::post("/preview")
                .description("Preview the draft configuration as TOML")
                .handle(|args, _| Box::pin(async move { control::pages::preview(args) })),
            http::post("/model")
                .description("Submit a local model lifecycle operation")
                .handle(|args, context| control::pages::model(args, context)),
        ],
        on_initialized: {
            let host = host.clone();
            move |context: &mut PluginContext<'_>| {
                let host = host.clone();
                Box::pin(async move {
                    host.attach(context);
                    Ok(())
                })
            }
        },
    };

    // The HTTP DSL creates LOCAL bindings. Protect every route before the
    // SDK negotiates owner_http_bindings.v1 or publishes the manifest.
    let mut manifest = plugin.manifest().expect("Operator declares a manifest");
    for binding in &mut manifest.http_bindings {
        binding.access = mesh_llm_plugin::proto::HttpBindingAccess::Owner as i32;
    }
    plugin.with_manifest(manifest)
}

pub async fn run(args: Args) -> Result<()> {
    if let Some(command) = args.command {
        return command.run().await;
    }
    let host = HostControl::default();
    let plugin = operator_plugin(host.clone());
    if args.print_package_manifest {
        let manifest = plugin.manifest().context("Operator plugin manifest")?;
        println!("{}", package_manifest_json(&manifest)?);
        return Ok(());
    }

    control::with_listener(args.listener, host, PluginRuntime::run(plugin)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashboard_manifest_points_to_shipped_entrypoint() {
        let manifest = operator_plugin(HostControl::default()).manifest().unwrap();
        let web_ui = manifest.web_ui.unwrap();
        let [bundle] = web_ui.bundles.as_slice() else {
            panic!("expected one UI bundle");
        };
        assert_eq!(
            web_ui
                .pages
                .iter()
                .map(|page| page.id.as_str())
                .collect::<Vec<_>>(),
            ["dashboard", "configuration"]
        );
        for page in web_ui.pages {
            assert_eq!(page.bundle_id, bundle.id);
            assert!(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(&bundle.root_path)
                    .join(&page.entry_script)
                    .is_file()
            );
        }
    }

    #[test]
    fn the_manifest_declares_the_capability_and_the_page_routes() {
        let manifest = operator_plugin(HostControl::default()).manifest().unwrap();
        assert!(
            manifest
                .capabilities
                .iter()
                .any(|capability| capability == host_capabilities::RUNTIME_CONTROL),
            "a host that cannot serve runtime_control.v1 must refuse this plugin"
        );
        assert!(
            manifest.operations.is_empty(),
            "HTTP handlers must stay private to owner-checked bindings"
        );
        for binding in &manifest.http_bindings {
            assert_eq!(
                binding.access,
                mesh_llm_plugin::proto::HttpBindingAccess::Owner as i32,
                "{}",
                binding.path
            );
        }
        let routes = manifest
            .http_bindings
            .iter()
            .map(|binding| {
                (
                    mesh_llm_plugin::proto::HttpMethod::try_from(binding.method)
                        .unwrap()
                        .as_str_name(),
                    binding.path.as_str(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            routes,
            [
                ("HTTP_METHOD_GET", "/config"),
                ("HTTP_METHOD_PUT", "/config"),
                ("HTTP_METHOD_POST", "/preview"),
                ("HTTP_METHOD_POST", "/model")
            ]
        );
    }
}
