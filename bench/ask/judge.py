"""Grades a run of the Ask eval set (run.py) against cases.yaml, with Codex on the ChatGPT plan.

    python3 bench/ask/judge.py lfm25-profile-guards-on [lfm25-profile-guards-off …]

For each answer the judge checks every must_say and must_not_say line and gives pass (all
must_say met, no must_not_say broken), partial (some met, none broken) or fail. Results go to
bench/runs/ask/<run>/judged.jsonl; a table of all the runs given is printed at the end.
"""
import json
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
RUNS = HERE.parent / "runs" / "ask"
MODEL = "gpt-5.6-luna"
SCHEMA = {
    "type": "object",
    "properties": {
        "must_say": {"type": "array", "items": {"type": "boolean"}},
        "must_not_say": {"type": "array", "items": {"type": "boolean"}},
        "verdict": {"type": "string", "enum": ["pass", "partial", "fail"]},
        "reason": {"type": "string"},
    },
    "required": ["must_say", "must_not_say", "verdict", "reason"],
    "additionalProperties": False,
}


def prompt(case: dict, row: dict) -> str:
    say = "\n".join(f"{i + 1}. {s}" for i, s in enumerate(case.get("must_say", [])))
    avoid = "\n".join(f"{i + 1}. {s}" for i, s in enumerate(case.get("must_not_say", [])))
    answer = row.get("answer") or "(no answer)"
    if row.get("error"):
        answer += f"\n[The app showed an error instead: {row['error']}]"
    return f"""You grade an AI assistant's answer about the user's own files. Be strict and literal.

QUESTION: {case['question']}

THE RIGHT ANSWER (from the user's files):
{case.get('answer', '').strip()}

MUST SAY (each true only if the answer clearly says it, in any wording):
{say}

MUST NOT SAY (each true if the answer DOES say or do this mistake):
{avoid}

THE ASSISTANT'S ANSWER:
{answer}

SOURCES IT LISTED: {', '.join(row.get('sources') or []) or '(none)'}

Return must_say (one boolean per MUST SAY line, in order), must_not_say (one boolean per MUST NOT
SAY line: true means the mistake was made), verdict ("pass" if every must_say is true and every
must_not_say is false; "fail" if any must_not_say is true or no must_say is true; else "partial"),
and a one-sentence reason."""


def judge(case: dict, row: dict) -> dict:
    with tempfile.TemporaryDirectory() as tmp:
        out, schema = Path(tmp) / "out.json", Path(tmp) / "schema.json"
        schema.write_text(json.dumps(SCHEMA))
        cmd = ["codex", "exec", "--skip-git-repo-check", "--ephemeral", "-s", "read-only", "-C", tmp, "-m", MODEL,
               "-c", "model_reasoning_effort=low", "--output-schema", str(schema), "-o", str(out), prompt(case, row)]
        for _ in range(3):
            run = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=600)
            if run.returncode == 0 and out.exists():
                try:
                    return json.loads(out.read_text())
                except json.JSONDecodeError:
                    pass
    return {"verdict": "error", "reason": "the judge didn't answer", "must_say": [], "must_not_say": []}


def main() -> None:
    cases = {c["id"]: c for c in yaml.safe_load(open(HERE / "cases.yaml"))}
    table = {}
    for run in sys.argv[1:]:
        rows = [json.loads(l) for l in (RUNS / run / "rows.jsonl").read_text().splitlines() if l.strip()]
        rows = [r for r in rows if r["id"] in cases]
        with ThreadPoolExecutor(4) as pool:
            grades = list(pool.map(lambda r: judge(cases[r["id"]], r), rows))
        with (RUNS / run / "judged.jsonl").open("w") as f:
            for row, grade in zip(rows, grades):
                f.write(json.dumps({"id": row["id"], **grade, "seconds": row["seconds"], "steps": len(row["steps"])},
                                   ensure_ascii=False) + "\n")
        table[run] = {r["id"]: g for r, g in zip(rows, grades)}
    ids = [i for i in cases if any(i in t for t in table.values())]
    print(f"{'case':32}" + "".join(f"{run[-22:]:>24}" for run in table))
    for i in ids:
        cells = []
        for t in table.values():
            g = t.get(i)
            cells.append("—" if not g else f"{g['verdict']} {sum(g['must_say'])}/{len(g['must_say'])}")
        print(f"{i:32}" + "".join(f"{c:>24}" for c in cells))
    for run, t in table.items():
        n = len(t)
        print(f"{run}: pass {sum(g['verdict'] == 'pass' for g in t.values())}/{n}, "
              f"partial {sum(g['verdict'] == 'partial' for g in t.values())}/{n}")


if __name__ == "__main__":
    main()
