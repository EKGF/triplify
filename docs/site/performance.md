---
title: "Performance"
description: "Measured throughput and memory of triplify on large CSV, XLSX and Parquet inputs, and how to reproduce the benchmark."
permalink: /performance/
nav_order: 8
grapharch:
  subject: urn:triplify:website:page:performance
---

# Performance

Triplify streams: memory does not grow with the number of rows, except for
[workbooks](#memory). Several sources are read and encoded at the same time.

## Measurements

These numbers are for triplify 0.1, which still encoded on a pool of threads,
measured on an Apple M3 Max with 16 cores,
writing to stdout unless the case says otherwise. Column profiles were then
opt-in: the cases without `--profile` correspond to `--no-profile` now. For
profiles by default, see [Column profiles](#column-profiles).

| Input | Output | Time | Peak memory | Throughput |
| --- | --- | --- | --- | --- |
| CSV, 5M rows × 10 columns (442 MB) | N-Quads | 11.5 s | 34 MiB | 18.7M quads/s |
| same | gzipped N-Quads (`.nq.gz`) | 26.5 s | 390 MiB | 8.1M quads/s |
| same, `--profile` | N-Quads | 20.2 s | 128 MiB | 10.6M quads/s |
| XLSX, 1M rows × 8 columns with formulas (42 MB) | N-Quads | 5.9 s | 190 MiB | 5.6M quads/s |
| Parquet, 10M rows × 8 typed columns, Zstd (216 MB) | N-Quads | 20.8 s | 92 MiB | 16.8M quads/s |
| same, `--profile` | N-Quads | 30.8 s | 302 MiB | 11.4M quads/s |
| 2,000 small CSV files in a git repository | N-Quads | 0.4 s | 52 MiB | 3.8M quads/s |

Each CSV row becomes about 43 quads: one `raw:Row`, plus four quads for each
`raw:Value`. The 5M-row CSV is therefore 215M quads, about 34 GB of N-Quads.

## How it is fast

- **One pass, streaming.** Each source is read once, and each cell is encoded
  as soon as it is read, into a buffer of fixed size. A source has four of
  them, of 1 MiB each, and its reader waits while the writer holds them all.
  So memory does not grow with the number of rows, and a slow output slows the
  readers down.
- **One pipeline for each source.** Up to `--concurrency` sources are read and
  encoded at the same time, on all cores. A single large file uses one core
  for reading and encoding, and another for writing and the checksum. The
  encoder is [rdf-line-codec](https://crates.io/crates/rdf-line-codec); it
  copies no term before writing it.
- **Parallel gzip.** `.gz` output is compressed on all cores into a single
  standard gzip member, as `pigz` does, so any gzip reader can decompress it.
- **Cheap identifiers.** Row and column IRIs are minted once and shared
  between quads. A cell's UUIDv8 hashes only its own digits, starting from a
  precomputed SHA-256 state for the view.
- **Typed fast paths.** XLSX is read cell by cell, and Parquet in Arrow record
  batches.

In TriG, N3, RDF/XML and JSON-LD output each IRI is validated, but one that
repeats is not validated again for every statement.

## Column profiles

Columns are profiled by default. Measured with the release build of the
change that made them so, against triplify 0.3.15 (profiles opt-in, with caps
of 100,000 distinct values and 1M samples per column), on an Apple M3 Max with
16 cores, writing N-Quads to `/dev/null`; the median of three runs:

| Input | 0.3.15 | 0.3.15 `--profile` | Now (default) | Now `--no-profile` |
| --- | --- | --- | --- | --- |
| CSV, 2M rows × 10 columns (176 MB) | 9.1 s, 25 MiB | 11.0 s, 128 MiB | 9.3 s, 408 MiB | 9.3 s, 25 MiB |
| XLSX, 400,000 rows × 8 columns (17 MB) | 2.4 s, 90 MiB | 2.9 s, 120 MiB | 2.4 s, 112 MiB | 2.4 s, 89 MiB |
| Parquet, 4M rows × 8 typed columns (86 MB) | 12.2 s, 42 MiB | 12.9 s, 129 MiB | 13.7 s, 1619 MiB | 12.1 s, 41 MiB |
| CSV, 100,000 rows × 400 varied columns (343 MB) | 16.7 s, 39 MiB | 33.4 s, 3.1 GiB | 16.4 s, 1.5 GiB | 16.4 s, 39 MiB |
| 2,000 small CSV files | 0.15 s | 0.14 s | 0.14 s | 0.13 s |

The 400-column CSV with `--profile-memory 256` takes 16.4 s and 391 MiB.

Memory grows towards the budget: exact distinct counts keep every distinct
value until it is spent, which is why the Parquet run reaches 1.6 GiB on a
128 GiB machine. `--profile-memory 256` (or any lower number of MiB) keeps a
run smaller; `--no-profile` turns profiles off.

- **Exact, within one budget.** The profiles of a run share one memory budget,
  a quarter of the memory the process may use by default. Distinct values and
  quartile samples grow until it is spent; then the measures that hold most
  are dropped, as [Column profiles](usage.md#column-profiles) describes. So
  profiles use more memory than before, but no longer stop at a fixed number
  of values, and a wide table no longer grows without a bound.
- **Beside the reader.** A view's columns are profiled on the reader's thread
  until it has 65,536 cells, and then on up to four threads of their own,
  which get the cells in batches. A reader waits only when they fall behind.
- **Compact.** Distinct values are kept encoded in an arena, with their
  datatype as a number; a quartile sample takes 9 bytes.

### Personal data check

The profiles also check every value for
[personal data](usage.md#personal-data). Its cost was measured as instructions
retired and CPU time, which other work on the machine disturbs far less than
elapsed time, with the release build; the median of three to five runs:

| Input | 0.3.18 | Now (default) | Now `--personal-data off` |
| --- | --- | --- | --- |
| CSV, 2M rows × 10 columns | 175.1 G, 27.2 s | 178.7 G (+2.1%), 26.8 s | 175.1 G, 26.9 s |
| Parquet, 4M rows × 8 columns | 239.3 G, 36.4 s | 241.5 G (+0.9%), 36.3 s | 239.6 G, 35.6 s |
| CSV, 100k rows × 400 columns | 317.6 G, 54.0 s | 324.4 G (+2.1%), 56.4 s | 317.6 G, 55.4 s |

- **Every value, cheaply.** A cell that cannot match is dismissed on its
  length, its first characters or the lack of an `@`, in about 10 ns. There
  is no regular expression. Only what is left has its check digits computed.
- **No shortcuts.** No column is given up on early, so a finding and its
  counts do not depend on the order of the rows or on the number of threads.
- **Little memory.** A column takes 160 bytes for it.

## Canonical output

`--canonical` sorts the encoded lines within a fixed memory budget
(`--canonical-memory`, 256 MiB by default) and on disk beyond it. Measured on
an Apple M3 Max with 16 cores, writing N-Quads:

| Input | Output lines | Version | Time | CPU time | Peak memory |
| --- | --- | --- | --- | --- | --- |
| CSV, 200,000 rows × 10 columns (17 MB) | 10.2M | 0.3.8 | 13.8 s | 15.1 s | 539 MiB |
| same | 10.2M | after 0.3.10 | 2.6 s | 4.8 s | 288 MiB |
| CSV, 3.5M rows × 10 columns (309 MB) | 178M (32.6 GB) | after 0.3.10 | 71 s | 102 s | 360 MiB |

Peak memory is that of the whole process.

- **Runs on several threads.** Up to four threads each sort a run of lines and
  drop its duplicates. Comparisons start after the prefix that all lines of a
  run share.
- **Blocks, not lines.** A sorted run is packed into 32 KiB blocks, in which
  each line stores only what differs from the line before it. Only whole
  blocks are spilled and read back.
- **One merge.** A block is opened when its first line is due, so merging holds
  one block for each run.

## Memory

Peak resident memory for the same columns at different sizes, written as
N-Quads to `/dev/null` on an Apple M3 Max with 16 cores:

| Input | Size | Four times the size |
| --- | --- | --- |
| CSV × 10 columns | 24 MiB (0.9M rows) | 25 MiB (3.5M rows) |
| Parquet × 8 typed columns | 42 MiB (1.75M rows) | 44 MiB (7M rows) |
| XLSX × 8 columns, one of them formulas | 52 MiB (175,000 rows) | 140 MiB (700,000 rows) |
| ODS × 5 text columns | 54 MiB (50,000 rows) | 139 MiB (200,000 rows) |
| Small CSV files | 36 MiB (10,000 files) | 44 MiB (40,000 files) |

MEMNOTE
- Values that wait for a [suggested datatype](output-model.md#suggested-values)
  go to a temporary file beyond 16 KiB per column and 256 KiB per view.
- Workbooks grow with their size: the formulas of a sheet are kept while it is
  read, and XLS and ODS sheets are loaded completely.
- A run remembers the SHA-256 of every file until it ends, to skip duplicates
  and to describe the run. That takes about 0.3 KiB for each file.

## Reproduce

```sh
scripts/bench.sh            # full size; generates the inputs once
scripts/bench.sh 0.1        # a tenth of the size
scripts/bench.sh 1.0 csv parquet
```

`examples/bench_data.rs` generates deterministic inputs under
`target/bench-data/<scale>`. The script reports wall time, peak resident
memory and quads per second for each case.
