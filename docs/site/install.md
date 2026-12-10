---
title: "Install"
description: "Install Triplify with uv, pip, pipx, Homebrew, npm, Cargo or a standalone download."
permalink: /install/
nav_order: 2
grapharch:
  subject: urn:triplify:website:page:install
---

# Install

Triplify is a native command-line executable. Choose one installation method
below; uv is the recommended option. Python packages include the executable
and need no Python dependencies or Rust compiler.

## Install with uv

Install [uv](https://docs.astral.sh/uv/getting-started/installation/), then:

```sh
uv tool install triplify
```

Run once in an isolated environment without a persistent tool installation:

```sh
uvx triplify --help
```

For a uv-managed project, add it to the project's development dependencies:

```sh
uv add --dev triplify
uv run triplify --help
```

Commit `uv.lock` to keep the project's tool version reproducible.

Upgrade an installed tool with `uv tool upgrade triplify`. If the command is
not on your `PATH`, run `uv tool update-shell` and restart your terminal.

## Install with pip

In an activated Python virtual environment:

```sh
python -m pip install triplify
```

Upgrade with `python -m pip install --upgrade triplify`. On Windows you can
use `py -m pip` instead of `python -m pip`.

## Install with pipx

For an isolated installation using pipx:

```sh
pipx install triplify
```

Upgrade with `pipx upgrade triplify`.

## Install with Homebrew

On macOS (Apple silicon) or Linux, use the
[EKGF tap](https://github.com/EKGF/homebrew-tap):

```sh
brew install ekgf/tap/triplify
```

Upgrade with `brew upgrade triplify`.

## Download a standalone executable

Download the ZIP for your system from
[GitHub Releases](https://github.com/EKGF/triplify/releases). Check its
SHA-256 checksum against the adjacent `.sha256` file, extract the archive,
and put `triplify` (or `triplify.exe` on Windows) in a directory on your
`PATH`. No Python, Node.js or Rust installation is needed.

Choose the archive ending in the target from the platform table below.
To upgrade, replace the executable with the one from the desired release.

## Install with Cargo

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall) installed,
download the prebuilt executable:

```sh
cargo binstall triplify
```

To compile and install the published Rust crate instead:

```sh
cargo install triplify --locked
```

Cargo installs into `~/.cargo/bin`; ensure that directory is on your `PATH`.
Compiling requires a Rust toolchain and the tool's build prerequisites;
see the contributor guide linked below.

## Install with npm

For a Node.js project:

```sh
npm install --save-dev @ekgf/triplify
npx triplify --help
```

For a global installation:

```sh
npm install --global @ekgf/triplify
```

The npm package requires Node.js 20 or newer and installs the native
executable through an exact-version platform package. Keep optional
dependencies enabled. It does not download a replacement or compile at runtime.
Upgrade a project with `npm install --save-dev @ekgf/triplify@latest`, or a
global installation with `npm install --global @ekgf/triplify@latest`.

## Supported platforms

Prebuilt executables, Python wheels and npm platform packages share this matrix:

| System | CPU | Archive target | Requirement |
| --- | --- | --- | --- |
| Linux | x64 | `x86_64-unknown-linux-gnu` | glibc 2.28 or newer |
| Linux | ARM64 | `aarch64-unknown-linux-gnu` | glibc 2.28 or newer |
| macOS | Apple silicon | `aarch64-apple-darwin` | macOS 11 or newer |
| Windows | x64 | `x86_64-pc-windows-msvc` | Native Windows executable |
| Windows | ARM64 | `aarch64-pc-windows-msvc` | Native Windows executable |

Intel Macs, musl-based Linux distributions and 32-bit systems have no prebuilt
package. Python installation requires Python 3.10 or newer. Unsupported platforms
and missing native packages are installation errors.

## Check the installation

```sh
triplify --version
triplify --help
```

If the command is not found, check that its installation directory is on your
`PATH`. For an npm project installation, use `npx triplify`.

For repeatable builds, pin the same released version in every environment:
`uv tool install triplify==X.Y.Z`, `uvx triplify==X.Y.Z --help`,
`python -m pip install triplify==X.Y.Z`, `pipx install triplify==X.Y.Z`,
`cargo binstall triplify --version X.Y.Z`,
`cargo install triplify --version X.Y.Z --locked`, or
`npm install --save-dev --save-exact @ekgf/triplify@X.Y.Z`.

## Run Triplify

```sh
triplify ./data -o raw.nq.gz
```

See [Input formats](formats.md) for what Triplify reads, and [Usage](usage.md)
for its command-line options.
For source builds and wheel packaging, see
[Contributing](contributing.md#build-from-source).
