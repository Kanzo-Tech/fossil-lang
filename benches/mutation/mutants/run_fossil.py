"""Run fossil on every mutant `mutate.py` wrote, and say where each defect was seen.

    python3 benches/mutation/mutants/run_fossil.py MUTANTS RUNNER OUT.json

RUNNER is `benches/mutation/runner/run.rs` built (see its header). Each mutant runs in a fresh copy of the
clean data: compiled there, then, for a data mutant, run on the overlay. Classes:

- `compile`: refused by its types, before reading a row (exit 2);
- `read`: refused on reading the sources, with the error naming the field or the column (exit 3);
- `written`: a graph, validated by `validate.py` against the mutant's shape (conforms or not).
"""

import json
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
DATA = HERE.parent / "gtfs" / "data" / "1"
sys.path.insert(0, str(HERE))
import validate  # noqa: E402


def main():
    mutants, runner, out = Path(sys.argv[1]), Path(sys.argv[2]).resolve(), Path(sys.argv[3])
    only = set(sys.argv[4:])
    work = Path("/tmp/fossil-mutants-work")
    listed = json.loads((mutants / "mutants.json").read_text())
    results = []
    for mu in listed:
        if only and mu["id"] not in only and mu["operator"] not in only:
            continue
        run = work / mu["id"]
        shutil.rmtree(run, ignore_errors=True)
        (run / "data").mkdir(parents=True)
        shutil.copytree(DATA, run / "data" / "1")
        for f in ("gtfs.fossil", "gtfs.shex"):
            shutil.copy(mutants / mu["id"] / f, run / f)
        cmd = [str(runner), str(run / "gtfs.fossil")]
        if (mutants / mu["id"] / "overlay").exists():
            cmd.append(str(mutants / mu["id"] / "overlay"))
        t = time.monotonic()
        p = subprocess.run(cmd, capture_output=True, text=True)
        row = {**mu, "exit": p.returncode, "seconds": round(time.monotonic() - t, 2)}
        if p.returncode == 2:
            row["seen"] = "compile"
            row["diagnostic"] = p.stderr.strip()[:400]
        elif p.returncode == 3:
            row["seen"] = "read"
            row["diagnostic"] = p.stderr.strip()[:400]
        elif p.returncode == 0:
            nt = run / "out.nt"
            nt.write_text(p.stdout, encoding="utf-8")
            conforms, bad = validate.validate(nt, run / "gtfs.shex")
            row["triples"] = p.stdout.count("\n")
            row["seen"] = "written, conforms" if conforms else "written, does not conform"
            if bad:
                row["violations"] = bad
        else:
            row["seen"] = "crash"
            row["diagnostic"] = p.stderr.strip()[-400:]
        results.append(row)
        print(f"{mu['id']:40} {row['seen']:26} {row.get('diagnostic', '')[:100]}", flush=True)
        shutil.rmtree(run, ignore_errors=True)
    out.write_text(json.dumps(results, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
