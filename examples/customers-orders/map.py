# /// script
# requires-python = ">=3.11"
# dependencies = ["pyshacl-turbo"]
# ///
"""Run mapping.shacl.ttl over triplify output and print the mapped graph.

    triplify dump -o raw.nt          # N-Triples: one graph, the rules see all of it
    uv run map.py raw.nt

pyshacl-turbo serves `import pyshacl`. The rules add the mapped triples to the
data graph in place; this prints only those (subjects under
https://example.org/) and the validation result of the shapes that check them.
"""

import sys

from pyshacl import validate
from rdflib import Graph

TARGET = "https://example.org/"


def main(raw: str) -> int:
    data = Graph().parse(raw, format="nt")
    rules = Graph().parse("mapping.shacl.ttl", format="turtle")
    conforms, _, report = validate(data, shacl_graph=rules, advanced=True, inplace=True)
    mapped = Graph()
    mapped.bind("ex", "https://example.org/ontology#")
    mapped.bind("prov", "http://www.w3.org/ns/prov#")
    for triple in data:
        if str(triple[0]).startswith(TARGET):
            mapped.add(triple)
    print(mapped.serialize(format="turtle"))
    if not conforms:
        print(report, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: uv run map.py RAW.nt")
    sys.exit(main(sys.argv[1]))
