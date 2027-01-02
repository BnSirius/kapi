[Türkçe](../PAKETLEME.md) | English

# Linux packaging and releases

The target architecture is `linux/amd64` (glibc 2.35+); the first public release is `v0.1.0`. The source of
truth for the version is the Cargo workspace version. Tauri, AUR, npm, and OpenAPI manifests carry the same
version.

Server deployment uses the GHCR Docker image (`ghcr.io/bnsirius/kapi:0.1.0`) and the
[Compose setup](DOCKER.md). For Linux desktops, `.deb`, `.rpm`, `.AppImage`, the desktop archive, and the
core archive are published on GitHub Releases. Two separate AUR packages are maintained in the repository
for Arch Linux:

- [`kapi` PKGBUILD](../../packaging/aur/kapi/PKGBUILD) builds the Rust core and Tauri app from the GitHub
  tag's source archive with `cargo build --release`.
- [`kapi-bin` PKGBUILD](../../packaging/aur/kapi-bin/PKGBUILD) repacks the prebuilt desktop archive from the
  same GitHub release.

## 1. Local verification

Run these commands from the repository root. The packaging check uses synthetic archives and a temporary
signing key; neither the release key nor a real vault is needed.

```sh
/usr/bin/python3 -I -S scripts/agent-safe-run.py --rust /usr/bin/python3 -I -S scripts/verify-packaging.py
/usr/bin/python3 -I -S scripts/agent-safe-run.py /usr/bin/python3 -I -S -m unittest discover -s scripts/tests -p test_release_artifacts.py -v
/usr/bin/python3 -I -S scripts/agent-safe-run.py --rust /usr/bin/python3 -I -S scripts/shell-tauri-build.py --test
```

## 2. GitHub Actions dry run

1. The commit to release must be on `main` with green **CI**. Record passing results for Rust, panel, app,
   packaging, and both dependency audits on that commit.
2. Trigger an untagged dry run on `main` via **Actions → release → Run workflow**. This produces the
   `0.1.0-dev.<commit>` core archive and its checksums. The binary's `--version` output reports the Cargo
   version (`0.1.0`). The GitHub Release, build provenance attestation, and GHCR image are produced only on
   tag pushes.
3. To include desktop bundles in the dry run, repeat with the repository variable `KAPI_BUNDLE_JOB=true`.
   The Tauri CLI version is pinned to `2.12.6` in `.github/workflows/release.yml`. Verify that the uploaded
   bundle set contains the desktop archive, `.deb`, `.rpm`, AppImage, and checksum files.

## 3. Clean-environment installation check

- **Core:** Verify the archive's SHA-256 checksum, then check binary version and startup on Linux `x86_64`.
  With a separate synthetic vault, test locking and unlocking, encrypted backup creation, and restoring into
  a new directory. The highest glibc symbol version required by the core and tray binaries must be `2.35` or
  lower. For the restore check, place the matching `kapi.keys.json` and encrypted database copy into a fresh
  directory, open the backup copy as `kapi.db`, and verify known synthetic records.
- **Desktop:** For each package format distributed, test installation, single-window behaviour, tray
  integration, and clean exit. Uninstall and reinstall, confirming the synthetic vault is preserved.
- **Docker:** On a clean Linux VM or test server,
  [build from source with Compose](DOCKER.md#building-from-source-fallback) (or pull the release image).
  Start with a dedicated synthetic volume, recreate the container, and verify the vault unlocks again. Record
  the result of an HTTPS sync test between two synthetic devices.
- **AUR:** Once the tag's source archive and desktop archive are published on GitHub, write each archive's
  SHA-256 digest into its `PKGBUILD`. Run `makepkg --printsrcinfo > .SRCINFO` separately in both `kapi` and
  `kapi-bin` directories. After `verify-packaging.py --strict-release` and clean Arch installation tests,
  push each AUR package with its `PKGBUILD`, `.SRCINFO`, and `kapi.install`.

## 4. Update signing and tagging

The release maintainer generates the Ed25519 signing key in a secure local environment with
`scripts/update-key.py generate --out`. Only the public key goes into `PUBLIC_KEY_HEX` in
`crates/kapi-server/src/update/mod.rs`. The private key is stored as the `KAPI_UPDATE_SIGNING_KEY` secret in
the protected `release` environment on GitHub Actions, with an offline backup. Verify the environment's
approval and tag protection rules before publishing. Once configured, GitHub Actions signs the update
manifest on every approved tag.

After release approval, push the version tag (e.g. `v0.1.0`) for the tested commit. On the GitHub Release,
verify the archives, SHA-256 checksums, `latest.json`, `latest.json.sig`, and the build provenance
attestation. On GHCR, verify that the version tag and `latest` point to the released commit.

If a release issue is found, halt distribution of the affected package and prepare a fix as a new version.
If a rollback is needed, test the previous binary in a separate directory with an encrypted vault backup
taken on that version. Moving from a local `0.9.0-rc.1` development build requires a manual migration because
`0.9.0-rc.1` sorts newer than `0.1.0` under SemVer.
