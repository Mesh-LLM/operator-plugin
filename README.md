# Operator

Operator is an external MeshLLM plugin for managing a mesh. The initial
dashboard shows the local node state, the number of connected peers, and the
models available across the mesh. Operator also provides a revision-aware JSON
configuration editor and a remote administration CLI.

The [documentation site](docs-site/) follows the MeshLLM example plugin's
Nextra and Pagefind setup. Run `npm ci && npm run build` from `docs-site` to
produce the static site and search index.

## Build and install

Build and validate locally with `just build` and `just check`. Package the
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

The listener needs no local credential: every runtime request reaches the node
through the plugin's `runtime_control.v1` channel, which Mesh grants to the
plugin process at initialization. Nothing listens on the Mesh HTTP port for
administration. Use a keychain-backed owner keystore or provide
`OPERATOR_OWNER_PASSPHRASE` through the launch environment for an encrypted
keystore.

The installed Mesh build must advertise the `runtime_control.v1` host
capability. Operator refuses to start against a host that does not, so an older
Mesh build cannot silently half-work.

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
