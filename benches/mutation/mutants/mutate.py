"""Mutants of the GTFS-Madrid-Bench mapping, for the evaluation by mutation.

    python3 benches/mutation/mutants/mutate.py OUT

writes OUT/base/ and OUT/<id>/ for every mutant: `gtfs.fossil`, `gtfs.shex`, and, for a data
mutant, `overlay/data/1/<FILE>.csv`, the file that replaces the clean one after the program was
compiled. OUT/mutants.json lists them: id, family, operator, what it changes, and the edit to
make to the RML mapping for the same defect.

The base is `benches/mutation/gtfs/gtfs.fossil` over `benches/mutation/gtfs/gtfs.shex` with each field the data always
writes made required ([1,1]): the published shape makes every value optional, and a shape that
requires nothing has no minimum to break. Everything is deterministic: same input, same mutants.

Families (the evaluation plan's table):

- program: `col` renames a column a value reads; `dtype` changes a datatype the shape gives a
  field; `edge` points an edge of the shape at another shape; `card` makes an optional field
  required (a mutant whose data still conforms is equivalent, and is counted apart).
- data, on a plan compiled on the clean data: `empty` blanks one cell of a column a required
  field reads; `dup` adds a row naming an existing vertex with another value of a single-valued
  field; `type` writes `abc` into a cell of a column read as a number or a date.

The RML-side edits are named here and applied by `rml.py`.
"""

import csv
import io
import json
import re
import shutil
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
GTFS = HERE.parent / "gtfs"
DATA = GTFS / "data" / "1"


def program_parts(text):
    """Sources (binding → CSV path), constructors (type → params), and mappings, each with its
    name, type, identity arguments, relation and fields (name → value text)."""
    sources = dict(re.findall(r'^(\w+)\s*:= io\.csv\("([^"]+)"\)', text, re.M))
    constructors = {t: [p.split(":")[0].strip() for p in ps.split(",")]
                    for t, ps in re.findall(r"^(\w+)\(([^)]*)\) := \"", text, re.M)}
    mappings = []
    for m in re.finditer(r"^(\w+) : (\w+)\(([^)]*)\) from (.+)\n((?:    .+\n?)*)", text, re.M):
        fields = dict(re.findall(r"^    (\w+)\s*= (.+)$", m.group(5), re.M))
        mappings.append({"name": m.group(1), "type": m.group(2), "identity": m.group(3),
                         "relation": m.group(4).strip(), "fields": fields})
    return sources, constructors, mappings


def columns(value):
    return re.findall(r"\b([A-Z]\w*Row)\.(\w+)\b", value)


def read_csv(path):
    with open(path, newline="", encoding="utf-8") as f:
        rows = list(csv.reader(f))
    return rows[0], rows[1:]


