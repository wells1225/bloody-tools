# Changelog

## 0.9.0 (Unreleased)

- Opt in to `mcp --catalog FILE --hot-swap` to refresh tool definitions during a session. Launch settings stay pinned and in-flight calls finish against their original catalog.
- Publish a complete catalog atomically with `index --replace MANIFEST CATALOG`. Plain `index` still refuses existing files.
- Get a `schema_mismatch` result for clearly stale arguments before a backend starts. Small input schemas are included to help clients correct the call.
- See the [hot-swap guide](docs/hot-swap.md) for client compatibility, troubleshooting and the [reproducible benchmark](examples/hot_swap.rs).
