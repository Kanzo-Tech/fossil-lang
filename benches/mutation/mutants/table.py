"""The evaluation's table: per operator, where each system saw the defects.

    python3 benches/mutation/mutants/table.py MUTANTS FOSSIL.json RML.json [OUT.tex]

Only mutants `MUTANTS/mutants.json` lists are counted, so a run over an older generation
contributes the mutants the current one still has. Prints a text table, and with OUT.tex
writes it as a LaTeX tabular.
"""

import collections
import json
import sys
from pathlib import Path

ORDER = ["col", "dtype", "edge", "card", "empty", "dup", "type"]
WHAT = {
    "col": "a column renamed",
    "dtype": "a datatype changed in the shape",
    "edge": "an edge pointed at another shape",
    "card": "an optional field made required",
    "empty": "an empty cell in a required field's column",
    "dup": "a second value of a single-valued field",
    "type": "a value not of its column's type",
}


def main():
    listed = {m["id"]: m for m in json.loads((Path(sys.argv[1]) / "mutants.json").read_text())}
    fossil = {r["id"]: r for r in json.loads(Path(sys.argv[2]).read_text()) if r["id"] in listed}
    rml = {r["id"]: r for r in json.loads(Path(sys.argv[3]).read_text()) if r["id"] in listed}
    rows = []
    totals = collections.Counter()
    for op in ORDER:
        ids = [i for i, m in listed.items() if m["operator"] == op and i in fossil and i in rml]
        f = collections.Counter(fossil[i]["seen"] for i in ids)
        mk = collections.Counter(rml[i]["engines"]["morph-kgc"]["seen"] for i in ids)
        rm = collections.Counter(rml[i]["engines"]["rmlmapper"]["seen"] for i in ids)
        row = {
            "op": op, "n": len(ids),
            "f_compile": f["compile"], "f_read": f["read"],
            "f_bad": f["written, does not conform"], "f_ok": f["written, conforms"],
            "m_run": mk["run"], "m_val": mk["validation"], "m_silent": mk["silent"],
            "r_run": rm["run"], "r_val": rm["validation"], "r_silent": rm["silent"],
        }
        rows.append(row)
        totals.update({k: v for k, v in row.items() if k != "op"})
    head = (f"{'operator':8} {'n':>4} | {'fossil: compile':>15} {'read':>5} {'graph':>6} | "
            f"{'morph: run':>10} {'valid.':>6} {'silent':>6} | {'rmlmapper: run':>14} "
            f"{'valid.':>6} {'silent':>6}")
    print(head)
    print("-" * len(head))
    for r in rows + [{"op": "total", **totals}]:
        print(f"{r['op']:8} {r['n']:>4} | {r['f_compile']:>15} {r['f_read']:>5} "
              f"{r['f_bad'] + r['f_ok']:>6} | {r['m_run']:>10} {r['m_val']:>6} {r['m_silent']:>6} | "
              f"{r['r_run']:>14} {r['r_val']:>6} {r['r_silent']:>6}")
    if len(sys.argv) > 4:
        lines = [r"\begin{tabular}{@{}lr|rrr|rrr|rrr@{}}", r"\toprule",
                 r" & & \multicolumn{3}{c|}{fossil} & \multicolumn{3}{c|}{Morph-KGC} & "
                 r"\multicolumn{3}{c}{RMLMapper}\\",
                 r"mutant & $n$ & compile & read & graph & run & valid. & silent & run & valid. "
                 r"& silent\\", r"\midrule"]
        for r in rows + [{"op": "total", **totals}]:
            if r["op"] == "total":
                lines.append(r"\midrule")
            name = WHAT.get(r["op"], "total")
            lines.append(f"{name} & {r['n']} & {r['f_compile']} & {r['f_read']} & "
                         f"{r['f_bad'] + r['f_ok']} & {r['m_run']} & {r['m_val']} & {r['m_silent']} & "
                         f"{r['r_run']} & {r['r_val']} & {r['r_silent']}\\\\")
        lines += [r"\bottomrule", r"\end{tabular}"]
        Path(sys.argv[4]).write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
