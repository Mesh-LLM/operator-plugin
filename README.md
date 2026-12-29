# Operator

Operator is an external MeshLLM plugin for managing a mesh. The
dashboard shows the local node state, the number of connected peers, and the
models available across the mesh. Operator also provides a schema-driven
editor with undo, redo, TOML review and revision checks. Use the model controls
for immediate lifecycle requests or edit a deployment and save it for startup.
The CLI can operate on individual nodes or an explicit fleet.

The [documentation site](docs-site/) follows the MeshLLM example plugin's
Nextra and Pagefind setup. Run `npm ci && npm run build` from `docs-site` to
produce the static site and search index.

## Build and install

Build and validate locally with `just build` and `just check`. Run the console
access tests with `node --test tests/console-access.mjs` on Node 24. Package the
binary, runtime-generated manifest, and browser bundle for the Mesh installer:

```sh
mkdir -p target/package/operator
cp target/debug/mesh-operator target/package/operator/operator
cp plugin.toml target/package/operator/
cp -R bundle target/package/operator/
target/debug/mesh-operator --print-package-manifest > target/package/operator/plugin-manifest.json
tar -czf target/operator-local.tar.gz -C target/package operator
mesh-llm plugins install --archive target/operator-local.tar.gz --name operator
```

On Windows, copy the binary as `operator.exe` and create a ZIP archive. Start MeshLLM
and open **Operator** in the console. You can promote it to a primary tab in
Configuration → Plugins.

## Unlock the configuration editor

Operator 0.1.1 requires Mesh with `runtime_control.v1` and
`owner_http_bindings.v1`. Upgrade the host before installing this version.
The read-only dashboard uses the normal local status and models APIs.

1. Open **Node configuration** in the local Mesh console.
2. Choose **owner-control-token-v2** beside the running node's owner keystore.
   Keep the keystore private. Only select the token file in a trusted console.
3. Review and save your changes. Choose **Lock configuration** before leaving
   an unattended browser. Locking discards any unsaved draft.

The browser reads the generated token in memory and sends it in the
Authorization header only to Operator's local configuration, preview and
model routes. Mesh verifies it before invoking the plugin. Leaving the page,
reloading or a rejected credential locks the editor. If access is denied,
select the token for that node. Keep the file private and use the remote
CLI for administration from another machine.

## Release

A `v*` tag builds archives for Linux x86-64 and ARM64, macOS ARM64, and
Windows x86-64 and ARM64. All archives carry the plugin manifest and dashboard
bundle. Build and release scaffolding comes from the
[MeshLLM example plugin](https://github.com/Mesh-LLM/example-plugin).

## Remote administration

Operator exchanges the original [owner-control Protobuf messages](proto/owner_control.proto)
over its own QUIC endpoint using `mesh-operator/1`. The listener and the caller must present endpoint certificates from the same Mesh
owner. The target token pins the Operator endpoint key. Generate an identity
for each side and keep each key file private.

```sh
mesh-operator keygen ./operator-server.key
mesh-operator keygen ./operator-client.key
mesh-operator endpoint ./operator-server.key 192.0.2.10:7447
```

The address in the example represents the target's reachable UDP address.
Configure the installed plugin on the target with explicit listener arguments:

```toml
[[plugin]]
name = "operator"
enabled = true
web_ui_enabled = true
args = [
  "--admin-bind", "0.0.0.0:7447",
  "--admin-identity", "/path/to/operator-server.key",
  "--owner-key", "/path/to/owner-key.json",
]
```

On Windows, write the paths in single quotes, such as
`'C:\Users\me\operator-server.key'`: TOML reads a backslash in double quotes as
an escape. Windows Firewall also asks about `operator.exe` the first time the
listener starts. Until it is allowed, callers on other machines get
`Operator connection timed out`.

The QUIC listener authenticates the remote owner independently of the browser
token. Runtime requests use the initialized plugin's `runtime_control.v1`
channel. Use a keychain-backed owner keystore or provide
`OPERATOR_OWNER_PASSPHRASE` through the launch environment for an encrypted
keystore.

```sh
mesh-operator get-config --endpoint "$OPERATOR_ENDPOINT" \
  --identity ./operator-client.key --owner-key ./owner-key.json
```

Pass `--follow` to report changed revisions. Use `apply-config` with
`--expected-revision` and a JSON document containing a `config` object.
Use `scan-inventory`, `model`, and `kv-cache` for runtime operations. Clear and
prune require `--yes`. Run
`mesh-operator <command> --help` for arguments. Previous Mesh owner-control
endpoint tokens must be replaced with Operator tokens.

## Upgrade and manage a fleet

Use Mesh [7b1feb5e0197830954103f26cbf64977e34ae7bf](https://github.com/Mesh-LLM/mesh-llm/commit/7b1feb5e0197830954103f26cbf64977e34ae7bf)
or a compatible build with owner-checked bindings, node status and inventory snapshots. Mesh 0.80.0
lacks this interface. Back up the config and stop the old node. Remove
`[owner_control]`, install Operator, configure the listener as above and restart.
Use a new endpoint token for each server. To roll back, stop Mesh and restore
the previous binary and configuration together.

Run these commands with the client key and the owner key for the target nodes.
The executable in a release archive is named `operator` (`operator.exe` on Windows).
Use that path in place of `mesh-operator` when running directly from an archive.

```sh
mesh-operator fleet --file nodes.toml enroll east --endpoint "$EAST" --identity ./operator-client.key --owner-key ./owner-key.json
mesh-operator fleet --file nodes.toml enroll west --endpoint "$WEST" --identity ./operator-client.key --owner-key ./owner-key.json
mesh-operator fleet --file nodes.toml list
mesh-operator fleet --file nodes.toml status --all --identity ./operator-client.key --owner-key ./owner-key.json
mesh-operator fleet --file nodes.toml scan-inventory --target east --target west --identity ./operator-client.key --owner-key ./owner-key.json
```

Enrollment verifies access before storing the endpoint in the local TOML file.
Protect the file and edit it to remove a node. Use `status --watch` for a fresh
authenticated sample every two seconds. Fleet commands report each result
separately. A failed batch can leave successful changes on other nodes.
Check those results before retrying. If an apply times out, read the current
configuration and revision to determine whether Mesh persisted it.
