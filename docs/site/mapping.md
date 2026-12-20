---
title: "Mapping file"
description: "The opt-in --mapping file: mint row IRIs from key columns, strip configured prefixes into raw:normalizedValue, and map selected columns to predicates and linked resources in a separate mapped graph."
permalink: /mapping/
nav_order: 6
grapharch:
  subject: urn:triplify:website:page:mapping
---

# Mapping file

Without `--mapping`, triplify captures everything by position and maps
nothing. A mapping file is an opt-in for the three things a later step
otherwise has to rebuild first:

1. **Keyed rows.** A row IRI minted from a key column, so the same key keeps
   its IRI when rows move or the file changes.
2. **Prefix stripping.** Configured literal prefixes removed from text values,
   as `raw:normalizedValue` beside the captured `raw:literalValue`.
3. **A mapped graph.** Selected columns as predicates in your namespace, with
   typed literals or linked resources, in a named graph of its own.

The raw capture stays complete. Every cell keeps its `raw:Value` and its
captured `raw:literalValue`, every row keeps `raw:viewRowNumber`, and the
mapped graph only adds to it.

```sh
triplify exports/ --mapping crm.toml -o raw.nq
```

## Format

The mapping file is TOML. Its rules sit next to the data they describe, so it
is easy to write and review by hand, and configuring triplify does not need an
RDF vocabulary of its own.

```toml
# The stable identity of this data, independent of file names and bytes.
source = "crm"
# The namespace of mapped predicates (needed for [[table.column]]).
namespace = "https://example.org/crm/"

[[table]]
id = "customers"              # stable table identity within `source`
file = "customers*.xlsx"      # glob on the file name
sheet = "Customers"           # optional: one worksheet (view) by name
key = { column = "Customer ID" }

[[table.strip]]
column = "Region"
prefixes = ["Company/", "Company/Europe/"]

[[table.column]]
column = "Name"               # header text, or a one-based position

[[table.column]]
column = "Region"
resource = true               # also mint a linked resource
scope = "region"              # optional: which resources are the same

[[table.column]]
column = 5
predicate = "annualRevenue"   # required when there is no usable header
```

- **Tables.** A `[[table]]` applies to the views of every file whose name
  matches `file`. With `sheet` it applies to that worksheet only, and the run
  fails if a matching file has no such sheet. Without `sheet` it applies to
  every view of the file. Two rules for one view fail as ambiguous. `id`s are
  unique within the file.
- **Columns.** A string selects a column by its header text (trimmed, exact).
  An integer selects it by its one-based position. A header that is missing,
  or that several columns share, fails the source and names the columns.
- Unknown keys are errors, so a typo never silently disables a rule.

Errors name the source file, the sheet and the row, and fail that source like
any other read error. The run then exits non-zero, and an S3 output is not
published.

## Keyed rows

`key = { column = ... }` gives every data row of the view an IRI minted from
its key text instead of its position:

```text
mapping/<source>/table/<id>/sheet/<sheet name>/key/<key>
mapping/<source>/table/<id>/view/<view number>/key/<key>    (CSV, Parquet)
```

