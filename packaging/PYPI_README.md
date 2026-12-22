# Triplify

Turn every CSV, TSV, XLSX, XLS, ODS and Parquet file under a directory into raw RDF,
using the EKGF Raw Data Ontology. Each source gets its own named graph, with
DCAT, PROV, checksum and git provenance, and no local path unless
`--record-paths` asks for it. There is no mapping step. The package
installs the `triplify` command.

Every column also gets an exact profile: value and null counts, distinct values
and the most frequent one, an inferred datatype with its evidence, extremes,
mean, standard deviation and quartiles. All profiles share one memory budget,
detected from the machine or container (`--profile-memory` sets it), and
`--no-profile` turns them off. See
[Column profiles](https://ekgf.org/triplify/usage/#column-profiles).

```sh
uv tool install triplify
triplify ./dumps -o raw.nq.gz
```

Or run it once in an isolated environment:

```sh
uvx triplify ./dumps -o raw.nt.gz
```

Or install in an activated Python virtual environment:

```sh
python -m pip install triplify
```

The wheel contains the native executable, so it needs no Python dependencies
and downloads nothing at runtime. Wheels are built for Linux (glibc 2.28+) and
Windows on x86-64 and ARM64, and for macOS 11+ on Apple silicon. On an Intel
Mac, build from source: see the repository.

See the [repository](https://github.com/EKGF/triplify) for the output model
and the IRI scheme.
