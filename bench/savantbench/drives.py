"""Benchmark conversations as Savant drives, filled the way a user's data arrives: through `savant import`.

AI-assistant chats (BEAM, LongMemEval) become a ChatGPT export, one conversation per session. Chats
between two people (LoCoMo) become an Android WhatsApp export. Each drive lives under
bench/data/drives/<eval>/<id> and is built once; delete it to rebuild.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from datetime import datetime, timedelta
from pathlib import Path

BENCH = Path(__file__).resolve().parent.parent
DRIVES = BENCH / "data" / "drives"
SAVANT = os.environ.get("SAVANT_BIN", str(BENCH.parent / "target" / "release" / "savant"))


def savant(drive: Path, *args: str, timeout: int = 600) -> subprocess.CompletedProcess:
    return subprocess.run([SAVANT, "--drive", str(drive), *args], capture_output=True, text=True, timeout=timeout)


def ready(drive: Path) -> bool:
    return (drive / ".bench-ready").exists()


def _fresh(drive: Path) -> None:
    if drive.exists():
        shutil.rmtree(drive)
    drive.parent.mkdir(parents=True, exist_ok=True)
    run = savant(drive, "init")
    if run.returncode != 0:
        raise RuntimeError(f"savant init failed: {run.stderr[-300:]}")


def _finish(drive: Path, run: subprocess.CompletedProcess, export: Path) -> Path:
    if run.returncode != 0:
        raise RuntimeError(f"savant import failed for {drive.name}: {run.stderr[-500:]}")
    shutil.rmtree(export, ignore_errors=True)
    (drive / ".bench-ready").write_text(datetime.now().isoformat())
    return drive


def assistant_chats(drive: Path, sessions: list[dict]) -> Path:
    """sessions: [{"id", "title", "start": datetime, "turns": [{"role": "user"|"assistant", "content"}]}]."""
    if ready(drive):
        return drive
    _fresh(drive)
    conversations = []
    for s in sessions:
        mapping = {f"{s['id']}-root": {"id": f"{s['id']}-root", "message": None, "parent": None, "children": []}}
        parent = f"{s['id']}-root"
        for t, turn in enumerate(s["turns"]):
            content = str(turn.get("content") or "").strip()
            if not content:
                continue
            node = f"{s['id']}-t{t}"
            at = s["start"] + timedelta(seconds=30 * t)
            mapping[node] = {"id": node, "parent": parent, "children": [], "message": {
                "id": node, "author": {"role": "user" if turn.get("role") == "user" else "assistant"},
                "create_time": at.timestamp(), "content": {"content_type": "text", "parts": [content]}}}
            mapping[parent]["children"].append(node)
            parent = node
        conversations.append({"id": s["id"], "title": s["title"], "create_time": s["start"].timestamp(),
                              "update_time": s["start"].timestamp(), "mapping": mapping, "current_node": parent})
    export = drive.parent / f"{drive.name}.export"
    export.mkdir(parents=True, exist_ok=True)
    (export / "conversations.json").write_text(json.dumps(conversations), "utf-8")
    run = savant(drive, "import", "chatgpt", str(export / "conversations.json"), "--account", "bench-user")
    return _finish(drive, run, export)


def two_person_chat(drive: Path, other: str, messages: list[dict]) -> Path:
    """messages: [{"at": datetime, "speaker": str, "text": str}] in order, as a WhatsApp chat with `other`."""
    if ready(drive):
        return drive
    _fresh(drive)
    lines = []
    for m in messages:
        text = " ".join(str(m["text"]).split())
        lines.append(f"{m['at']:%d/%m/%Y, %H:%M} - {m['speaker']}: {text}")
    export = drive.parent / f"{drive.name}.export"
    export.mkdir(parents=True, exist_ok=True)
    chat = export / f"WhatsApp Chat with {other}.txt"
    chat.write_text("\n".join(lines) + "\n", "utf-8")
    run = savant(drive, "import", "whatsapp", str(chat))
    return _finish(drive, run, export)
