# Triplify

[![CI](https://github.com/EKGF/triplify/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/EKGF/triplify/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/triplify)](https://crates.io/crates/triplify)
[![PyPI](https://img.shields.io/pypi/v/triplify)](https://pypi.org/project/triplify/)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

Turn CSV files and spreadsheets into RDF, preserving their original structure and values.

Capture your source data without defining a mapping first. Use SPARQL and SHACL
afterward to transform, connect and validate it.

```sh
triplify ./dumps -o raw.nq.gz
```

Triplify walks the given files, directories and S3 prefixes, honouring `.gitignore`, and
captures every CSV, TSV, spreadsheet, Parquet, Avro, ORC, JSON, JSON Lines, XML, `pg_dump` and `mysqldump` table it can read as RDF (see
[Input formats](https://ekgf.org/triplify/formats/)), following the
[EKGF Raw Data Ontology](https://ekgf.org/ekg-ontologies/spec/main/ekg-raw/index.html).
Each source gets its own named graph, with a DCAT distribution, an SPDX SHA-256
checksum, its Git origin and a PROV activity for the run. No local path is
written unless `--record-paths` asks for it, since output gets shared and paths
name users, clients and folders.

Every column also gets an exact profile: value and null counts, distinct values
and the most frequent one, an inferred datatype with its evidence, extremes,
mean, standard deviation and quartiles. All profiles share one memory budget,
detected from the machine or container (`--profile-memory` sets it), and
`--no-profile` turns them off. See
[Column profiles](https://ekgf.org/triplify/usage/#column-profiles).

Columns that look like e-mail addresses, IBANs, payment card numbers or US
social security numbers are reported as warnings, never with a value. Other
personal data is not detected. See
[Personal data](https://ekgf.org/triplify/usage/#personal-data).

**Documentation: <https://ekgf.org/triplify/>**

- [Install](https://ekgf.org/triplify/install/)
- [Usage](https://ekgf.org/triplify/usage/)
- [Output model](https://ekgf.org/triplify/output-model/)
- [Why capture first](https://ekgf.org/triplify/why/)
- [Contributing](https://ekgf.org/triplify/contributing/)

The website is built by [GraphArch](https://github.com/EKGF/grapharch) from
`docs/site/` and `docs/site/grapharch.ttl`.

## Install

Install the native executable with uv:

```sh
uv tool install triplify
```

Run once with `uvx triplify --help`, or install in an activated Python
virtual environment with `python -m pip install triplify`.

See [Install](https://ekgf.org/triplify/install/) for pipx, Homebrew, standalone downloads, Cargo,
npm, supported platforms and version pinning.

## Embedded metadata

Rust applications that only capture CSV or TSV metadata can disable the
dependency's default features and use `triplify::metadata::DelimitedSource`.
It yields structured quads without requiring the standalone pipeline's
spreadsheet, Parquet, Git, or S3 dependencies.

## License

MIT
