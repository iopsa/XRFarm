# Operations runbook

How XRFarm is built, released, deployed, backed up, and hardened.
Everything here is generic: adapt paths, users, and hostnames to your
install. Nothing in this document requires — or should contain — a real
password, token, private key, or private panel address.

## Release pipeline and provenance

A release artifact is only trustworthy if you can answer: *which commit
built this binary and this `www/`, and have the bytes changed since?*
The pipeline answers that at three levels:

1. **Inside `www/`** — `www/.xrfarm-manifest` is stamped at packaging
   time (`mode`, `version`, `git_head`, `dirty`, `built_utc`,
   `www_index_sha256`), so a deployed panel identifies itself even when
   separated from the rest of the artifact. Never copy a bare
   `panel/dist/` into production; always deploy a packaged artifact so
   this stamp exists.
2. **Inside the artifact** — `MANIFEST` (version, git head/describe,
   binary name/size/sha256, www file count + index hash) and
   `SHA256SUMS` covering every staged file.
3. **Outside the artifact** — a `.sha256` sidecar per artifact, a
   combined `SHA256SUMS` on the GitHub Release, and a GitHub build
   provenance attestation (`gh attestation verify <file> --repo <owner/repo>`).

### Building a release

CI (`.github/workflows/ci.yml`) runs backend tests (default and
`--features steamkit`), a panel WASM compile check, shellcheck, and
`scripts/test-scripts.sh` on every push/PR.

Releases are tag-driven (`.github/workflows/release.yml`): bump the
workspace version in `Cargo.toml`, tag `vX.Y.Z` to match, push the tag.
The workflow builds the panel once with Trunk (identical `www/` for
every platform), builds the backend per platform
(`cargo build --release --locked -p xrfarm --features steamkit` —
`--locked` so the committed `Cargo.lock` is what ships), packages with
`scripts/package-release.sh`, verifies with `scripts/verify-release.sh`,
attests provenance, and publishes the GitHub Release.

Local/manual packaging uses the same scripts:

```sh
cargo build --release --locked -p xrfarm --features steamkit
(cd panel && trunk build --release)
scripts/panel-bundle-report.sh panel/dist
scripts/package-release.sh            # refuses a dirty git tree
scripts/verify-release.sh dist-release/XRFarm-*.tar.gz
```

Packaging refuses: a dirty tree (unless `--allow-dirty`, which stamps
the artifact `DEV-DIRTY` — never ship that as a release), source maps in
`panel/dist`, a missing `index.html`, and a binary without the steamkit
protocol marker (i.e. built without `--features steamkit`, which never
connects to Steam). Panel-only updates use `--panel-only` under the
same rules.

### Verifying before you deploy

```sh
scripts/verify-release.sh XRFarm-0.3.0-linux-x64.tar.gz
# VERIFY_OK mode=RELEASE version=0.3.0 git_head=<sha> binary=xrfarm
```

This checks the sidecar checksum, `SHA256SUMS`, MANIFEST ↔ www-manifest
agreement (mode, git head, index hash), the binary hash, and hygiene
(no `config/`, `target/`, `*.db`, `*.maFile`, source maps, or JSON
mentioning `SteamPassword`). `DEV-DIRTY` artifacts are refused unless
`--allow-dev` is passed for local testing.

### Dependency audit

`.github/workflows/audit.yml` runs `cargo audit` weekly and on lockfile
changes, for both `Cargo.lock` and `panel/Cargo.lock`. A finding is not
automatically exploitable in XRFarm — triage: is the vulnerable code
reachable (Steam protocol / IPC / panel), is a fixed version available,
does the fix need a lockfile-only bump or code changes? Record the
decision (fix, or accept-with-reason and a revisit date) in the commit
or issue that touches it; do not silence the workflow.

## Deploying

```sh
# 1. Back up config first (see Backups). Then stop the daemon if the
#    binary changes; a panel-only swap may be done live.
scripts/install-release.sh --artifact XRFarm-0.3.0-linux-x64.tar.gz \
    --dest /opt/xrfarm --dry-run
scripts/install-release.sh --artifact XRFarm-0.3.0-linux-x64.tar.gz \
    --dest /opt/xrfarm
# 2. Start the daemon again; check the panel and bot states.
```

