# Decision Log

Architectural and security decisions for Teddy, newest first. Each entry: date, context, decision, consequences.

---

## D-015 — Bearer tokens, token-only mode, and rate limiting on `/admin/*` auth

**Date:** 2026-12-28

**Context:** Follow-up to D-013/D-014. D-001 deferred several hardening items: bearer tokens with rotation/revocation, rate limiting on auth failures, and TLS guidance. This entry takes the first three; the path allowlist on `/admin/download` remains deferred.

**Decision:**
- **Bearer tokens (additive, not breaking).** The `Authorization` header now accepts `Bearer <token>` (scheme case-insensitive, RFC 7235) in addition to the legacy bare `Base64(user:password)` form. The legacy form will be removed in the next major release; existing clients keep working.
- **Token source priority:** `TEDDY_TOKEN` (env) > `token` key in `config.json` → explicit operator-managed token (rotation/revocation = config change + restart, independent of the password). Otherwise the derived token `Base64(user:password)` (current behaviour).
- **Token-only mode:** when an explicit token is set, `user`/`password` become **optional** and the derived token is **not** accepted — a single auth material, avoiding the "forgot to remove the password from the config" trap. An explicit token must be at least 16 characters.
- **The `Bearer ` prefix is optional everywhere:** the token value is compared directly, so a bare explicit token is accepted too (consistent with the legacy bare form).
- **Rate limiting (global, not per-IP).** After 10 auth failures in 5 minutes, `/admin/*` returns `429` + `Retry-After` for 5 minutes regardless of token; a success resets the counter. Deliberately global: behind a reverse proxy (D-001) the socket address is the proxy's, so a per-IP limiter would lock out every legitimate client. Threat model = credential brute-forcing on a trusted-network agent, not DoS resistance. Hand-rolled (`Mutex` + `Instant`, no new dependency — spirit of D-012). Thresholds are hard-coded (10 / 5 min / 5 min); the constructor takes thresholds so tests can use short windows.
- **Metrics:** an `auth_failures_total` counter is added to the hand-rolled metrics module (D-012); it counts real 401 auth failures, not 429 lockout responses.
- **TLS guidance (docs only):** no in-process TLS (D-001); the README states the `Authorization` token travels in clear text, so a TLS-terminating reverse proxy is required in production. The metrics port stays `127.0.0.1`-only.
- Packaging unchanged: the postinst still generates a password; the token remains an operator choice (no automatic generation of two secrets).
- Tests: `Configuration::credentials_with(env_user, env_password, env_token)` returns a `Credentials` enum (`Token` / `Basic`); guards tests cover Bearer / legacy / token-only / rate-limit; `AuthLimiter` thresholds are injectable.

**Consequences:** Operators can rotate/revoke the auth material via a token independent of the password; brute-forcing `/admin/*` is throttled; existing Base64 clients keep working until the next major. `auth_failures_total` gives monitoring. Still deferred: path allowlist on `/admin/download`, multi-argument exec, and removal of the legacy auth form (next major).

---

## D-014 — Credential hardening: environment overrides, install-time password generation, permission check

**Date:** 2026-12-28

**Context:** Follow-up to D-013 (fail-closed configuration). Two operational gaps remained: (1) credentials could only be set by editing `config.json`, awkward for systemd deployments and secret managers, and the file itself had no permission requirement; (2) the packaged config shipped a placeholder that, while rejected at startup, still had to be edited by hand before the unit could be enabled.

