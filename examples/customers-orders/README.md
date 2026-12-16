# Customers and orders: mapping raw output with SHACL rules

Two CSV files, `dump/customers.csv` and `dump/orders.csv`, captured by
triplify and mapped to a small target model with
[SHACL-AF rules](https://www.w3.org/TR/shacl-af/#rules) run by
[pyshacl-turbo](https://pypi.org/project/pyshacl-turbo/).

```sh
uv tool install pyshacl-turbo   # once; or prefix the commands with `uvx`

triplify dump -o raw.nt         # N-Triples: one graph, so the rules see both files
pyshacl-turbo -s mapping.shacl.ttl -a --rules -f nt -o mapped.nt raw.nt
pyshacl-turbo -s mapping.shacl.ttl -a mapped.nt
```

- `--rules` runs the rules and writes the data graph with the triples they
  add: `mapped.nt` is the raw capture plus the customers and orders.
- The second command validates. It prints the report and exits 1 if a shape
  fails, such as an order for an unknown customer.
- `-a` enables SHACL Advanced Features, which `sh:SPARQLRule` needs.

`mapping.shacl.ttl` holds two rules and one check:

1. **Customer.** Each row of `customers.csv` becomes an `ex:Customer`, minted
   from its `id` (`https://example.org/customer/C1`), with its name, email,
   `active` as a boolean and `since` as a date.
2. **Order.** Each row of `orders.csv` becomes an `ex:Order` with its number,
   amount (`xsd:decimal`), time (`xsd:dateTime`) and `ex:placedBy` its
   customer. Both IRIs come from the same key, so the foreign key needs no
   join.
3. **Check.** `map:OrderShape` requires every order to be placed by exactly
   one known `ex:Customer`. An order for an unknown customer fails the run.

What the rules rely on in triplify's output:

- rows are found by file: `$this raw:isRowInView/raw:isViewIn/raw:fileName "orders.csv"`;
- cells by column header: `raw:forColumn/rdfs:label "amount"`;
- keys and names from the captured text, `raw:literalValue`;
- typed values from [`raw:suggestedValue`](https://ekgf.github.io/triplify/output-model/#suggested-values),
  so `2026-12-01 09:30:00` arrives as `"2026-12-01T09:30:00"^^xsd:dateTime`;
- an empty field is no value, so optional columns use `OPTIONAL`.

Every mapped resource is `prov:wasDerivedFrom` its raw row.

Give each cell its own variable. With one shared variable, every `OPTIONAL`
after the first can only match the cell the first one bound, and columns
silently go missing.