`install-release.sh` verifies the artifact before touching the
destination, never reads/moves/overwrites `config/`, stages the new
`www/` beside the old one and swaps by rename, installs the binary via
temp-name + rename, and keeps the previous binary + `www/` under
`.previous/<stamp>/` (pruned to `--keep`, default 2) for rollback:
copy them back and restart. It deliberately does **not** start/stop any
service — that stays an explicit operator action, so a deploy script
can never restart bots you intentionally stopped (a bot stopped in the
panel also stays stopped across restarts by design).

Hygiene rules that keep deploys boring:

- `config/` is data, never part of an artifact, never overwritten by a
  deploy. If an artifact contains `config/`, verification fails.
- `target/` and `panel/target/` are build junk: never deploy, back up,
  or commit them (`.gitignore` already excludes them; packaging and
  backup scripts exclude them too). Delete stale `target/` trees when
  disk pressure appears instead of letting them accumulate per checkout.
- Rollback copies (`.previous/`) and old artifacts are pruned by count,
  not kept forever; they contain no config, but they do pin old code.
- After deploying, confirm `www/.xrfarm-manifest` and `MANIFEST` in the
  install dir show the expected `mode=RELEASE` and `git_head`.

## Panel bundle: compression and preload

The backend serves static files **uncompressed**. Hashed Trunk assets
(`*-<hash>.js/.wasm/.css`) are served `Cache-Control: public,
max-age=31536000, immutable`; `index.html` and API responses are
`no-store`. Trunk already emits the preload hints into `index.html`
(`modulepreload` for the JS glue, `preload as=fetch
type=application/wasm` for the WASM) — do not hand-add them, the hashed
filenames change every build. `scripts/panel-bundle-report.sh` reports
raw/gzip/brotli sizes and fails if those hints disappear or the gzipped
WASM exceeds its budget (`XRF_WASM_GZIP_MAX_KB`, default 1024 KiB).

Compression belongs at the reverse proxy, which should gzip or brotli
`application/wasm`, JavaScript, CSS, and HTML. The WASM bundle is the
big win (roughly 1.3 MB raw → ~0.5 MB gzip at the time of writing).
Examples — adapt to your proxy, keep the backend on loopback:

```nginx
# nginx (inside the panel server block)
gzip on;
gzip_types application/wasm application/javascript text/css text/html;
# brotli needs the ngx_brotli module:
# brotli on;
# brotli_types application/wasm application/javascript text/css text/html;
location / {
    proxy_pass http://127.0.0.1:1242;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header X-Forwarded-For $remote_addr;
}
```

```caddyfile
# Caddy
panel.example.com {
    encode zstd gzip
    reverse_proxy 127.0.0.1:1242
}
```

Do not pre-compress files inside `www/` (`.gz`/`.br` sidecars): the
backend does not negotiate them, and stray files break the manifest /
checksum story. If first load still feels slow on a LAN, check that the
proxy is actually compressing (`curl -sI -H 'Accept-Encoding: gzip'
https://…/xrfarm-panel-…_bg.wasm`) before reaching for bundle surgery.

## Security headers: CSP and HSTS decisions

Every response (API, panel, swagger, errors) carries
`X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
`Referrer-Policy: no-referrer`, and a Content-Security-Policy:

```
default-src 'self';
script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval';
style-src 'self' 'unsafe-inline';
img-src 'self' data: https://steamcdn-a.akamaihd.net
        https://avatars.akamai.steamstatic.com
        https://shared.akamai.steamstatic.com
        https://cdn.akamai.steamstatic.com
        https://shared.fastly.steamstatic.com
        https://cdn.fastly.steamstatic.com;
font-src 'self' data:; connect-src 'self';
frame-ancestors 'none'; base-uri 'none';
form-action 'self'; object-src 'none'
```

Decisions worth recording:

- **`'unsafe-inline'` is retained deliberately** for script and style.
  The panel shell (`panel/index.html`) carries an inline boot script
  (theme before first paint, loading-shell removal) and inline styles,
  and Trunk emits an inline module script. Removing `'unsafe-inline'`
  requires moving those to external files or serving per-response
  nonces/hashes — a panel change, not a header tweak. Until then,
  external script loads, framing, plugins, and base-uri hijack stay
  blocked, which is the bulk of the protection. Do not "fix" this by
  widening the policy further.
- **`'wasm-unsafe-eval'`** permits WebAssembly compilation only; it does
  not enable JavaScript `eval()` (`'unsafe-eval'` stays absent). Chrome
  refuses `WebAssembly.compile` under a bare `script-src 'self'`.
- **`img-src`** lists exactly the Steam CDN hosts the panel renders
  artwork/avatars from. Adding a host is a code-reviewed change.
- **HSTS is conditional, on purpose.** `Strict-Transport-Security:
  max-age=31536000` is sent only when the request provably arrived over
  HTTPS at a non-loopback host: a loopback reverse proxy reporting
  `X-Forwarded-Proto: https`. Unconditional HSTS would poison plain
  `http://localhost:1242` SSH-tunnel use. `includeSubDomains` and
  `preload` are intentionally **not** set — the panel is usually one
  host among others, and both are hard to undo. If your proxy serves
  the panel on a dedicated domain and you want them, set HSTS at the
  proxy for that vhost only, after confirming HTTPS works everywhere
  on it.
