---
title: "Input formats"
description: "Every input format Triplify reads: CSV, TSV, Excel, OpenDocument, Parquet, Avro, ORC, PostgreSQL and MySQL/MariaDB dumps, and partitioned datasets."
permalink: /formats/
nav_order: 3
grapharch:
  subject: urn:triplify:website:page:formats
---

# Input formats

Triplify reads local files and Amazon S3 objects, and picks the format from
the file extension, ignoring case. A directory or S3 prefix is walked for
every supported file; a directory that Spark or Hive wrote as one table is a
[partitioned dataset](#partitioned-datasets).

| Format | Extensions | Source class | One view per | Values |
| --- | --- | --- | --- | --- |
| CSV | `.csv` | `raw:CsvFile` | file | text |
| TSV | `.tsv`, `.tab` | `raw:TsvFile` | file | text |
| Excel workbook | `.xlsx`, `.xlsm`, `.xlsb` | `raw:XlsxFile` | worksheet | the type stored in the cell |
| Excel 97-2003 workbook | `.xls` | `raw:File` | worksheet | the type stored in the cell |
| OpenDocument spreadsheet | `.ods` | `raw:File` | worksheet | the type stored in the cell |
| Apache Parquet | `.parquet` | `raw:ParquetFile` | file | the schema's types |
| Apache Avro | `.avro` | `raw:AvroFile` | file | the schema's types |
| Apache ORC | `.orc` | `raw:OrcFile` | file | the schema's types |
| PostgreSQL dump (`pg_dump`, plain SQL) | `.sql` | `raw:PostgresDumpFile` | table | the `CREATE TABLE` types |
| MySQL / MariaDB dump (`mysqldump`, `mariadb-dump`) | `.sql` | `raw:MysqlDumpFile` | table | the `CREATE TABLE` types |
| Partitioned dataset of Parquet, CSV or TSV parts | a directory | `raw:PartitionedDataset` | dataset | as its part format |

All of them work from local files and from S3 objects or prefixes.

## How values are typed

Triplify never guesses a type from text. A value gets an XSD datatype only
when the source itself states it:

- **CSV and TSV** have no types, so every value is text. Text columns can get
  [suggested values](output-model.md#suggested-values) beside the text.
- **Spreadsheets** keep the type each cell was stored with: string, number,
  boolean, date-time or duration. Formula cells keep their cached result and
  the formula.
- **Parquet, Avro and ORC** keep the types their schemas define, including
  decimals, dates, times and timestamps (instants in UTC). Nested records,
  lists and maps keep their structure as nested values.
- **SQL dumps** type each value by its column's `CREATE TABLE` type and record
  that type verbatim as `raw:sourceType`. A value the type cannot represent,
  such as `infinity` or a zero date, stays text.

The [output model](output-model.md#capture-rules) has the exact mapping from
each format's types to XSD datatypes.

## Nulls and empty values

- An empty cell or field, empty or whitespace-only text, and a
  [null marker](output-model.md#empty-text-and-null-markers) such as `NULL`
  or `\N` produce no value at all.
- A null that the format itself states becomes a `raw:NullValue`: a Parquet,
  Avro or ORC null, a SQL dump's `NULL` or `\N`, or a spreadsheet error cell
  such as `#N/A`.

## Encodings and delimiters

Each CSV and TSV file's dialect is read from its first 64 KiB and recorded on
the file with the W3C [CSV on the Web](https://www.w3.org/ns/csvw) vocabulary:

```turtle
<file> csvw:dialect <file/dialect> .
<file/dialect> a csvw:Dialect ;
    csvw:encoding "windows-1252" ;
    csvw:delimiter ";" ;
    csvw:quoteChar "\"" ;
    csvw:header true .
```

- **Encoding.** A byte-order mark names UTF-8 or UTF-16 (LE or BE).
  Without one, text is UTF-8 unless `--encoding` names another, such as
  `windows-1252` or `latin1` (any [WHATWG label](https://encoding.spec.whatwg.org/#names-and-labels)).
  Text that is invalid in its encoding **fails the source** and names the
  byte offset. Triplify never replaces bytes it cannot decode, because that
  would silently change the captured values.
- **Delimiter.** A `.csv` file's delimiter is whichever of `,` `;` tab and
  `|` every sampled record contains equally often, at least once; quoted
  text does not count. Without such a candidate, for example in a
  single-column file, it is `,`. `.tsv` files are tab-delimited.
  `--delimiter` sets it for every file.
- **Partitioned datasets.** Every part must have the first part's dialect.

## Compressed files

CSV, TSV and SQL dump files can be gzip- or zstd-compressed, as
`orders.csv.gz` or `db.sql.zst`. Triplify captures the file as it is stored:
its size and SHA-256 are those of the compressed bytes, and it records
`dcat:compressFormat` (`application/gzip` or `application/zstd`) beside the
`dcat:mediaType` of its content. The content is decompressed as it is read,
including files of several concatenated members. A compressed SQL file is a
dump when its decompressed start says so.

Parquet, Avro, ORC and workbooks are read with random access, so compressed
copies of them, such as `book.xlsx.gz`, are not sources. Their own formats
compress internally.

## Archives

Zip (`.zip`), tar (`.tar`) and gzip-compressed tar (`.tar.gz`, `.tgz`)
archives, local or on S3, are opened and every member of a supported format
is captured as its own source, exactly like the same file on disk: same
reader, same named graph, same deduplication by content. Directories,
`__MACOSX/` entries, `._name` resource forks, `~$name` lock files and
unsupported members (`notes.txt`, nested archives) are skipped. Zip64 and
deflate are supported.

A member is described as a file with its own size, media type and SHA-256,
`raw:fileName` set to its name and `dcterms:title` to its path in the
archive. It has no `dcat:downloadURL` of its own; instead it is
`dcterms:isPartOf` the archive, which is described in the same graph as a
`dcat:Distribution` with `dcat:packageFormat` (`application/zip` or
`application/x-tar`), `dcat:compressFormat` `application/gzip` for
`.tar.gz`, its size, SHA-256, file name and location. The archive's IRI is
minted from the SHA-256 of its stored bytes.

Members are extracted to a temporary directory that is removed after the
run; that path never appears in the output. S3 archives are downloaded to
it first. A corrupt archive, a member path that is absolute or contains
`..`, or an encrypted zip member fails the whole archive, naming it.

## Detection and codecs

`.sql` files that are not `pg_dump`, `mysqldump` or `mariadb-dump` output,
such as migrations, are skipped; for S3 objects the header is read with a
ranged request.
Convert a custom-format dump (`pg_dump -Fc`) first with
`pg_restore -f dump.sql dump.pgdump`. Other files are ignored, and so are Excel lock files such as `~$Book.xlsx`.
XLSX worksheets are read cell by cell, as a stream. Parquet files are read in
batches of record rows, and every compression codec is supported (Snappy, Zstd,
LZ4, Gzip, Brotli). Avro and ORC files are read in the same Arrow batches.
Avro supports the null, deflate, Snappy, Zstandard and bzip2 codecs (not xz);
ORC supports every codec (Zlib, Snappy, LZO, LZ4, Zstd).

## Partitioned datasets

A directory that Spark, Hive or a similar engine wrote as one table is
captured as one source with one view, not one source per part file. A
directory is such a *partitioned dataset* when everything tabular below it
follows that layout, and nothing else does:

- files directly inside it are named `part-*` (`part-00000.parquet`,
  `part-00000-<uuid>-c000.csv`);
- subdirectories are Hive partitions named `key=value`
  (`year=2026/month=12/`), and the files inside them may have any name;
- all parts are Parquet, or all CSV, or all TSV;
- names starting with `_` or `.` are writer bookkeeping and are ignored
  (`_SUCCESS`, `_temporary/`, `.part-00000.parquet.crc`), and so are files
  without a supported extension.

```text
orders/                      one source, one view
  _SUCCESS
  part-00000.snappy.parquet
  part-00001.snappy.parquet
events/                      one source, one view
  year=2025/month=12/part-0.csv
  year=2026/month=1/part-0.csv
```

Any other tabular file or directory below it, such as `orders/notes.csv` or
an `orders/archive/` directory, means the directory is not a dataset: its
files are captured one by one, as usual. Nothing is merged by guesswork.

Parts are read in the order of their path below the dataset directory, so
row numbers are deterministic. The parts must agree, and triplify fails the
dataset, naming the offending part, when they don't:

- all parts must be one format;
- all parts must have the same partition keys, in the same order;
- Parquet parts must have the first part's field names and types, in order
  (nullability may differ);
- with a header row, CSV and TSV parts must repeat the first part's header
  exactly. It names the columns once; it is not data.

The same rule applies to S3 prefixes: a prefix listing is split into
datasets and single objects the same way. See
[partitioned datasets](output-model.md#partitioned-datasets) for the output.

