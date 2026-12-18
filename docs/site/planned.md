---
title: "Planned features"
description: "Features planned for triplify: more source formats and formula translation."
permalink: /planned/
nav_order: 9
grapharch:
  subject: urn:triplify:website:page:planned
---

# Planned features

These are plans, not current features.

## Source formats

- **JSON Lines**, for NoSQL and API dumps, on the nested value model.
- **Direct JDBC/ODBC table dumps.** Full table scans only, no views.

## Modelling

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