- **Bind address:** with no IPC password the panel is loopback-only.
  With a password it binds all interfaces unless pinned with
  `XRF_IPC_BIND_ADDR=127.0.0.1:1242` — pin it when a same-host reverse
  proxy is the only intended entry point, and firewall 1242 regardless.
  The panel speaks plain HTTP; never expose 1242 directly to the
  internet.
- `/HealthCheck` is unauthenticated by design (liveness only, no bot
  data). Everything under `/Api/` requires the IPC password when one is
  set; static panel files are public by design and contain no secrets.

## Backups (age, fail-closed)

`config/` holds bot passwords and `.db` login tokens. A backup of it is
a secret and must be encrypted. `scripts/backup-config.sh` is
**fail-closed**: without a valid public age recipient file it refuses
to write anything — there is no silent plaintext fallback. Plaintext
requires the explicit `--allow-plaintext` flag (local one-off only,
announced loudly) and is still written `0600` in a `0700` directory.

### Provisioning a recipient (one-time, off-host key)

1. On a machine **you** control (not the backup host), generate a
   keypair: `age-keygen -o xrfarm-backup-key.txt`. The file contains
   the private key (`AGE-SECRET-KEY-…`) and a `# public key: age1…`
   comment. Store the private key offline / in your password manager.
   **The private key never goes on the backup host** — not in the
   recipient file, not "temporarily", not in a shell history.
2. Put only the public recipient line (`age1…`, or an `ssh-ed25519 …`
   public key) into the recipient file on the backup host, e.g.
   `/etc/xrfarm/age-recipients.txt`, mode `0600`, owned by the user
   that runs backups. The script refuses a recipient file that
   contains a private key, has no recipient line, or is
   group/world-writable (someone else could redirect your backups).
3. Install `age` on the backup host. If `age` or the recipient file is
   missing at backup time, the backup **fails loudly** — that is the
   point. Alert on backup-unit failure; a silent gap is worse.
4. Run one backup and one restore test (below) before trusting the
   schedule.

### Running and restoring

```sh
scripts/backup-config.sh --config-dir /opt/xrfarm/config \
    --backup-dir /var/backups/xrfarm \
    --recipient-file /etc/xrfarm/age-recipients.txt --keep 14
# BACKUP_OK …/xrfarm-backup-<stamp>.tgz.age encrypted=yes sha256=…
```

Each archive carries a `PROVENANCE` file (time, encrypted flag, file
count), excludes `target/`/`node_modules/`/`dist/` and stale
`*.bak*`/`*.orig`/`*~` config copies (same secrets, must not
accumulate), gets a `.sha256` sidecar, and old archives are pruned to
`--keep`. Templates: `docs/systemd/xrfarm-backup.service.example` +
`.timer.example` (daily, `Persistent=true` so downtime does not skip a
day silently).

Restore test — do this after provisioning and periodically after; an
untested backup is a hope, not a backup. Run it where the private key
lives, not on the backup host:

```sh
scripts/backup-config.sh --restore-test xrfarm-backup-<stamp>.tgz.age \
    --identity-file /path/to/xrfarm-backup-key.txt
# RESTORE_TEST_OK …
```

A real restore is: decrypt (`age -d -i key.txt -o backup.tgz
archive.tgz.age`), extract, stop the daemon, replace `config/` with
the extracted one (`chmod 700` the dir, `600` the files), start the
daemon, verify bots log in. Keep at least one archive copy off the
backup host itself.

## Daemon user: non-root migration plan

Running as root works but is unnecessary: XRFarm needs its config dir,
its `www/`, and outbound network. The template unit
(`docs/systemd/xrfarm.service.example`) runs as a dedicated `xrfarm`
system user with `ProtectSystem=strict` and only `config/` writable.
Migrating an existing root-run install is a **planned change**, not a
drive-by edit — do it in a maintenance window:

