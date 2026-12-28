---
title: "Usage"
description: "Command-line reference for triplify: input paths, output formats chosen by file name, gzip compression, RDFC-1.0 canonical output and column profiles."
permalink: /usage/
nav_order: 4
grapharch:
  subject: urn:triplify:website:page:usage
---

# Usage

One command, a list of paths and an optional output file.

## Command-line reference

This is the output of `triplify --help`:

```text
Triplify turns any tabular data dump (CSV, XLSX, Parquet, ...) into raw RDF using the EKGF Raw Data Ontology, with DCAT, PROV and git provenance, without any mapping

Usage: triplify [OPTIONS] [PATHS]...

Arguments:
  [PATHS]...  Files, directories (walked, honouring .gitignore), S3 objects (s3://bucket/key) or S3 prefixes (s3://bucket/prefix/) [default: .]

Options:
  -o, --output <OUTPUT>              Output file or S3 object: .nq, .trig, .jsonld, or with the graphs merged .nt, .n3 or .rdf, optionally .gz. Defaults to N-Quads on stdout. An http:// or https:// URL is an RDF store's dataset endpoint: the output is POSTed to it as N-Quads (Graph Store Protocol) once the run succeeded. Credentials: user:password@ in the URL, or a bearer token in TRIPLIFY_GSP_TOKEN
      --gsp-graph <IRI>              With a store output: POST N-Triples into this one named graph (?graph=IRI, graphs merged) instead of N-Quads
      --gsp-stream                   With a store output: POST while the run writes (no temporary file). A failed run then aborts the request, and a store that does not load a request atomically may keep part of it
      --canonical                    Emit RDFC-1.0 canonical N-Quads/N-Triples: sorted, without duplicates. Output that outgrows --canonical-memory is sorted in the system's temporary directory
      --canonical-memory <MIB>       How much memory --canonical may sort in, at least 16 (default 256)
      --no-profile                   Do not profile columns. By default every column gets exact value/null/distinct counts, its most frequent value, an inferred datatype with its conforming count, and min/max/mean/std/quartiles
      --profile-memory <MIB>         The memory all column profiles of the run may share, in MiB. Defaults to a quarter of the memory this process may use (the cgroup limit on Linux, physical memory elsewhere). When it is spent, the columns holding the most drop their distinct counts, most frequent values or quartiles; the output and a warning name them
      --personal-data <MODE>         What to do about columns whose values look like e-mail addresses, bank account numbers (IBAN), payment card numbers or US social security numbers. `detect` (the default) warns, in the log and in the output's validation report, without naming a value; `known` states that the data set contains personal data, and in which of these columns, instead of warning; `off` does not look. Other personal data, such as names, is not detected. Part of the column profiles [possible values: detect, known, off]
      --no-header                    CSV/TSV files and worksheets have no header row: the first row is data and columns get no labels. Parquet, Avro and ORC always use their schema
      --null-markers <FILE>          Replace the built-in null markers (NULL, null, Null, \N, N/A, n/a, #N/A, #NULL!, NaN) with the lines of this text file, matched exactly against whole cells. Matching cells, empty or whitespace-only ones and a format's nulls are captured as no value. An empty file keeps only empty cells and nulls as no value
      --keep-nulls                   Capture nulls instead of leaving them out: empty text and null markers stay text values, and a format's nulls (JSON null, Parquet, Avro, ORC and SQL nulls) are raw:NullValue
      --encoding <LABEL>             The character encoding of CSV/TSV files without a byte-order mark, such as windows-1252 or latin1 (default utf-8). Text invalid in the encoding fails the source
      --delimiter <CHAR>             The delimiter of CSV files: one character, or `tab`. By default it is read from each file (`,` `;` tab `|`); TSV files are tab-delimited
      --mapping <FILE>               Opt-in mapping file (TOML): mint row IRIs from key columns, strip configured prefixes from text values (as raw:normalizedValue), and map selected columns to predicates and linked resources in a separate mapped graph. Raw capture stays complete. See https://ekgf.org/triplify/mapping/
      --all-columns                  Map every column to a predicate in the mapped graph, not only those a --mapping file lists, named after its header in lowerCamelCase (`Data Point Name` becomes dataPointName). A column without a usable header, or whose name an earlier column has, is named by its position (column7). Needs --predicate-namespace, or a --mapping file with a namespace
      --predicate-namespace <IRI>    The namespace of the predicates --all-columns names, ending with / or #. Defaults to the --mapping file's
      --git-metadata <KEY=PROPERTY>  The S3 user metadata key that states a git origin property of an object: gitRepository, gitCommit, gitPath or gitModified (true or false). Repeatable. By default git-repository, git-commit and git-path state the first three
      --activity <IRI>               Describe the run as part of this prov:Activity of the caller, instead of minting one. Its start and end times are left to the caller
      --distribution <PATH=IRI>      Give an input file an IRI of your own instead of the one from its checksum, as <PATH>=<IRI>: the path of a file among the inputs, or an s3:// URL as triplify lists it. Repeat for more inputs. The path is not in the output; --record-paths still decides that
      --skip-known <MANIFEST>        Skip every source whose content SHA-256 is listed in this manifest (local file or s3://bucket/key): one lowercase hex SHA-256 per line; blank lines and lines starting with # are ignored, anything else fails the run. A partitioned dataset is matched by its dataset digest. Local files are still read once to fingerprint them; S3 objects with a full-object SHA-256 are skipped without reading
      --write-manifest <MANIFEST>    After a run in which every source succeeded, write the manifest (local file, replaced atomically, or s3://bucket/key): the --skip-known digests plus those of every source captured. Give the same file as --skip-known to keep one growing manifest. A failed run writes nothing
      --checksum <CHECKSUM>          End the output with the SHA-256 of all its preceding bytes, in the run's provenance graph: a final gzip member for .gz output, final lines otherwise. Verify with `head -c <checksumByteCount> FILE | sha256sum`. Defaults to trailer, or to none for a store output, which cannot have one [possible values: trailer, none]
      --record-paths[=<MODE>]        Record where each local file was read and the output written. By default no local path is: output gets shared, and paths name users, clients and folders. `full` (the default with the bare flag) adds the path as a file: IRI and its SHA-256; `hash` only the SHA-256 of the path, which anyone can match against a path they guess [possible values: full, hash]
  -v, --verbose...                   Increase logging verbosity
  -q, --quiet...                     Decrease logging verbosity
  -h, --help                         Print help (see more with '--help')
  -V, --version                      Print version
```

