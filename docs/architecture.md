# Architecture

XRFarm is a single Rust program: a Steam trading-card farming bot
with a built-in web panel. It is inspired by ArchiSteamFarm (ASF),
whose behaviour, config format, and IPC API shape serve as the
specification; no ASF code is copied.

## Layout

```
app/xrfarm/        binary entry point, bot lifecycle, farming loop
crates/xrf-core/   farming, trading, card/badge logic
crates/xrf-config/ config and database JSON (ASF-compatible shapes)
crates/xrf-commands/ command parsing and dispatch
crates/xrf-ipc/    HTTP API and static panel serving
crates/xrf-steam/  Steam client abstraction and web calls
crates/protocol/   Steam network protocol (based on steamkit-rs v1.1.1)
crates/protocol-protos/ Steam protobuf types
panel/             web panel (Leptos, compiled to WebAssembly)
config/            example configuration
```

## Compatibility contract

Routes, JSON field names, and the `{ Success, Message, Result }`
envelope match ASF's IPC so existing tooling and config folders
keep working. Config and `.db` files are ASF-shaped JSON, read and
written field for field; unknown fields are preserved on save.

All Steam access goes through the `xrf-steam` client trait. The
production implementation uses the internal `crates/protocol`; tests
use a fake implementation, so no live Steam account is needed to
run the test suite.

## Security notes

- The panel/IPC is always on; protect it with an IPC password and
  do not expose it directly to the internet.
- Config files may contain passwords and tokens: they are written
  with restrictive permissions and must never be logged.
- The panel is served with a strict CSP; the only relaxation is
  `'wasm-unsafe-eval'`, required for WebAssembly compilation.
