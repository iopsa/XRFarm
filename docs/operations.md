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
   binary name/size/sha256, www file count + index hash, the pinned
   `rustc_version`/`trunk_version` that built it, builder OS/arch,
   and sha256 of both `Cargo.lock` files) and `SHA256SUMS` covering
   every staged file. Operator scripts (`scripts/backup-config.sh`,
   `verify-release.sh`, `install-release.sh`), `LICENSE`, `README.md`
   and `NOTICE.md` ship inside the artifact too, so an install dir is
   self-describing without a repo checkout.
3. **Outside the artifact** — a `.sha256` sidecar per artifact
   (published on the release alongside it), a combined `SHA256SUMS`
   on the GitHub Release, and a GitHub build provenance attestation
   (`gh attestation verify <file> --repo <owner/repo>`).

Provenance proves *origin*, not safety or license status: an
attestation says this artifact was built by that workflow from that
commit; it does not audit the code, and it does not settle the
protocol-crate license question in `docs/NOTICE.md`. Artifacts are
also **not bit-reproducible** (archive timestamps/order, compiler
build paths): verify by checksum + attestation + `MANIFEST`
agreement, not by rebuilding and comparing bytes.

### Building a release

CI (`.github/workflows/ci.yml`) runs backend tests (default and
`--features steamkit`), a panel WASM compile check **and a real
Trunk build with the bundle report** (so a broken
`Trunk.toml`/`index.html` fails in CI, not first in a release),
shellcheck, and `scripts/test-scripts.sh` on every push/PR.

### CI and tool pinning

Everything CI executes is pinned to an exact version, so a workflow
run today and next month build with the same code:

- **Actions** are pinned to full commit SHAs, with the release
  version in a trailing comment (`actions/checkout@<sha> # v4.4.0`).
  Floating tags (`@v4`) and especially branches
  (`dtolnay/rust-toolchain@stable`, whose ref *is* a moving toolchain
  selector) are not used; the Rust toolchain action is pinned to a
  `master` commit with an explicit `toolchain:` input.
- **Runners** are named images (`ubuntu-24.04`, `ubuntu-24.04-arm`,
  `windows-2025`), never `*-latest`, so an image rollover is a
  reviewed change, not a surprise.
- **Tools**: `RUST_VERSION` / `TRUNK_VERSION` /
  `CARGO_AUDIT_VERSION` are exact versions in each workflow's `env:`
  (`cargo install --version … --locked`), and shellcheck is an exact
  apt version for the pinned Ubuntu image. Keep `RUST_VERSION`
  identical across workflows — `scripts/test-scripts.sh` fails if
  they drift, if any action loses its SHA pin, if a `*-latest`
  runner returns, or if a `cargo install` loses `--version`.
- **Checkout** uses `persist-credentials: false`; jobs run with
  `contents: read` except the release build (attestation) and
  publish (`contents: write`) jobs, and every job has a
  `timeout-minutes` bound.
- `.github/dependabot.yml` proposes weekly action-pin updates as
  PRs. Merging one is the deliberate bump; review the upstream diff
  like any dependency change. Cargo dependencies are not
  auto-bumped — lockfile changes stay deliberate commits, with the
  weekly `cargo-audit` workflow flagging advisories. The RustSec
  advisory database itself is fetched fresh on every audit run:
  that input must stay unpinned or new advisories would be missed.

Pinning is not upgrading: pins were set to the versions already in
use. A major-version action/runner/tool bump is its own reviewed
change with CI evidence, not a drive-by edit to a pin.

Releases are tag-driven (`.github/workflows/release.yml`): bump the
workspace version in `Cargo.toml` **and** `panel/Cargo.toml`, tag
`vX.Y.Z` to match, push the tag. A `workflow_dispatch` run rebuilds
an existing tag for inspection only — it never publishes — and the
publish job refuses if a release for that tag already exists.
The workflow builds the panel once with Trunk (identical `www/` for
every platform), builds the backend per platform
(`cargo build --release --locked -p xrfarm --features steamkit` —
`--locked` so the committed `Cargo.lock` is what ships), packages with
`scripts/package-release.sh`, verifies with `scripts/verify-release.sh`,
attests provenance, and publishes the GitHub Release.

### Release lag: main is not the latest release

Between releases, `main` accumulates fixes — including security
fixes (dependency advisories, audit fix-alls) — that are **not** in
the latest published release artifact. The version in `Cargo.toml`
on `main` therefore does not, by itself, tell you whether a given
artifact contains a given fix; the artifact's `MANIFEST`
`git_head` does. Check it before deploying or reporting a bug
against a release.