## Inputs

Give any mix of files and directories; with none, triplify reads the current
directory. Directories are walked in parallel. The walk honours `.gitignore`,
`.git/info/exclude` and your global Git excludes, and skips hidden files and
directories.

Files are selected by extension, ignoring case. See
[Input formats](formats.md) for every supported format, how each is detected
and how its values are typed, and for partitioned datasets.

### Ignoring files

A `.triplifyignore` file, in [`.gitignore` syntax](https://git-scm.com/docs/gitignore),
lists files that are not sources, such as configuration files that happen to be
JSON or XML:

```text
package.json
tsconfig*.json
logs/
!generated.csv
```

It applies to its directory and everything below it, like a `.gitignore`, and
works outside Git repositories too. It takes precedence over `.gitignore`, so a
`!` pattern re-includes a file that Git ignores, such as generated data.

For an S3 prefix, a `.triplifyignore` object at the prefix root applies to every
object under it, matched by its key relative to the prefix. Nested
`.triplifyignore` objects in sub-prefixes are not read. Files inside a
[partitioned dataset](formats.md#partitioned-datasets) directory are parts of
the dataset, not separate sources, and are not filtered.

### Header rows

By default, the first row of a CSV or TSV file and of each worksheet holds
the column names. They become each column's `rdfs:label`, not data. If your
files have no header row, as many database `COPY` and mainframe exports
don't, use `--no-header`. The first row is then data row 0, and columns are
identified only by their position.

```sh
triplify --no-header ./exports -o raw.nq.gz
```

Parquet, Avro and ORC ignore `--no-header`: their column names come from
the file's schema.

## Output

The output file name selects the syntax. Add `.gz` to compress it with gzip.

| Output | Meaning |
| --- | --- |
| *(none)* | N-Quads on stdout |
| `*.nq`, `*.nq.gz` | N-Quads, one named graph per source plus one for the run |
| `*.nt`, `*.nt.gz` | N-Triples, the union of all graphs |
| `*.trig`, `*.trig.gz` | TriG |
| `*.n3`, `*.n3.gz` | Notation3 (N3), the union of all graphs, with prefixes |
| `*.rdf`, `*.rdf.gz` | RDF/XML, the union of all graphs |
| `*.jsonld`, `*.jsonld.gz` | JSON-LD in expanded form, with a named graph for each source |

XML cannot hold every text: a cell with a control character such as U+0007 ends
an RDF/XML run with an error. Use another format for such data.

Any other extension is an error. Output always streams, except with
[`--canonical`](#canonical-output), which is sorted first.

Sources are read at the same time, so their statements alternate in the
output, and two runs can put them in a different order. RDF gives the order no
meaning. For a fixed order, use `--canonical`. The checksum always comes last.

An `http://` or `https://` output is an RDF store: see
[Loading into a store](#loading-into-a-store).

### Local paths

By default the output names no path on this machine: not the input files,
not their directories and not the output file. A file in a Git work tree is
named by its remote repository, commit and path in the repository instead,
when the remote is on another host. `--record-paths` records each path as a
`file:` IRI with its SHA-256, and `--record-paths=hash` only the SHA-256,
for audits; see [Local paths](../output-model/#local-paths), including why the
hash is no protection against someone who guesses the path.

```sh
triplify ./exports -o raw.nq                     # no local paths
triplify ./exports -o raw.nq --record-paths      # paths and their SHA-256
triplify ./exports -o raw.nq --record-paths=hash # only the SHA-256
```

## Loading into a store

Give the store's dataset endpoint as the output, and triplify loads the
output into it with one `POST` of the
[SPARQL 1.1 Graph Store HTTP Protocol](https://www.w3.org/TR/sparql11-http-rdf-update/).
The body is N-Quads (`Content-Type: application/n-quads`), so every named
graph is kept: one per source, plus the run's provenance graph.

| Store | Output URL |
| --- | --- |
| Oxigraph | `http://localhost:7878/store` |
| Apache Jena Fuseki | `http://localhost:3030/<dataset>` (without `?default`) |
| GraphDB | `http://localhost:7200/repositories/<repository>/statements` |

```sh
triplify ./dumps -o http://localhost:7878/store
TRIPLIFY_GSP_TOKEN=... triplify ./dumps -o https://graphdb.example/repositories/raw/statements
triplify ./dumps -o 'https://loader:secret@fuseki.example/raw'
```

- **One graph.** For a store that accepts only triples per graph, add
  `--gsp-graph <IRI>`: the body is then N-Triples, all graphs merged, posted
  to `?graph=<IRI>` (Oxigraph `/store`, Fuseki `/<dataset>/data`, GraphDB
  `/repositories/<repository>/rdf-graphs/service`). The URL must not already
  have a `graph` or `default` parameter.
- **Credentials.** `user:password@` in the URL is sent as HTTP Basic
  authentication; a token in `TRIPLIFY_GSP_TOKEN` as `Authorization: Bearer`.
  Giving both is an error. Credentials are never logged, and are left out of
  the run graph.
- **Only after success.** By default the output is written to a temporary
  file (in `TMPDIR`) and posted, with its `Content-Length`, only once the
  whole run has succeeded: a failed source means no request at all. This
  costs disk space for one copy of the output.
- **`--gsp-stream`** posts while the run writes, as a chunked request, in
  bounded memory and without the temporary file. If the run then fails, the
  request is aborted before its end; a store that loads each request in one
  transaction rejects it, but one that does not may keep part of the
  output.
- **Errors.** Any status other than 2xx fails the run, with the status and
  the first KiB of the response.
- **No checksum.** There is no file, so `--checksum` defaults to `none`, and
  `--checksum trailer` is an error. In the run graph the output is a
  `dcat:Distribution` with the endpoint as `dcat:accessURL` and no
  `dcat:downloadURL`.
- **No compression.** The body is sent uncompressed; `--canonical` works as
  for files.

## Amazon S3

Inputs and the output can be S3 objects. An input ending in `/` is a prefix:
every object below it with a supported extension is triplified.

```sh
triplify s3://dumps/crm/2026-11-23/ -o s3://lake/raw/crm-2026-11-23.nq.gz
triplify s3://dumps/erp/orders.parquet ./local/rates.xlsx -o raw.nq
```

- **Credentials, region and endpoint** come from the standard AWS chain:
  - environment variables (`AWS_ACCESS_KEY_ID`, `AWS_REGION`, ...);
  - `~/.aws` profiles, including SSO;
  - ECS task roles, Lambda, and EC2 instance metadata.

  `AWS_ENDPOINT_URL` selects an S3-compatible store, which is then addressed
  path-style.
- **Streaming:**
  - CSV and TSV objects stream straight from S3;
  - Parquet and ORC are read with ranged GETs, which fetch the footer and
    then only the column chunks or stripes it points at;
  - Avro streams from S3 in one GET, because a container file is read front
    to back;
  - workbooks (XLSX, XLS, ODS) are buffered in memory, because a workbook is a
    zip archive with its index at the end.

  These objects are not copied to local disk. Only the values of long columns
  that may get [suggested values](output-model.md#suggested-values) wait in a
  temporary file.
- **One read when S3 has the hash.** IRIs are minted from the SHA-256 of the
  content. If the object has a full-object SHA-256 checksum, for example
  because it was uploaded with `--checksum-algorithm SHA256`, triplify uses
  it and reads the object once. Otherwise it streams the object once to hash
  it and a second time to read it.
- **Consistent reads.** Both reads use `If-Match` on the ETag, and the
  version id when the bucket is versioned, so an object that changes
  in between fails the run instead of mixing two versions. The bytes are
  re-hashed while they are read and must match.
- **Output** to `s3://…` is a streaming multipart upload, including parallel
  gzip. The object is published only if the whole run succeeded. If any
  source fails, the upload is aborted: no partial object, and no S3 event
  for downstream steps.
- **Metadata** about every object is captured as well: version, ETag,
  checksums, encryption, Object Lock, tags and user metadata. See
  [Output model](../output-model/#s3-objects). Tags need
  `s3:GetObjectTagging`; without that permission a warning is logged and the
  tags are left out.

IAM permissions:
- reading needs `s3:GetObject` and `s3:ListBucket`, plus
  `s3:GetObjectVersion`, `s3:GetObjectTagging` and `s3:GetObjectVersionTagging`
  for the full metadata;
- writing needs `s3:PutObject` and `s3:AbortMultipartUpload`.

## Skipping sources already captured

For daily dumps where most files do not change, a manifest of content
digests lets a re-run skip what an earlier run already triplified.

```sh
triplify ./dumps/2026-12-18 -o raw-2026-12-18.nq.gz \
  --skip-known known.txt --write-manifest known.txt
```

- **Format:** UTF-8 text, one lowercase hex SHA-256 per line. Blank lines and
  lines starting with `#` are ignored. Any other line fails the run at
  startup, naming the line number. A missing `--skip-known` file is an
  error: create an empty file, or leave the flag out, for the first run.
- **`--skip-known <MANIFEST>`** skips every source whose content SHA-256 is
  listed. A skipped source gets no graph and is not a failure; it is logged
  at info level (`-v`). The output then holds only the run's provenance
  graph plus the graphs of new or changed sources.
- **`--write-manifest <MANIFEST>`** writes, after the run, the
  `--skip-known` digests plus the digest of every source captured. It is
  written only if every source succeeded, the same rule as publishing an S3
  output, so a digest is never recorded for data that no output holds. A
  local file is replaced atomically (temporary file and rename); an S3
  object is published only when its upload completes. Give the same path to
  both flags to keep one growing manifest.
- **Partitioned datasets** are matched by their dataset digest (over every
  part's path and content), so a dataset is skipped only if no part was
  added, removed or changed.
- **What still gets read:** local files are read once to compute their
  SHA-256, so skipping saves the parsing and the output, not that read. S3
  objects with a full-object SHA-256 checksum are skipped from a `HEAD`
  request alone, without reading their content. Other S3 objects are read
  once to hash them.
- Both manifests can be local files or `s3://bucket/key` objects.

## Canonical output

`--canonical` writes [RDFC-1.0](https://www.w3.org/TR/rdf-canon/) canonical
N-Quads or N-Triples: every statement once, in code point order, so that the
source graphs of two runs over the same input can be compared byte for byte.
The run's provenance graph differs between runs. This mode does not support
the other formats.

```sh
triplify ./dumps --canonical -o raw.nq
triplify ./dumps --canonical --canonical-memory 1024 -o raw.nq
```

- **Memory.** Triplify emits no blank nodes, so canonicalizing is sorting. It
  sorts within `--canonical-memory` MiB (256 by default), however large the
  dataset is. Reading the sources takes memory of its own, as it does without
  `--canonical`. A single statement too long to sort in the budget, such as
  a cell of many megabytes, fails the run; raise the budget for it.
- **Disk.** What does not fit in memory is sorted in the system's temporary
  directory (`TMPDIR`, or `TEMP` on Windows). Allow about as much as the
  size of the uncompressed output there. The files are removed when the run
  ends, also when it fails or is interrupted with Ctrl-C or `SIGTERM`.
- **Time.** Nothing is written to the output until every source is read. See
  [Performance](performance.md#canonical-output).

## Column profiles

Every column gets data-quality measures: counts, the most frequent value, an
inferred datatype with its evidence, and numeric statistics. They are computed
in the same streaming pass, which is far cheaper than computing them in SPARQL
afterwards. See [Output model](../output-model/#column-profiles) for the
measures and the inference policy. `--no-profile` leaves them out:

```sh
triplify ./dumps --no-profile -o raw.nq.gz
```

All profiles of a run share one memory budget. By default it is a quarter of
the memory triplify may use: the cgroup limit on Linux (in a container, for
example), physical memory elsewhere. `--profile-memory` sets it in MiB:

```sh
triplify ./dumps --profile-memory 512 -o raw.nq.gz
```

Memory grows towards that budget: exact measures keep every distinct value
until the budget is spent, so a long table with many distinct values can use
much of it (about 1.6 GiB for 4M rows × 8 columns on a 128 GiB machine). To keep
a run smaller, lower the budget, for example `--profile-memory 256`, or turn
profiles off with `--no-profile`.

Most measures take a fixed, small amount of memory per column. Three keep
values: the distinct value count and the most frequent value keep every
distinct value of a column, and the quartiles keep its numbers. When the
budget is spent, the columns whose values take the most drop those measures.
They are omitted, never approximated, and every other measure stays exact.
The column then states what it lost with `raw:omittedMeasure` and
`raw:omissionReason raw:MemoryBudgetReached` (see
[Output model](../output-model/#column-profiles)), and a warning names it:

```text
WARN ./dumps/orders.csv: view 1, column 3 (order_id): omitted the distinct value count, most frequent value and its frequency of the column profile: the profile memory budget was reached (raise it with --profile-memory)
```

### Personal data

The profiles also warn about columns whose values look like e-mail addresses,
bank account numbers (IBAN), payment card numbers or US social security
numbers:

```text
WARN ./dumps/orders.csv: view 1, column 2 (contact) looks like it holds e-mail addresses: 98 of 100 values match, by their form alone, without a check digit. If that is known, state it with --personal-data known
```

The same warnings are in the output, in an
[`sh:ValidationReport`](../output-model/#personal-data-in-the-columns). They
never show a value, and change neither the exit status nor what is captured.

| `--personal-data` | Effect |
| --- | --- |
| `detect` (default) | warn about such columns |
| `known` | the data is known to contain personal data: no warnings; the output states it for every data set and for each such column |
| `off` | do not look |

This finds four kinds of data and no others: no names, addresses, telephone
numbers or dates of birth, and nothing inside longer text. **A run without
warnings is no proof that the data holds no personal data.** See
[what is not detected](../output-model/#personal-data-in-the-columns).

`--no-profile` turns this off as well, except that `known` is still stated for
the data sets.

## Mapping file

`--mapping crm.toml` applies an opt-in [mapping file](../mapping/): row IRIs
from key columns, configured prefixes stripped into `raw:normalizedValue`, and
selected columns as predicates and linked resources in a separate mapped
graph. `--all-columns` maps [every column](../mapping/#every-column) to a
predicate named after its header, with or without a mapping file. Without
either, nothing is mapped.

## Logging and exit status

Logs go to stderr. By default only warnings are shown; `-v` adds progress per
file, `-vv` and `-vvv` add debugging detail, `-q` shows only errors and `-qq`
nothing. The `RUST_LOG` environment variable overrides these flags.

A file that cannot be read is reported as a warning, and the other files are
still triplified. The command then exits with a nonzero status that says how
many sources failed.

## Examples

```sh
# Every table under ./dumps, as compressed N-Quads
triplify ./dumps -o raw.nq.gz

# Two specific files, all graphs merged into N-Triples
triplify orders.csv rates.xlsx -o raw.nt

# The current directory, to stdout
triplify > raw.nq

# Keyed rows, stripped prefixes and a mapped graph
triplify exports/ --mapping crm.toml -o raw.trig
```

### Mapping with SHACL rules

[`examples/customers-orders`](https://github.com/EKGF/triplify/tree/main/examples/customers-orders)
captures two CSV files and maps them to customers and orders with SHACL rules,
run by [pyshacl-turbo](https://pypi.org/project/pyshacl-turbo/). The rules join
orders to their customers, type values from `raw:suggestedValue`, and fail any
order for an unknown customer:

```sh
cd examples/customers-orders
triplify dump -o raw.nt
pyshacl-turbo -s mapping.shacl.ttl -a --rules -f nt -o mapped.nt raw.nt
pyshacl-turbo -s mapping.shacl.ttl -a mapped.nt
```

See [Beyond the mapping file](../mapping/#beyond-the-mapping-file-shacl-rules)
for how the rules read the raw output.
