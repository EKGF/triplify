# Changelog

## 0.3.16 (2026-12-21)
### Breaking changes

- **No local paths in the output by default.** Output gets shared, and a path
  such as `file:///Users/<name>/clients/acme/export.csv` names a user, a
  client and folders. Input files, archives, partitioned dataset directories
  and the output file no longer get a `file:` `dcat:downloadURL` or
  `prov:atLocation`. File name, size, media type, modification time and
  checksums stay.
- **Git remotes lose their credentials.** `raw:gitRepository` drops the user
  name, password and query of the configured URL. A work tree without a
  remote, or with a local-path remote, is recorded only with
  `--record-paths=full`.

### Features

- **`--record-paths`** records each local path as a `file:` IRI with the
  SHA-256 of the path (`spdx:Checksum`) on a `prov:Location`;
  `--record-paths=hash` records only the SHA-256. The hash is unsalted, so
  an auditor can check it, and anyone can confirm a guessed path.
- **Personal data warnings.** A recorded path or Git remote that holds a
  local account name, this machine's name, an e-mail address or a credential
  is reported as an `sh:Warning` in an `sh:ValidationReport` in the run
  graph, naming the kind of data and never its value.
- **Pinned download URLs for Git forges.** An unmodified file in a clone of a
  GitHub, GitLab, Codeberg or Bitbucket repository gets the URL of the file
  at its commit as `dcat:downloadURL`.

## 0.3.8 (2026-12-20)
### Features

- **`--canonical` no longer holds the dataset in memory.** It sorts within
  `--canonical-memory` MiB (256 by default) and spills to the system's
  temporary directory beyond that. The output is unchanged, byte for byte.
  200,000 CSV rows take 15 s and 0.5 GiB instead of 83 s and 17.7 GiB.

### Changes

- Ctrl-C and `SIGTERM` remove temporary files and abort uploads before
  triplify exits, with code 130 or 143.
- When writing the output fails, the run reports why instead of "quad writer
  has shut down".

## 0.3.7 (2026-12-20)
### Changes

- **TriG is written by `rdf-turtle-codec`.** The quads are the same; the text
  differs: `PREFIX` instead of `@prefix`, `GRAPH <g> { … }` blocks, and typed
  literals instead of the number and boolean shorthand (`"1"^^xsd:integer`
  instead of `1`). N-Quads and N-Triples output is unchanged, including the
  checksum trailer, now written by `rdf-line-codec`.
- Building from source needs Rust 1.99.1.

## 0.3.6 (2026-12-19)
### Features

- **`--all-columns`** maps every column to a predicate, named after its header
  in the namespace given with `--predicate-namespace` (or the mapping file's),
  not only the columns a `--mapping` file lists.
- **`raw:predicate`** links each mapped column to its predicate, with
  `--mapping` and with `--all-columns`.
- **Git origin of S3 objects.** The user metadata entries `git-repository`,
  `git-commit` and `git-path` become `raw:gitRepository`, `raw:gitCommit` and
  `raw:gitPath`. `--git-metadata KEY=PROPERTY` reads other keys.
- **`--activity <IRI>`** describes the run as part of the caller's
  `prov:Activity` instead of minting one.
- JSON, JSON Lines and XML files are typed `raw:JsonFile`,
  `raw:JsonLinesFile` and `raw:XmlFile`.

### Changes

- With `--mapping`, a file that has a header but no rows is checked against
  its rules too: a column the rules name and the header lacks fails it.

### Fixes

- **A missing input path fails the run.** A path that does not exist, or a
  directory that cannot be read, only logged a warning and the run exited 0.
  It is now an error: the run exits 1 and an S3 or store output is not
  published.

## 0.3.5 (2026-12-18)
### Features

- **`.triplifyignore` files**, in `.gitignore` syntax, list files that are
  not sources, in local directories and at the root of an S3 prefix. They take
  precedence over `.gitignore`, so `!pattern` re-includes git-ignored files.

### Changes

- **Nulls are absent by default.** A format's nulls (JSON `null`, Parquet,
  Avro, ORC and SQL nulls) and null members of nested values now produce no
  value, like empty text and null markers: producers use `null`, `"NULL"`
  and `""` interchangeably. `--keep-nulls` captures them instead: empty text
  and markers as text, format nulls as `raw:NullValue`. Spreadsheet error
  cells stay `raw:NullValue`s with their error text, and `--profile` still
  counts every null in `raw:nullCount`.

## 0.3.4 (2026-12-18)
### Features

