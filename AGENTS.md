# Triplify contributor guidance

## Principle

Capture, never map. Readers report physical structure (views, columns, rows,
cells) and the source's own value types. Never infer datatypes from text,
never pick key columns, and never rename anything. Mapping happens later, in
SPARQL and SHACL. The one exception is the opt-in mapping (`src/mapping.rs`):
keys, prefixes and predicates the user configured explicitly in a `--mapping`
file, and the predicates `--all-columns` names after the headers, added beside the raw capture, never instead of it.

## Architecture

`walk` (parallel `ignore` walker) → `source` (one streaming pass for SHA-256 and
the git blob, plus `git` origin) → `reader::{csv, spreadsheet}` → `reader::TableBuilder`
→ `emit` (the only place that knows the raw ontology) → `text` (encodes every
statement as it is emitted, into a small buffer) → `writer` (a single task:
N-Quads, N-Triples, TriG, N3, RDF/XML or JSON-LD, optional gzip, optional RDFC-1.0).

Every source is one pipeline up to the writer. It has a few buffers of fixed
size and waits while the writer holds them all; `--concurrency` bounds the
number of pipelines. A buffer holds whole statements only. Do not add queues, worker
pools or reordering between a reader and the writer. Only `gzip` compresses
in pieces on several threads, and only `canonical` sorts on its own.

A new input format is a new `SourceKind` variant plus a reader that feeds a
`TableBuilder`.

Emitting never waits. After every row a reader calls
`ViewEmitter::flush_if_full`, which waits for the writer and for the view's
temporary files (`src/spill.rs`).

All file I/O, in tests and examples too, goes through
[async-fs-io](https://github.com/legra-ai/async-fs-io);
`.scripts/lint-fs-io.sh` fails on `std::fs` and `tokio::fs`. Never do blocking
file I/O on a Tokio task. A library that only reads synchronously runs inside
`with_blocking_fs`, opens its files there and calls the `_blocking` variants,
which wait on that thread for the same async code. `ignore` (walking) and `gix`
(git origin) access files themselves, also inside such a scope.

## Conventions

- Rust 2024, pinned nightly (`rust-toolchain.toml`); rustfmt and clippy config
  copied from GraphArch.
- Use strict newtypes (`BaseIri`, `ContentDigest`, `ViewNumber`, `ColumnNumber`,
  `RowNumber`) rather than bare strings or integers.
- Every emitted vocabulary term is a constant in `src/vocab.rs`. A new `raw:`
  term must first be added, with SHACL shapes and tests, to `ekgf-raw.ttl` in
  the `EKGF/ekg-ontologies` repository. That repository owns the raw ontology.
- Conventional commits with one scope from: `cli`, `reader`, `emit`,
  `writer`, `walk`, `source`, `git`, `iri`, `ontology`, `docs`, `ci`, `deps`,
  `release`.
- Fail fast, with no silent fallbacks. Write a regression test first for bugs.
- Never `set -e` in shell scripts.
- Every release is a patch bump (`x.y.z` → `x.y.z+1`), including breaking
  changes and new APIs. Never bump the minor or major version.

## Verification

`cog install-hook --all` installs the Git hooks from `cog.toml`.

```sh
./.scripts/lint-fs-io.sh
cargo fmt --all --check
cargo clippy --lib -- -D warnings
cargo clippy --bins -- -D warnings
cargo clippy --tests -- -D warnings
cargo test --lib
cargo test --tests
```

Performance: run `scripts/bench.sh 0.1` before and after changes to the
emit, text or writer path. Output must stay byte-identical: compare the
sorted N-Quads of the old and new builds, excluding the run graph.

S3: `tests/s3.rs` runs against any S3 API when `TRIPLIFY_TEST_S3=1`:

```sh
docker run -d -p 4566:4566 -e SERVICES=s3 localstack/localstack:4.4
TRIPLIFY_TEST_S3=1 AWS_ENDPOINT_URL=http://127.0.0.1:4566 AWS_ACCESS_KEY_ID=test \
  AWS_SECRET_ACCESS_KEY=test AWS_REGION=us-east-1 cargo test --test s3
```

SHACL conformance against the upstream ontology:

```sh
cargo run -q -- <dir> -o /tmp/raw.nt
pyshacl -s ../ekg-ontologies/ekgf-raw.ttl -e ../ekg-ontologies/ekgf-raw.ttl -i rdfs /tmp/raw.nt
```
