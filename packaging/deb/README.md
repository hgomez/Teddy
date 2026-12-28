# Packaging Debian

Sources for the `teddy` package (standard debhelper `debian/` tree).

## Structure

- `debian/control` — metadata and `Build-Depends` (`debhelper-compat 13`); the Rust toolchain is NOT a Build-Depend: the locked crates require rustc >= 1.88 while trixie ships 1.85, so the toolchain is installed separately (see below)
- `debian/rules` — the Rust build goes through `override_dh_auto_build` (`cargo build --release --locked`, same commands as the README); the systemd unit is installed but **neither enabled nor started** (`--no-enable --no-start`): credentials must be set first. Cargo downloads the crates pinned in `Cargo.lock` from crates.io at build time, so the build host needs network access
- `debian/install` — systemd unit, `deploy/config.json` → `/etc/teddy/config.json` (conffile), README
- `debian/postinst` — creates the unprivileged `teddy` system user the unit runs as
- `debian/changelog` — the package version is read from here; CI seds it from the git tag
- `debian/copyright` — machine-readable DEP-5 format

## Toolchain requirement

The crates pinned in `Cargo.lock` require **rustc >= 1.88** (some require 1.88,
several 1.86+); Debian trixie only ships rustc 1.85. Use rustup or an upstream
toolchain tarball >= 1.88 (CI pins rust 1.99.0, checksum-verified, see
`.github/workflows/release.yml`). The build runs whatever `cargo` is first in
`PATH`.

## Build

On a Debian/Ubuntu machine (or the `debian:trixie` container used by CI, see `.github/workflows/release.yml`):

```sh
# debian/ must sit at the top of the source tree
cp -r packaging/deb/debian .
dpkg-buildpackage -us -uc -b
rm -rf debian ../teddy_*            # cleanup
```

The result (`../teddy_<version>_<arch>.deb`) contains:

- `/usr/bin/teddy`
- `/etc/teddy/config.json` (conffile: local changes survive upgrades)
- `/usr/lib/systemd/system/teddy.service`
- `/usr/share/doc/teddy/`

## systemd

`debian/rules` passes `--no-enable --no-start`: the unit is installed but not
enabled. The `postinst` generates a strong random password in
`/etc/teddy/config.json` on first install (only while the shipped `CHANGE_ME`
placeholder is present — operator-set credentials are never overwritten) and
tightens the file to `root:teddy 0640`; there are no built-in credentials
(see `docs/DECISIONS.md` D-013/D-014). Read the generated password as root to
configure your clients, then:

```sh
systemctl enable --now teddy
```

## Version

`debian/changelog` is the source of truth for the package version. The CI
rewrites the header from the git tag before `dpkg-buildpackage`:

```sh
sed -i "1s/teddy (.*)/teddy (${VERSION})/" debian/changelog
```

Format `3.0 (native)`: no `orig` tarball needed, the CI builds straight from
the source tree.
