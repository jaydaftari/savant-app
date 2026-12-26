"""BEAM (Tavakoli et al., ICLR 2026): long user–assistant chats of 100K, 500K, 1M and 10M tokens.

Data: Mohammadta/BEAM and Mohammadta/BEAM-10M on Hugging Face (CC BY-SA 4.0). Each conversation's
sessions become ChatGPT conversations in one drive. Questions are asked at the end of the
conversation, knowledge updates as of the day of the update BEAM cites (past.dev's convention).

--hints (default) uses ExaBase's published answer prompt, which names the question type and passes
some of the dataset's annotations: the protocol behind the published leaderboard (past.dev, Smart
Jelly). --no-hints answers with the same prompt minus that guidance, as a real user would ask.
Scoring follows past.dev's scoring.py: rubric items 0 / 0.5 / 1, event ordering by Kendall tau-b.
"""

from __future__ import annotations

import ast
import json
import math
import re
import urllib.request
from datetime import datetime, timedelta, timezone
from pathlib import Path

from .. import llm
from ..drives import DRIVES, assistant_chats
from ..third_party import exabase_prompts

DATA = Path(__file__).resolve().parents[2] / "data" / "beam"
PARQUET = {"100k": "Mohammadta/BEAM/parquet/default/100K/0.parquet",
           "500k": "Mohammadta/BEAM/parquet/default/500K/0.parquet",
           "1m": "Mohammadta/BEAM/parquet/default/1M/0.parquet",
           "10m": "Mohammadta/BEAM-10M/parquet/default/10M/0.parquet"}
CATEGORIES = ["abstention", "contradiction_resolution", "event_ordering", "information_extraction",
              "instruction_following", "knowledge_update", "multi_session_reasoning",
              "preference_following", "summarization", "temporal_reasoning"]
DATE_FORMATS = ("%B-%d-%Y", "%B %d, %Y", "%B %d %Y", "%Y-%m-%d")

ANSWER_MODEL = "gpt-5.6-luna"
JUDGE_MODEL = "gpt-5.6-luna"
BUDGET = 8000


def _rows(split: str):
    import pandas as pd

    path = DATA / f"{split}.parquet"
    if not path.exists():
        DATA.mkdir(parents=True, exist_ok=True)
        print(f"downloading BEAM {split}…", flush=True)
        urllib.request.urlretrieve(f"https://huggingface.co/api/datasets/{PARQUET[split]}", path)
    return pd.read_parquet(path)


def _day(value):
    text = re.sub(r"(?<=\d)(?:st|nd|rd|th)\b", "", str(value or "").strip())
    for pattern in DATE_FORMATS if text else ():
        try:
            return datetime.strptime(text, pattern).replace(hour=12)
        except ValueError:
            continue
    return None


def _questions(row) -> dict:
    value = row["probing_questions"]
    try:
        return json.loads(value)
    except Exception:
        return ast.literal_eval(value)


def _is_list(value) -> bool:
    return value is not None and hasattr(value, "__len__") and not isinstance(value, (str, bytes, dict))


def _plan_sessions(row, cid, title):
    """The 10M split: chat items map plan names to batches of turn groups, and each turn carries its own date.
    A new session starts whenever the date changes; an undated turn keeps the previous date (or the first one
    found later in the conversation)."""
    plans = []
    for item in row["chat"]:
        for name, batches in dict(item).items():
            if _is_list(batches):
                number = re.search(r"(\d+)$", str(name))
                plans.append((int(number.group(1)) if number else len(plans), batches))
    turns_in_order = []
    for plan, batches in sorted(plans, key=lambda x: x[0]):
        for b, batch in enumerate(batches):
            batch = dict(batch)
            for group in batch.get("turns", []):
                for t in (group if _is_list(group) else [group]):
                    turns_in_order.append((plan, b, dict(t)))
    first_day = next((d for d in (_day(t.get("time_anchor")) for _, _, t in turns_in_order) if d), datetime(2024, 1, 1, 12))
    sessions, turn_days, current, day = [], {}, None, first_day
    for plan, b, t in turns_in_order:
        new_day = _day(t.get("time_anchor")) or day
        if current is None or new_day != day or current["key"] != (plan, b):
            day = new_day
            current = {"id": f"{cid}-p{plan}-b{b}-{len(sessions)}", "title": f"{title} (plan {plan}, part {b + 1})",
                       "start": day, "turns": [], "key": (plan, b)}
            sessions.append(current)
        current["turns"].append(t)
        if t.get("id") is not None:
            turn_days[str(t["id"])] = max(day, turn_days.get(str(t["id"]), day))
    for s in sessions:
        s.pop("key", None)
    return sessions, turn_days


def _sessions(row):
    cid = str(row["conversation_id"])
    title = str((row["conversation_seed"] or {}).get("title") or f"Conversation {cid}")
    if len(row["chat"]) and isinstance(row["chat"][0], dict):
        return _plan_sessions(row, cid, title)
    sessions, turn_days, previous = [], {}, None
    for s, session in enumerate(row["chat"]):
        session = list(session)
        anchor = next((t.get("time_anchor") for t in session if t.get("time_anchor")), None)
        day = _day(anchor) or (previous + timedelta(hours=1) if previous else None)
        previous = day
        for t in session:
            if t.get("id") is not None:
                turn_days[str(t["id"])] = day
        sessions.append({"id": f"{cid}-s{s}", "title": title if s == 0 else f"{title} (part {s + 1})",
                         "start": day, "turns": session})
    return sessions, turn_days