1. **Prepare:** create the system user/group
   (`useradd --system --home /opt/xrfarm --shell /usr/sbin/nologin xrfarm`),
   install the new unit alongside the old one, and take a verified
   config backup (above) first.
2. **Check ownership surface:** binary + `www/` readable/executable by
   `xrfarm`; `config/` (including `.db`, any maFiles) owned by
   `xrfarm`, mode `0700`/`0600`; backup dir + recipient file readable
   by the backup user; log/journal access is via systemd, no files.
   Anything the daemon writes outside `config/` will break under
   `ProtectSystem=strict` — find it now (`ReadWritePaths=` additions
   are explicit, never loosen the whole sandbox).
3. **Cut over:** stop the old unit, `chown -R` the install tree,
   enable the new unit, start it, and verify: panel loads, every bot
   reaches its expected state (bots stopped by the user stay stopped),
   a config save from the panel succeeds (proves write access), and
   the journal shows no permission errors.
4. **Rollback:** stop the new unit, restore ownership/unit, start the
   old one. Config format does not change, so rollback is safe at any
   point; the backup from step 1 is the belt to that suspenders.
5. **Afterwards:** update backup/deploy scripts and any cron/systemd
   timers to the new user/paths, and delete root-owned leftovers
   (old artifacts, `.previous/` copies) so they do not confuse the
   next operator.

Until this migration is done, root-run installs should at minimum keep
the loopback bind pin, the IPC password, and `0600` config files.

## Reboots and scheduling

Kernel and libc updates eventually need a reboot; XRFarm itself does
not. Plan it like any other maintenance:

- Schedule reboots in a window where bots being offline briefly is
  acceptable. Prefer `systemctl reboot` after stopping the daemon
  cleanly (or let systemd stop it — the unit's `TimeoutStopSec` bounds
  the wait); avoid hard power cuts, which risk a half-written `.db`.
- On boot the daemon should come back by itself (`WantedBy=
  multi-user.target` in the template unit). Bots resume farming;
  bots you stopped in the panel stay stopped; a bot paused manually
  stays paused. No re-login ceremony is expected — `.db` tokens
  persist — but Steam Guard may occasionally ask again after long
  downtime or an IP change.
- After a reboot, verify instead of assuming: `systemctl status
  xrfarm`, panel loads, bot states look right, backup timer is armed
  (`systemctl list-timers xrfarm-backup.timer`), and the reverse proxy
  is up. A one-line health check (`curl -fsS
  http://127.0.0.1:1242/HealthCheck`) distinguishes "daemon down" from
  "proxy down".
- Unattended/automatic reboots (e.g. `unattended-upgrades` with
  `Automatic-Reboot`) are an operator decision: if enabled, set the
  reboot time explicitly, keep the config backup schedule ahead of it,
  and make sure failure of the daemon to return is noticed (monitoring
  or a manual check), not discovered days later.
- The same applies to the in-panel Restart action: under systemd it
  exits 75 and `Restart=on-failure` brings the new process up. If you
  run without a supervisor, Restart re-execs in place.

## Obsolete / no-effect config fields

For ASF config compatibility XRFarm parses and preserves some global
settings it does not act on, so an ASF config folder loads unchanged.
Notably **`AutoRestart`** (the supervisor — systemd `Restart=` — owns
restarts; XRFarm never restarts itself on a timer) and
**`UpdatePeriod` / `UpdateChannel`** (no self-update; update by
deploying a new artifact as above) do nothing, along with
`CommandPrefix`, `ConfirmationsLimiterDelay`, `ConnectionTimeout`,
`CurrentCulture`, `Debug`, `DefaultBot`, `FilterBadBots`,
`GiftsLimiterDelay`, `IdleFarmingPeriod`, `InventoryLimiterDelay`,
`LoginLimiterDelay`, `OptimizationMode`, `PluginsUpdateList`,
`PluginsUpdateMode`, `ShutdownIfPossible`, `SteamMessagePrefix`,
`SteamProtocols`, `UserInterfaceMode`, `WebLimiterDelay`, `IPC` (the
panel is always on), and the bot-level `SteamMasterClanID` (bots never
join a Steam group).

New configs should simply omit them — see
`config/example-global.json.example` (minimal: owner id + panel
password placeholder; set the real password in the panel, never commit
it) and `config/example-bot.json.example`. Existing configs may keep
the fields; they are preserved on save and harmless. Do not set
`AutoRestart`/`UpdatePeriod` expecting ASF behaviour.
