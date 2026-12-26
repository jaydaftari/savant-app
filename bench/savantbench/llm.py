"""Model calls for answering and judging: OpenAI, OpenRouter, or (provisional) Codex on a ChatGPT plan.

Keys come from the environment (OPENAI_API_KEY, OPENROUTER_API_KEY) or the macOS keychain items
`savant-bench-openai` / `savant-bench-openrouter`, never from a file. With both, OpenAI is used for
OpenAI models. `--llm codex` runs `codex exec` instead: it adds Codex's own instructions, so scores
from it are for comparing our own approaches, not for publishing.
"""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

RETRY_SECONDS = (2, 4, 8, 16, 32)
_lock = threading.Lock()
_keys: dict = {}
usage = {"calls": 0, "prompt_tokens": 0, "completion_tokens": 0}


class AccountError(RuntimeError):
    """A refused key or no credits: every later call would fail too, so the run stops."""


def key(provider: str) -> str | None:
    if provider in _keys:
        return _keys[provider]
    value = os.environ.get({"openai": "OPENAI_API_KEY", "openrouter": "OPENROUTER_API_KEY"}[provider], "").strip()
    if not value:
        run = subprocess.run(["security", "find-generic-password", "-s", f"savant-bench-{provider}", "-w"],
                             capture_output=True, text=True)
        value = run.stdout.strip() if run.returncode == 0 else ""
    _keys[provider] = value or None
    return _keys[provider]


def backend(choice: str) -> str:
    """The backend for --llm auto|openai|openrouter|codex."""
    if choice != "auto":
        return choice
    if key("openai"):
        return "openai"
    if key("openrouter"):
        return "openrouter"
    raise SystemExit("No API key found. Store one with:\n"
                     "  security add-generic-password -U -s savant-bench-openai -a \"$USER\" -w\n"
                     "(or savant-bench-openrouter), or pass --llm codex for provisional scores.")


def complete(prompt: str, model: str, via: str, *, json_schema: dict | None = None, json_object: bool = False,
             max_tokens: int | None = None) -> str:
    """One user message in, the reply's text out. Temperature 0 (reasoning off for GPT-5 models)."""
    if via == "codex":
        return _codex(prompt, model, json_schema)
    reasoning = model.split("/")[-1].startswith(("gpt-5", "o1", "o3", "o4"))
    body: dict = {"model": model if via == "openai" else _openrouter_name(model),
                  "messages": [{"role": "user", "content": prompt}]}
    if reasoning:
        if via == "openai":
            body["reasoning_effort"] = "none"
        else:
            body["reasoning"] = {"effort": "none"}
        if max_tokens:
            body["max_completion_tokens"] = max(max_tokens, 16)
    else:
        body["temperature"] = 0
        if max_tokens:
            body["max_tokens"] = max_tokens
    if json_schema:
        body["response_format"] = {"type": "json_schema", "json_schema": {
            "name": "benchmark_response", "strict": True,
            "schema": {"type": "object", "properties": json_schema["properties"],
                       "required": json_schema["required"], "additionalProperties": False}}}
    elif json_object:
        body["response_format"] = {"type": "json_object"}
    url = ("https://api.openai.com/v1/chat/completions" if via == "openai"
           else "https://openrouter.ai/api/v1/chat/completions")
    data = json.dumps(body).encode()
    for attempt in range(len(RETRY_SECONDS) + 1):
        request = urllib.request.Request(url, data=data, headers={
            "Authorization": f"Bearer {key(via)}", "Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(request, timeout=180) as response:
                reply = json.loads(response.read())
            break
        except urllib.error.HTTPError as error:
            text = error.read().decode(errors="replace")[:500]
            if error.code in (401, 402, 403):
                raise AccountError(f"{via} refused the key ({error.code}): {text}")
            if error.code == 404 and model == "gpt-4o-2024-08-06":
                return complete(prompt, "gpt-4o", via, json_schema=json_schema, json_object=json_object,
                                max_tokens=max_tokens)
            if error.code not in (408, 409, 429) and error.code < 500 or attempt == len(RETRY_SECONDS):
                raise RuntimeError(f"{via} returned {error.code}: {text}")
        except (urllib.error.URLError, TimeoutError, ConnectionError) as error:
            if attempt == len(RETRY_SECONDS):
                raise RuntimeError(f"{via} unreachable: {error}")
        time.sleep(RETRY_SECONDS[attempt])
    with _lock:
        usage["calls"] += 1
        usage["prompt_tokens"] += (reply.get("usage") or {}).get("prompt_tokens", 0)
        usage["completion_tokens"] += (reply.get("usage") or {}).get("completion_tokens", 0)
    content = reply["choices"][0]["message"].get("content") or ""
    if isinstance(content, list):
        content = "".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content


def parse_json(text: str) -> dict:
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        start, end = text.find("{"), text.rfind("}")
        return json.loads(text[start:end + 1]) if start >= 0 and end > start else {}


def _openrouter_name(model: str) -> str:
    if "/" in model:
        return model
    return f"openai/{model}" if model.startswith(("gpt-", "o1", "o3", "o4")) else model


def _codex(prompt: str, model: str, json_schema: dict | None) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "out.txt"
        command = ["codex", "exec", "--skip-git-repo-check", "--ephemeral", "-s", "read-only", "-C", tmp,
                   "-m", model.split("/")[-1].replace("-2024-08-06", ""), "-c", "model_reasoning_effort=none",
                   "-o", str(out)]
        if json_schema:
            schema = Path(tmp) / "schema.json"
            schema.write_text(json.dumps({"type": "object", "properties": json_schema["properties"],
                                          "required": json_schema["required"], "additionalProperties": False}))
            command += ["--output-schema", str(schema)]
        for attempt in range(3):
            run = subprocess.run(command + [prompt], stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                 timeout=600)
            if run.returncode == 0 and out.exists():
                with _lock:
                    usage["calls"] += 1
                return out.read_text()
        raise RuntimeError(f"codex failed: {run.stderr[-300:]}")