def _annotations(category, item) -> dict:
    result = {}
    rubric = item.get("rubric")
    if rubric:
        result["rubric"] = rubric if isinstance(rubric, list) else [str(rubric)]
    extra = {"abstention": ["why_unanswerable"],
             "instruction_following": ["instruction_being_tested", "compliance_indicators"],
             "preference_following": ["preference_being_tested", "compliance_indicators"],
             "temporal_reasoning": ["time_points", "calculation_required"],
             "event_ordering": ["ordering_tested"]}.get(category, [])
    for field in extra:
        result[field] = item.get(field, [] if field in ("compliance_indicators", "time_points", "ordering_tested") else "")
    return result


def _gold(item) -> str:
    for field in ["ideal_response", "answer", "expected_answer", "expected", "gold_answer", "reference",
                  "ideal_answer", "ideal_summary", "expected_compliance"]:
        if item.get(field):
            return str(item[field])
    return ""


def items(args) -> list:
    split = (args.split or "100k").lower()
    out = []
    df = _rows(split)
    for _, row in df.iterrows():
        cid = str(row["conversation_id"])
        sessions, turn_days = _sessions(row)
        end = max(s["start"] for s in sessions)
        drive = DRIVES / f"beam-{split}" / cid
        for category in CATEGORIES:
            for index, item in enumerate(_questions(row).get(category, [])):
                if not item.get("question"):
                    continue
                as_of = end
                if category == "knowledge_update" and isinstance(item.get("source_chat_ids"), dict):
                    ids = item["source_chat_ids"].get("updated_info") or []
                    ids = ids if isinstance(ids, list) else [ids]
                    days = [turn_days[str(i)] for i in ids if str(i) in turn_days and turn_days[str(i)]]
                    as_of = max(days) if days else end
                out.append({"id": f"{cid}__{category}__{index}", "category": category, "question": item["question"],
                            "gold": _gold(item), "as_of": as_of.strftime("%Y-%m-%d"), "drive": drive,
                            "annotations": _annotations(category, item), "_item": item, "_sessions": sessions})
    return out


def build(item) -> Path:
    return assistant_chats(item["drive"], item["_sessions"])


def answer_prompt(item, context: str, args) -> str:
    if args.hints:
        return exabase_prompts.answer_prompt(item["question"], context, item["category"], item["annotations"])
    return exabase_prompts.answer_prompt(item["question"], context, "", {})


# --- Scoring (past.dev's scoring.py) ---------------------------------------------------------------

def _list_items(text: str) -> list:
    out = []
    for line in text.strip().splitlines():
        item = re.sub(r"^\s*(?:\d+[.)]\s*|[-*]\s*)", "", line).strip()
        if item:
            out.append(item)
    return out


def _tau_b(x, y) -> float:
    concordant = discordant = ties_x = ties_y = 0
    n = len(x)
    for i in range(n):
        for j in range(i + 1, n):
            dx, dy = x[i] - x[j], y[i] - y[j]
            ties_x += dx == 0
            ties_y += dy == 0
            if dx and dy:
                concordant += (dx > 0) == (dy > 0)
                discordant += (dx > 0) != (dy > 0)
    pairs = n * (n - 1) / 2
    denominator = math.sqrt((pairs - ties_x) * (pairs - ties_y))
    return float("nan") if denominator == 0 else (concordant - discordant) / denominator


def _ordering_score(reference, answer_order) -> float:
    topics = list(dict.fromkeys(reference + answer_order))
    missing = len(topics) + 1

    def ranks(order):
        position = {t: i + 1 for i, t in enumerate(order)}
        return [position.get(t, missing) for t in topics]

    tau = _tau_b(ranks(reference), ranks(answer_order))
    return 0.0 if math.isnan(tau) else (tau + 1) / 2


def judge(item, answer: str, args) -> tuple:
    if item["category"] == "event_ordering":
        reference = item["annotations"].get("ordering_tested") or _list_items(item["gold"])
        answer_items = _list_items(answer)
        if not reference or not answer_items:
            return 0.0, {"method": "event_ordering", "reference": reference, "answer": answer_items}
        matched, renamed = set(), []
        for a in answer_items:
            match = None
            for index, topic in enumerate(reference):
                if index in matched:
                    continue
                reply = llm.complete(exabase_prompts.equivalence_prompt(topic, a), args.judge_model, args.via,
                                     json_schema=exabase_prompts.EQUIVALENCE_SCHEMA)
                if str(llm.parse_json(reply).get("answer", "")).strip().upper().startswith("YES"):
                    match = index
                    break
            renamed.append(a if match is None else reference[match])
            if match is not None:
                matched.add(match)
        return _ordering_score(reference, renamed), {"method": "event_ordering", "reference": reference, "answer": renamed}

    rubric = item["annotations"].get("rubric") or ([f"LLM response should contain: {item['gold']}"] if item["gold"] else [])
    if not rubric:
        return 0.0, {"method": "rubric", "note": "no rubric"}
    verdicts = []
    for r in rubric:
        reply = llm.complete(exabase_prompts.rubric_item_prompt(item["question"], answer, r), args.judge_model,
                             args.via, json_schema=exabase_prompts.RUBRIC_SCHEMA)
        raw = float(llm.parse_json(reply).get("score", 0) or 0)
        verdicts.append({"rubricItem": r, "rawScore": raw,
                         "score": 1.0 if raw >= 0.75 else 0.5 if raw >= 0.25 else 0.0})
    return sum(v["score"] for v in verdicts) / len(verdicts), {"method": "rubric", "items": verdicts}
