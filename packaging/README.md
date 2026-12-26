# Native distribution

The release workflow builds one wheel per supported platform. It installs and
smoke-tests that wheel, then packages the same executable as a standalone ZIP
and an npm native package. `packaging/native_packages.py` writes an adjacent
SHA-256 checksum for each ZIP. cargo-binstall downloads these ZIPs and fails
on missing assets without switching to quick-install or compiling a replacement. The wrapper's version and exact-version optional
dependencies are generated from `Cargo.toml`; release bumps need no manual npm
manifest edits.

Pull requests exercise all five native runners. The offline smoke test installs
the local wrapper and platform tarballs, checks the CLI version, and captures a
CSV while preserving its strings. It also checks the standalone ZIP executable.
On macOS and Linux, `packaging/homebrew_smoke.py` then installs and tests the ZIP
with Homebrew, from a formula rendered like the released one.
Run the focused checks locally with:

```sh
python3 -m unittest discover -s packaging/tests -v
node --test npm/tests/launcher.test.cjs
```

A `v*` tag publishes ZIPs, checksums and the Homebrew formula to GitHub Releases,
wheels to PyPI, the crate to crates.io, and six packages to npm. Native npm
packages are published before the wrapper. The publisher validates all package
names, versions and wrapper dependency pins before any registry write.

## npm registry setup

The npm job uses GitHub OIDC in the `npm` environment, without a stored npm token.
Before its first automated publication, an EKGF npm owner must bootstrap these
public packages and configure each package's trusted publisher:

- `@ekgf/triplify`
- `@ekgf/triplify-linux-x64`
- `@ekgf/triplify-linux-arm64`
- `@ekgf/triplify-darwin-arm64`
- `@ekgf/triplify-win32-x64`
- `@ekgf/triplify-win32-arm64`

Select GitHub Actions, owner `EKGF`, repository `triplify`, workflow `ci.yml`,
and environment `npm`. The release job needs npm 11.5.1 or newer for OIDC;
it installs npm 11 explicitly. Registry authorization failures stop publication.
No release is created merely by adding these packaging files.
