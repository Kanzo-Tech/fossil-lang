"""Validate a graph against a GTFS shape: every subject of a class against the shape of that
class, with rudof (`pyrudof`). Answers (conforms, the first violations)."""

import re
from pathlib import Path


def validate(nt, shex):
    import pyrudof

    shapes = re.findall(r"^gtfs:(\w+) \{", Path(shex).read_text(encoding="utf-8"), re.M)
    rudof = pyrudof.Rudof(pyrudof.RudofConfig())
    rudof.read_data(str(nt), format=pyrudof.RDFFormat.NTriples)
    rudof.read_shex(str(shex))
    rudof.read_shapemap(",".join(
        f"{{FOCUS <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://vocab.gtfs.org/terms#{s}>}}"
        f"@<http://vocab.gtfs.org/terms#{s}>" for s in shapes))
    report = rudof.validate_shex()
    bad = [f"{v.node} @ {v.shape}: {str(v.details)[:200]}" for v in report.violations][:3]
    return report.conforms, bad
