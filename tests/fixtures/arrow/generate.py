"""Write the Avro and ORC fixtures for tests/avro.rs, tests/orc.rs and
tests/personal_columns.rs.

Independent writers (fastavro, pyarrow) so the readers are tested against
files triplify did not produce. Regenerate with:

    python -m venv venv && venv/bin/pip install fastavro pyarrow
    venv/bin/python tests/fixtures/arrow/generate.py
"""

import datetime as dt
import decimal
import uuid
from pathlib import Path

import fastavro
import pyarrow as pa
import pyarrow.orc as orc

HERE = Path(__file__).resolve().parent
UTC = dt.timezone.utc
AT = dt.datetime(2025, 11, 18, 0, 0, 0, tzinfo=UTC)
LOCAL = dt.datetime(2025, 11, 18, 9, 30, 0)
DAY = dt.date(2026, 11, 18)
PRICES = [decimal.Decimal("12.50"), decimal.Decimal("-0.05"), decimal.Decimal("1000.00")]


def avro():
    schema = {
        "type": "record",
        "name": "Order",
        "fields": [
            {"name": "id", "type": "long"},
            {"name": "count", "type": "int"},
            {"name": "name", "type": ["null", "string"]},
            {"name": "price", "type": {"type": "bytes", "logicalType": "decimal", "precision": 10, "scale": 2}},
            {"name": "ratio", "type": "double"},
            {"name": "score", "type": "float"},
            {"name": "active", "type": "boolean"},
            {"name": "day", "type": {"type": "int", "logicalType": "date"}},
            {"name": "at_ms", "type": {"type": "long", "logicalType": "timestamp-millis"}},
            {"name": "at_us", "type": {"type": "long", "logicalType": "timestamp-micros"}},
            {"name": "local_at", "type": {"type": "long", "logicalType": "local-timestamp-micros"}},
            {"name": "tod", "type": {"type": "int", "logicalType": "time-millis"}},
            {"name": "blob", "type": "bytes"},
            {"name": "digest", "type": {"type": "fixed", "name": "Digest", "size": 2}},
            {"name": "colour", "type": {"type": "enum", "name": "Colour", "symbols": ["RED", "GREEN"]}},
            {"name": "ref", "type": {"type": "string", "logicalType": "uuid"}},
            {"name": "tags", "type": {"type": "array", "items": "string"}},
            {"name": "address", "type": {"type": "record", "name": "Address", "fields": [{"name": "city", "type": "string"}]}},
            {"name": "either", "type": ["null", "long", "string"]},
        ],
    }
    rows = [
        {
            "id": i + 1, "count": 10 * (i + 1),
            "name": ["00123", None, "Bob"][i], "price": PRICES[i],
            "ratio": [0.5, 1.0, 2.25][i], "score": 0.5, "active": i != 1,
            "day": DAY, "at_ms": AT, "at_us": AT, "local_at": LOCAL,
            "tod": dt.time(9, 30, 15), "blob": b"\x00\xff", "digest": b"\xca\xfe",
            "colour": ["RED", "GREEN", "RED"][i],
            "ref": str(uuid.UUID("0190b0a4-7c3e-7000-8000-000000000001")),
            "tags": ["a", "b"], "address": {"city": "Ghent"},
            "either": [7, "x", None][i],
        }
        for i in range(3)
    ]
    with open(HERE / "orders.avro", "wb") as out:
        fastavro.writer(out, fastavro.parse_schema(schema), rows, codec="deflate")


def orc_file():
    table = pa.table({
        "id": pa.array([1, 2, 3], pa.int64()),
        "count": pa.array([10, 20, 30], pa.int32()),
        "small": pa.array([1, -2, 3], pa.int8()),
        "name": pa.array(["00123", None, "Bob"], pa.string()),
        "price": pa.array(PRICES, pa.decimal128(10, 2)),
        "ratio": pa.array([0.5, 1.0, 2.25], pa.float64()),
        "score": pa.array([0.5] * 3, pa.float32()),
        "active": pa.array([True, False, True]),
        "day": pa.array([DAY] * 3, pa.date32()),
        "local_at": pa.array([LOCAL] * 3, pa.timestamp("ns")),
        "at": pa.array([AT] * 3, pa.timestamp("ns", tz="UTC")),
        "blob": pa.array([b"\x00\xff"] * 3, pa.binary()),
        "tags": pa.array([["a", "b"]] * 3, pa.list_(pa.string())),
        "address": pa.array([{"city": "Ghent"}] * 3, pa.struct([("city", pa.string())])),
    })
    orc.write_table(table, HERE / "orders.orc", compression="zstd")


# Published example and test numbers only: the IBAN registry's examples, card
# networks' test numbers, and void social security numbers.
PEOPLE = {
    "id": [1, 2, 3, 4],
    "email": ["ada@example.org", "bob@example.org", None, "eve@example.org"],
    "iban": ["NL91ABNA0417164300", "GB29NWBK60161331926819", "DE89370400440532013000", None],
    "card": [4111111111111111, 5555555555554444, 378282246310005, None],
    "ssn": ["219-09-9999", "078-05-1120", "123-45-6789", None],
}


def people_avro():
    kinds = {"id": "long", "card": "long"}
    schema = {
        "type": "record",
        "name": "Person",
        "fields": [{"name": n, "type": ["null", kinds.get(n, "string")]} for n in PEOPLE],
    }
    rows = [dict(zip(PEOPLE, row)) for row in zip(*PEOPLE.values())]
    with open(HERE / "people.avro", "wb") as out:
        fastavro.writer(out, fastavro.parse_schema(schema), rows, codec="deflate")


def people_orc():
    orc.write_table(pa.table(PEOPLE), HERE / "people.orc", compression="zstd")


if __name__ == "__main__":
    avro()
    orc_file()
    people_avro()
    people_orc()
