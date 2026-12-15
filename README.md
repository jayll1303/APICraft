# APICraft

A fast, local-first, Git-friendly API client written from scratch in pure Rust — designed as a clean-room, Bruno-compatible community app for the [ArtCraft](https://getartcraft.com/apps) ecosystem.

## Principles

- **Pure Safe Rust**: Zero Electron, zero web views, `unsafe_code = "forbid"`, never-crash error handling.
- **Your Collections, Your Files**: Reads and writes plain-text `.bru` files directly on disk so you can version APIs in Git.
- **Command-First & Agent-Ready**: Every action is a typed Engine Command shared across the desktop GUI, headless CLI (`apicraft-cli`), and built-in MCP server (`apicraft-cli mcp`).
- **Dual-Licensed**: MIT OR Apache-2.0.

## Quick Start

```bash
# Run full quality gate (fmt, clippy, tests, layering)
cargo run -p xtask -- ci

# List requests in the sample collection
cargo run -p apicraft-cli -- list examples/sample-collection

# List all registered engine commands
cargo run -p apicraft-cli -- commands

# Start the stdio MCP server
cargo run -p apicraft-cli -- mcp
```
