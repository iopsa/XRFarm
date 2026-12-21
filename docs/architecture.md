# Architecture

XRFarm is a single Rust program: a Steam trading-card farming bot
with a built-in web panel. It is inspired by ArchiSteamFarm (ASF),
whose behaviour, config format, and IPC API shape serve as the
specification; no ASF code is copied.

## Layout

```
app/        binary entry point, bot lifecycle, farming loop
crates/xrf-core/   farming, trading, card/badge logic
crates/xrf-config/ config and database JSON (ASF-compatible shapes)
crates/xrf-commands/ command parsing and dispatch
crates/xrf-ipc/    HTTP API and static panel serving
crates/xrf-steam/  Steam client abstraction and web calls
crates/protocol/   Steam network protocol (based on steamkit-rs v1.1.1)
crates/protocol-protos/ Steam protobuf types (steam/gc only; per-game sets trimmed)
panel/             web panel (Leptos, compiled to WebAssembly)
config/            example configuration
scripts/           release packaging/verify, install, backup, bundle
                   report, clutter cleanup, non-root preflight
.github/workflows/ CI, cargo-audit, tag-driven release
docs/operations.md operations runbook (deploy/backup/CSP/HSTS/non-root)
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
- The panel is served with a CSP that blocks external loads, framing,
  plugins, and base-uri hijack. Two relaxations are retained
  deliberately: `'unsafe-inline'` for script/style (the panel shell
  carries inline boot script/styles) and `'wasm-unsafe-eval'`
  (WebAssembly compilation only, not JS `eval()`). HSTS is sent only
  for requests that provably arrived over HTTPS via a loopback proxy.
  Rationale and removal path: `docs/operations.md`.

## Panel notes

The panel (`panel/`, Leptos compiled to WebAssembly) is deliberately not a
member of the backend Cargo workspace, so backend builds never pull in the
WASM toolchain. Build it with `trunk build --release` in `panel/`; the
resulting `panel/dist/` is a static site. The backend serves `$XRF_WWW_DIR`
if set, else `www/` next to the executable, else `./www` — the first one
containing an `index.html` wins. Extensionless paths fall back to
`index.html` (SPA routing); unknown `/Api/*` paths stay JSON 404. Static
files are public by design; the panel prompts for the IPC password when the
API answers 401. For design work, `?mock=1` seeds fake data (polling
disabled) and `?theme=light`/`?theme=dark` forces a theme.

The Password Encrypt and IPC Hash tool pages are implemented
(`panel/src/pages/tools.rs`). Known panel gaps: Mass Editor enum
fields render as numeric inputs without schema option labels and
apply runs sequentially; the panel is English-only and has no
automated UI tests yet.

Serving notes: `.wasm` must be served as `application/wasm`, and the CSP
`script-src` includes `'wasm-unsafe-eval'` (WASM compilation only, not
JavaScript `eval()`). Hashed Trunk bundles are cached immutably;
`index.html` revalidates every load. Trunk emits `modulepreload` (JS)
and `preload` (WASM) hints into `index.html`; do not hand-add them.
The backend serves static files uncompressed, so a reverse proxy should
gzip/brotli `application/wasm` (and JS/CSS/HTML) — snippets and bundle
budgets are in `docs/operations.md`, measured by
`scripts/panel-bundle-report.sh`. Release artifacts stamp provenance
into `www/.xrfarm-manifest`; deploy packaged artifacts
(`scripts/package-release.sh` + `scripts/verify-release.sh`), never a
bare `panel/dist/` copy.
