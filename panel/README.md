# XRFarm panel

The XRFarm web panel, built with [Leptos](https://leptos.dev/)
(client-side rendering, compiled to WebAssembly). It talks to the
IPC API — same routes,
same `{ Success, Message, Result }` envelope, same `Authentication`
header — so the backend does not care which panel is served. This crate
is an original implementation (MIT, see `Cargo.toml`); design values
match the previous panel.

This crate is deliberately **not** a member of the backend Cargo
workspace (it has its own `[workspace]` table), so backend builds and
tests never pull in the WASM toolchain.

## Build

Prerequisites:

- Rust with the WASM target: `rustup target add wasm32-unknown-unknown`
- [Trunk](https://trunkrs.dev/): `cargo install trunk`
  (on the Muse VM it is already at `~/.local/bin/trunk`)

```sh
cd panel
trunk build --release
```

That produces `dist/` — a static site, nothing else:

```
dist/
  index.html                                  (the shell; always revalidated)
  logo.png                                    (unhashed; short cache)
  style-<hash>.css                            (hashed; immutable cache)
  xrfarm-panel-<hash>.js                 (hashed; immutable cache)
  xrfarm-panel-<hash>_bg.wasm            (hashed; immutable cache)
```

Trunk puts the hashed bundles at the `dist/` root. The backend
cache policy knows that shape.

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

So serving the panel is just pointing that at `dist/`:

```sh
XRF_WWW_DIR=/path/to/panel/dist ./xrfarm --config /path/to/config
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

XRF_WWW_DIR="$PWD/panel/dist" \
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
  not a panel bug.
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

Deploy by copying `dist/` next to the executable as `www/`
(or point `XRF_WWW_DIR` at it and restart the backend —
`www_dir()` is resolved once at startup). Verify by loading `/`,
logging in, and confirming the `.wasm` request returns `200` with
`content-type: application/wasm`.

## Known gaps

- Password-encrypt and IPC-password-hash detour pages are not
  implemented yet; secret fields keep their keep-unchanged
  semantics without them.
- Mass Editor enum fields render as numeric inputs without schema
  option labels, and apply runs sequentially.
- The panel is English-only.
- There are no automated UI tests yet; changes are verified
  manually on desktop and mobile.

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
  
Cache policy (`cache_control_for`): `index.html` revalidates every
load (`no-cache`, and the security-headers middleware upgrades the
shell to `no-store`); Trunk's hashed root bundles
(`name-<hex>.js`, `name-<hex>_bg.wasm`, `style-<hex>.css`) are
`public, max-age=31536000, immutable`; everything else (e.g.
`logo.png`) caches for an hour.

One honest cost: the backend serves static files uncompressed, and
the current release `.wasm` is ~1.3 MB (~0.5 MB gzipped). The
immutable cache means that is a first-load cost per panel version,
but a reverse proxy in front of the IPC should have gzip/brotli
enabled for `application/wasm` if first-load time matters.