Closing the gap is a maintainer decision with exactly one shape:
bump the version, tag the new `vX.Y.Z`, let the release workflow
publish fresh artifacts. Never move or re-push an existing tag,
never overwrite published release assets, and never re-tag an old
version onto newer code to make the lag disappear — every checksum,
sidecar, and attestation already downloaded by users refers to the
old bytes, and silently replacing them destroys the provenance
story above. Until a new release is cut, the honest statement is
"fixed on main, not yet released", and operators who need the fix
build from source (below) and deploy a `DEV-DIRTY`-free packaged
artifact from the exact commit they tested.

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
agreement (mode, version, git head, dirty flag, build time, index
hash), the binary hash and size, the www file count, and hygiene
(no `config/`, `target/`, `*.db`, `*.maFile`, source maps, symlinks,
or JSON mentioning `SteamPassword`). Entry names/types are validated
**before** extraction, so a hostile artifact cannot write outside
the temp dir (`..`/absolute paths, symlink/hardlink entries).
`DEV-DIRTY` artifacts are refused unless `--allow-dev` is passed for
local testing. The same pre-extraction validation guards
`backup-config.sh --restore-test`.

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
- Clutter cleanup is a script, not a hand-rolled `rm -rf`:
  `scripts/cleanup-clutter.sh --root <checkout-or-install-dir>
  [--backup-dir <dir>]` lists known-safe junk (`target/`,
  `panel/target/`, interrupted `.stage.*`/`.www.new.*` staging, old
  artifacts/rollback copies beyond `--keep-*`, interrupted backup
  staging and orphan sidecars) with sizes and **deletes nothing**
  until re-run with `--apply`. It never touches `config/`, `*.db`,
  `*.maFile`, keys/recipients, `www/`, the binary, or `panel/dist`.
  Interrupted backup staging (`.tmp.*`) may hold a plaintext config
  copy — treat finding one as a small incident, not just clutter,
  and check the backup unit's journal for why it died.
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
- **Proxy trust boundary:** `X-Forwarded-Proto`/`X-Forwarded-Host`
  are believed only from a loopback peer. The reverse proxy must
  therefore run on the same host **and overwrite** (not append to)
  client-supplied `X-Forwarded-*` headers, or a client could spoof
  the scheme/host the HSTS decision is based on. A proxy on another
  host is not trusted for HSTS: the header simply will not be sent,
  and HSTS belongs on that proxy's vhost instead. Never "fix" a
  missing HSTS header by trusting forwarded headers from the LAN.
- **Verify after every deploy/proxy change** instead of assuming:
  `curl -sI http://127.0.0.1:1242/ | grep -iE
  'content-security|strict-transport|x-frame|x-content|referrer'`
  (no HSTS expected on plain loopback), then the same through the
  public HTTPS URL (HSTS expected, CSP identical). A proxy that
  strips or duplicates security headers is a finding, not a cosmetic
  issue. Removing `'unsafe-inline'` later needs the inline boot
  script/styles externalised or nonces/hashes served per response,
  verified in a real browser (panel loads, theme applies before
  first paint, no CSP console violations) — test with
  `Content-Security-Policy-Report-Only` at the proxy first if you
  experiment; do not ship a guessed policy.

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
   `/etc/xrfarm/age-recipients.txt`. Preferred ownership is
   **root-owned, mode `0640`, group = the backup user**: the backup
   job can read the public recipient but neither it nor a
   compromised daemon can redirect future backups to another key.
   `0600` owned by the backup user also works. The script refuses a
   recipient file that contains a private key, has no recipient
   line, has any non-recipient line, or is group/world-writable —
   as is a group/world-writable parent directory, which would allow
   replacing the file outright. (The recipient is public; integrity,
   not confidentiality, is what these checks protect.)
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

Each archive carries a `PROVENANCE` file (time, encrypted flag,
config file count as actually archived, and a sha256 fingerprint of
the public recipient file so you can tell which key an archive was
encrypted to after a rotation), excludes
`target/`/`node_modules/`/`dist/` and stale `*.bak*`/`*.orig`/`*~`
config copies (same secrets, must not accumulate), dereferences
symlinked config files (contents archived, never a symlink entry),
refuses fifo/socket/device entries and overlapping config/backup
trees, gets a `.sha256` sidecar, and old archives are pruned to
`--keep`. Templates: `docs/systemd/xrfarm-backup.service.example` +
`.timer.example` (daily, `Persistent=true` so downtime does not skip a
day silently).

