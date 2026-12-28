<div align="center">
  <img src="TeddyBears4Ever.jpg" alt="Teddy logo" width="200"/>
  <h1>Teddy</h1>
  <p><em>The smart bear's agent</em></p>
</div>

[![Rust CI](https://github.com/hgomez/Teddy/actions/workflows/ci.yml/badge.svg)](https://github.com/hgomez/Teddy/actions/workflows/ci.yml)
[![Plumber Score](https://score.getplumber.io/github.com/hgomez/Teddy.svg)](https://score.getplumber.io/github.com/hgomez/Teddy)

---

Teddy is a small agent daemon written in Rust ([Actix-web 4](https://actix.rs)) that can execute commands and upload/download files on a machine. Every operation is exposed through a simple REST API.

It is deployable on Linux, macOS and Windows.

## Features

- **Remote execution** — run a single command (no shell, no multi-args) and get back its status, stdout and stderr as JSON
- **File download** — stream any file from the machine
- **File upload** — push files via multipart form (up to 100 MB)
- **Prometheus metrics** — exposed on a dedicated port (`:9000/metrics`)
- **Self-contained** — a single binary, low memory footprint

## API

| Method | Path              | Auth required | Description                                    |
|--------|-------------------|:-------------:|------------------------------------------------|
| `GET`  | `/`               | No            | Welcome message                                 |
| `GET`  | `/ping`           | No            | Health check (returns `pong`)                   |
| `POST` | `/admin/exec`     | Yes           | Execute a command, returns `{status,stdout,stderr}` |
| `POST` | `/admin/download` | Yes           | Download a file (`?filename=<path>` query param) |
| `POST` | `/admin/upload`   | Yes           | Upload a file (multipart form, field `uploaded_file`) |

### Authentication

All `/admin/*` endpoints are guarded. Two `Authorization` header formats are
accepted (D-015):

- **`Bearer <token>`** (recommended) — the token is either the explicit value
  set via `TEDDY_TOKEN` / the `token` key, or, when no explicit token is set,
  the derived `Base64(user:password)`.
- **`<Base64(user:password)>`** (legacy, no prefix) — still accepted for
  backward compatibility; scheduled for removal in the next major release.

When an explicit token is set (`TEDDY_TOKEN` or `token`), it is the **only**
accepted credential and `user`/`password` become optional (token-only mode).

Failed attempts are rate limited: 10 failures in 5 minutes lock the endpoint
for 5 minutes (`429` + `Retry-After`).

```sh
# Bearer token (recommended)
curl -H "Authorization: Bearer $TEDDY_TOKEN" \
     -X POST http://localhost:3000/admin/exec \
     -H "Content-Type: application/json" \
     -d '{"command": "uname", "parameters": "-a"}'
```

## Configuration

Configuration is **mandatory**: Teddy refuses to start if `config.json` is
missing, unparsable, world-accessible, or carries weak credentials
(fail-closed, see `docs/DECISIONS.md` D-013/D-014). There are no built-in
credentials.

```json
{
  "host": "0.0.0.0",
  "port": 3000,
  "user": "teddy",
  "password": "<strong-secret-password>"
}
```

| Key        | Default   | Description                                        |
|------------|-----------|----------------------------------------------------|
| `host`     | `0.0.0.0` | Address the API binds to                           |
| `port`     | `3000`    | Port of the REST API                               |
| `user`     | —         | Username for `/admin/*` endpoints (required unless `token` is set) |
| `password` | —         | Password for `/admin/*` endpoints (required unless `token` is set) |
| `token`    | —         | Explicit bearer token (optional; `TEDDY_TOKEN` overrides). When set, `user`/`password` are optional (D-015) |

Auth material may also come from the environment, which takes precedence over
the file (D-014/D-015) — useful with a systemd `EnvironmentFile=` (mode 0600)
or a secret manager, so the conffile never holds the secret:

```sh
export TEDDY_USER=teddy
export TEDDY_PASSWORD='<strong-secret-password>'
# …or token-only mode (D-015):
export TEDDY_TOKEN='<strong-explicit-token>'
```

Rules enforced at startup (file or environment): the password must be at least
12 characters, not equal to the user, and not one of the known public values
(`rocks`, `teddy`, `password`, `admin`, `secret`, `changeme`, …); an explicit
token must be at least 16 characters. The `config.json` file must not be
accessible to other users (e.g. `chmod 640 root:teddy`, as the packages do).
Generate a password or token with e.g.:

```sh
openssl rand -base64 24
```

Prometheus metrics are always exposed on **`:9000/metrics`**, regardless of the API port.

## Build

Requires a [Rust](https://rustup.rs) toolchain (edition 2024).

```sh
cargo build
```

## Run

```sh
cargo run
```

The REST API listens on `:3000` (or whatever is configured), and Prometheus metrics on `:9000/metrics`.

## Test

```sh
cargo test
```

## Project layout

```
src/
├── main.rs        # bootstrap and route table (/admin/* guarded)
├── conf.rs        # configuration loading (config.json, mandatory, validated)
├── guards.rs      # auth guard: Bearer <token> or legacy Base64(user:password), constant-time, rate limited (D-015)
└── handlers/      # one module per endpoint
    ├── welcome.rs
    ├── ping.rs
    ├── download.rs
    ├── upload.rs
    └── execute.rs
```

## Packaging

Native packages are produced by CI on every `v*` tag (see `RELEASING.md`):

- **Debian** (`packaging/deb/`) — installs `/usr/bin/teddy`, `/etc/teddy/config.json` (conffile), the systemd unit and the docs; the unit is installed but **not enabled**: the postinst generates a strong random password in the config (only while the shipped `CHANGE_ME` placeholder is present) and tightens it to `root:teddy 0640` — read it as root to configure your clients
- **RPM** (`packaging/rpm/`) — same layout for Fedora/RHEL/openSUSE, including the install-time password generation
- **Binaries** — `teddy-linux-amd64` and `teddy-linux-arm64` release builds

Both package builds run `cargo build --release --locked` (crates fetched from crates.io, see each packaging README).

## Validation gate

CI (`.github/workflows/ci.yml`) enforces the following checks on every commit — run them locally before pushing:

```sh
cargo fmt --all -- --check
cargo clippy -- -D warnings
cargo test
cargo audit
```

## Security notice

Teddy is a **remote-execution agent by design**: `/admin/exec` and `/admin/download` allow arbitrary commands and file reads. Never expose it on an untrusted network, always protect it with strong credentials, and never log or leak the `Authorization` token. Teddy fails closed: it refuses to start without a valid `config.json` (no default credentials, see D-013), and the token comparison is constant-time.

Teddy does **no TLS in-process**: the `Authorization` token travels in clear text, so always put Teddy behind a TLS-terminating reverse proxy in production. Failed `/admin/*` authorizations are rate limited (10 in 5 min → 5 min lockout, D-015), and the metrics port is bound to `127.0.0.1` only.

## License

Apache License 2.0 — see [LICENSE](LICENSE).