- **Load into an RDF store (`-o http(s)://…`).** An `http://` or `https://`
  output is a store's dataset endpoint (Oxigraph `/store`, Fuseki
  `/<dataset>`, GraphDB `/repositories/<r>/statements`): the output is
  POSTed to it as N-Quads over the SPARQL 1.1 Graph Store Protocol.
  `--gsp-graph <IRI>` posts N-Triples into one named graph instead. The
  output is spooled to a temporary file and posted only after the run
  succeeded; `--gsp-stream` posts while the run writes. Credentials come
  from `user:password@` in the URL (Basic) or `TRIPLIFY_GSP_TOKEN`
  (Bearer). A non-2xx answer fails the run. `--checksum` defaults to `none`
  for a store, and `trailer` is an error; the run graph gives the endpoint
  as `dcat:accessURL`.

- **Row digests (`raw:rowDigest`).** Every data row of every view (CSV, TSV,
  workbooks, Parquet, Avro, ORC, SQL dumps) carries the SHA-256 of its
  captured values in the raw ontology's canonical form: one
  `<column number> TAB <N-Triples literal or null> LF` line per value, in
  column order. Byte layout, quoting, line endings and header text do not
  change it. With a key rule (`--mapping`) two captures of a file can be
  compared in SPARQL to list added, removed and changed rows; the query is in
  the Output model page. Triplify itself does not compare captures.

- **Skip sources already captured (`--skip-known <MANIFEST>`,
  `--write-manifest <MANIFEST>`).** A manifest lists content SHA-256 digests,
  one lowercase hex digest per line (`#` comments and blank lines allowed,
  anything else fails with its line number). Listed sources are skipped,
  logged and counted in `Summary::known`; partitioned datasets match by
  dataset digest. `--write-manifest` atomically writes the known digests plus
  those of every captured source, only when every source succeeded. Either
  can be a local file or an S3 object. S3 objects with a full-object
  SHA-256 are skipped without reading their content.


### Features

- **Nested values keep their structure.** Parquet, Avro and ORC lists,
  structs and maps are `raw:ListValue`, `raw:StructValue` and `raw:MapValue`
  composites whose members (`raw:isMemberOf`, with `raw:memberIndex` or
  `raw:memberKey`) keep their own types, instead of display text.
- **JSON and JSON Lines.** `.json`, `.jsonl` and `.ndjson` files are one
  view whose columns are the objects' top-level keys in order of first
  appearance. Each JSON Lines line, each object of a top-level JSON array, or
  a top-level JSON object is a row; any other top-level value is one row in
  a `value` column. Values keep JSON's types and lexical numbers; arrays and
  objects are nested list and struct values. Invalid UTF-8, duplicate keys
  and non-object lines fail the source.
- **XML.** A `.xml` file has one view per record element (the root's
  children, grouped by name). Attributes (`@name`), child elements and text
  (`#text`) are columns; nested elements are struct values, repeated ones
  list values. UTF-8 and UTF-16 (with a byte order mark) are read; external
  DTDs and non-predefined entities fail the source.


### Features

- **Archive inputs.** Members of `.zip`, `.tar` and `.tar.gz`/`.tgz`
  archives, local or on S3, are captured like local files, one source per
  supported member. Each member is `dcterms:isPartOf` its archive, which is
  described with `dcat:packageFormat`, `dcat:compressFormat`, size,
  SHA-256 and location; temporary extraction paths never appear in the
  output. Corrupt archives, unsafe member paths and encrypted members fail
  the archive.


### Features

- **Compressed CSV, TSV and SQL dump files** (`.gz`, `.zst`) are captured
  as stored, with `dcat:compressFormat`, and decompressed as they are read.

### Fixes

- **CSV text is no longer silently corrupted.** Text that is not valid in the
  file's encoding fails the source with its byte offset; it used to be
  replaced with U+FFFD. A byte-order mark selects UTF-8 or UTF-16, and
  `--encoding windows-1252` (any WHATWG label) reads other encodings.
- **Semicolon and pipe CSV files are split into columns.** A `.csv` file's
  delimiter is read from the file (`,` `;` tab `|`), or set with
  `--delimiter`; such files used to be captured as one column.

### Features

- **`csvw:dialect` on every CSV and TSV file**, with its encoding, delimiter,
  quote character and whether it has a header row.

## 0.3.3 (2026-12-18)
### Dependencies

- **`jiff` replaces `chrono`.** Triplify no longer depends on `chrono`
  (RUSTSEC-2026-0543, unmaintained); a build without default features is
  free of it. The `standalone` feature still pulls it in through Arrow,
  Parquet, calamine and the AWS SDK. The emitted lexical forms and the text
  recognised as a date or time are unchanged, with two exceptions that the
  `jiff` types cannot hold and that were not valid XSD before:
  - a leap second (`23:59:60`) is no longer a time: it stays text in SQL
    dumps and spreadsheets, and gets no suggested datatype;
  - a year outside -9999 to 9999 stays text in SQL dumps, and fails the read
    of an Arrow-based file (Parquet, Avro, ORC), where it used to be emitted
    as `+10000-01-01`.
