---
title: "Input formats"
description: "Every input format Triplify reads: CSV, TSV, Excel, OpenDocument, Parquet, Avro, ORC, JSON, JSON Lines, XML, PostgreSQL and MySQL/MariaDB dumps, and partitioned datasets."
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
| JSON | `.json` | `raw:JsonFile` | file | JSON's types |
| JSON Lines | `.jsonl`, `.ndjson` | `raw:JsonLinesFile` | file | JSON's types |
| XML | `.xml` | `raw:XmlFile` | record element | text |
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
- **JSON and JSON Lines** keep JSON's types: strings are text, integers
  `xsd:integer` (`xsd:decimal` beyond 64 bits), other numbers keep their
  lexical form as `xsd:decimal`, or are `xsd:double` when written with an
  exponent, `true`/`false` are booleans, and arrays and objects are nested
  list and struct values.
- **XML** has no types, so every value is text; nested elements are struct
  and list values.
- **SQL dumps** type each value by its column's `CREATE TABLE` type and record
  that type verbatim as `raw:sourceType`. A value the type cannot represent,
  such as `infinity` or a zero date, stays text.

The [output model](output-model.md#capture-rules) has the exact mapping from
each format's types to XSD datatypes.

## Nulls and empty values

By default every kind of null produces no value at all: an empty cell or
field, empty or whitespace-only text, a
[null marker](output-model.md#nulls-empty-text-and-null-markers) such as `NULL`
or `\N`, and a null the format itself states (a Parquet, Avro or ORC null, a
JSON `null`, a SQL dump's `NULL` or `\N`). A spreadsheet error cell such as
`#DIV/0!` is a failed calculation, not missing data: it is a `raw:NullValue`
with its error text. `--keep-nulls` captures nulls instead.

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

## JSON and JSON Lines

A JSON or JSON Lines file is one view. Its columns are the top-level keys of
its objects, in the order each key first appears in the file, labelled with
the key; a key one object does not have is no value in that row, like an
empty CSV field.

- **JSON Lines** (`.jsonl`, `.ndjson`): every non-blank line is one JSON
  object and one row. A line that is not an object fails the source, naming
  the line.
- **JSON** (`.json`): a top-level array whose elements are objects is one row
  per element, read as a stream; if its first element is an object, every
  element must be. A top-level object is one row. Any other top-level value
  (a string, number, boolean, `null`, or an array whose first element is not
  an object) is one row with one column, `value`, holding the whole value.

Arrays are `raw:ListValue`s and objects `raw:StructValue`s whose members
keep their keys in source order, recursively. Both formats are streamed: a
JSON Lines file holds one line in memory at a time, a JSON array of objects
one element. JSON must be UTF-8 (RFC 8259); a leading byte order mark is
skipped. Invalid UTF-8, a duplicate key in one object, invalid JSON,
content after the top-level value and nesting deeper than 256 levels fail
the source, naming the byte offset (and the line, for JSON Lines).

## XML

An XML document has one view per record element. The record elements are
the children of the root element: all children with the same name form one
view, labelled with that name, in order of first appearance. For example,
`<orders><order>…</order><order>…</order></orders>` is one view, `order`.

- Each record element is a row. Its attributes are columns labelled
  `@name`, its child elements columns labelled with their name, in order of
  first appearance across the view, and text directly inside it is column
  `#text`.
- A child element with only text is a text value; an empty one is no value.
  A child with attributes or child elements is a `raw:StructValue` whose
  members are its attributes (`@name`), its child elements and its text
  (`#text`, the non-whitespace text runs concatenated), recursively.
- Same-name children repeated in one element are one `raw:ListValue`, in
  document order, as a member or a column; a single child is its value.
- Names are kept as written, namespace prefixes included (`shop:order`),
  and `xmlns` declarations are attributes like any other.
- The root element's own attributes and text are not captured.

Documents are streamed with one record in memory at a time; the file is
read once more for each record element name after the first. XML is read as
UTF-8, or as UTF-16 with a byte order mark; any other declared encoding
fails the source. A DOCTYPE with an external subset (`SYSTEM` or `PUBLIC`)
fails the source, and external DTDs and entities are never fetched; only
XML's five predefined entities and character references are expanded, so a
reference to any other entity fails the source too.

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

