#!/usr/bin/env python3
"""Search check for the Ask eval set: no model, same result every run.

For each case with evidence, runs `savant recall` with the question as typed (what Ask's first
search sees) and reports where each evidence item's best file ranks among the distinct files
recall returned. An item counts as found at k when one of its files is among the first k files.

    python3 bench/ask/search.py --savant BIN [--label NAME] [--only id,id]

Writes bench/runs/ask-search/<label>.json and prints a table.
"""

import argparse
import json
import subprocess
import sys
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
KS = (5, 10, 30)


def files_in_order(result):
    seen, files = set(), []
    for p in result["passages"]:
        if p.get("context"):
            continue
        if p["path"] not in seen:
            seen.add(p["path"])
            files.append(p["path"])
    return files


def run_case(savant, case):
    vaults = case.get("vaults") or [""]
    files = []
    for vault in vaults:
        out = subprocess.run(
            [savant, "recall", "--json", "--limit", "200", "--max-tokens", "400000",
             case["question"], f"/{vault}" if vault else "/"],
            capture_output=True, text=True, timeout=600,
        )
        if out.returncode != 0:
            raise SystemExit(f"{case['id']}: recall failed: {out.stderr.strip()}")
        files += [f for f in files_in_order(json.loads(out.stdout)) if f not in files]
    items = []
    for ev in case.get("evidence") or []:
        ranks = [files.index(f) + 1 for f in ev["any_of"] if f in files]
        items.append({"fact": ev["fact"], "rank": min(ranks) if ranks else None})
    return {"id": case["id"], "files": len(files), "items": items}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--savant", required=True)
    ap.add_argument("--label", default="run")
    ap.add_argument("--only")
    args = ap.parse_args()
    cases = yaml.safe_load((HERE / "cases.yaml").read_text())
    only = set(args.only.split(",")) if args.only else None
    rows = [run_case(args.savant, c) for c in cases
            if c.get("evidence") and (not only or c["id"] in only)]

    out = ROOT / "bench" / "runs" / "ask-search"
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{args.label}.json").write_text(json.dumps(rows, indent=1))

    total = sum(len(r["items"]) for r in rows)
    print(f"{'case':32} {'items':>5} " + " ".join(f"{'@'+str(k):>5}" for k in KS) + "  ranks")
    for r in rows:
        ranks = [i["rank"] for i in r["items"]]
        hits = [sum(1 for x in ranks if x and x <= k) for k in KS]
        shown = ",".join(str(x) if x else "-" for x in ranks)
        print(f"{r['id']:32} {len(ranks):>5} " + " ".join(f"{h:>5}" for h in hits) + f"  {shown}")
    sums = [sum(1 for r in rows for i in r["items"] if i["rank"] and i["rank"] <= k) for k in KS]
    print(f"{'all (' + args.label + ')':32} {total:>5} " + " ".join(f"{s:>5}" for s in sums))


if __name__ == "__main__":
    sys.exit(main())