- **Breaking API changes.** `CellValue::DateTime`, `Date` and `Time` hold
  `jiff::civil` values, and `CellValue::DateTimeUtc` holds the new
  `temporal::UtcDateTime`. `lexical::parse_date_time` returns a
  `jiff::civil::DateTime`. `S3ObjectMeta::last_modified`,
  `S3ObjectMeta::object_lock_retain_until` and `Origin::Local::modified` are
  `jiff::Timestamp`s. The new `temporal::XsdLexical` trait gives the XSD
  lexical form of each.

## 0.3.2 (2026-12-17)
### Documentation

- **Mapping with SHACL rules.** `examples/customers-orders` maps two CSV files
  to customers and orders with SHACL rules run by pyshacl-turbo, and the
  Mapping page shows how such rules read the raw model.

### Features

- **Partitioned datasets.** A directory of Parquet, CSV or TSV part files
  written by Spark or Hive (`part-*` files, `key=value` partition
  directories, `_SUCCESS` and `.crc` files ignored), locally or under an S3
  prefix, is one `raw:PartitionedDataset` with one view. Each part keeps
  its own file description, checksum and git or S3 metadata, with
  `raw:partNumber`, `raw:partPath` and its Hive partitions as
  `raw:HivePartition`s; every row names its part with `raw:fromPart`. Parts
  are read in path order. Mixed formats, differing partition keys, Parquet
  schemas or CSV headers fail the dataset, naming the part.
- **Opt-in mapping file (`--mapping <FILE>`).** A TOML file with rules per
  table (file glob, optional worksheet), columns selected by header text or
  one-based position. Without it, capture is unchanged.
  - **Keyed rows:** a key column mints row IRIs from a logical `source` id,
    the table id, the sheet and the key text, not from the file's bytes or
    the row's position. The rows keep `raw:viewRowNumber` and gain
    `raw:rowKey`. Missing, blank, ambiguous or duplicate keys fail the source,
    naming the file, sheet and row. Duplicates are detected in bounded memory,
    spilling sorted key digests to disk beyond 900,000 keys per view.
  - **Prefix stripping:** the longest configured literal prefix is stripped
    once from text values, into `raw:normalizedValue`. `raw:literalValue`
    stays the captured text, and typed cells are untouched. Keys use the
    captured text unless `normalize = true`.
  - **Mapped graph:** selected columns become predicates in a configured
    namespace (lowerCamelCase of the header, or explicit), with typed
    literals or linked resources that are reused per scope, labelled, and
    `prov:wasDerivedFrom` their raw values. Colliding predicate names fail,
    naming both headers. The graph is `prov:wasDerivedFrom` the raw graph.
  Requires `raw:normalizedValue` and `raw:rowKey` from EKGF/ekg-ontologies#27.

- **PostgreSQL `pg_dump` files.** A plain SQL dump (`.sql` with the `pg_dump`
  header) is one `raw:PostgresDumpFile` with a view per `COPY` table. Values
  are typed by the table's `CREATE TABLE` column types, each column records
  its declared type as `raw:sourceType`, and `\N` is a `raw:NullValue`.
  Other `.sql` files, such as migrations, are skipped.
- **Apache Avro and ORC files.** An Avro object container file (`.avro`) is
  one `raw:AvroFile` and an ORC file (`.orc`) one `raw:OrcFile`, each a single
  view whose columns are the schema's top-level fields. Values keep the
  schema's types, including decimal, date, time and timestamp logical types
  (instants as UTC); Avro union nulls and ORC nulls are `raw:NullValue`;
  nested records, arrays and maps are display text for now. ORC objects in S3
  are read with ranged GETs, Avro objects stream. Parquet, Avro and ORC share
  one Arrow-to-cell conversion.
- **MySQL `mysqldump` and MariaDB `mariadb-dump` files.** A dump (`.sql` with
  the `-- MySQL dump` or `-- MariaDB dump` header) is one
  `raw:MysqlDumpFile` with a view per table's `INSERT` statements, parsed as
  they stream. Values are typed by the table's `CREATE TABLE` column types,
  each column records its declared type as `raw:sourceType`, `NULL` is a
  `raw:NullValue`, and values such as zero dates stay text. `.sql` S3 objects
  are recognised by a ranged read of their header.

## 0.3.1 (2026-12-07)

### Features

- **Suggested integers, decimals, doubles, dates, times and date-times.** A
  text column whose values all have one strict XSD lexical form gets the most
  specific such `raw:suggestedDatatype`, and every value a typed
  `raw:suggestedValue` (`2026-12-07 09:30:00` becomes
  `"2026-12-07T09:30:00"^^xsd:dateTime`). Leading-zero integers, `INF`/`NaN`
  and non-ISO dates never qualify. Suggestions use the same strict lexical
  rules as `--profile`, now in a shared module.