Each segment is form-urlencoded, and the IRI is the UUIDv8 of that name (see
[Identifiers](../output-model/#identifiers)). The name does not include the
source's SHA-256, so the same key mints the same row IRI after rows are
reordered, inserted or deleted, and after other cells change. The key is
scoped to its table and worksheet, so equal keys on two sheets never collide.

The row keeps `raw:viewRowNumber`, its position in this file, and gets
`raw:rowKey`, the key text. Values keep their positional IRIs and point at
the keyed row with `raw:valueOf`.

- **Text keys are exact.** `00123` and `123` are different keys. A typed cell
  uses its literal's lexical form (an integer `42` is the key `42`).
- **Fail fast.** A row without a key value, with a blank key (empty, white
  space, a null marker or an error cell) or with a key an earlier row already
  had fails the source, naming the file, the sheet and the row.
- **Normalized keys are explicit.** The key is the captured text, even when a
  strip rule covers the key column. Set
  `key = { column = ..., normalize = true }` to mint from the stripped text.
  That requires a strip rule for the key column.
- **Bounded memory.** Duplicates are found by the SHA-256 of each key. Up to
  900,000 keys per view stay in memory (about 40 MiB) and fail at once.
  Beyond that, sorted runs of 40 bytes per key are spilled to an anonymous
  temporary file and merged when the view ends, so a duplicate across runs
  fails the source at the end of its view.

Keyed rows identify a row across versions of a file. Load two versions into
one store and the same row has a `raw:viewRowNumber`, a `raw:rowKey` and a
`raw:rowDigest` in each version's graph; comparing the digests lists the
added, removed and changed rows (see
[Row digests and changes](../output-model/#row-digests-and-changes)).

## Prefix stripping

A `[[table.strip]]` rule lists literal prefixes for one column. For each text
value, triplify strips the longest matching prefix, once. With `Company/` and
`Company/Europe/`, `Company/Europe/Sales` becomes `Sales` and
`Company/Asia` becomes `Asia`. The result is `raw:normalizedValue` on the
value. `raw:literalValue` keeps the captured text.

Values that match no prefix get no `raw:normalizedValue`. Typed cells (numbers,
dates, booleans) are never normalized.

## The mapped graph

Each `[[table.column]]` becomes a predicate in `namespace`. Its local name is
the lowerCamelCase of the header (`Customer ID` becomes `customerId`,
`VAT-number` becomes `vatNumber`), or the explicit `predicate`. If two
columns of a view map to one predicate, the source fails and both headers are
named.

For every value of such a column, the mapped graph has a triple about its row
(the keyed row with a key rule, the positional row otherwise):

- a text value becomes a string literal, its normalized text when a strip rule
  matched;
- a typed value keeps its type (`xsd:integer`, `xsd:dateTime`, ...);
- with `resource = true`, a text value instead links to a resource, minted
  from `mapping/<source>/resource/<scope>/<text>`. The scope defaults to the
  predicate's local name. Equal text in the same scope is the same resource,
  across rows, sheets and files. Give columns the same `scope` to share
  resources. Typed values in a resource column stay literals.

Links back to the raw capture:

- each resource has an `rdfs:label` (its text) and `prov:wasDerivedFrom` every
  `raw:Value` it was minted from;
- each predicate is `prov:wasDerivedFrom` the `raw:Column`s it maps;
- the row subject is the `raw:Row` itself.

The mapped graph is `source/<sha256>/mapped`. In the run graph it is a
`dcat:Dataset` that `prov:wasDerivedFrom` the source's raw graph.

```turtle
# raw graph
<row:00123> a raw:Row ; raw:viewRowNumber 0 ; raw:rowKey "00123" .
<value:0/3> raw:valueOf <row:00123> ;
    raw:literalValue "Company/Europe/Benelux" ;
    raw:normalizedValue "Benelux" .

# mapped graph
<row:00123> crm:name "Acme" ;
    crm:region <resource:region/Benelux> .
<resource:region/Benelux> rdfs:label "Benelux" ;
    prov:wasDerivedFrom <value:0/3> .
crm:region prov:wasDerivedFrom <column:3> .
```

Within a view, a resource gets its label once. A view with more than
100,000 distinct resources may repeat a label, which is a harmless duplicate
triple that keeps memory bounded.

Every mapped column states its predicate in the raw graph too:
`<column:3> raw:predicate crm:region`.

## Every column

`--all-columns` gives every column a predicate, with or without a mapping
file, so that a transformation can read `?row <predicate> ?value` and a SHACL
shape can use the predicate as its `sh:path`:

```sh
triplify exports/ --all-columns --predicate-namespace https://example.org/crm/ -o raw.nq
```

- **Names** are the lowerCamelCase of the header, as [above](#the-mapped-graph):
  `Data Point Name` becomes `dataPointName`. They depend on the header alone,
  so the same header has the same predicate in every version of a file, and in
  every file.
- **Fallback.** A column is named by its one-based position, such as
  `column7`, when its header is empty, gives no valid name (`2nd address`,
  `%%`), or gives a name that an earlier column of the view or a mapping entry
  has. In the rare case that `column7` is itself taken, by a header
  `Column 7`, it becomes `column7_`. Positional names change when columns
  move: give such a column a `[[table.column]]` entry to fix its name.
- **Mapping entries win.** With `--mapping` too, a column with a
  `[[table.column]]` entry keeps the predicate that entry gives it, in the
  file's `namespace`. `--predicate-namespace` applies to the other columns and
  defaults to the file's `namespace`.
- **Columns without values** get their `raw:predicate` as well.

## Beyond the mapping file: SHACL rules

The mapping file covers keys, prefixes and one column to one predicate. For
anything more, such as joins across files, conditions, or checking the result,
run [SHACL rules](https://www.w3.org/TR/shacl-af/#rules) over the raw output
in the working store. They read rows and cells through the raw model and
take typed values from [`raw:suggestedValue`](../output-model/#suggested-values):

```sparql
CONSTRUCT { ?order a ex:Order ; ex:amount ?amount ; ex:placedBy ?customer . }
WHERE {
  $this raw:isRowInView/raw:isViewIn/raw:fileName "orders.csv" .
  ?n raw:valueOf $this ; raw:forColumn/rdfs:label "order_no"    ; raw:suggestedValue ?number .
  ?k raw:valueOf $this ; raw:forColumn/rdfs:label "customer_id" ; raw:literalValue  ?customerId .
  ?a raw:valueOf $this ; raw:forColumn/rdfs:label "amount"      ; raw:suggestedValue ?amount .
  BIND (IRI(CONCAT("https://example.org/order/", STR(?number))) AS ?order)
  BIND (IRI(CONCAT("https://example.org/customer/", ENCODE_FOR_URI(?customerId))) AS ?customer)
}
```

[`examples/customers-orders`](https://github.com/EKGF/triplify/tree/main/examples/customers-orders)
maps two CSV files to customers and orders this way, checks that every order
has a known customer, and runs with the
[pyshacl-turbo](https://pypi.org/project/pyshacl-turbo/) command. `--rules`
writes the raw data plus the triples the rules add; the second command
validates and exits 1 if a shape fails:

```sh
triplify dump -o raw.nt
pyshacl-turbo -s mapping.shacl.ttl -a --rules -f nt -o mapped.nt raw.nt
pyshacl-turbo -s mapping.shacl.ttl -a mapped.nt
```
