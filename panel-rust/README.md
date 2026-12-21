# XRFarm panel — Rust/WASM (Leptos)

The XRFarm web panel rewritten in Rust with [Leptos](https://leptos.dev/)
(client-side rendering, compiled to WebAssembly). It talks to the exact
same IPC API as the Vue panel in [`../panel/`](../panel/) — same routes,
same `{ Success, Message, Result }` envelope, same `Authentication`
header — so the backend does not care which panel is served. This crate
is an original implementation (MIT, see `Cargo.toml`); design values
match the Vue panel it replaces.

Feature-by-feature status against the Vue panel lives in
[`PARITY.md`](PARITY.md).

This crate is deliberately **not** a member of the backend Cargo
workspace (it has its own `[workspace]` table), so backend builds and
tests never pull in the WASM toolchain.

## Build

Prerequisites:

- Rust with the WASM target: `rustup target add wasm32-unknown-unknown`
- [Trunk](https://trunkrs.dev/): `cargo install trunk`
  (on the Muse VM it is already at `~/.local/bin/trunk`)

```sh
cd panel-rust
trunk build --release
```

That produces `dist/` — a static site, nothing else:

```
dist/
  index.html                                  (the shell; always revalidated)
  logo.png                                    (unhashed; short cache)
  style-<hash>.css                            (hashed; immutable cache)
  xrfarm-panel-rust-<hash>.js                 (hashed; immutable cache)
  xrfarm-panel-rust-<hash>_bg.wasm            (hashed; immutable cache)
```

Trunk puts the hashed bundles at the `dist/` root (not under
`assets/` like the Vue/Vite build). The backend cache policy knows
both shapes.

For design work without a backend, `trunk serve` also works, and
`?mock=1` (below) seeds fake data.

## Serve it

The backend serves whatever directory is the panel `www` dir:
`$XRF_WWW_DIR` if set, else `www/` next to the executable, else
`./www` — the first one containing an `index.html` wins
(`www_dir()` in `crates/xrf-ipc/src/lib.rs`). Static files are public
by design; the panel itself prompts for the IPC password when the API
answers 401. Extensionless paths fall back to `index.html` (SPA
routing), unknown `/Api/*` paths stay JSON 404.

So serving the Rust panel is just pointing that at `dist/`:

```sh
XRF_WWW_DIR=/path/to/panel-rust/dist ./xrfarm --config /path/to/config
```

### Local test instance (zero bots, throwaway password)

From the repo root on a dev machine — builds the backend, runs it on
loopback port 18080 with a temp config dir, no bots, no Steam
credentials, dry-run posture (no `--live`):

```sh
export PATH=$HOME/.cargo/bin:$PATH
cargo build -p xrfarm --locked

mkdir -p /tmp/xrf-test-config
printf '%s\n' '{ "IPCPassword": "test-password", "IPCPasswordFormat": 0 }' \
  > /tmp/xrf-test-config/XRF.json
chmod 600 /tmp/xrf-test-config/XRF.json

XRF_WWW_DIR="$PWD/panel-rust/dist" \
XRF_IPC_BIND_ADDR="127.0.0.1:18080" \
  ./target/debug/xrfarm --config /tmp/xrf-test-config --dry-run
```

Then open <http://127.0.0.1:18080/> and log in with `test-password`,
or check from the shell:

```sh
curl -s http://127.0.0.1:18080/HealthCheck
curl -s -o /dev/null -w '%{http_code} %{content_type}\n' http://127.0.0.1:18080/
curl -s http://127.0.0.1:18080/api/xrf                                  # 401, no auth
curl -s -H 'Authentication: test-password' http://127.0.0.1:18080/api/xrf  # 200
```

Notes:

- `XRF_IPC_BIND_ADDR` pins the IPC bind address (`IP:port`). Without
  it, a set IPC password binds `0.0.0.0:1242` and no password binds
  `127.0.0.1:1242`. A non-loopback override with no password set is
  refused (fail-closed).
- `IPCPasswordFormat: 0` is plain text — fine for a throwaway local
  password, never for a real one (use the panel's hash flow).
- With zero bots, `GET /Api/Bot/XRF` answers HTTP 200 with
  `Success: false, "Couldn't find any bot named XRF!"` — that is the
  pre-existing backend behaviour both panels see on a fresh install,
  not a Rust-panel bug.
- Stop it with Ctrl-C. Nothing is left running and the only state is
  `/tmp/xrf-test-config` (delete it when done).

### Mock mode

Append `?mock=1` to the panel URL (e.g.
`http://127.0.0.1:18080/?mock=1`) to seed fake bots/data for
screenshots and design work without a backend. It never activates
unless explicitly requested in the URL, and polling is disabled while
it is on. `?theme=light` / `?theme=dark` forces a theme the same way.

## Cutover and rollback

The panel is only static files, so cutover is a directory swap. The
backend binary must be one that includes the WASM-serving fixes
(`application/wasm` MIME type + `'wasm-unsafe-eval'` in the CSP —
see below); an older binary will serve the shell but the browser
will refuse to compile the WASM module.

Cutover (either shape works):

1. **Env var:** set `XRF_WWW_DIR` to the Rust panel's `dist/`
   (absolute path) in the service environment and restart the
   backend. `www_dir()` is resolved once at startup, so the restart
   is required; bots reconnect as on any restart.
2. **Directory swap:** replace the contents of the existing `www/`
   next to the executable with the contents of `panel-rust/dist/`
   (keep a copy of the Vue build first, e.g. `www-vue-backup/`).
   No restart strictly needed for static files, but restart anyway
   if the binary was also updated for the CSP/MIME fixes.

Verify after cutover: load `/`, log in, check the bot list renders,
and confirm the `.wasm` request returns `200` with
`content-type: application/wasm` (browser dev tools → Network).

Rollback is the reverse: point `XRF_WWW_DIR` back at the Vue panel
build (or restore the backed-up `www/` contents) and restart.
`index.html` is served `no-store`, so browsers pick the rolled-back
shell up on the next reload; the hashed bundles of either panel are
immutable-cached under their own names and cannot collide. No config,
bot, or database state is touched by either direction — panel
preferences use the same localStorage keys and the same server
storage in both panels.

## CSP and WASM notes

Two backend details make the WASM panel work at all
(`crates/xrf-ipc/src/lib.rs`):

- **MIME type:** `.wasm` is served as `application/wasm`. Browsers
  refuse streaming WASM compilation for
  `application/octet-stream`.
- **CSP:** `script-src` includes `'wasm-unsafe-eval'`. Chrome
  refuses `WebAssembly.compile` under a bare `script-src 'self'`.
  This token permits WASM compilation only — it does **not** enable
  JavaScript `eval()` (that is `'unsafe-eval'`, which stays absent).
  The Vue panel is unaffected by the extra token.

Cache policy (`cache_control_for`): `index.html` revalidates every
load (`no-cache`, and the security-headers middleware upgrades the
shell to `no-store`); Trunk's hashed root bundles
(`name-<hex>.js`, `name-<hex>_bg.wasm`, `style-<hex>.css`) and
Vite's hashed `assets/` bundles are
`public, max-age=31536000, immutable`; everything else (e.g.
`logo.png`) caches for an hour.

One honest cost: the backend serves static files uncompressed, and
the current release `.wasm` is ~6.6 MB (~0.7 MB gzipped). The
immutable cache means that is a first-load cost per panel version,
but a reverse proxy in front of the IPC should have gzip/brotli
enabled for `application/wasm` if first-load time matters.