- **Suggested booleans.** A text column whose values are all one pair (`Y`/`N`,
  `yes`/`no`, `T`/`F`, `true`/`false`, `J`/`N` or `ja`/`nee`, matched
  ignoring case but one spelling each, both present) gets `raw:suggestedDatatype xsd:boolean` with its true and false
  texts, and every value gets a `raw:suggestedValue` beside its unchanged
  `raw:literalValue`.
- **Docs: raw output is working material**, loaded into a temporary store
  where transform stories pick what the target needs.

- **Empty text and null markers are no value.** Empty and whitespace-only
  text, from every reader, and cells equal to a null marker produce no
  `raw:Value`, like empty CSV fields already did. The built-in markers are
  `NULL`, `null`, `Null`, `\N`, `N/A`, `n/a`, `#N/A`, `#NULL!` and `NaN`.
  `--null-markers FILE` replaces them with one marker per line. Explicit
  format nulls (Parquet nulls, spreadsheet errors) stay `raw:NullValue`.

## 0.3.0 (2026-11-30)

### Features

- **CSV and TSV metadata for Rust callers** (#28). Capture source provenance,
  checksums, and column names without emitting row or cell values. Disable
  default features to embed metadata capture without the standalone CLI,
  workbook and Parquet readers, or S3 support.

### Distribution

- **npm:** releases include an npm launcher and native packages for the five
  supported targets (#27). The same builds supply Python wheels and
  standalone ZIPs.

## 0.2.2 (2026-11-28)

### Features

- **Checksum trailer** (default, `--checksum trailer`). The output ends with
  the SHA-256 of all its preceding bytes and their number
  (`raw:checksumByteCount`), in the run graph. For `.gz` output it is a
  final gzip member, so the checksum covers the compressed data exactly as
  stored and `zcat` shows it as ordinary N-Quads. Verify with
  `head -c N file | sha256sum`. `--checksum none` turns it off.
- **The output file is a `dcat:Distribution`** of every dataset the run
  produced, with its media type, compression format and download URL.

## 0.2.1 (2026-11-28)

### Features

- **`--no-header`** for CSV/TSV files and worksheets without a header row
  (#16): the first row is data, rows count from 0, and columns are
  identified by `raw:columnNumber` only, without labels. Parquet always
  uses its schema's names.

### Performance

- **gzip output takes about half the CPU** (#18): `.gz` is compressed with
  zlib-ng instead of zlib, still at level 6 and still standard gzip, and
  the files come out about 4% smaller. On one vCPU, a 500k-row CSV to
  `.nq.gz` takes 11.4 s instead of 19.3 s.

### Distribution

- **crates.io:** releases are published there through trusted publishing (#20).
- **cargo-binstall:** each release carries `triplify-<target>.zip` for
  Linux (x86-64, ARM64), macOS on Apple silicon and Windows (x86-64, ARM64),
  so `cargo binstall triplify` downloads instead of compiling (#20, #22).
- **Homebrew:** each release carries a `triplify.rb` formula for
  `brew install ekgf/tap/triplify` (#23).

## 0.2.0 (2026-11-27)

### Features

- **Amazon S3 inputs and outputs** (#12). Arguments and `-o` accept
  `s3://bucket/key` objects and `s3://bucket/prefix/` listings, using the
  standard AWS credential chain; `AWS_ENDPOINT_URL` selects an S3-compatible
  store. CSV/TSV stream from S3, Parquet uses ranged GETs, workbooks are
  buffered in memory, and nothing touches local disk. Reads pin the version
  and use `If-Match`, so an object changed mid-run fails the run. Each
  object's metadata is captured as `raw:S3Object`: version, ETag, content
  headers, storage class, S3 checksums, encryption, Object Lock, tags and
  user metadata. Output is a streaming multipart upload, published only if
  every source succeeded.

### Performance

- **2.4–8× faster** on large inputs, with byte-identical output (#11).
  Stdout is buffered, IRIs are shared between quads, N-Quads/N-Triples are
  encoded on all cores, and `.gz` output is compressed in parallel into a
  single standard gzip member. A benchmark harness (`scripts/bench.sh`) and
  a Performance page were added.

### Platforms

- **No more Intel macOS wheel** (#13). Wheels cover Linux and Windows on
  x86-64 and ARM64, and macOS on Apple silicon. Intel Macs can build from a
  checkout.

## 0.1.0 (2026-11-18)

The first release: CSV, TSV, XLSX/XLSM/XLSB, XLS, ODS and Parquet captured
as EKGF raw RDF, with DCAT, SPDX, git and PROV metadata, formulas,
`--profile` column profiles, deterministic `urn:uuid` IRIs, and N-Quads,
N-Triples or TriG output, optionally gzipped or RDFC-1.0 canonical.
