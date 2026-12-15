<p align="center">
  <img src="assets/brand/apicraft-256.png" width="112" height="112" alt="APICraft icon">
</p>

<h1 align="center">APICraft</h1>

<p align="center">
  <b>A fast, local-first, Git-friendly API client written from scratch in pure Rust.</b><br>
  Built as a clean-room, Bruno-compatible (<code>.bru</code>) community app for the <a href="https://getartcraft.com/">ArtCraft</a> ecosystem.
</p>

<p align="center">
  <img alt="100% Pure Safe Rust" src="https://img.shields.io/badge/100%25-Pure%20Rust-b7410e?style=flat-square&logo=rust">
  <img alt="Linux · Windows · macOS" src="https://img.shields.io/badge/Linux%20%C2%B7%20Windows%20%C2%B7%20macOS-native-26282e?style=flat-square">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-3a3a3a?style=flat-square">
</p>

<p align="center">
  <img src="docs/screenshots/apicraft-workbench.png" alt="APICraft desktop workbench showing a .bru collection, request editor, and response viewer" width="900">
</p>

APICraft reads and writes `.bru` collections — the plain-text format used by Bruno — so an existing
collection opens as it is and stays reviewable in Git. APICraft is an independent, clean-room
implementation and is not affiliated with Bruno.

## What it does

- **Desktop workbench** on Craft's app shell and theme (`craft-libs`): collection tree, request
  tabs, editors for params, body (JSON, text, XML, GraphQL, form, multipart), headers, auth,
  variables, scripts, assertions, tests and docs; a response viewer with JSON colouring, headers,
  check results and a timeline with the sent request and a curl export.
- **Environments** with `{{variables}}`, `.env` values and secrets kept outside the collection,
  in your user config folder.
- **HTTP/1.1 over HTTPS** (rustls with the platform's certificate store), redirects, proxies
  from `HTTPS_PROXY`/`NO_PROXY`, gzip and brotli.
- **Scripts and tests** in [Rhai](https://rhai.rs), a sandboxed Rust scripting language, plus
  declarative assertions (`res.status: eq 200`, `res.body.items: length 3`, ...).
- **Collection runner** in the app and on the command line, with variables chaining from one
  request to the next.
- **Agent-ready**: every action is an engine command with a dotted id (`request.run`,
  `env.set_var`, ...) shared by the GUI, the CLI, a JSON control channel and an MCP server.

## Install

Download the installer or portable archive for your platform from
[Releases](https://github.com/jayll1303/APICraft/releases) (`.AppImage`, `.deb`, `.tar.gz` on Linux;
`.msi` and `-portable.zip` on Windows; universal `.dmg` on macOS) and verify it against
`SHA256SUMS.txt`. Each package includes both `apicraft` (the desktop app) and `apicraft-cli`.

## Use

```bash
apicraft                                   # open the desktop app
apicraft path/to/collection                # open it with a collection

apicraft-cli list examples/sample-collection
apicraft-cli run examples/sample-collection get-health.bru --env local
apicraft-cli runner examples/sample-collection --bail --json
apicraft-cli curl examples/sample-collection create-item.bru
apicraft-cli exec collection.list '{}' --collection examples/sample-collection
apicraft-cli control --collection examples/sample-collection   # JSON lines on stdin/stdout
apicraft-cli mcp --collection examples/sample-collection       # MCP server on stdio
apicraft-cli commands                                          # every engine command
```

Desktop shortcuts: Ctrl+Enter sends, Ctrl+S saves, Ctrl+W closes the tab (Cmd on macOS).

## Scripts

Scripts are Rhai, not JavaScript. A collection written for Bruno keeps its scripts on disk
untouched, but JavaScript scripts do not run until they are ported. In a script:

```rhai
// before the request
req.set_header("X-Request-Id", "42");
vars.set("started", "yes");

// after the response, and in tests
vars.set("token", res.body.token);
test("created", || expect(res.status == 201));
```

## Build from source

```bash
cargo run -p xtask -- ci        # layers, pins, fmt, clippy, tests
cargo run -p apicraft           # desktop app
cargo run -p apicraft-cli -- commands
```

The toolchain is pinned in `rust-toolchain.toml`. The desktop app uses `craft-libs`, pinned by
commit, together with Craft's forks of egui and winit (see `[patch.crates-io]` in `Cargo.toml`);
`cargo run -p xtask -- pins` checks that every egui crate comes from that fork.

## Layout

| Crate | Role |
| --- | --- |
| `crates/core` | `.bru` parser and writer, collections, environments, interpolation |
| `crates/http` | request preparation, HTTPS transport, assertions |
| `crates/script` | Rhai sandbox for scripts and tests (no APICraft dependencies) |
| `crates/engine` | engine commands, sessions, runs, secrets, history |
| `crates/mcp` | MCP server over the engine commands |
| `crates/ui-egui` | desktop workbench on craft-libs |
| `apps/apicraft`, `apps/apicraft-cli` | the two binaries |

See [AGENTS.md](AGENTS.md) for the rules every change follows and [docs/gaps.md](docs/gaps.md)
for what is not done yet.

## License

MIT OR Apache-2.0.
