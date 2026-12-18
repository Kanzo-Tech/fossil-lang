"""Run the RML processors on every mutant `mutate.py` wrote, and say where each defect was seen.

    /tmp/venv/bin/python benches/mutation/mutants/run_rml.py MUTANTS RMLMAPPER_JAR OUT.json [IDS...]

The mapping is GTFS-Madrid-Bench's upstream one (`rdf-bench/workloads/gtfs/upstream.rml.ttl`),
read beside `data/` and without the five predicates whose object is an IRI read whole from a
column, as `rdf-bench/workloads/gtfs/fragment.py --without-reference-iris` makes it. A mutant
applies the same defect:

- `col`: the column renamed in every reference, template and join of the triples maps that
  read the file;
- `dtype`, `edge`, `card`: the shape is the mutant's and the mapping the base, since the shape
  is shared;
- data mutants: the same files, overlaid on the clean data before the processor runs.

Classes: `run` (the processor exited with an error), `validation` (it wrote a graph the
mutant's shape refuses, `validate.py`), `silent` (the graph conforms, so nothing saw it).
"""

import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

import rdflib

HERE = Path(__file__).resolve().parent
DATA = HERE.parent / "gtfs" / "data" / "1"
UPSTREAM = Path(os.environ.get("UPSTREAM_RML", "../rdf-bench/workloads/gtfs/upstream.rml.ttl"))
RML = rdflib.Namespace("http://semweb.mmlab.be/ns/rml#")
RR = rdflib.Namespace("http://www.w3.org/ns/r2rml#")
sys.path.insert(0, str(HERE))
import validate  # noqa: E402


def base_mapping():
    g = rdflib.Graph().parse(UPSTREAM, format="turtle")
    for ls, src in list(g.subject_objects(RML.source)):
        g.set((ls, RML.source, rdflib.Literal("data/1/" + Path(str(src)).name)))
    for tm, pom in list(g.subject_objects(RR.predicateObjectMap)):
        for om in list(g.objects(pom, RR.objectMap)):
            if (om, RML.reference, None) in g and (om, RR.termType, RR.IRI) in g:
                pms = list(g.objects(pom, RR.predicateMap))
                g.remove((tm, RR.predicateObjectMap, pom))
                for node in [pom, om, *pms]:
                    g.remove((node, None, None))
    return g


def rename(g, file, column, to):
    """`column` → `to` in every term map of the triples maps reading `file`."""
    g = rdflib.Graph() + g
    maps = [tm for tm, ls in g.subject_objects(RML.logicalSource)
            if str(g.value(ls, RML.source)).endswith("/" + file)]
    nodes, todo = set(), list(maps)
    while todo:
        n = todo.pop()
        if n in nodes:
            continue
        nodes.add(n)
        for p, o in g.predicate_objects(n):
            if isinstance(o, rdflib.BNode) or (p == RR.parentTriplesMap and False):
                todo.append(o)
            elif p in (RR.subjectMap, RR.predicateObjectMap, RR.objectMap, RR.joinCondition):
                todo.append(o)
    for n in nodes:
        for p, o in list(g.predicate_objects(n)):
            if not isinstance(o, rdflib.Literal):
                continue
            s = str(o)
            new = None
            if p in (RML.reference, RR.child) and s == column:
                new = to
            elif p == RR.template:
                new = re.sub(r"\{" + re.escape(column) + r"\}", "{" + to + "}", s)
            if new is not None and new != s:
                g.remove((n, p, o))
                g.add((n, p, rdflib.Literal(new)))
    # A parent column belongs to the parent map's file.
    for jc in list(g.subjects(RR.parent, None)):
        om = g.value(None, RR.joinCondition, jc)
        parent = g.value(om, RR.parentTriplesMap)
        ls = g.value(parent, RML.logicalSource)
        if str(g.value(ls, RML.source)).endswith("/" + file) and str(g.value(jc, RR.parent)) == column:
            g.set((jc, RR.parent, rdflib.Literal(to)))
    return g


def run_engine(engine, run, jar):
    out = run / f"{engine}.nt"
    if engine == "morph-kgc":
        (run / "morph.ini").write_text(
            "[CONFIGURATION]\noutput_file=" + str(out) + "\noutput_format=N-TRIPLES\n"
            "[DataSource]\nmappings=" + str(run / "mapping.ttl") + "\n", encoding="utf-8")
        cmd = [sys.executable, "-m", "morph_kgc", str(run / "morph.ini")]
    else:
        cmd = ["java", "-Xmx4g", "-jar", str(jar), "-m", str(run / "mapping.ttl"), "-o", str(out),
               "-s", "ntriples"]
    t = time.monotonic()
    try:
        p = subprocess.run(cmd, cwd=run, capture_output=True, text=True, timeout=900)
        code, err = p.returncode, p.stderr + p.stdout
    except subprocess.TimeoutExpired:
        code, err = -1, "timeout"
    return code, err, out, round(time.monotonic() - t, 2)


def first_error(text):
    lines = [l.strip() for l in text.splitlines() if l.strip() and "JAVA_TOOL_OPTIONS" not in l
             and "_JAVA_OPTIONS" not in l]
    errors = [l for l in lines if "warn" not in l.lower() and any(
        w in l.lower() for w in ("error", "exception", "not found", "does not", "invalid",
                                 "missing", "keyerror"))]
    return (errors or lines or [""])[-1][:300]


def main():
    mutants, jar, out = Path(sys.argv[1]), Path(sys.argv[2]).resolve(), Path(sys.argv[3])
    only = set(sys.argv[4:])
    base = base_mapping()
    work = Path("/tmp/rml-mutants-work")
    results = []
    for mu in json.loads((mutants / "mutants.json").read_text()):
        if only and mu["id"] not in only and mu["operator"] not in only:
            continue
        run = work / mu["id"]
        shutil.rmtree(run, ignore_errors=True)
        (run / "data").mkdir(parents=True)
        shutil.copytree(DATA, run / "data" / "1")
        if (mutants / mu["id"] / "overlay").exists():
            shutil.copytree(mutants / mu["id"] / "overlay", run, dirs_exist_ok=True)
        shutil.copy(mutants / mu["id"] / "gtfs.shex", run / "gtfs.shex")
        g = base
        if mu["rml"] and mu["rml"]["op"] == "rename-reference":
            r = mu["rml"]
            g = rename(base, r["file"], r["column"], r["to"])
        (run / "mapping.ttl").write_text(g.serialize(format="turtle"), encoding="utf-8")
        row = {"id": mu["id"], "family": mu["family"], "operator": mu["operator"], "engines": {}}
        for engine in ("morph-kgc", "rmlmapper"):
            code, err, nt, secs = run_engine(engine, run, jar)
            e = {"exit": code, "seconds": secs}
            if code != 0:
                e["seen"], e["diagnostic"] = "run", first_error(err)
            elif not nt.exists() or nt.stat().st_size == 0:
                e["seen"], e["diagnostic"] = "validation", "no triples"
            else:
                conforms, bad = validate.validate(nt, run / "gtfs.shex")
                e["seen"] = "silent" if conforms else "validation"
                if bad:
                    e["violations"] = bad
                w = first_error(err)
                if w:
                    e["stderr"] = w
            row["engines"][engine] = e
        results.append(row)
        print(f"{mu['id']:40} " + "  ".join(f"{k}={v['seen']}" for k, v in row["engines"].items()),
              flush=True)
        shutil.rmtree(run, ignore_errors=True)
    out.write_text(json.dumps(results, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
