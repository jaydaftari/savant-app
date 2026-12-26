#!/usr/bin/env python3
"""Score a Savant search approach on a public memory benchmark.

    python3 bench/bench.py longmemeval --approach recall --limit 20
    python3 bench/bench.py locomo --approach grep
    python3 bench/bench.py beam --split 100k --no-hints
    python3 bench/bench.py longmemeval --answer-model gpt-4o --judge-model gpt-4o-2024-08-06 --workers 8

Every run writes bench/runs/<benchmark>/<run>/rows.jsonl (one line per question: the context size,
answer, verdict and score) and summary.json. Running the same command again resumes: questions
already scored are skipped, failed ones are tried again. See bench/README.md.
"""

from __future__ import annotations

import argparse
import importlib
import json
import random
import statistics
import sys
import threading
import time
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from savantbench import approaches, llm  # noqa: E402
from savantbench.drives import SAVANT  # noqa: E402

BENCHMARKS = ["longmemeval", "locomo", "beam"]
RUNS = Path(__file__).resolve().parent / "runs"


def parse_args():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("benchmark", choices=BENCHMARKS)
    p.add_argument("--split", help="longmemeval: s | m | oracle (default s); beam: 100k | 500k | 1m (default 100k)")
    p.add_argument("--approach", default="recall", choices=approaches.ALL)
    p.add_argument("--answer-model", help="default: the model the published results used")
    p.add_argument("--judge-model", help="default: the benchmark's official judge")
    p.add_argument("--ask-model", default="gpt-5.6-luna", help="model for --approach ask (Savant's own setting)")
    p.add_argument("--llm", default="auto", choices=["auto", "openai", "openrouter", "codex"])
    p.add_argument("--budget", type=int, help="tokens of evidence per question (default 8000)")
    p.add_argument("--limit", type=int, help="only the first N questions (after --sample)")
    p.add_argument("--sample", type=int, help="a random N questions (seed 7), spread across the benchmark")
    p.add_argument("--category", help="only questions of this category")
    p.add_argument("--workers", type=int, default=8)
    p.add_argument("--run", help="name of the run folder (default: approach and models)")
    p.add_argument("--no-hints", dest="hints", action="store_false", help="beam: answer without ExaBase's hints")
    p.add_argument("--include-adversarial", action="store_true", help="locomo: also score category 5")
    p.add_argument("--build-only", action="store_true", help="build the drives and stop (no model calls)")
    return p.parse_args()


