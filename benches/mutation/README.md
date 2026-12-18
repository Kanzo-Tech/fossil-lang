# Evaluation by mutation

The paper's mutation evaluation, kept beside the compiler it measures. Paths below are from
this directory; `../../` is the fossil-lang workspace.

Where a defect in a mapping or in its data is seen, and by which system. The defects are
generated, not chosen. They are run on fossil, and on the same mapping in RML run by Morph-KGC
and by RMLMapper, with every graph validated against the shape.

## What is here

- `gtfs/gtfs.fossil` — GTFS-Madrid-Bench's mapping in the core. It was ported from
  `rdf-bench/workloads/gtfs/gtfs.fossil`, which predates constructors. Two templates there are
  not injective (`{trip_id}-{start_time}` and three like it): nothing an IRI escapes separates
  their holes, and fossil refuses them. They separate with `/` here.
- `gtfs/gtfs.shex` — the published shape, every value optional. `mutate.py` makes required each
  field the data always writes; that hardened shape is the base.
- `gtfs/data/1/` — the scale-1 generation kept in `rdf-bench/workloads/gtfs/data/1`
  (GTFS-Madrid-Bench, `oeg-upm/gtfs-bench`). `SHAPES.csv` is cut to its first 20 points per
  shape (58,540 points become 640). Without that cut, the upstream RML mapping's join of SHAPES
  with itself gives 107 million pairs, which RMLMapper does not finish.
- `mutants/mutate.py` — the generator: the base and one directory per mutant.
- `mutants/run_fossil.py` — runs fossil through `runner/run.rs`. The runner compiles on the
  clean data, then runs the plan on the mutant's data.
- `mutants/run_rml.py` — runs Morph-KGC 2.10.0 and RMLMapper 8.1.0 on the upstream mapping
  (`rdf-bench/workloads/gtfs/upstream.rml.ttl` (its path is `$UPSTREAM_RML`)), read as `fragment.py --without-reference-iris`
  reads it.
- `mutants/validate.py` — validates a graph with rudof (`pyrudof`): every subject of a class
  against that class's shape.
- `mutants/table.py` — the table.

## Running it

```
python3 mutants/mutate.py /tmp/mut
# the runner: copy runner/run.rs to ../../crates/fossil-sql/examples/run.rs, then
#   cargo build --release -p fossil-sql --example run
python3 -m venv /tmp/venv && /tmp/venv/bin/pip install pyrudof morph-kgc==2.10.0 rdflib
/tmp/venv/bin/python mutants/run_fossil.py /tmp/mut target/release/examples/run fossil.json
/tmp/venv/bin/python mutants/run_rml.py /tmp/mut rmlmapper-8.1.0-r380-all.jar rml.json
python3 mutants/table.py /tmp/mut fossil.json rml.json table.tex
```

## What it does NOT show

- **How often such defects occur.** The operators are systematic over the mapping, so every
  column, datatype, edge and required field has its mutant. The counts say where a class of
  defect is seen, not how common it is.
- **Defects the shape does not state.** A value of the wrong form in a column read as text
  (`abc` where a phone number goes) is no defect against this shape, and no mutant writes one.
  The same holds for `abc` in a column that only a template reads.
- **A second mapping.** This is one workload.
