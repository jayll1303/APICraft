# Known Gaps (Honest Status)

| Area | Status | Notes |
| --- | --- | --- |
| `.bru` parser & serializer | Implemented | Supports `meta`, HTTP blocks, query/path params, headers, auth, bodies, vars, assertions, scripts, docs, and `~` disabled keys. |
| Environment & `{{var}}` interpolation | Implemented | Supports `environments/*.bru` and `vars:secret` declarations. |
| HTTP execution | Partial | Plain HTTP/1.1 works out of the box with zero external dependencies; HTTPS/TLS (`rustls`) and HTTP/2 are slated for M4. |
| Pre/Post scripts | Not built | Parsed and preserved in `.bru`, execution sandbox (Rhai) slated for M4. |
| Desktop GUI (`egui`) | Scaffolded | 3-pane state machine and command wiring are in `crates/ui-egui`; `eframe` + `craft-ui` rendering hooks are gated for M3. |
| CLI & MCP Server | Implemented | `apicraft-cli` supports `list`, `run`, `commands`, and `mcp` (JSON-RPC 2.0 over stdio). |
