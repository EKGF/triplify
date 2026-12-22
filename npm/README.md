# Triplify

Capture CSV files, spreadsheets and Parquet as RDF, preserving their original
structure and values.

```sh
npm install --save-dev @ekgf/triplify
npx triplify ./data -o raw.nq.gz
```

Every column also gets an exact profile: value and null counts, distinct values
and the most frequent one, an inferred datatype with its evidence, extremes,
mean, standard deviation and quartiles. All profiles share one memory budget,
detected from the machine or container (`--profile-memory` sets it), and
`--no-profile` turns them off. See
[Column profiles](https://ekgf.org/triplify/usage/#column-profiles).

The package requires Node.js 20 or newer. Keep optional dependencies enabled:
they provide the exact-version native executable for your operating system.
No install script downloads an executable or compiles from source.

Supported platforms: Linux with glibc 2.28+ and Windows on x64 and ARM64,
and macOS 11+ on Apple silicon. Unsupported platforms and missing or
mismatched native packages fail explicitly.

See [Install](https://ekgf.org/triplify/install/) for uv, pip,
Homebrew, standalone download and Cargo alternatives.
