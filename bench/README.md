# Savant on public memory benchmarks

One runner, three benchmarks, any search approach. The answer model and the judge are fixed per
benchmark, so the score changes only with what Savant finds.

| Benchmark | Questions | Answer model (published runs) | Judge (official) |
|---|---|---|---|
| `longmemeval` (ICLR 2025), split `s` or `m` | 500, each with its own ~50-session history | gpt-4o | gpt-4o-2024-08-06, yes/no per question type |
| `locomo` (ACL 2024) | 1,540 (category 5 skipped, as Mem0 does) | gpt-4o-mini | gpt-4o-mini, Mem0's CORRECT/WRONG ("J"); token F1 too |
| `beam` (ICLR 2026), split `100k`, `500k`, `1m` | 400 / 700 / 700 | gpt-5.6-luna | gpt-5.6-luna, rubric 0 / 0.5 / 1, Kendall tau for ordering |

Approaches (`--approach`): `recall` (one ranked `savant recall`), `grep` (first 100 matching lines,
how Savant searched before recall), `full` (the whole history, cut at the budget), `ask` (Savant's
Ask searches and answers on its own). Add one in `savantbench/approaches.py`.

## Set up once

Store the API key in the macOS keychain (it asks for the key; nothing is written to a file):

```sh
security add-generic-password -U -s savant-bench-openai -a "$USER" -w      # an OpenAI key
security add-generic-password -U -s savant-bench-openrouter -a "$USER" -w  # or an OpenRouter key
```

Build the CLI the benchmark runs: `CARGO_INCREMENTAL=0 cargo build --release -p savant-cli`
(or point `SAVANT_BIN` at another `savant`). Python 3.9+ with pandas (BEAM only).

## Run

```sh
python3 bench/bench.py longmemeval                       # recall, gpt-4o answers, official judge
python3 bench/bench.py longmemeval --approach grep       # the same with the old search
python3 bench/bench.py locomo --answer-model gpt-4o      # Mem0's protocol, a stronger answer model
python3 bench/bench.py beam --split 100k                 # the leaderboard's hinted protocol
python3 bench/bench.py beam --split 100k --no-hints      # as a user would ask
python3 bench/bench.py longmemeval --sample 50           # a quick look: 50 random questions
```

Data downloads to `bench/data/` on first use; each conversation becomes a drive under
`bench/data/drives/`, filled with `savant import` (ChatGPT export for assistant chats, WhatsApp
export for LoCoMo), built once. Results go to `bench/runs/<benchmark>/<run>/`: `rows.jsonl` (every
question's answer, verdict, score, context size and search time) and `summary.json`. Rerunning the
same command resumes. Both folders are ignored by git; publish a run by copying its folder.

`--llm codex` answers and judges through Codex on a ChatGPT plan instead of an API key. Codex adds
its own instructions, so those scores are only for comparing our approaches with each other.

## Rules for numbers we publish

- Official judge and the published answer model, named in the write-up; BEAM with and without hints.
- Three runs, reported with their spread. Tune on BEAM-500K or a LongMemEval sample, never on the
  split being reported.
- Publish `rows.jsonl` and `summary.json` with the scripts and the Savant commit.
- Licences: LongMemEval MIT, LoCoMo CC BY-NC 4.0 (evaluation only, never in the product),
  BEAM CC BY-SA 4.0. Prompts in `savantbench/third_party/` are credited in each file.
