# AUR Package: `aiden-agent-bin`

This directory contains the canonical Arch User Repository (AUR) `PKGBUILD` for
**Aiden Agent** (`aiden-agent-bin`), supporting `x86_64` and `aarch64`.

## How it works

`aiden-agent-bin` repacks the official SLSA-verified GitHub Release `.deb`
(`Aiden-Agent-<version>-amd64-linux.deb` for `x86_64`,
`Aiden-Agent-<version>-arm64-linux.deb` for `aarch64`):

- Unpacks the application into `/opt/Aiden Agent/`, installs the desktop entry
  at `/usr/share/applications/com.sambitcreate.aiden-agent.desktop`, installs
  hicolor icons, and creates the `/usr/bin/aiden-agent` symlink.
- Overwrites `/opt/Aiden Agent/resources/package-type` with `pacman` and removes
  `/opt/Aiden Agent/Helpers/aiden-package-install` so Aiden disables in-app
  `.deb`/`.rpm` self-updates and defers upgrades to `pacman` / AUR helpers.
- Strips group/other write bits (`go-w`) and keeps `chrome-sandbox` non-setuid
  (`0755`), relying on Arch's default unprivileged user namespaces.
- Installs Aiden's MIT `LICENSE` from the release tag (checksum-pinned in the
  common `source`/`sha256sums` arrays) at
  `/usr/share/licenses/aiden-agent-bin/LICENSE`, beside the bundled Electron and
  Chromium notices. If the repository `LICENSE` changes, update that digest in
  the same PR; the verifier compares it with the repository file.

## Release update workflow

After a new GitHub Release `v<version>` is published from `main`:

1. **Verify release provenance** using the pinned command in
   [`docs/releasing.md`](../../../docs/releasing.md#linux-package-provenance) on
   `SHA256SUMS`, `Aiden-Agent-<version>-amd64-linux.deb`, and
   `Aiden-Agent-<version>-arm64-linux.deb`.
2. **Extract the verified SHA-256 digests** from the verified `SHA256SUMS`:
   ```bash
   awk '/-amd64-linux\.deb$/ { print $1 }' SHA256SUMS
   awk '/-arm64-linux\.deb$/ { print $1 }' SHA256SUMS
   ```
3. **Update `PKGBUILD`** in your AUR git checkout (`ssh://aur@aur.archlinux.org/aiden-agent-bin.git`):
   - Set `pkgver=<version>` and `pkgrel=1`.
   - Replace `sha256sums_x86_64` and `sha256sums_aarch64` with the verified
     64-character hex digests (never push `'SKIP'` to AUR).
4. **Validate before pushing**:
   ```bash
   node scripts/verify-aur-pkgbuild.mjs /path/to/aur-checkout/PKGBUILD --require-checksums
   ```
5. **Generate `.SRCINFO` on Arch Linux** (required by AUR):
   ```bash
   makepkg --printsrcinfo > .SRCINFO
   ```
6. **Build-test locally on Arch Linux** (optional smoke test):
   ```bash
   makepkg -si --clean
   aiden-agent --version
   ```
7. **Commit and push to AUR**:
   ```bash
   git add PKGBUILD .SRCINFO
   git commit -m "Update aiden-agent-bin to <version>"
   git push origin master
   ```

## Keeping the repository `PKGBUILD` aligned

When bumping `version` in `package.json`, update `pkgver` in
`packaging/aur/aiden-agent-bin/PKGBUILD` in the same PR. `npm run test:branding`
and `npm run test:linux-contracts` run `scripts/verify-aur-pkgbuild.test.mjs`,
which enforces syntax validity (`bash -n`), version alignment with
`package.json`, `package-type` = `pacman`, removal of `aiden-package-install`,
permission hardening, the pinned Aiden license, and required `depends`/`optdepends`.