def main():
    args = parse_args()
    bench = importlib.import_module(f"savantbench.evals.{args.benchmark}")
    args.answer_model = args.answer_model or bench.ANSWER_MODEL
    args.judge_model = args.judge_model or bench.JUDGE_MODEL
    args.budget = args.budget or bench.BUDGET
    args.via = "none" if args.build_only else llm.backend(args.llm)

    items = bench.items(args)
    if args.category:
        items = [i for i in items if i["category"].startswith(args.category)]
    if args.sample:
        items = sorted(random.Random(7).sample(items, min(args.sample, len(items))), key=lambda i: i["id"])
    if args.limit:
        items = items[: args.limit]

    split = f"-{args.split.lower()}" if args.split else ""
    hints = "" if args.benchmark != "beam" else ("-hints" if args.hints else "-nohints")
    name = args.run or f"{args.approach}-{args.answer_model if args.approach != 'ask' else 'ask-' + args.ask_model}{hints}"
    out = RUNS / f"{args.benchmark}{split}" / name
    out.mkdir(parents=True, exist_ok=True)
    rows_file = out / "rows.jsonl"
    done = {}
    if rows_file.exists():
        for line in rows_file.read_text("utf-8").splitlines():
            row = json.loads(line)
            if not row.get("error"):
                done[row["id"]] = row
    todo = [i for i in items if i["id"] not in done]
    print(f"{args.benchmark}{split}: {len(items)} questions ({len(done)} already scored), approach {args.approach}, "
          f"answer {args.answer_model if args.approach != 'ask' else 'Savant Ask/' + args.ask_model}, "
          f"judge {args.judge_model}, via {args.via}{' (provisional)' if args.via == 'codex' else ''}", flush=True)

    # Drives first, one per conversation, built once and kept.
    drives = {}
    for item in todo:
        drives.setdefault(item["drive"], item)
    started = time.time()
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(bench.build, drives.values()))
    if drives:
        print(f"{len(drives)} drives ready in {time.time() - started:.0f}s", flush=True)
    if args.build_only:
        return

    lock = threading.Lock()

    def one(item):
        row = {"id": item["id"], "category": item["category"], "question": item["question"], "gold": item["gold"]}
        try:
            if args.approach == "ask":
                found = approaches.ask(item["drive"], item["question"], args.ask_model)
                answer = found["answer"]
            else:
                found = approaches.CONTEXT_APPROACHES[args.approach](item["drive"], item["question"], item["as_of"],
                                                                     args.budget)
                answer = llm.complete(bench.answer_prompt(item, found["context"], args), args.answer_model, args.via)
                row["context_chars"] = len(found["context"])
                row["passages"] = found.get("passages")
            row["search_seconds"] = round(found["search_seconds"], 3)
            row["answer"] = answer.strip()
            row["score"], row["verdict"] = bench.judge(item, answer, args)
        except llm.AccountError:
            raise
        except Exception as error:  # recorded, retried on the next run
            row["error"] = str(error)[:500]
        with lock:
            with rows_file.open("a", encoding="utf-8") as f:
                f.write(json.dumps(row) + "\n")
        return row

    finished = 0
    with ThreadPoolExecutor(args.workers) as pool:
        futures = [pool.submit(one, item) for item in todo]
        for future in as_completed(futures):
            row = future.result()
            finished += 1
            if not row.get("error"):
                done[row["id"]] = row
            status = f"error: {row['error'][:80]}" if row.get("error") else f"score {row['score']:.2f}"
            print(f"[{finished}/{len(todo)}] {row['id']} {status}", flush=True)

    scored = [done[i["id"]] for i in items if i["id"] in done]
    by_category = defaultdict(list)
    for row in scored:
        by_category[row["category"]].append(row["score"])
    searches = [r["search_seconds"] for r in scored if "search_seconds" in r]
    summary = {
        "benchmark": args.benchmark + split, "approach": args.approach, "questions": len(items),
        "scored": len(scored), "failed": len(items) - len(scored),
        "overall": round(100 * sum(r["score"] for r in scored) / len(scored), 2) if scored else None,
        "categories": {c: {"questions": len(s), "score": round(100 * sum(s) / len(s), 2)}
                       for c, s in sorted(by_category.items())},
        "category_average": round(100 * statistics.mean(sum(s) / len(s) for s in by_category.values()), 2)
        if by_category else None,
        "median_search_seconds": round(statistics.median(searches), 3) if searches else None,
        "answer_model": args.answer_model if args.approach != "ask" else f"savant-ask/{args.ask_model}",
        "judge_model": args.judge_model, "via": args.via, "provisional": args.via == "codex",
        "budget_tokens": args.budget, "hints": args.hints if args.benchmark == "beam" else None,
        "savant": SAVANT, "tokens_this_session": dict(llm.usage), "finished_at": datetime.now().isoformat(),
    }
    if args.benchmark == "locomo":
        f1s = [r["verdict"].get("f1", 0) for r in scored]
        summary["f1"] = round(100 * sum(f1s) / len(f1s), 2) if f1s else None
    (out / "summary.json").write_text(json.dumps(summary, indent=1), "utf-8")
    print(json.dumps({k: summary[k] for k in ("benchmark", "approach", "scored", "failed", "overall",
                                              "category_average", "median_search_seconds")}, indent=1))
    for c, v in summary["categories"].items():
        print(f"  {c:40s} {v['score']:6.2f}  (n={v['questions']})")
    print(f"saved to {out}")


if __name__ == "__main__":
    main()
