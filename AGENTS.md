# Bloody Tools

Bloody Tools is a synchronous Rust CLI, JSON-lines worker, and stdio MCP server.

- Define native command names, parameters, session capabilities, and handlers in `src/catalog.rs`.
- Keep argument validation and execution shared across `src/cli.rs` and `src/protocol.rs`.
- Preserve the workspace boundary in `src/workspace.rs` and the size limits in `src/lib.rs`.
- Treat a backend catalog as trusted launch configuration. Keep registration explicit.
- Keep one specialist live by default. A catalog may raise the limit with `max_live`. Never retry a call that may have reached a backend.
- Keep machine-specific profiles, audit records, and binaries under ignored paths.
- `src/backends/setup/switch/` moves servers into Bloody Tools: carry a server over exactly, or leave it and say why.

## Checks

- Use `cargo fmt --all -- --check` and `cargo clippy --locked -j 2 --all-targets -- -D warnings`.
- Build with `cargo build --release --locked -j 2`. Use the actual executable for CLI checks.
- Check the optional Node preparation helper with `cargo test --locked -j 2 --example prepare_node -- --test-threads=2`. The default suite only compiles this example.
- Builders run the affected integration target only, for example `cargo test --locked -j 2 --test sessions -- --test-threads=2`.
- The parent runs `cargo test --locked -j 2 -- --test-threads=2`. The backend suite runs serially and invokes its own test executable as a fixture.
- Check measured performance with `examples/measure.rs` and the instructions in `docs/performance.md`.

## Ownership

- Keep all implementation, tests, and documentation with Codex.
- Cap builds and test runs at two workers. Keep the limits in `.cargo/config.toml`.
- Use synthetic inputs in a temporary workspace. Never run against live player files.
- Leave existing tools, MCP registrations, services, and shell profiles in place.
- Keep changes local until the owner requests a PR. Obtain independent Opus review before merge.
- The owner approves deployments, data deletion, permission changes, and new charges.
