"""LongMemEval (Wu et al., ICLR 2025): 500 questions, each over its own history of ~50 chat sessions.

Data: xiaowu0162/longmemeval-cleaned on Hugging Face (MIT). Split "s" (~115K tokens per question)
or "m" (~1.5M). Each question gets its own drive. Answers use the paper's step-by-step reader
prompt; the judge is the official gpt-4o-2024-08-06 yes/no check, per question type.
"""

from __future__ import annotations

import json
import urllib.request
from datetime import datetime
from pathlib import Path

from .. import llm
from ..drives import DRIVES, assistant_chats
from ..third_party import lme_prompts

DATA = Path(__file__).resolve().parents[2] / "data" / "longmemeval"
FILES = {"s": "longmemeval_s_cleaned.json", "m": "longmemeval_m_cleaned.json", "oracle": "longmemeval_oracle.json"}
URL = "https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned/resolve/main/{}"

ANSWER_MODEL = "gpt-4o"
JUDGE_MODEL = lme_prompts.JUDGE_MODEL
BUDGET = 8000


def _date(text: str) -> datetime:
    return datetime.strptime(text.strip(), "%Y/%m/%d (%a) %H:%M")


def _load(split: str) -> list:
    path = DATA / FILES[split]
    if not path.exists():
        DATA.mkdir(parents=True, exist_ok=True)
        print(f"downloading {FILES[split]}…", flush=True)
        urllib.request.urlretrieve(URL.format(FILES[split]), path)
    return json.loads(path.read_text("utf-8"))


def _stream(path: Path):
    """The entries of a top-level JSON list, one at a time (the M split is 2.7 GB)."""
    decoder = json.JSONDecoder()
    with path.open(encoding="utf-8") as f:
        buf = f.read(1 << 20)
        i = buf.index("[") + 1
        while True:
            while True:
                while i < len(buf) and buf[i] in " \r\n\t,":
                    i += 1
                if i < len(buf):
                    break
                more = f.read(1 << 24)
                if not more:
                    return
                buf, i = buf[i:] + more, 0
            if buf[i] == "]":
                return
            while True:
                try:
                    entry, end = decoder.raw_decode(buf, i)
                    break
                except json.JSONDecodeError:
                    more = f.read(1 << 24)
                    if not more:
                        raise
                    buf, i = buf[i:] + more, 0
            yield entry
            buf, i = buf[end:], 0


def items(args) -> list:
    split = args.split or "s"
    if split == "m":  # too big to hold: build each drive while streaming, keep only the question
        path = DATA / FILES["m"]
        if not path.exists():
            urllib.request.urlretrieve(URL.format(FILES["m"]), path)
        out = []
        for n, entry in enumerate(_stream(path), 1):
            item = _item(entry, split)
            build({**item, "_entry": entry})
            out.append(item)
            if n % 50 == 0:
                print(f"  {n} LongMemEval-M histories ready", flush=True)
        return out
    out = []
    for entry in _load(split):
        qid = entry["question_id"]
        drive = DRIVES / f"longmemeval-{split}" / qid
        out.append({
            "id": qid,
            "category": entry["question_type"] + ("/abstention" if qid.endswith("_abs") else ""),
            "question": entry["question"],
            "gold": str(entry["answer"]),
            "as_of": _date(entry["question_date"]).strftime("%Y-%m-%d"),
            "question_date": entry["question_date"],
            "drive": drive,
            "_entry": entry,
        })
    return out


def _item(entry, split) -> dict:
    qid = entry["question_id"]
    return {"id": qid, "category": entry["question_type"] + ("/abstention" if qid.endswith("_abs") else ""),
            "question": entry["question"], "gold": str(entry["answer"]),
            "as_of": _date(entry["question_date"]).strftime("%Y-%m-%d"), "question_date": entry["question_date"],
            "drive": DRIVES / f"longmemeval-{split}" / qid}


def build(item) -> Path:
    if "_entry" not in item:
        return item["drive"]
    entry = item["_entry"]
    sessions = []
    for sid, date, turns in zip(entry["haystack_session_ids"], entry["haystack_dates"], entry["haystack_sessions"]):
        first = next((t["content"] for t in turns if t.get("role") == "user" and t.get("content")), "Chat")
        title = " ".join(first.split()[:8])[:60] or "Chat"
        sessions.append({"id": sid, "title": title, "start": _date(date), "turns": turns})
    return assistant_chats(item["drive"], sessions)


def answer_prompt(item, context: str, args) -> str:
    return lme_prompts.READER_PROMPT.format(context, item["question_date"], item["question"])


def judge(item, answer: str, args) -> tuple:
    task = item["category"].split("/")[0]
    prompt = lme_prompts.get_anscheck_prompt(task, item["question"], item["gold"], answer,
                                             abstention=item["id"].endswith("_abs"))
    reply = llm.complete(prompt, args.judge_model, args.via, max_tokens=10)
    label = "yes" in reply.lower()
    return (1.0 if label else 0.0), {"judge_reply": reply.strip()}
