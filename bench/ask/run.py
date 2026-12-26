"""Runs the Ask eval set (cases.yaml) through `savant ask` on the owner's real drive.

    python3 bench/ask/run.py --run lfm-baseline \
        --base-url http://127.0.0.1:1234/v1 --model lfm2.5-24b-a2b-mlx --context 65536

Each case is asked once, one at a time. Results go to bench/runs/ask/<run>/: rows.jsonl (the
answer, its sources, the steps Ask took, seconds, and which evidence it cited) and answers.md to
read. Whether an answer is right is judged against must_say / must_not_say by a person (or a judge
model later); `evidence_cited` is only a hint.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
RUNS = HERE.parent / "runs" / "ask"


def parse_answer(stdout: str) -> tuple[str, list[str], str]:
    """The answer text, its Sources, and the "Answered by" line, from `savant ask`'s output."""
    lines = stdout.strip().splitlines()
    model = next((l for l in reversed(lines) if l.startswith("Answered by")), "")
    text, sources, in_sources = [], [], False
    for line in lines:
        if line.strip() == "Sources:":
            in_sources = True
            continue
        if in_sources and line.startswith("  /"):
            sources.append(line.strip())
            continue
        if line.startswith("Answered by"):
            continue
        in_sources = False
        text.append(line)
    return "\n".join(text).strip(), sources, model


def ask(savant: str, case: dict, args) -> dict:
    cmd = [savant, "ask", case["question"]]
    for vault in case.get("vaults", []):
        cmd += ["--vault", vault]
    if args.base_url:
        cmd += ["--base-url", args.base_url, "--model", args.model, "--context", str(args.context)]
    elif args.model:
        cmd += ["--model", args.model]
    start = time.time()
    try:
        run = subprocess.run(cmd, capture_output=True, text=True, timeout=args.timeout)
        out, err, code = run.stdout, run.stderr, run.returncode
    except subprocess.TimeoutExpired as e:
        out, err, code = (e.stdout or b"").decode() if isinstance(e.stdout, bytes) else (e.stdout or ""), "timed out", -1
    seconds = round(time.time() - start, 1)
    text, sources, model = parse_answer(out)
    steps = [l.strip() for l in err.splitlines() if l.startswith("  ")]
    shown = " ".join([text] + sources)
    cited = [
        {"fact": e["fact"], "cited": any(p in shown or Path(p).name in shown for p in e["any_of"])}
        for e in case.get("evidence", [])
    ]
    return {
        "id": case["id"],
        "kind": case.get("kind"),
        "question": case["question"],
        "answer": text,
        "sources": sources,
        "answered_by": model,
        "steps": steps,
        "seconds": seconds,
        "exit": code,
        "error": err.strip().splitlines()[-1] if code != 0 and err.strip() else None,
        "evidence_cited": cited,
    }


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--run", required=True, help="name of the run folder")
    p.add_argument("--savant", default=os.environ.get("SAVANT_BIN", "savant"))
    p.add_argument("--base-url", help="a Chat Completions service (LM Studio, Ollama)")
    p.add_argument("--model", help="the model (needed with --base-url)")
    p.add_argument("--context", type=int, default=32768, help="the model's loaded context length")
    p.add_argument("--only", help="comma-separated case ids")
    p.add_argument("--timeout", type=int, default=900, help="seconds per case")
    p.add_argument("--cases", default=str(HERE / "cases.yaml"))
    args = p.parse_args()

    cases = yaml.safe_load(open(args.cases))
    if args.only:
        wanted = set(args.only.split(","))
        cases = [c for c in cases if c["id"] in wanted]
    out = RUNS / args.run
    out.mkdir(parents=True, exist_ok=True)
    rows_path, md_path = out / "rows.jsonl", out / "answers.md"
    done = set()
    if rows_path.exists():
        done = {json.loads(l)["id"] for l in rows_path.read_text().splitlines() if l.strip()}
    for case in cases:
        if case["id"] in done:
            continue
        print(f"… {case['id']}", file=sys.stderr, flush=True)
        row = ask(args.savant, case, args)
        with rows_path.open("a") as f:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")
        cited = sum(c["cited"] for c in row["evidence_cited"])
        print(f"  {row['seconds']}s · {len(row['steps'])} steps · evidence cited {cited}/{len(row['evidence_cited'])}"
              + (f" · ERROR {row['error']}" if row["error"] else ""), file=sys.stderr, flush=True)

    rows = [json.loads(l) for l in rows_path.read_text().splitlines() if l.strip()]
    with md_path.open("w") as f:
        f.write(f"# Ask eval run: {args.run}\n\n")
        for r in rows:
            f.write(f"## {r['id']} ({r['kind']})\n\n**Q:** {r['question']}\n\n")
            f.write(f"{r['seconds']}s · {len(r['steps'])} steps · {r['answered_by']}\n\n")
            for s in r["steps"]:
                f.write(f"- {s}\n")
            f.write(f"\n{r['answer'] or '(no answer)'}\n\n")
            if r["sources"]:
                f.write("Sources:\n" + "".join(f"- {s}\n" for s in r["sources"]) + "\n")
            if r["error"]:
                f.write(f"**Error:** {r['error']}\n\n")
    print(f"wrote {rows_path} and {md_path}", file=sys.stderr)


if __name__ == "__main__":
    main()
