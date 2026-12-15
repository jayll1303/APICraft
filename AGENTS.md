# APICraft Engineering Rules (Humans & AI Agents)

1. **Pure Safe Rust Only**: `unsafe_code = "forbid"`. No JavaScript/TypeScript or Electron.
2. **Never Crash**: Non-test code must never use `unwrap()`, `expect()`, `panic!()`, `todo!()`, `unimplemented!()`, or `unreachable!()`. Propagate errors via `Result` and `?`.
3. **Clean-Room**: Never copy code, icons, or wording from Bruno or other API clients. Implement `.bru` compatibility strictly from public specifications.
4. **Commands, Not Handlers**: Every user-visible feature must be an Engine Command in `crates/engine` with a dotted ID (e.g., `request.run`), shared across GUI, CLI, and MCP.
5. **Strict Layering**: Run `cargo run -p xtask -- layers` before every PR. Dependency direction is strictly:
   `core` -> `http` -> `engine` -> (`mcp`, `ui-egui`) -> (`apps/apicraft`, `apps/apicraft-cli`).
   `script` (Rhai sandbox) depends on no APICraft crate and is used only by `engine`.
6. **Quality Gate**: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` must all pass.
