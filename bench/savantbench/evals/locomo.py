"""LoCoMo (Maharana et al., ACL 2024): 10 long chats between two people, ~2,000 questions.

Data: snap-research/locomo (CC BY-NC 4.0: evaluation only). Each conversation becomes a WhatsApp
chat in its own drive. Scored the way Mem0, Zep and most published numbers do: Mem0's answer prompt
and its gpt-4o-mini CORRECT/WRONG judge (the "J" score), skipping category 5 (adversarial, no gold
answer). The paper's own token F1 is reported too.
"""

from __future__ import annotations

import json
import re
import string
import urllib.request
from collections import Counter
from datetime import datetime, timedelta
from pathlib import Path

from .. import llm
from ..drives import DRIVES, two_person_chat
from ..third_party import mem0_prompts

DATA = Path(__file__).resolve().parents[2] / "data" / "locomo" / "locomo10.json"
URL = "https://raw.githubusercontent.com/snap-research/locomo/main/data/locomo10.json"
CATEGORIES = {1: "multi-hop", 2: "temporal", 3: "open-domain", 4: "single-hop", 5: "adversarial"}

ANSWER_MODEL = "gpt-4o-mini"
JUDGE_MODEL = mem0_prompts.JUDGE_MODEL
BUDGET = 8000


def _load() -> list:
    if not DATA.exists():
        DATA.parent.mkdir(parents=True, exist_ok=True)
        urllib.request.urlretrieve(URL, DATA)
    return json.loads(DATA.read_text("utf-8"))


def _messages(conversation: dict) -> list:
    out = []
    n = 1
    while f"session_{n}" in conversation:
        start = datetime.strptime(conversation[f"session_{n}_date_time"].strip(), "%I:%M %p on %d %B, %Y")
        for i, turn in enumerate(conversation[f"session_{n}"]):
            text = turn.get("text", "")
            if turn.get("blip_caption"):
                text += f" [shares a photo: {turn['blip_caption']}]"
            out.append({"at": start + timedelta(minutes=i), "speaker": turn["speaker"], "text": text})
        n += 1
    return out


def items(args) -> list:
    out = []
    for sample in _load():
        drive = DRIVES / "locomo" / sample["sample_id"]
        for index, qa in enumerate(sample["qa"]):
            category = int(qa["category"])
            if category == 5 and not args.include_adversarial:
                continue
            gold = str(qa.get("answer", qa.get("adversarial_answer", "")))
            out.append({"id": f"{sample['sample_id']}__{index}", "category": CATEGORIES[category],
                        "question": qa["question"], "gold": gold, "as_of": None, "drive": drive,
                        "_sample": sample})
    return out


def build(item) -> Path:
    conversation = item["_sample"]["conversation"]
    return two_person_chat(item["drive"], conversation["speaker_b"], _messages(conversation))


def answer_prompt(item, context: str, args) -> str:
    return mem0_prompts.ANSWER_PROMPT.replace("{{memories}}", context).replace("{{question}}", item["question"])


def _normalize(text: str) -> list:
    text = text.lower()
    text = "".join(c for c in text if c not in set(string.punctuation))
    text = re.sub(r"\b(a|an|the|and)\b", " ", text)
    return text.split()


def f1(prediction: str, gold: str) -> float:
    p, g = _normalize(prediction), _normalize(gold)
    common = sum((Counter(p) & Counter(g)).values())
    if not p or not g or common == 0:
        return 0.0
    precision, recall = common / len(p), common / len(g)
    return 2 * precision * recall / (precision + recall)


def judge(item, answer: str, args) -> tuple:
    prompt = mem0_prompts.ACCURACY_PROMPT.format(question=item["question"], gold_answer=item["gold"],
                                                 generated_answer=answer)
    reply = llm.complete(prompt, args.judge_model, args.via, json_object=args.via != "codex")
    label = str(llm.parse_json(reply).get("label", "")).upper()
    if not label:
        label = "CORRECT" if "CORRECT" in reply.upper() and "WRONG" not in reply.upper() else "WRONG"
    return (1.0 if label == "CORRECT" else 0.0), {"judge_reply": reply.strip()[:300], "f1": f1(answer, item["gold"])}
