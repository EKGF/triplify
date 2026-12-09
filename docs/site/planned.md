---
title: "Planned features"
description: "Features planned for triplify: more source formats, nested data, formula translation and typed value copies."
permalink: /planned/
nav_order: 7
grapharch:
  subject: urn:triplify:website:page:planned
---

# Planned features

These are plans, not current features.

## Source formats

- **MySQL `mysqldump`** `INSERT` statements.
- **JSON Lines**, for NoSQL and API dumps. This first needs a raw model for
  nested records.
- **Avro and ORC.**
- **Direct JDBC/ODBC table dumps.** Full table scans only, no views.
- **Partitioned datasets.** A directory of Parquet or CSV parts captured as one
  view.

## Modelling

- **Nested values** (lists, structs, maps) as raw structure instead of text.
- **Formula translation.** Compile column formulas into SHACL rules and
  constraints.

## Possible extension

**LDAP directory snapshots (LDIF).** A future reader could stream RFC 2849
content records from local files or S3 and reuse Triplify's checksums, named
graphs, and provenance. Capture each entry's distinguished name and preserve
repeated attributes, empty values, and binary data. Handle folded lines and
base64 encoding. Keep each repeated value separate in the raw RDF.

An initial reader would accept snapshot records and report change records
or external value references as unsupported, with the source and line
number. Live LDAP connections and directory synchronization are separate
capabilities. Validate against synthetic exports from OpenLDAP and Red Hat
Directory Server.

See [RFC 2849](https://www.rfc-editor.org/rfc/rfc2849) for the file format.
