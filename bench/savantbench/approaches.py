"""How Savant finds the evidence for a question. Each approach returns the context the answer model reads.

- recall: one `savant recall` call (ranked, dated passages within a token budget). The approach to beat.
- grep:   one `savant grep` for the question's words, first 100 lines in file order (Savant before recall).
- full:   every file in the drive, cut at the budget (the "whole history in the prompt" baseline).
- ask:    no context: `savant ask` searches and answers on its own (agentic; its own model and prompt).

Add a new approach here (embeddings, notes…) and every benchmark can score it the same way.
"""

from __future__ import annotations

import json
import re
import time
from pathlib import Path

from .drives import savant

STOPWORDS = set("""a about after again all also am an and any are as at be been before but by can could did do
does doing for from get got had has have he her here him his how i if in into is it its just me my no not of on
or our out over said she should so some than that the their them then there these they this those to up us was
we were what when where which while who whom why will with would you your""".split())


def recall(drive: Path, question: str, as_of: str | None, budget: int) -> dict:
    args = ["recall", question, "--max-tokens", str(budget), "--json"]
    if as_of:
        args += ["--before", as_of]
    start = time.time()
    run = savant(drive, *args)
    seconds = time.time() - start
    if run.returncode != 0:
        raise RuntimeError(f"recall failed: {run.stderr[-300:]}")
    result = json.loads(run.stdout)
    blocks = []
    for p in result["passages"]:
        head = " · ".join(x for x in [p.get("date") or "", p.get("sender") or ""] if x)
        blocks.append(f"[{head}]\n{p['text']}")
    return {"context": "\n\n".join(blocks), "search_seconds": seconds, "passages": len(result["passages"])}


def grep(drive: Path, question: str, as_of: str | None, budget: int) -> dict:
    words = [w for w in re.findall(r"[A-Za-z0-9][A-Za-z0-9'-]+", question.lower()) if w not in STOPWORDS]
    if not words:
        return {"context": "", "search_seconds": 0.0, "passages": 0}
    args = ["grep", "-e", "-i", "|".join(re.escape(w) for w in dict.fromkeys(words)), "--max", "100", "--json"]
    if as_of:
        args += ["--before", as_of]
    start = time.time()
    run = savant(drive, *args)
    seconds = time.time() - start
    lines = []
    try:
        result = json.loads(run.stdout)
        for m in result.get("matches", []):
            lines.append(f"{m.get('path', '')}:{m.get('line', '')}: {m.get('text', '')}")
    except json.JSONDecodeError:
        lines = run.stdout.splitlines()
    context = "\n".join(lines)[: budget * 4]
    return {"context": context, "search_seconds": seconds, "passages": len(lines)}


def full(drive: Path, question: str, as_of: str | None, budget: int) -> dict:
    files = sorted(p for p in drive.rglob("*.md") if ".savant" not in p.parts)
    text = "\n\n".join(p.read_text("utf-8", errors="replace") for p in files)
    return {"context": text[-budget * 4:], "search_seconds": 0.0, "passages": len(files)}


def ask(drive: Path, question: str, model: str) -> dict:
    marker = drive / ".bench-ask"
    if not marker.exists():  # Ask answers with the ChatGPT plan (reads its sign-in from the keychain)
        savant(drive, "ai", "use", "chatgpt")
        marker.write_text("chatgpt")
    start = time.time()
    run = savant(drive, "ask", "--model", model, question, timeout=900)
    if run.returncode != 0:
        raise RuntimeError(f"ask failed: {run.stderr[-300:]}")
    answer = re.split(r"(?im)^\s*\**sources?\**\s*:", run.stdout, maxsplit=1)[0].strip()
    return {"answer": answer, "search_seconds": time.time() - start}


CONTEXT_APPROACHES = {"recall": recall, "grep": grep, "full": full}
ALL = [*CONTEXT_APPROACHES, "ask"]
