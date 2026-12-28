---
title: "Output model"
description: "What triplify emits: one named graph per source with the EKGF Raw Data Ontology, DCAT distribution metadata, SPDX SHA-256 checksums, Git origin, no local paths unless --record-paths, a PROV run graph, and recomputable urn:uuid identifiers."
permalink: /output-model/
nav_order: 5
grapharch:
  subject: urn:triplify:website:page:output-model
---

# Output model

The output follows the
[EKGF Raw Data Ontology](https://ekgf.org/ekg-ontologies/spec/main/ekg-raw/index.html)
and conforms to its SHACL shapes.

## Named graphs

Every source file gets its own named graph, with its structure and its
metadata. One more graph describes the run. N-Quads, TriG and JSON-LD
keep these graphs; N-Triples, N3 and RDF/XML write their union.

## Source structure

| Source structure | Raw RDF |
| --- | --- |
| the file | its format's class, such as `raw:CsvFile` or `raw:JsonFile` (see [Input formats](formats.md)), and always `raw:File`, `raw:Source`, `dcat:Distribution`, `prov:Entity` |
| a worksheet or the CSV body | `raw:View` (`raw:viewNumber`, sheet name as `rdfs:label`) |
| a column | `raw:Column` (`raw:columnNumber`, header text as `rdfs:label`) |
| a data row | `raw:Row` (`raw:viewRowNumber`, 0-based, and `raw:rowDigest`; see [Row digests](#row-digests-and-changes)) |
| a cell with a value | `raw:Value` (`raw:valueOf`, `raw:forColumn`, `raw:literalValue`) |
| an empty cell, empty or whitespace-only text, or a [null marker](#nulls-empty-text-and-null-markers) | nothing |
| an error cell (`#N/A`) | `raw:NullValue` with `raw:sourceText` |
| a formula cell | the cached result as above, plus `raw:formula` (A1) and `raw:formulaR1C1` |
| a column filled with one formula | `raw:formulaR1C1` on the `raw:Column` |
| a column mapped with `--mapping` or `--all-columns` | `raw:predicate`, the predicate its values have in the mapped graph |
| with `--mapping` | keyed rows add `raw:rowKey`, stripped text adds `raw:normalizedValue`, and mapped triples go to a separate graph; see [Mapping file](../mapping/) |

XLS and ODS files are typed `raw:File`. The first physical row of each view is
its header, and the rows after it are data.

## Partitioned datasets

A [partitioned dataset](../formats/#partitioned-datasets) is one source and one
graph, with one view holding the rows of every part in part order:

| Structure | Raw RDF |
| --- | --- |
| the dataset directory | `raw:PartitionedDataset`, `raw:Source`, `prov:Entity`, with `dcterms:title` (the directory name), `prov:atLocation` its `s3:` IRI, and a local directory's [location](#local-paths) only with `--record-paths` |
| a part file | linked with `raw:hasPart`, described like any [file](#distribution-metadata), with its own checksum, [git origin](#git-origin) or [S3 metadata](#s3-objects), plus `raw:partNumber` (1-based) and `raw:partPath` (relative to the dataset, `/`-separated) |
| a `key=value` directory on its path | `raw:hivePartition` → `raw:HivePartition` with `raw:partitionKey` and `raw:partitionValue`, verbatim |
| a row | also `raw:fromPart`, the part it was read from |

Partition values are recorded on the part, not added as columns: they are
directory names, not cells. Joining them to rows is a query over
`raw:fromPart`.

The dataset's IRIs are minted from a SHA-256 over its parts in order: for
each part, its path, a NUL byte, its lowercase hex SHA-256 and a newline,
after the line `triplify partitioned dataset`. Renaming, adding or changing
a part therefore gives a new source.

## Capture rules

- **No guessing.** CSV fields are always `xsd:string`, so `"00123"` stays
  `"00123"`. Spreadsheet cells keep the type
  the workbook stored them with: string, integer, double, boolean, date-time or
  duration.
- **A `pg_dump` file keeps its tables' types.** A plain PostgreSQL dump is one
  `raw:PostgresDumpFile` with one view per `COPY` block, labelled with its
  table name (`public.items`). The `COPY` column list gives the columns, and
  each column records its `CREATE TABLE` type verbatim as `raw:sourceType`.
  Values are typed by that declaration:
  - integer types become `xsd:integer`, `numeric` `xsd:decimal`, `real` and
    `double precision` `xsd:double`, and `boolean` (`t`/`f`) `xsd:boolean`;
  - `date`, `time` and `timestamp` become `xsd:date`, `xsd:time` and a
    zone-less `xsd:dateTime`; `timestamp with time zone` becomes a UTC
    `xsd:dateTime` (`…Z`);
  - `bytea` becomes `xsd:hexBinary`;
  - other types, such as text, `varchar`, arrays, JSON and enums, stay text, and
    so does a value its type cannot represent, such as `infinity`;
  - `\N` is the format's own null, so it is [no value](#nulls-empty-text-and-null-markers).
- **A `mysqldump` file keeps its tables' types.** A MySQL or MariaDB dump
  (`mysqldump`, `mariadb-dump`) is one `raw:MysqlDumpFile` with one view per
  table that has `INSERT` statements, labelled with its table name. Extended
  inserts and several `INSERT`s for one table all append to that table's view;
  tables without rows have no view. The `INSERT` column list
  (`--complete-insert`) or else the `CREATE TABLE` column order gives the
  columns, and each column records its `CREATE TABLE` type verbatim as
  `raw:sourceType` (`int unsigned`, `enum('a','b')`). Values are typed by that
  declaration:
  - integer types (`tinyint` to `bigint`, signed or unsigned, including
    `tinyint(1)` booleans) and `year` become `xsd:integer`, `decimal`
    `xsd:decimal`, and `float` and `double` `xsd:double`;
  - `date`, `time` and `datetime` become `xsd:date`, `xsd:time` and a
    zone-less `xsd:dateTime`; `timestamp` becomes a UTC `xsd:dateTime`
    (`…Z`) when the dump sets `TIME_ZONE='+00:00'`, as `mysqldump` does by
    default, and a zone-less one otherwise (`--skip-tz-utc`);
  - `binary`, `varbinary`, the `blob` types and `bit` become `xsd:hexBinary`,
    whether dumped as `_binary '…'`, `0x…` (`--hex-blob`) or a plain string;
  - other types, such as `char`, `varchar`, `text`, `enum`, `set` and `json`,
    stay text, and so does a value its type cannot represent, such as a
    `0000-00-00` date, a `-838:59:59` time or an unsigned `bigint` beyond the
    signed 64-bit range;
  - SQL `NULL` is [no value](#nulls-empty-text-and-null-markers).
- **Parquet keeps its schema.** A Parquet file is one `raw:ParquetFile` with one
  view. Its columns are the schema's top-level fields, which also serve as the
  header labels. The types map as follows:
  - integers become `xsd:integer`, floats `xsd:double`, decimals `xsd:decimal`
    (with their scale, e.g. `12.50`) and booleans `xsd:boolean`;
  - `DATE` becomes `xsd:date`, and `TIME` becomes `xsd:time`;
  - a timestamp with a timezone becomes a UTC `xsd:dateTime` (`…Z`), and one
    without stays a zone-less `xsd:dateTime`;
  - strings become `xsd:string`, and binary becomes `xsd:hexBinary`;
  - a Parquet null is [no value](#nulls-empty-text-and-null-markers);
  - lists, structs and maps keep their structure as
    [nested values](#nested-values).
- **Avro and ORC keep their schema too.** An Avro object container file is one
  `raw:AvroFile`, an ORC file one `raw:OrcFile`, each with one view whose
  columns are the schema's top-level fields. Values map as for Parquet:

  | Avro | ORC | Literal |
  | --- | --- | --- |
  | `int`, `long` | `tinyint` … `bigint` | `xsd:integer` |
  | `float`, `double` | `float`, `double` | `xsd:double` |
  | `decimal` (bytes or fixed) | `decimal` | `xsd:decimal`, with its scale |
  | `boolean` | `boolean` | `xsd:boolean` |
  | `string`, `enum` symbol | `string`, `varchar`, `char` | `xsd:string` |
  | `uuid` | | `xsd:string`, hyphenated |
  | `bytes`, `fixed` | `binary` | `xsd:hexBinary` |
  | `date` | `date` | `xsd:date` |
  | `time-millis`, `time-micros` | | `xsd:time` |
  | `timestamp-millis`, `-micros`, `-nanos` | `timestamp with local time zone` | UTC `xsd:dateTime` (`…Z`) |
  | `local-timestamp-*` | `timestamp` | zone-less `xsd:dateTime` |
  | `null` (a union's null branch) | null | no value |
  | other unions | `uniontype` | the selected branch's value, typed as above |
  | `array`, `map`, `record` | `list`, `map`, `struct` | [nested values](#nested-values) |

  Avro `duration` is captured as display text.
- **JSON keeps JSON's types.** A `.json` file is one
  `raw:JsonFile`, a `.jsonl` or `.ndjson` file one `raw:JsonLinesFile`, with one view whose columns are its objects' top-level keys
  (see [JSON and JSON Lines](formats.md#json-and-json-lines)):

  | JSON | Literal |
  | --- | --- |
  | string | `xsd:string` |
  | integer within 64 bits | `xsd:integer` |
  | larger integer, number with a fraction | `xsd:decimal`, its lexical form as written |
  | number with an exponent | `xsd:double` |
  | `true`, `false` | `xsd:boolean` |
  | `null` | no value |
  | array, object | [nested values](#nested-values) (list, struct) |
- **XML is text.** A `.xml` file is one `raw:XmlFile` with a view per record
  element (see [XML](formats.md#xml)). Every literal is `xsd:string`;
  elements with attributes or children are struct values and repeated
  elements list values.
- **Empty text and null markers are no value.** See
  [below](#nulls-empty-text-and-null-markers).
- **Header rows are labels.** The first row of a CSV/TSV file or worksheet
  names the columns (`rdfs:label`) unless `--no-header` is given. In that
  case every row is data.
- **Columns are physical.** Header text is only a label, and ragged rows just
  add columns.
- **Duplicates once.** Identical files found twice are triplified once.

A two-row CSV file, `id,qty` and `00123,4`, produces these values (TriG, IRIs
shortened):

```turtle
<urn:uuid:a4bc…> a raw:Row ;
    raw:isRowInView <urn:uuid:d0af…> ;
    raw:viewRowNumber "0"^^xsd:integer .
<urn:uuid:1ae9…> a raw:Value ;
    raw:valueOf <urn:uuid:a4bc…> ;
    raw:forColumn <urn:uuid:906c…> ;
    raw:literalValue "00123" .
<urn:uuid:86ef…> a raw:Value ;
    raw:valueOf <urn:uuid:a4bc…> ;
    raw:forColumn <urn:uuid:da82…> ;
    raw:literalValue "4" .
```

## Distribution metadata

Each source is a `dcat:Distribution` with:

- `raw:fileName` and `dcterms:title`: the file name;
- `dcat:mediaType`: its IANA media type;
- `dcat:byteSize` and `dcterms:modified`;
- `dcat:downloadURL`, only for a URL that downloads these exact bytes: an
  S3 object's `s3://` URL, or a [Git forge URL](#git-origin) pinned to the
  commit.

A local file's path is not recorded, unless `--record-paths` asks for it.

Its IRI is minted from its checksum (see [Identifiers](#identifiers)). To
give it one of your own, pass `--distribution <PATH>=<IRI>`, with the path of
an input file, or an `s3://` URL as triplify lists it; repeat it for more
inputs. The IRI then names the `dcat:Distribution` everywhere, also in
`prov:used` and `prov:wasDerivedFrom`; the source graph, views and columns
keep their checksum IRIs. The path only finds the file and is not in the
output. A `--distribution` that names no input that was triplified, or two
for one file, fails the run. inference-engine has the same option.

## Local paths

Output gets shared, and a path such as
`/Users/<name>/Work/clients/acme/export.csv` names a user, a client and its
folders. By default triplify therefore writes no local path: not of an input
file, an archive, a partitioned dataset's directory, the output file, or a
Git remote that is a local path. A file in a Git work tree is named by its
repository instead, when that is on another host (see [Git origin](#git-origin)).

For forensic and audit work, `--record-paths` records where each local file
was read and where the output was written, as a `prov:Location` with the
SHA-256 of the path as an `spdx:Checksum`:

| Option | `prov:atLocation` | Path checksum |
| --- | --- | --- |
| none (default) | none | none |
| `--record-paths`, `--record-paths=full` | the path's `file:` IRI, percent-encoded (`file:///data/a%20b.csv`; a directory ends with `/`) | yes |
| `--record-paths=hash` | `urn:uuid:` of `location/<path sha256>` | yes |

```turtle
<urn:uuid:8c48…> prov:atLocation <file:///srv/exports/orders.csv> .
<file:///srv/exports/orders.csv> a prov:Location ;
    spdx:checksum <urn:uuid:8e8f…> .
<urn:uuid:8e8f…> a spdx:Checksum ;
    spdx:algorithm spdx:checksumAlgorithm_sha256 ;
    spdx:checksumValue "04385a8c…"^^xsd:hexBinary .
```

The path is the canonical absolute path: symbolic links are resolved, so a
link records the file it points to. The checksum is over the path's bytes
(UTF-8 on Windows), without a trailing `/`, so an auditor can check it
against a path they know:

```sh
printf '%s' /srv/exports/orders.csv | sha256sum
```

The hash is not salted. A salted or keyed hash could only be checked by
whoever holds the salt, which defeats its purpose. But it also means that
anyone can confirm a guess: user names, client names and common folder
layouts are easy to guess, so `hash` hides a path only from a reader who does
not try. Leave the option out when the output leaves your organization.

### Personal data in the metadata

Triplify checks what it writes about the run itself for personal data. The
checks are exact, with no guessing:

| Kind | Found in a recorded path or a Git remote |
| --- | --- |
| a local account name | a path below `/Users/<name>` (macOS), `/home/<name>` (Linux) or `C:\Users\<name>` (Windows), `Shared` and `Public` excepted |
| this machine's name | a path segment or URL host that is the host name, with or without a domain |
| an e-mail address | a path segment or URL user of the form `local@domain.tld` |
| a credential | a user or password before `@` in a URL, or a query parameter such as `token`, `access_token`, `private_token`, `password`, `secret`, `key` or `sig` |

Each finding is an `sh:ValidationResult` with `sh:resultSeverity sh:Warning`,
`sh:sourceConstraintComponent ekg-data-quality:UndeclaredPersonalData`, the
described resource as `sh:focusNode` and `prov:atLocation` or
`raw:gitRepository` as `sh:resultPath`, in an `sh:ValidationReport` in the
run graph. Its message names the kind of data, never the value, and there is
no `sh:value`. Without findings there is no report. The usual cause is
`--record-paths` with a path below a home directory.

The prefix `ekg-data-quality:` is `https://ekgf.org/ontology/data-quality#`,
the [Data Quality Ontology](https://github.com/EKGF/ekg-ontologies/blob/main/docs/data-quality.md)
of the EKGF. It gives each kind of issue a name and an explanation, so that
reports of different tools can be combined.

The report is about data sets that are not marked as containing personal
data. A table file cannot say that it does, but you can, with
[`--personal-data known`](#data-known-to-contain-personal-data). Only a
credential is then still reported. inference-engine, which reads RDF, also
leaves out findings for data sets marked that way.

## Personal data in the columns

As part of its [profile](#column-profiles), every column is checked for four
kinds of personal data that can be told reliably from a single cell:

| Kind | A value matches when | Rests on | Reported when | Category |
| --- | --- | --- | --- | --- |
| e-mail address | it is one address with a domain of two labels or more, also as `Name <address>` | the form alone | 10% of the values match | [`pd:EmailAddress`](https://w3id.org/dpv/pd#EmailAddress) |
| bank account number | it is an IBAN: a known country, that country's length and structure, and right check digits (mod 97) | form and check digits | 20% match, with 2 different values | [`pd:FinancialAccountNumber`](https://w3id.org/dpv/pd#FinancialAccountNumber) |
| payment card number | it has the prefix and length of a card network and a right check digit (Luhn), as one number or in groups with spaces or hyphens | form and check digit | 80% match, with 3 different values | [`pd:PaymentCardNumber`](https://w3id.org/dpv/pd#PaymentCardNumber) |
| US social security number | it has the form `ddd-dd-dddd`, without the area, group and serial numbers that are never issued | the form alone | 95% match, with 3 different values | [`pd:OfficialID`](https://w3id.org/dpv/pd#OfficialID) |

Every value is checked, and nulls do not count. The shares follow from how
often other data matches by chance. One in ten numbers of the right length and
prefix passes the check of a payment card, so a column of 16-digit order
numbers is not reported. One in 97 texts in the form of an IBAN has the right
check digits. Nine digits without hyphens are never taken for a social
security number, but nothing tells other codes written `ddd-dd-dddd` apart
from one: a short column of them can be reported.

A finding is an `sh:Warning` in the same `sh:ValidationReport` in the run
graph. It says what the column looks like, never that it is so, and names no
value:

```turtle
<report> a sh:ValidationReport ; sh:conforms false ; sh:result <result> .
<result> a sh:ValidationResult ;
    sh:focusNode <column> ;
    dcterms:subject pd:EmailAddress ;
    sh:resultSeverity sh:Warning ;
    sh:sourceConstraintComponent ekg-data-quality:UndeclaredPersonalData ;
    sh:resultMessage "view 1, column 2 (contact) looks like it holds e-mail addresses: 98 of 100 values match, by their form alone, without a check digit. If the data set is known to contain personal data, state it with --personal-data known." .
```

`sh:focusNode` is the `raw:Column`. `dcterms:subject` is the kind, as a
category of the
[Data Privacy Vocabulary](https://w3id.org/dpv) (DPV) of the W3C community
group; `pd:` is its personal data extension, `https://w3id.org/dpv/pd#`. A
column header that itself looks like personal data, as in a file without a
header row, is left out of the message.

**No finding is no proof.** A data set without findings can be full of
personal data. Not detected are, among others:

- names, postal addresses, dates of birth, telephone numbers, IP addresses,
  and national numbers other than the US social security number;
- values inside longer text, several values in one cell, and members of
  [nested values](#nested-values);
- a kind that fewer values than the share above match, or that only one or
  two different values match;
- numbers that lost digits, such as 16-digit numbers typed into Excel, which
  keeps 15;
- columns read with `--no-profile` or `--personal-data off`.

The values themselves are not hidden. The output holds every captured value,
and the [column profile](#column-profiles) repeats some of them: `raw:top`,
and for numbers `raw:min`, `raw:max` and the percentiles.

### Data known to contain personal data

`--personal-data known` says that every data set of the run contains personal
data. The warnings stop, and the output states it instead: each source graph,
a `dcat:Dataset`, in the run graph, and each column that looks like one of the
kinds above in its own source graph:

```turtle
<source graph> dpv:hasPersonalData dpv:PersonalData .
<column> dpv:hasPersonalData pd:EmailAddress .
```

DPROD's `dprod:informationSensitivityClassification` is not stated: its values
are the classes of your organization's own classification, which triplify does
not know. Add it to the `dcat:Dataset` yourself where you use one.

## Nulls, empty text and null markers

In data dumps a null, an empty field and text such as `NULL` almost always
mean the same thing: there is no value. Producers are rarely consistent about
which of them they write, even in formats that can state a null. By default
triplify therefore captures all of them as **no value**, with no `raw:Value`,
no `raw:NullValue` and no quads:

- an empty cell or field;
- text that is empty or only whitespace, from any reader (CSV, worksheets,
  JSON and Parquet strings);
- text that exactly equals a null marker, as the whole cell and case-sensitive;
- a null the format states: a Parquet, Avro or ORC null, a JSON `null`, or a
  SQL dump's `NULL` or `\N`;
- a null member of a list, struct or map. The other members keep their source
  positions, so `[1, null, 3]` has members 0 and 2.

Each column's `raw:nullCount` still counts these.

The built-in markers are `NULL`, `null`, `Null`, `\N` (MySQL and PostgreSQL
dumps), `N/A`, `n/a`, `#N/A`, `#NULL!` and `NaN`. `NA`, `-` and `None` are
left out on purpose: they are often real values, and `NA` is Namibia's
ISO 3166 code.

`--null-markers FILE` replaces the built-in list with the lines of a text
file, one marker per line. A line's trailing `\r` is ignored, and so are
blank lines. There is no comment syntax, so `#N/A` is a marker. An empty file
leaves only empty text as no value.

```sh
printf 'NA\nNone\n-\n' > nulls.txt
triplify --null-markers nulls.txt ./exports -o raw.nq.gz
```

A spreadsheet error cell such as `#DIV/0!` is not missing data but a failed
calculation: it is a `raw:NullValue` with the error as `raw:sourceText`. A
formula cell is always captured, even when its cached result is empty. Header
cells are never null markers.

`--keep-nulls` switches all of this off: empty text and null markers are kept
as text values, exactly as written, and a format's nulls are `raw:NullValue`s.
It cannot be combined with `--null-markers`.

## Suggested values

Raw output is [working material](why.md#raw-output-is-working-material), so
when a column-level rule is unambiguous, triplify adds a typed suggestion
beside the captured text. That saves transform stories a conversion. The
captured `raw:literalValue` never changes.

A text column is a **boolean** column when every value in it is one of the two
texts of a single pair, compared case-insensitively, and both texts occur:

| True | False |
| --- | --- |
| `Y` | `N` |
| `yes` | `no` |
| `T` | `F` |
| `true` | `false` |
| `J` | `N` |
| `ja` | `nee` |

Empty cells and [null markers](#nulls-empty-text-and-null-markers) are no value,
so they don't count against a column. One other text, a second spelling
such as `y` next to `Y`, or a typed cell disqualifies the column. `1`/`0` is
not a pair: it is as likely a count, and [profiles](#column-profiles) infer it
as `xsd:integer`.

```turtle
<column> raw:suggestedDatatype xsd:boolean ;
         raw:suggestedTrueText  "Y" ;
         raw:suggestedFalseText "N" .
<value>  raw:literalValue "Y" ;
         raw:suggestedValue true .
```

Otherwise a text column gets the **most specific datatype that every one of
its values has**, tried in this order. Surrounding whitespace is ignored:

| Datatype | Values | Suggested value |
| --- | --- | --- |
| `xsd:integer` | `42`, `-7`, `+3` | `+` removed |
| `xsd:decimal` | `10.50`, `.5`, mixed with integers | `+` removed |
| `xsd:double` | `1.5E3`, mixed with decimals | `+` removed |
| `xsd:date` | `2026-12-07` | as written |
| `xsd:time` | `09:30:00`, `09:30:00.25Z`, `23:59:59+01:00` | as written |
| `xsd:dateTime` | `2026-12-07T09:30:00`, `2026-12-07 09:30:00`, with an optional zone | a space separator becomes `T`; the zone stays as written |

Only strict, unambiguous forms count:

- integers with leading zeros, such as `00123`, are identifiers, not numbers;
- `INF` and `NaN` are not numbers;
- dates must be ISO 8601, because `07/12/2026` could be July or December;
- a column that mixes dates and times, or any other text, gets no suggestion.

Spreadsheet and Parquet cells that already have a type keep it and get no
suggestion.

```turtle
<column> raw:suggestedDatatype xsd:dateTime .
<value>  raw:literalValue "2026-12-07 09:30:00" ;
         raw:suggestedValue "2026-12-07T09:30:00"^^xsd:dateTime .
```

A column only qualifies once its view has been read completely, so the
suggestions follow the view's values in the output, written in batches.
Until then, a candidate column keeps its last 16 KiB of values in memory. The
ones before them are collected per view and written to a temporary file 256 KiB
at a time, so memory does not grow with the number of rows. The file is in the system's temporary directory (`TMPDIR`, or
`TEMP` on Windows), holds each value's text plus a few bytes, and is removed
when the view ends. If it cannot be written, the source fails.

Two limits apply. A boolean column of more than 16,777,216 values gets no
suggestion. Another column with more than 64 MiB of text still gets its
`raw:suggestedDatatype`, but no `raw:suggestedValue`s.

## Checksums

The source bytes are read once, in a single streaming pass, for both the
SHA-256 digest and the Git blob id. The digest is an `spdx:Checksum` with
`spdx:algorithm spdx:checksumAlgorithm_sha256` and an `xsd:hexBinary`
`spdx:checksumValue`. The Git blob id is `raw:gitBlob`, also for files outside
a Git repository.

## Output checksum

A file cannot contain the checksum of its own final bytes. By default
(`--checksum trailer`) the writer therefore hashes every byte it writes and
ends the output with a short trailer in the run graph:

```turtle
<output> spdx:checksum <checksum> .
<checksum> a spdx:Checksum ;
    spdx:algorithm spdx:checksumAlgorithm_sha256 ;
    spdx:checksumValue "…"^^xsd:hexBinary ;
    raw:checksumByteCount 234639707 .
```

The checksum covers the first `raw:checksumByteCount` bytes of the file:
everything before the trailer. For `.gz` output the trailer is a separate,
final gzip member, so the checksum covers the compressed data member exactly
as stored. Readers that decompress every member, such as `zcat`, Python,
Java and `oxigraph load`, see the trailer as ordinary quads. A reader that
stops after the first member still gets all of the data. For plain output
the trailer is the last lines, in the output's syntax.

An RDF/XML or JSON-LD document has to be closed, by `</rdf:RDF>` or `]`. That
is part of the trailer, and in JSON-LD the comma before the trailer is part of
what the checksum covers. So for these two formats the leading bytes are not a
complete document without the trailer, and a reader that stops after the first
gzip member reports an error at the end.

Verify a file with:

```sh
head -c <checksumByteCount> raw.nq.gz | sha256sum
```

`--checksum none` writes the data only. With `--canonical`, the trailer
follows the sorted canonical lines.

## Git origin

For a file inside a Git work tree whose default remote is on another host,
the source also records:

- `raw:gitRepository`: the fetch URL of the default remote, without the user
  name, password and query of the configured URL (tokens hide in all three),
  and `prov:wasDerivedFrom` that URL when it is an IRI (an scp-style
  `github.com:o/r.git` is not);
- `raw:gitCommit`: the `HEAD` commit;
- `raw:gitPath`: the path relative to the work tree;
- `raw:gitModified`: whether the bytes read differ from that path in `HEAD`
  (`true` for an untracked file);
- `dcat:downloadURL`, when the file is unmodified and the remote is on
  GitHub, GitLab, Codeberg or Bitbucket: the URL of the file at that commit,
  such as
  `https://raw.githubusercontent.com/<owner>/<repo>/<commit>/<path>`. It
  works once the commit is pushed, and for a private repository only for
  those who can read it.

A work tree without a remote, or whose remote is a local path
(`/srv/git/acme.git`, `../acme`, `file://…`), says as much about this machine
as a path does. Its origin is recorded only with `--record-paths=full`:
`raw:gitCommit`, `raw:gitPath`, `raw:gitModified`, and the local remote, if
any, verbatim as `raw:gitRepository`.

A copy in S3 can carry its origin in its user metadata. The entries
`git-repository`, `git-commit` and `git-path` (the headers
`x-amz-meta-git-commit` and so on) become `raw:gitRepository`,
`raw:gitCommit` and `raw:gitPath` instead of `raw:S3UserMetadataEntry`s:

```sh
aws s3 cp data/orders.csv s3://dumps/orders.csv --metadata \
  "git-repository=$(git remote get-url origin),git-commit=$(git rev-parse HEAD),git-path=data/orders.csv"
```

- `--git-metadata KEY=PROPERTY` reads a property from another key, for
  example `--git-metadata revision=gitCommit`. Repeat it for more properties;
  the others keep their default key.
- `raw:gitModified` is absent, because triplify did not compare the object
  with the commit. Absent means unknown, not unmodified. If your upload step
  knows, let it write `true` or `false` to a key and map that:
  `--git-metadata git-modified=gitModified`.
- The repository URL loses its user name, password and query as above.
- The commit must be a full commit id and the path relative to the
  repository, and both must be present. Otherwise triplify logs a warning and
  keeps all of the entries as plain user metadata.

## S3 objects

A source read from S3 is also a `raw:S3Object`, with the metadata S3 reports:

| Property | From S3 |
| --- | --- |
| `raw:s3Bucket`, `raw:s3Key`, `raw:s3Region`, `raw:s3Endpoint`, `raw:s3VersionId` | location and version |
| `raw:s3ETag` | the ETag, without quotes |
| `raw:s3ContentType`, `raw:s3ContentEncoding`, `raw:s3ContentLanguage`, `raw:s3ContentDisposition`, `raw:s3CacheControl` | stored headers, verbatim |
| `raw:s3StorageClass`, `raw:s3PartsCount`, `raw:s3ReplicationStatus`, `raw:s3Expiration` | object state |
| `raw:s3ChecksumType`, `raw:s3ChecksumCrc32`, `raw:s3ChecksumCrc32c`, `raw:s3ChecksumCrc64Nvme`, `raw:s3ChecksumSha1`, `raw:s3ChecksumSha256` | S3's own checksums, base64 |
| `raw:s3ServerSideEncryption`, `raw:s3KmsKeyId`, `raw:s3BucketKeyEnabled` | encryption |
| `raw:s3ObjectLockMode`, `raw:s3ObjectLockRetainUntil`, `raw:s3ObjectLockLegalHold` | Object Lock |
| `raw:s3Tag` → `raw:S3Tag`, `raw:s3UserMetadata` → `raw:S3UserMetadataEntry` | tags and user metadata, each with `raw:s3EntryKey` and `raw:s3EntryValue` |

The distribution metadata applies too:
- `dcat:downloadURL` and `prov:atLocation` are the `s3://` URL;
- `dcterms:modified` is the object's last-modified time;
- `dcat:byteSize` is its size.

`raw:gitBlob` is present only when triplify read the content to fingerprint
it, so it is absent when S3's own SHA-256 was used.

## Run provenance

The run graph holds a `prov:Activity` with its start and end times, associated
with a `prov:SoftwareAgent` for this triplify version. The activity
`prov:used` every source. Each source graph is a `dcat:Dataset` that
`prov:wasDerivedFrom` its source and `prov:wasGeneratedBy` the run.

The output file is a `dcat:Distribution` of every one of those datasets
(`dcat:distribution`). It records its `dcat:mediaType`, `dcat:compressFormat`
for `.gz`, its `dcat:downloadURL` for an `s3:` output, a local output
file's [location](#local-paths) only with `--record-paths`, and
`prov:wasGeneratedBy` the run. Its checksum is in the
[trailer](#output-checksum).

A job that already has its own activity can pass it with `--activity <IRI>`.
That IRI then takes the place of the minted activity everywhere above, so every
`prov:wasGeneratedBy` in the output points to it. The only difference is that
triplify does not state `prov:startedAtTime` and `prov:endedAtTime`: an
activity has one start and one end, and those are the job's to state.

### Quality metadata

The run graph is also the data's quality metadata: it holds the
[report](#personal-data-in-the-metadata) and is a `dqv:QualityMetadata` of
the [Data Quality Vocabulary](https://www.w3.org/TR/vocab-dqv/). The data
links to it with `dqv:hasQualityMetadata`: the input distribution when the run
had one input, otherwise a `dcat:Dataset` of all inputs, minted for the run,
whose `dcat:distribution` is each input. inference-engine links its report the
same way.

```turtle
GRAPH <run-graph> {
  <run-graph> a dqv:QualityMetadata .
  <https://data.example/distribution/orders> dqv:hasQualityMetadata <run-graph> .
}
```

## Column profiles

Every column also carries exact measures computed over its values, unless
`--no-profile` is given. Header cells are not values.

| Measure | Meaning |
| --- | --- |
| `raw:count`, `raw:nullCount` | non-null values, and nulls (captured or not) |
| `raw:unique`, `raw:top`, `raw:freq` | distinct values, the most frequent one and how often it occurs |
| `raw:inferredDatatype`, `raw:conformingCount` | a datatype and how many values conform to it |
| `raw:min`, `raw:max` | extremes, typed in the inferred datatype |
| `raw:mean`, `raw:std` | mean and sample standard deviation, numeric datatypes only |
| `raw:percentile25`, `raw:percentile50`, `raw:percentile75` | percentiles by linear interpolation (Hyndman and Fan type 7) |

The inferred datatype describes the column. The values keep their source
literals. A CSV column with 98 ISO dates and two `unknown` entries gets
`raw:inferredDatatype xsd:date ; raw:conformingCount 98 ; raw:count 100`, and
every value remains an `xsd:string`. A later step can cast with known
confidence and look directly at the two exceptions. Entries such as `n/a` are
null markers instead: they count in `raw:nullCount`, not in `raw:count`.

Inference policy:

- Candidates are tried from most to least specific: `xsd:boolean`,
  `xsd:integer`, `xsd:decimal`, `xsd:double`, `xsd:date`, `xsd:dateTime`.
  The first one that at least 95% of the non-null values conform to is chosen.
- Text conforms only by strict XSD lexical form, with these exceptions:
  - integers with leading zeros (`00123`) are identifiers, not numbers;
  - only `true` and `false` are booleans, so 0/1 columns stay integers;
  - SQL-style `2026-11-17 18:46:00` timestamps are `xsd:dateTime`.
- Spreadsheet cells conform by the type the workbook stored. A date-time at
  midnight is also a date.

Every measure is exact or omitted, never approximated. `raw:unique`, `raw:top`
and `raw:freq` keep every distinct value of a column in memory, and the
percentiles every number. All columns of a run share one
[memory budget](../usage/#column-profiles); when it is spent, the columns that
take the most omit these measures. The other measures are always stated.

A column that omits measures says so, next to the measures it states, and a
warning in the log names it too:

```turtle
<column> raw:count 2000 ; raw:nullCount 0 ;
    raw:omittedMeasure raw:unique , raw:top , raw:freq ;
    raw:omissionReason raw:MemoryBudgetReached .
```

`raw:omittedMeasure` names the property that would have stated the measure,
and `raw:omissionReason` why; `raw:MemoryBudgetReached` is the only reason
triplify states. A column lists only measures it would otherwise have
stated: `raw:top` always together with `raw:freq`, and the percentiles only
for a column with a numeric inferred datatype. A measure is never both stated
and omitted. A run with a larger `--profile-memory` can state it. The
measures and their SHACL shape (`raw:ColumnProfileShape`) are defined in the
[EKGF Raw Data Ontology](https://ekgf.org/ekg-ontologies/spec/main/ekg-raw/index.html).

## Formulas

Formulas are data too. Each formula cell keeps its cached result as
`raw:literalValue`, or becomes a `raw:NullValue` when the workbook stored no
result. It also keeps the formula verbatim (`raw:formula "A2*B2"`) and the same
formula rewritten relative to its own cell (`raw:formulaR1C1 "RC[-2]*RC[-1]"`).
When every formula in a column has the same relative form, which is the usual
case for a filled-down formula, the column itself gets that `raw:formulaR1C1`.
The column is then a derivation rule (`total = qty × price`) rather than a list
of numbers.

## Nested values

A Parquet, Avro or ORC list, struct or map, a JSON array or object,
and a nested XML element is a composite value: a
`raw:ListValue`, `raw:StructValue` or `raw:MapValue` without a
`raw:literalValue`. Its members are ordinary values, each typed by its own
source type, possibly composite themselves:

```turtle
<value> a raw:ListValue ; raw:valueOf <row> ; raw:forColumn <scores> .
<value/member/0> a raw:Value ; raw:isMemberOf <value> ; raw:memberIndex 0 ;
    raw:literalValue 1 ; raw:valueOf <row> ; raw:forColumn <scores> .
```

- **Lists** order their members by `raw:memberIndex`, from 0.
- **Structs** name their members by `raw:memberKey`, the field name.
- **Maps** key their members by `raw:memberKey`, the key as a typed literal.
- Every member shares its composite's `raw:valueOf` row and `raw:forColumn`
  column, so one pattern finds every value of a column, nested or not.
- An empty list or map is a composite without members, which is content; a
  null list is [no value](#nulls-empty-text-and-null-markers).

## Row digests and changes

Every data row of every view carries `raw:rowDigest`: the SHA-256, as 64
lowercase hex characters, of the row's captured values in a canonical form.
It is computed over the literals triplify emits, not over the file's bytes,
so quoting, line endings, header text and the order of rows do not change
it, and the same content always gives the same digest. The form is defined by
the [EKGF Raw Data Ontology](https://ekgf.org/ekg-ontologies/spec/main/ekg-raw/index.html)
(version 1): the UTF-8 bytes of one line per value, in ascending column
number,

```text
<column number> TAB <literal or null> LF
```

- the column number is decimal, without leading zeros;
- the literal is the value's `raw:literalValue` in canonical N-Triples
  syntax, with the datatype always written, also `xsd:string`:
  `"Ann"^^<http://www.w3.org/2001/XMLSchema#string>`. `\b`, `\t`, `\n`,
  `\f`, `\r`, `"` and `\\` are escaped with a backslash, other control
  characters as `\u00XX` (uppercase hex);
- a `raw:NullValue` is `null`;
- empty cells, empty text and null markers are not values and add nothing.

Triplify does not compare captures. Comparison happens in the store: load the
captures of two versions of a file as named graphs, and with a
[key rule](../mapping/#keyed-rows) the same row has the same IRI in both. Each
capture is identified by its source graph, which the run graph states is a
`dcat:Dataset` that `prov:wasGeneratedBy` the run. Replace `<urn:old>` and `<urn:new>` with
the two graph IRIs:

```sparql
PREFIX raw: <https://ekgf.org/ontology/raw#>
SELECT ?change ?key ?row WHERE {
  {
    GRAPH <urn:new> { ?row raw:rowKey ?key }
    FILTER NOT EXISTS { GRAPH <urn:old> { ?row raw:rowKey ?key } }
    BIND ("added" AS ?change)
  } UNION {
    GRAPH <urn:old> { ?row raw:rowKey ?key }
    FILTER NOT EXISTS { GRAPH <urn:new> { ?row raw:rowKey ?key } }
    BIND ("removed" AS ?change)
  } UNION {
    GRAPH <urn:old> { ?row raw:rowKey ?key ; raw:rowDigest ?before }
    GRAPH <urn:new> { ?row raw:rowKey ?key ; raw:rowDigest ?after }
    FILTER (?before != ?after)
    BIND ("changed" AS ?change)
  }
}
ORDER BY ?key
```

The graph IRIs are constants because a variable bound outside the `UNION`
is not visible inside a branch's `FILTER NOT EXISTS`. Rows without a key
have positional IRIs that differ between versions, so their digests show
which content is unchanged but not which row changed.

## Identifiers

Every resource has a canonical *name*. Its IRI is the name-based UUIDv8 with
SHA-256 of [RFC 9562](https://www.rfc-editor.org/rfc/rfc9562) (section 6.5,
appendix B.2):

```text
digest = SHA-256( NAMESPACE.bytes ‖ UTF-8(name) )
uuid   = digest[0..16] with version := 8, variant := 0b10
iri    = urn:uuid:<lowercase hyphenated uuid>

NAMESPACE = uuidv8_sha256(NameSpace_URL, "https://ekgf.org/ontology/raw#")
```

In the names, `<sha256>` is the lowercase hex SHA-256 of the source bytes.
Integers are decimal with no leading zeros.

| Resource | Name |
| --- | --- |
| source | `source/<sha256>` |
| its named graph | `source/<sha256>/graph` |
| its checksum | `source/<sha256>/checksum` |
| view (1-based) | `source/<sha256>/view/<v>` |
| column (1-based) | `source/<sha256>/view/<v>/column/<c>` |
| row (0-based) | `source/<sha256>/view/<v>/row/<r>` |
| value | `source/<sha256>/view/<v>/row/<r>/column/<c>` |
| list member (0-based) | `<value>/member/<i>` |
| struct field or map entry | `<value>/key/<form-urlencoded key>` |
| part file (1-based) | `source/<sha256>/part/<p>` |
| its checksum | `source/<sha256>/part/<p>/checksum` |
| its Hive partition (1-based depth) | `source/<sha256>/part/<p>/partition/<l>` |
| software agent | `agent/triplify/<version>` |
| mapped graph (`--mapping`) | `source/<sha256>/mapped` |
| keyed row (`--mapping`) | `mapping/<source>/table/<id>/sheet/<name>/key/<key>`, or `…/view/<v>/key/<key>` for a view without a name |
| linked resource (`--mapping`) | `mapping/<source>/resource/<scope>/<text>` |

In `mapping/` names, every configured or captured text segment is
form-urlencoded. These names do not include the source's SHA-256, so they
survive changes to the file. See [Mapping file](../mapping/).

A run is an event, not content. It gets a time-ordered UUIDv7, and its graph is
`uuidv8_sha256(<run uuid>, "graph")`. Its output file is
`uuidv8_sha256(<run uuid>, "output")`, and that file's checksum is
`uuidv8_sha256(<run uuid>, "output-checksum")`.