**Decision:**
- `user`/`password` become **optional keys** in `config.json`; `TEDDY_USER`/`TEDDY_PASSWORD` environment variables override the file values (applied after parsing, before validation). `config.json` remains mandatory (D-013) — the variables only supply credentials. This enables the systemd `EnvironmentFile=` (mode 0600) / secret-manager pattern without editing the conffile. Validation applies to the **merged** result, so a weak environment override is still rejected.
- Startup permission check (unix): `config.json` must not be accessible to "other" (any `0o007` bit set) — fatal `WorldAccessible`. Group read is allowed (the daemon's group needs it; packaged mode is `0640 root:teddy`). No-op on non-unix.
- Package postinst (deb) / `%post` (rpm) generate a strong random password (`openssl rand -hex 24`) **only when the shipped `CHANGE_ME` placeholder is still present**; operator-set credentials are never overwritten (conffile semantics, D-008/D-013). The password is not echoed to the install log. `openssl` added to package dependencies; the deb postinst also enforces `root:teddy 0640`.
- Tests: credential resolution is split into `Configuration::credentials_with(env_user, env_password)` so it is unit-testable without touching the process environment (Rust 2024 makes `std::env::set_var` unsafe).

**Consequences:** Fresh installs get a strong password automatically (admin reads it from `/etc/teddy/config.json` as root); credentials can be rotated via environment without editing the conffile; world-readable config files now fail loudly instead of leaking the token. The remaining D-001/D-013 open items (bearer tokens with rotation, rate limiting on auth failures, TLS guidance, path allowlist on `/admin/download`) are still deferred and would need their own entries.

---

## D-013 — Fail-closed configuration: no built-in credentials, startup validation, constant-time token comparison

**Date:** 2026-12-28

**Context:** An analysis report flagged the default credentials shipped with Teddy (`teddy`/`rocks`, hardcoded in `src/conf.rs` and shipped in `deploy/config.json`). Because `load_config()` warned and fell back to the defaults when `config.json` was missing or unparsable, a deployment could end up running a remote-execution agent (D-001) with publicly known credentials. D-001 had explicitly deferred hardening — including the constant-time token comparison — pending a decision; this entry takes that decision.

**Decision:**
- `load_config()` is **fail-closed**: a missing or broken `config.json` is fatal (the daemon exits non-zero with a clear error); the warn-and-fallback behaviour and the hardcoded `teddy`/`rocks` defaults are removed. `host`/`port` keep their defaults (`0.0.0.0:3000`); `user`/`password` are required keys.
- Startup validation (`Configuration::validate`): non-empty user; password of at least 12 characters; password not equal to the user; password not in a list of known public values (`rocks`, `teddy`, `teddyrocks`, `password`, `admin`, `secret`, `changeme`, `change_me` — case-insensitive).
- `deploy/config.json` ships the placeholder `CHANGE_ME`, which the validation rejects: a packaged agent cannot start until real credentials are set (the systemd unit was already installed but never enabled, D-008/D-010).
- The `/admin/*` token comparison is now **constant-time** (hand-rolled XOR-accumulate in `src/guards.rs`, no new dependency — in the spirit of the hand-rolled metrics, D-012). A length mismatch still short-circuits, but the token length is public information (derived from `user:password`).
- README, `AGENTS.md`, and the packaging metadata (`packaging/deb/debian/control`, `packaging/rpm/teddy.spec`, both packaging READMEs) updated: configuration is mandatory, no default credentials.

**Consequences:** An unconfigured or misconfigured deployment fails loudly instead of exposing a known token; operators must generate a strong password (e.g. `openssl rand -base64 24`) before starting Teddy. The constant-time comparison hardening deferred in D-001 is now implemented; the remaining D-001 limitations (credentials in a plain file, non-standard auth header without `Basic ` prefix, single-argument exec, no path allowlist on `/admin/download`) are unchanged. Further hardening remains open and would need its own entry: environment-variable overrides (`TEDDY_USER`/`TEDDY_PASSWORD`), credential generation in the package postinst, bearer tokens with rotation, rate limiting on auth failures, TLS guidance.

---

## D-012 — Replace `metrics-exporter-prometheus` with a hand-rolled `/metrics` endpoint

**Date:** 2026-12-10

**Context:** After the axum migration (D-011), `metrics-exporter-prometheus` was the last heavyweight dependency: it pulled its own hyper server, rustls/hyper-rustls, aws-lc-rs and the `metrics` facade — most of it unused, since Teddy only ever exports two per-request metrics. The lever identified in D-011 was the last big dependency reduction.

**Decision:**
- Delete the `metrics` + `metrics-exporter-prometheus` dependencies. Request metrics are recorded in a small `src/metrics.rs` module (`RequestMetrics`: `Mutex<HashMap<(method, status), (count, total_secs)>>`) and rendered by hand in the Prometheus text exposition format.
- The metrics endpoint moves from the exporter's standalone hyper server to a second axum server bound to `127.0.0.1:9000` (`GET /metrics`), same port and path as before.
- Metric shape change: `http_requests_duration_seconds` was a histogram (with buckets); it is now exported as `http_requests_duration_seconds_sum` (+ implicit count via `http_requests_total`, same labels `method`/`status`). No buckets — dashboards relying on quantiles/buckets must use `rate(sum)/rate(total)` instead.
- `bytes` direct dependency removed (no longer referenced in `src/`).

**Consequences:** `Cargo.lock` drops from 181 to **86 crates** (263 before the framework migration); h2 and the whole rustls/aws-lc-rs stack disappear entirely — the HTTP surface is now exactly axum + hyper(http1) + tokio. `cargo audit` has no advisories, ignored or not. The metrics rendering is ours to maintain (~90 lines, unit-tested), and the Prometheus wire format is versioned only by what dashboards consume. If histogram buckets are ever needed, `metrics-exporter-prometheus` (or a manual bucket scheme) can be reintroduced deliberately.

## D-011 — Migrate from actix-web to axum, drop all audit waivers

**Date:** 2026-12-10

**Context:** Teddy uses very little framework surface (380 lines of code, 6 trivial handlers, custom auth guard, request logging and metrics middleware). Meanwhile the actix ecosystem accounted for ~117 of the 263 locked crates and was the root cause of the two outstanding audit waivers: h2 0.3.x (RUSTSEC-2026-0258, D-003) and cookie 0.16.x (RUSTSEC-2026-0594, D-010). The tokio + hyper 1 + h2 0.4 stack was already in the tree via `metrics-exporter-prometheus`, so actix only added a duplicate, older HTTP/2 stack on top of it.

**Decision:**
- Replace actix-web 4 with **axum 0.8** (on tokio/hyper 1, features `multipart`):
  - routing (`Router`, nested `/admin` scope),
  - multipart upload via `axum::extract::Multipart` (multer), 100 MB limit enforced by `DefaultBodyLimit::max`, temp-file storage via `tempfile`,
  - file download via `tokio::fs::File` + `tokio_util::io::ReaderStream` streamed into the body (replaces `actix-files::NamedFile`),
  - auth guard converted to `middleware::from_fn_with_state` (same Base64(`user:password`) semantics; the token value is no longer logged, per the repo security rule),
  - request logging (`log_requests`) and Prometheus metrics (`record_metrics`, `http_requests_duration_seconds` histogram) become small `middleware::from_fn` handlers; `PrometheusBuilder::install()` still serves `127.0.0.1:9000/metrics`.
- Remove the RUSTSEC-2026-0258 and RUSTSEC-2026-0594 ignores from `.cargo/audit.toml`; D-003 and D-010 are superseded by this entry. The actix-web 5 upgrade path (D-004, issue #4199) is closed by the same token.
- Tests use `tower::ServiceExt::oneshot` against routers built by `build_router()` (actix test utilities are gone). Coverage grew from 5 to 11 tests (missing/invalid token, missing file, missing content-type, command failure, upload without file).

**Consequences:** `Cargo.lock` drops from 263 to 181 crates (~31 %); h2 0.3 and cookie 0.16 disappear entirely (only h2 0.4 remains, via hyper), `cargo audit` passes with an empty ignore list and no waiver to track. Wire behavior is preserved (same routes, same auth, same response bodies, same 100 MB upload limit) except: the metrics middleware emits `http_requests_duration_seconds` labeled by method/status (different labels from `actix-web-metrics`) and download responses now carry `Content-Disposition: attachment` + guessed `Content-Type` via `mime_guess`. Perf characteristics (actix vs axum on the same hyper/tokio foundation) are irrelevant for a local admin agent (D-004 already established this). If dependency weight must drop further, replacing `metrics-exporter-prometheus` with a hand-rolled `/metrics` endpoint is the next lever (~16 crates total).

## D-010 — Ignore RUSTSEC-2026-0594 (cookie) until actix-web upgrades

**Date:** 2026-11-24

**Context:** `cargo audit` fails on RUSTSEC-2026-0594 (private cookie nonces can repeat in processes that fork, cookie 0.16.2, severity 6.5). The fix requires cookie >= 0.18.3, but actix-web 4.20.0 — the latest release — still depends on `cookie ^0.16`, so there is no upstream release to upgrade to (same situation as the h2 pin in D-003). Teddy itself has no direct cookie dependency.

**Decision:**
- Ignore RUSTSEC-2026-0594 in `.cargo/audit.toml` until actix-web ships a release using cookie >= 0.18.3.
- Risk accepted as non-exploitable: Teddy uses no cookies anywhere (no `cookie` reference in `src/`, no session/cookie middleware) and runs as a single-process actix server — it never forks. The vulnerable code path (private/signed cookie nonce generation after fork) is unreachable.
- RUSTSEC-2026-0592 (`url` 2.5.8 stack overflow in `Url::origin()`), found in the same audit run, was fixed immediately by `cargo update -p url` (2.5.9) — no ignore needed.

**Consequences:** Audit passes locally and in CI. The ignore must be removed once actix-web upgrades to cookie 0.18.3+; track it alongside the actix-web 5 upgrade path of D-003/D-004 (actix-web issue #4199).

---

## D-009 — Adopt the Apache License 2.0

**Date:** 2026-10-15

**Context:** The repository had no LICENSE file; the packaging metadata provisionally declared GPL-3.0-or-later (mirroring ycast-go), pending a maintainer decision (flagged in D-008).

**Decision:** Teddy is released under the **Apache License 2.0** (`LICENSE` at the repo root, `license = "Apache-2.0"` in `Cargo.toml`, rpm `License: Apache-2.0` with the file shipped as `%license`, deb copyright in DEP-5 format referencing the shipped text).

**Consequences:** Permissive licensing compatible with all dependencies; the GPL-3.0 mention in earlier packaging drafts is obsolete. Any future dependency must remain Apache-2.0-compatible (it is a superset-compatible choice for typical MIT/BSD/Apache-2.0 deps; GPL-only dependencies would now be the ones to reject).

---

## D-008 — Native Debian and RPM packaging, tag-triggered release pipeline

**Date:** 2026-10-15

**Context:** Teddy is a deployable agent; admins expect native packages (`.deb`/`.rpm`) and release binaries rather than a source-only repository. Pattern borrowed from the same maintainers' `hgomez/ycast-go` release pipeline, adapted to Rust.

**Decision:**
- `packaging/deb/` (debhelper 13 tree) and `packaging/rpm/` (spec) build the package from source with `cargo build --release --locked`; crates are fetched from crates.io (no vendoring — documented in both packaging READMEs). A `teddy` system user is created by the package scripts; the systemd unit (`deploy/teddy.service`, hardened) is installed in `/etc/teddy` working-directory mode but **never enabled or started**: the shipped `config.json` carries the public default credentials and Teddy is a remote-execution agent (D-001). `/etc/teddy/config.json` is a conffile / `%config(noreplace)`.
- `.github/workflows/release.yml` triggers on `v*` tags: a `verify` job rejects any tag that does not match the `Cargo.toml` version (the binary version comes from `env!("CARGO_PKG_VERSION")`), then three parallel jobs produce `teddy-linux-{amd64,arm64}` binaries (`build.sh`, arm64 via the GNU cross linker), the `.deb` (debian:trixie container) and the `.rpm` (fedora:44 container); a final job publishes with the `gh` CLI.
- Security posture identical to `ci.yml` (plumber gate): GitHub-owned actions only, pinned to SHAs; container images pinned by digest; `persist-credentials: false` everywhere; `contents: read` except `contents: write` on the release job; no third-party release action, no cache in the release path.
- Licensing: packaging metadata declares **Apache-2.0** (see D-009); the repository carries a `LICENSE` file shipped as `%license` (rpm) and in `/usr/share/doc/teddy/` (deb).

**Consequences:** A release is `bump Cargo.toml → tag v<X> → push`, fully automated after that. The deb/rpm builds require network access to crates.io at build time (accepted trade-off vs. vendoring ~277 crates in git). Package version is stamped by CI `sed` from the tag, like ycast-go.

---

## D-007 — Move to Rust edition 2024

**Date:** 2026-10-15

**Context:** The toolchain moved to Rust 1.99 with zero friction (full validation gate passed, see D-005/D-006 for the gate). Edition 2021 is still supported, but edition 2024 (stabilized in Rust 1.85) is the current default for new code and brings safer defaults (e.g. stricter closures/unsafe rules, updated `impl Trait` capture rules, style_edition 2024 import ordering in rustfmt).

**Decision:**
- Bump `Cargo.toml` to `edition = "2024"`.
- `cargo fix --edition` reported no code changes required; the only mechanical impact was import reordering by rustfmt's 2024 style edition (applied via `cargo fmt --all`).
- The validation gate (fmt, clippy `-D warnings`, test, audit, plumber) passes unchanged.

**Consequences:** No behavior change; dependency and CI setup untouched (CI installs `stable`, which supports edition 2024). Contributors need a Rust toolchain >= 1.85 to build; contributors on older toolchains will get a clear edition error rather than a silent mismatch.

---

## D-006 — Plumber: exact pin, enforced in CI by the official action

**Date:** 2026-10-15

**Context:** Plumber is the CI/CD security gate (D-005). Its verdicts depend on the version: each release can add controls, so a stale plumber silently weakens the gate while an unpinned one makes runs non-reproducible. Both failure modes had to be excluded. The first iteration (manual curl + SHA256 checksum in `ci.yml`, daily `plumber_version_check` job forcing the bump) is superseded by this decision, which adopts the same strategy as ycast-go.

**Decision:**
- Plumber is **pinned to an exact version** (never `latest`) in `mise.toml` for local runs, and updated **manually** with `mise run update-plumber` (`scripts/update-plumber.sh`: reads the latest stable GitHub release, never downgrades, rewrites the pin).
- The analysis runs in CI (`.github/workflows/plumber.yml`, its own workflow) through the **official** `getplumber/plumber` GitHub Action, SHA-pinned to the release matching the mise.toml pin. The action verifies the installed binary against the release `checksums.txt` and its SLSA build-provenance attestation.
- CI is gated at `min-points: 90` and `score-push: true` publishes the live Plumber Score badge shown in the README. The job is a required status check on `main`, so a pull request that drops the score below 90 cannot be merged. The repo must stay at 100/100; the 90-point floor exists to absorb a minor finding introduced by a new plumber control without hard-blocking unrelated work — such a finding must still be fixed promptly, and the floor must never be lowered to accommodate a real regression.
- The plumber action is **the deliberate third-party action** (alongside `Swatinem/rust-cache`, D-005) explicitly allowed in the `githubActionMustComeFromAuthorizedSources` overlay in `.plumber.yaml` — the policy tool polices its own dependency. The daily scheduled `plumber_version_check` job was removed on purpose: a pin bump must be a reviewed, deliberate change.
- Update process: run `mise run update-plumber`, move the action SHA + version comment in `.github/workflows/plumber.yml` to the same release, validate the overlay with the new version (`plumber config validate` + `plumber analyze`), and fix any new findings (never waive them).

**Consequences:** Deterministic, checksum- and attestation-verified analysis in CI and locally, with a score floor of 90 (a merge cannot drop it below that; a fix is needed to recover). The pin can drift from upstream between manual updates — that is acceptable for a security gate that should only move on purpose. The cost of the gate — a new plumber release surfacing a new finding breaks the pin bump — is deliberate: it fails loudly, and the bump is validated manually before landing anyway.

---

## D-005 — CI hardening: pinned actions, least-privilege token, plumber allowlist

**Date:** 2026-10-15

**Context:** `plumber analyze` scored the CI workflow 63/100 (FAILED): checkout persisted the `GITHUB_TOKEN` in `.git/config` (ISSUE-307), no explicit `permissions:` block so the token inherited the repo default scopes (ISSUE-801), and the third-party actions `dtolnay/rust-toolchain@stable` and `Swatinem/rust-cache@v2` were referenced by mutable refs (two HIGH attack paths).

**Decision:**
- All actions in `.github/workflows/ci.yml` are pinned to full commit SHAs (with a version comment); Dependabot keeps the pins fresh.
- Workflow-level `permissions: contents: read` (least privilege; no job needs more) and `persist-credentials: false` on every checkout.
- `dtolnay/rust-toolchain` is replaced by a plain `rustup toolchain install` run step: the toolchain no longer arrives through a third-party action, which removed the HIGH attack path entirely.
- `Swatinem/rust-cache` is kept (SHA-pinned) and explicitly trusted in a **minimal** `.plumber.yaml` overlay (`extends: plumber:default`) — it is below the default `minimumStars: 20000` floor. It must always stay SHA-pinned; removal of the allowlist entry or the pin fails the plumber gate. (Later tightened to an explicit allowlist of `Swatinem/rust-cache` + `getplumber/plumber` only, see D-006.)

**Consequences:** `plumber analyze` now scores 100/100 (PASSED). The allowlist entry in `.plumber.yaml` and the pin in `ci.yml` must move together — if the action is ever swapped or unpinned, the decision must be revisited here.

---

## D-004 — Keep Actix-web 4 (framework evaluation)

**Date:** 2026-10-15

**Context:** Question raised whether Actix-web 4 is still the right framework. Measured facts: 20 MB RSS at rest ("low memory" constraint met); 277 total deps; actix-web hello-world pulls ~155 deps vs ~61 for axum; the binary compiles two HTTP/2 stacks (h2 0.3.27 pinned by actix-http 3.18 — the source of the RUSTSEC-2026-0258 ignore in D-003 — and h2 0.4.20 pulled via hyper, itself pulled by `metrics-exporter-prometheus`). Actix-web provides everything Teddy needs first-party: multipart upload with size limit (`actix-multipart`), file serving (`actix-files`), Prometheus middleware (`actix-web-metrics`), guards, and integration test utilities — all five handlers and tests rely on them. Main downsides: the h2 0.3 pin (no patched 0.3.x release; fix requires the not-yet-released actix-http 4 / actix-web 5), the dual HTTP/2 stack, and the heavier legacy dependency tree compared to the axum/hyper/tokio baseline, which is now the recommended default for new Rust web projects.

**Decision:** Stay on Actix-web 4. A migration to axum would mean rewriting all handlers, converting the guard to middleware, replacing multipart/static-file/metrics/test layers — for no visible product change and no meaningful performance gain for a local admin agent. Re-evaluate at two trigger points:
1. Release of actix-web 5 (h2 0.4+): straightforward upgrade, removes the RUSTSEC-2026-0258 ignore from D-003. Expected scenario.
2. Significant functional growth of the project: axum becomes the natural successor (`axum::extract::Multipart`, `tower-http::ServeDir`, and a hyper-free Prometheus exporter to eliminate the h2 duplication).

**Consequences:** No code change now. The h2 0.3 pin and the dependency weight remain accepted risks, mitigated operationally (admin service typically behind a reverse proxy). Track actix-web issue #4199 for the h2 upgrade path.

---

## D-003 — Ignore RUSTSEC-2026-0258 (h2) and move cargo-audit config to `.cargo/audit.toml`

**Date:** 2026-10-15

**Context:** `cargo audit` fails on RUSTSEC-2026-0258 (DoS via unbounded empty DATA frames, h2 0.3.27) which is pinned by `actix-http` v3 / actix-web 4. Fixing requires h2 >= 0.4.16, not yet supported by actix-web 4. Additionally, cargo-audit 0.22 no longer reads a root-level `audit.toml` nor the `[advisories]` table in `Cargo.toml`, so the existing ignore file was dead config.

**Decision:**
- Track ignores in `.cargo/audit.toml` (the only location read by cargo-audit 0.22+).
- Ignore RUSTSEC-2026-0258 until actix-web supports h2 0.4+.
- CI runs plain `cargo audit` (no `--ignore` flag) so the committed file is the single source of truth.

**Consequences:** Audit passes locally and in CI. Risk of the DoS is mitigated operationally (service expected to sit behind a reverse proxy / not exposed raw). Must remove the ignore once actix-web upgrades (tracked via actix-web issue #4199).

---

## D-002 — Weekly grouped Dependabot updates

**Date:** 2026-03-18 (updated 2026-12-17)

**Context:** Frequent individual dependency PRs create review noise and CI churn.

**Decision:** Dependabot runs weekly on cargo and github-actions, grouping all updates in one PR per ecosystem (`rust-dependencies` / `github-actions` groups), max 5 open PRs, commit prefix `chore(deps)`, labels `dependencies` + `rust` (cargo) and `dependencies` + `ci` (actions). `getplumber/plumber` is ignored: its pin moves manually only (D-006), and the mise.toml pin and workflow SHA must stay in sync.

**Consequences:** Single reviewable dependency PR per week; minor delay in receiving security patches (max 7 days).

---

## D-001 — Actix-web 4, single-file config, Base64 token auth

**Date:** initial design

**Context:** Small, self-contained cross-platform daemon (Linux/Mac/Windows) with low memory footprint, controlled over REST.

**Decision:**
- Actix-web 4 as HTTP framework; one handler module per endpoint under `src/handlers/`.
- Optional `config.json` (keys: `host`, `port`, `user`, `password`); hardcoded defaults (`0.0.0.0:3000`, `teddy`/`rocks`) with warn-and-fallback on missing/broken file.
- Auth: `Authorization` header compared against Base64(`user:password`) computed at startup, enforced by an Actix guard on the `/admin/*` scope. No TLS in-process — deployments put Teddy behind a reverse proxy.
- `/admin/exec` runs the command with `parameters` as a single argument (no shell interpolation); quotes are stripped.

**Consequences:** Minimal footprint and simple deployment. Limitations accepted: credentials in plain file, non-standard auth header (no `Basic ` prefix), no multi-argument commands, no path restriction on `/admin/download`. Hardening (constant-time token comparison, path allowlist, multi-args) is deferred and must be recorded here when decided.