def write_csv(path, header, rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    buf = io.StringIO()
    w = csv.writer(buf, lineterminator="\n")
    w.writerow(header)
    w.writerows(rows)
    path.write_text(buf.getvalue(), encoding="utf-8")


SHAPE_LINE = re.compile(r"^(  )(\S+)(\s+)(.+?)(\s*)( [?*+]| \{[^}]*\})?( ;)?$")


def shape_fields(shex):
    """(shape local name, field local name) → (line index, value text, bound)."""
    out, shape = {}, None
    for i, line in enumerate(shex.splitlines()):
        m = re.match(r"^gtfs:(\w+) \{", line)
        if m:
            shape = m.group(1)
            continue
        m = re.match(r"^  (\S+)\s+(.+?)(?:\s+([?*+]))?\s*;?\s*$", line)
        if shape and m and not line.startswith("  rdf:type"):
            local = m.group(1).split(":")[-1]
            out[(shape, local)] = (i, m.group(2).strip(), m.group(3) or "")
        if line.startswith("}"):
            shape = None
    return out


def set_bound(shex, index, bound):
    lines = shex.splitlines()
    line = lines[index]
    semi = line.rstrip().endswith(";")
    body = line.rstrip().rstrip(";").rstrip()
    body = re.sub(r"\s+[?*+]$", "", body)
    lines[index] = body + (f" {bound}" if bound else "") + (" ;" if semi else "")
    return "\n".join(lines) + "\n"


def set_value(shex, index, old, new):
    lines = shex.splitlines()
    assert lines[index].count(old) == 1, (lines[index], old)
    lines[index] = lines[index].replace(old, new)
    return "\n".join(lines) + "\n"


def main():
    out = Path(sys.argv[1])
    program = (GTFS / "gtfs.fossil").read_text(encoding="utf-8")
    shex = (GTFS / "gtfs.shex").read_text(encoding="utf-8")
    sources, constructors, mappings = program_parts(program)
    files = {b: GTFS / p for b, p in sources.items()}
    tables = {b: read_csv(p) for b, p in files.items()}

    def empties(binding, column):
        header, rows = tables[binding]
        i = header.index(column)
        return sum(1 for r in rows if r[i] == "")

    # Which mappings write each field of each type, and from which columns.
    writers = {}
    for m in mappings:
        for f, v in m["fields"].items():
            writers.setdefault((m["type"], f), []).append((m, v))
    sf = shape_fields(shex)

    # The base: a field every mapping of its type writes, from columns with no empty cell, is
    # required.
    base_shex = shex
    required = []
    for (shape, field), (idx, value, bound) in sorted(sf.items()):
        ms = [m for m in mappings if m["type"] == shape]
        ws = writers.get((shape, field), [])
        if bound != "?" or not ms or len(ws) != len(ms):
            continue
        if all(empties(b, c) == 0 for _, v in ws for b, c in columns(v)):
            base_shex = set_bound(base_shex, idx, "")
            required.append((shape, field))
    sf = shape_fields(base_shex)

    shutil.rmtree(out, ignore_errors=True)
    mutants = []

    def emit(mid, family, operator, what, fossil=None, shape=None, overlay=None, rml=None):
        d = out / mid
        d.mkdir(parents=True)
        (d / "gtfs.fossil").write_text(fossil or program, encoding="utf-8")
        (d / "gtfs.shex").write_text(shape or base_shex, encoding="utf-8")
        if overlay:
            for name, (header, rows) in overlay.items():
                write_csv(d / "overlay" / "data" / "1" / name, header, rows)
        mutants.append({"id": mid, "family": family, "operator": operator, "what": what,
                        "rml": rml})

    emit("base", "base", "base", "the base mapping")

    # program/col: rename each column a field or an identity reads, once per (mapping, column).
    for m in mappings:
        seen = set()
        reads = [(f, v) for f, v in m["fields"].items()] + [("@identity", m["identity"])]
        for f, v in reads:
            for b, c in columns(v):
                if (b, c) in seen:
                    continue
                seen.add((b, c))
                block_old = f"{m['name']} : "
                start = program.index(block_old)
                end = program.find("\n\n", start)
                end = len(program) if end < 0 else end
                block = program[start:end]
                new_block = re.sub(rf"\b{b}\.{c}\b", f"{b}.{c}_x", block)
                emit(f"col-{m['name']}-{c}", "program", "col",
                     f"`{b}.{c}` renamed `{c}_x` in `{m['name']}`",
                     fossil=program[:start] + new_block + program[end:],
                     rml={"op": "rename-reference", "file": Path(sources[b]).name,
                          "column": c, "to": f"{c}_x"})

    # program/dtype: change each literal datatype the shape gives a written field.
    swap = {"xsd:string": "xsd:integer", "xsd:integer": "xsd:date", "xsd:double": "xsd:boolean",
            "xsd:date": "xsd:integer", "xsd:boolean": "xsd:double"}
    for (shape, field), (idx, value, bound) in sorted(sf.items()):
        if value in swap and (shape, field) in writers:
            emit(f"dtype-{shape}-{field}", "program", "dtype",
                 f"`{shape}.{field}`: {value} → {swap[value]}",
                 shape=set_value(base_shex, idx, value, swap[value]),
                 rml={"op": "datatype", "shape": shape, "field": field, "to": swap[value]})

    # program/edge: point each edge of the shape at another shape.
    shapes = sorted({s for s, _ in sf})
    for (shape, field), (idx, value, bound) in sorted(sf.items()):
        targets = re.findall(r"@gtfs:(\w+)", value)
        if len(targets) != 1 or (shape, field) not in writers:
            continue
        other = next(s for s in shapes if s != targets[0] and s != shape)
        emit(f"edge-{shape}-{field}", "program", "edge",
             f"`{shape}.{field}` points at {other}, not {targets[0]}",
             shape=set_value(base_shex, idx, f"@gtfs:{targets[0]}", f"@gtfs:{other}"),
             rml={"op": "parent", "shape": shape, "field": field, "to": other})

    # program/card: make each optional written field required.
    for (shape, field), (idx, value, bound) in sorted(sf.items()):
        if bound == "?" and (shape, field) in writers:
            ws = writers[(shape, field)]
            holds = all(empties(b, c) == 0 for _, v in ws for b, c in columns(v)) and \
                len(ws) == len([m for m in mappings if m["type"] == shape])
            emit(f"card-{shape}-{field}", "program", "card",
                 f"`{shape}.{field}` made required" + (" (the data holds it)" if holds else ""),
                 shape=set_bound(base_shex, idx, ""),
                 rml={"op": "none", "equivalent": holds})

    # data/empty, data/dup, data/type: one cell, one row, on the plan compiled on clean data.
    def numeric(binding, column):
        header, rows = tables[binding]
        i = header.index(column)
        vals = [r[i] for r in rows if r[i] != ""]
        return vals and all(re.fullmatch(r"-?\d+(\.\d+)?", v) for v in vals)

    done = set()
    for shape, field in required:
        for m, v in writers[(shape, field)]:
            for b, c in columns(v):
                if (b, c) in done:
                    continue
                done.add((b, c))
                header, rows = tables[b]
                i = header.index(c)
                k = len(rows) // 2
                name = files[b].name
                blank = [list(r) for r in rows]
                blank[k][i] = ""
                emit(f"empty-{b}-{c}", "data", "empty",
                     f"row {k + 1} of {name} has no `{c}`, which `{shape}.{field}` requires",
                     overlay={name: (header, blank)}, rml={"op": "none"})
                # dup: the same identity, another value of a single-valued field.
                ident = [cc for _, cc in columns(m["identity"])]
                if c not in ident and m["relation"] == b:
                    dup = [list(r) for r in rows]
                    extra = list(rows[k])
                    extra[i] = (extra[i] + "9") if extra[i] else "9"
                    dup.append(extra)
                    emit(f"dup-{b}-{c}", "data", "dup",
                         f"a second row of {name} names row {k + 1}'s vertex with another `{c}`",
                         overlay={name: (header, dup)}, rml={"op": "none"})
                typed = sf[(shape, field)][1] in ("xsd:integer", "xsd:double", "xsd:date",
                                                  "xsd:boolean")
                if typed and numeric(b, c):
                    bad = [list(r) for r in rows]
                    bad[k][i] = "abc"
                    emit(f"type-{b}-{c}", "data", "type",
                         f"row {k + 1} of {name} has `abc` in `{c}`, which `{shape}.{field}` reads as a "
                     f"{sf[(shape, field)][1]}",
                         overlay={name: (header, bad)}, rml={"op": "none"})

    (out / "mutants.json").write_text(json.dumps(mutants, indent=1) + "\n", encoding="utf-8")
    fam = {}
    for mu in mutants:
        fam[mu["operator"]] = fam.get(mu["operator"], 0) + 1
    print(f"{len(mutants)} mutants: {fam}; {len(required)} fields required in the base")


if __name__ == "__main__":
    main()