**Off-host copy is part of the backup, not an extra.** An encrypted
archive that only exists on the backup host does not survive that
host. Copy each archive **and its `.sha256` sidecar** to at least
one other place (another machine, object storage, an offline disk)
with a separate job/credentials — the backup unit itself needs no
network and its template forbids it. Verify the sidecar after
transfer (`sha256sum -c`). The private key is never part of that
copy and never travels to the backup host; what travels is
ciphertext only. Keep retention on the off-host copy at least as
long as on-host, and remember `--keep` pruning is local: it does
not prune (or protect) the off-host copies.

**Recipient rotation:** generate the new keypair off-host, replace
the recipient file (root-owned, as above), run a backup and a
restore test with the *new* private key, and keep the *old* private
key until every archive encrypted to it has expired everywhere —
the `recipient_file_sha256` in each archive's `PROVENANCE` tells
you which is which. Deleting the old key early orphans old archives
just as surely as losing the only key.

Restore test — do this after provisioning, after any recipient
rotation or `age` upgrade, and periodically after (quarterly is a
reasonable floor); an untested backup is a hope, not a backup. Run
it where the private key lives, not on the backup host. The test
verifies the sidecar checksum, refuses a group/world-accessible
identity file, validates the tar listing before extracting
(no `..`/absolute/symlink entries), and checks `PROVENANCE`
agreement with the archive:

```sh
scripts/backup-config.sh --restore-test xrfarm-backup-<stamp>.tgz.age \
    --identity-file /path/to/xrfarm-backup-key.txt
# RESTORE_TEST_OK …
```

A real restore is: decrypt (`age -d -i key.txt -o backup.tgz
archive.tgz.age`), extract, stop the daemon, replace `config/` with
the extracted one (`chmod 700` the dir, `600` the files, owned by
the daemon user), start the daemon, verify bots log in. Alert on
backup-unit failure (`OnFailure=` in the service template): with
fail-closed backups, a missing recipient or broken `age` install
shows up as a failed unit, and a failure nobody notices is a gap
discovered at restore time.

## Daemon user: non-root migration plan

Running as root works but is unnecessary: XRFarm needs its config dir,
its `www/`, and outbound network. The template unit
(`docs/systemd/xrfarm.service.example`) runs as a dedicated `xrfarm`
system user with `ProtectSystem=strict` and only `config/` writable.
Migrating an existing root-run install is a **planned change**, not a
drive-by edit — do it in a maintenance window, and treat this
section as the plan/template only: nothing here performs a live
cutover, and a cutover should never be bundled with a deploy, a
reboot, or a bot start/stop change.

0. **Inventory first (read-only):** current unit
   (`systemctl cat xrfarm`), who owns what
   (`find /opt/xrfarm -maxdepth 2 -printf '%u:%g %m %p\n'`),
   listeners (`ss -ltnp | grep 1242`), timers/cron that touch the
   install or backups (`systemctl list-timers`, `crontab -l`),
   and where config/backups/recipient actually live today. Record
   bot states, especially bots stopped by the user — they must
   still be stopped afterwards. Take a verified config backup
   (above) and copy the current unit file aside for rollback.
1. **Prepare:** create the system user/group
   (`useradd --system --home /opt/xrfarm --shell /usr/sbin/nologin xrfarm`),
   install the new unit alongside the old one, and create the
   backup dir / recipient file with the ownership below. Validate
   the unit offline (`systemd-analyze verify xrfarm.service` —
   expect complaints only about paths/users that do not exist yet
   on the machine you check from) and review
   `systemd-analyze security xrfarm.service` output rather than
   chasing a perfect score blindly.
2. **Ownership surface — do not `chown -R` the tree.** Binary,
   `www/`, and `scripts/` stay **root-owned and not daemon-writable**
   (a compromised daemon must not replace its own code/panel);
   `config/` (including `.db`, any maFiles) becomes `xrfarm`-owned,
   mode `0700`/`0600`; backup dir `xrfarm`-owned `0700`; recipient
   file root-owned `0640` group `xrfarm`; `.previous/` rollback
   copies belong to root/the deploy user. Anything the daemon
   writes outside `config/` will break under
   `ProtectSystem=strict` — find it now (`ReadWritePaths=` additions
   are explicit, never loosen the whole sandbox). Then run the
   read-only preflight and fix every FAIL before proceeding:

   ```sh
   scripts/check-nonroot-layout.sh --install-dir /opt/xrfarm \
       --backup-dir /var/backups/xrfarm \
       --recipient-file /etc/xrfarm/age-recipients.txt \
       --unit /etc/systemd/system/xrfarm.service
   # PREFLIGHT_OK ... (stats only; reads no config contents,
   # changes nothing, starts/stops nothing)
   ```

3. **Cut over:** stop the old unit, apply the ownership changes
   from step 2 (config + backup dir only), `systemctl daemon-reload`,
   enable/start the new unit, and verify: panel loads through the
   proxy, every bot reaches its expected state (bots stopped by
   the user stay stopped, manual pauses stay paused), a config
   save from the panel succeeds (proves write access), a backup
   run as the new user succeeds, `curl -fsS
   http://127.0.0.1:1242/HealthCheck` answers, and the journal
   shows no permission errors. Re-run the preflight afterwards.
4. **Abort/rollback criteria:** decide them before starting —
   e.g. panel unreachable, bots failing to log in, config saves
   failing, or permission errors in the journal within the window
   mean roll back, not debug live against production bots.
   Rollback is: stop the new unit, restore the saved unit file and
   prior ownership, start the old one. Config format does not
   change, so rollback is safe at any point; the backup from
   step 0 is the belt to that suspenders.
5. **Afterwards:** update backup/deploy scripts and any cron/systemd
   timers to the new user/paths, confirm the backup timer runs as
   the new user, and remove root-owned leftovers (old artifacts,
   stale `.previous/` copies — `scripts/cleanup-clutter.sh` lists
   them dry-run first) so they do not confuse the next operator.

Until this migration is done, root-run installs should at minimum keep
the loopback bind pin, the IPC password, and `0600` config files.

## Reboots and scheduling

Kernel and libc updates eventually need a reboot; XRFarm itself does
not. Plan it like any other maintenance — and never reboot as a
first response to a panel/bot problem: check the daemon, journal,
and proxy first, because a reboot destroys exactly the evidence
(and any in-flight Steam session state) you need.

Before rebooting:

- Confirm a reboot is actually required (e.g.
  `/var/run/reboot-required` on Debian/Ubuntu, `needs-restarting -r`
  on RHEL-family, or a kernel update in the package log) and note
  the running vs installed kernel (`uname -r`).
- Take/verify a config backup first (above) and make sure the
  off-host copy is current; record bot states, especially
  stopped-by-user and manually paused bots.
- Check disk space and time sync; a full disk or skewed clock
  after boot looks like an XRFarm failure and is not one.
- Pick a window, tell anyone who uses the panel, and make sure
  you have console/SSH access that does not depend on the panel
  or the reverse proxy.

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
- After a reboot, verify instead of assuming, in this order:
  host/kernel (`uname -r`, `systemctl --failed`), daemon
  (`systemctl status xrfarm`, journal since boot:
  `journalctl -b -u xrfarm`), health check (`curl -fsS
  http://127.0.0.1:1242/HealthCheck` — distinguishes "daemon down"
  from "proxy down"), panel through the public HTTPS URL (headers
  included, see CSP/HSTS), bot states against the pre-reboot
  record (stopped stays stopped, paused stays paused, farming
  resumes), backup timer armed
  (`systemctl list-timers xrfarm-backup.timer`) with a successful
  last/next run, and the reverse proxy up. If the daemon did not
  return, read the journal before restarting anything by hand;
  if the new kernel itself is bad, that is a bootloader/kernel
  rollback decision, not an XRFarm config change.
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
`SteamProtocols`, `UserInterfaceMode`, `WebLimiterDelay`, `Headless`,
`LicenseID`, `IPC` (the panel is always on), and the bot-level
`SteamMasterClanID` (bots never join a Steam group), its
`s_SteamMasterClanID` string twin, `UseLoginKeys`, and
`RemoteCommunication` (hidden from the panel and forced to `0`/None
when omitted: Steam-group joining and public listing are not
implemented, so setting it to ASF's `All` value does nothing).

New configs should simply omit them — see
`config/example-global.json.example` (minimal: owner id + panel
password placeholder; set the real password in the panel, never commit
it) and `config/example-bot.json.example`. Existing configs may keep
the fields; they are preserved on save and harmless. Do not set
`AutoRestart`/`UpdatePeriod` expecting ASF behaviour.
