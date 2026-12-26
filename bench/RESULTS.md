# Benchmark results

Every run so far, newest approach last, so each change has numbers to compare against. Add a section
per new run; don't edit old rows. Scores are single runs unless noted. A repeat moves BEAM by about
±2 points (Smart Jelly's estimate), so treat smaller differences as noise until there are 3 runs.

## Versions

| Name | What Savant does | Commit (ask-v2) |
|---|---|---|
| **grep** | one `savant grep` for the question's words, first 100 matching lines in file order | before T19 |
| **Ask + grep** | Savant's Ask searching on its own with grep/find/cat (several rounds) | before T19 |
| **T19 recall** | ranked passages: BM25, own words ×2, 250-token windows, 8K-token budget | c4f9bb0 |
| **T20 recall** | T19 plus: neighbouring messages (±2 in two-person chats; question↔answer in AI chats, full window when asking what the assistant said), light stemmer, BM25 k1 1.8 / b 0.9, own words ×2.5, 200-token windows / 800 for the top 5 | 5eec3d7 |
| **full history** | the whole conversation in the prompt (baseline, not a product) | — |

How the runs are made: `bench/bench.py`, see `bench/README.md`. Each conversation is imported into its
own drive with `savant import`. Answering and judging go through the OpenAI API, with each benchmark's
official judge and the answer model its published results used, unless marked *provisional*.

## Headline (official judges, OpenAI API)

| Benchmark | Answer / judge | grep | T19 recall | **T20 recall** | full history |
|---|---|---|---|---|---|
| LongMemEval-S, mean of 6 question types | gpt-4o / gpt-4o-2024-08-06 | 33.1 | 83.9 | **84.7** | — |
| LongMemEval-S, all 500 questions | same | 33.2 | 82.6 | **83.8** | — |
| LoCoMo, J score (category 5 skipped) | gpt-4o-mini / gpt-4o-mini | 9.7 | 67.4 | **75.8** | 73.8 |
| LoCoMo, token F1 | — | 7.9 | 50.1 | — | 52.8 |
| BEAM-100K, hinted (leaderboard protocol) | gpt-5.6-luna / gpt-5.6-luna | 68.0 | **89.1** | 88.1 | — |
| BEAM-100K, no hints | same | — | 66.3 | **68.2** | — |

Runs of 2026-10-17. Run folders: `bench/runs/<benchmark>/<run>/` (`grep-…`, `recall-…`, `recall-t20-…`,
`full-…`), each with `rows.jsonl` and `summary.json`.

### LongMemEval-S by question type

| Type | n | grep | T19 | T20 |
|---|---|---|---|---|
| single-session-user | 70 | 58.6 | 98.6 | 97.1 |
| single-session-assistant | 56 | 16.1 | 82.1 | **98.2** |
| single-session-preference | 30 | 26.7 | 80.0 | 70.0 |
| multi-session | 133 | 22.6 | 72.9 | 71.4 |
| knowledge-update | 78 | 38.5 | 88.5 | 87.2 |
| temporal-reasoning | 133 | 36.1 | 81.2 | 84.2 |
| *abstention (inside the types above)* | 30 | 73.3 | 76.7 | 80.0 |

### LoCoMo by category

| Category | n | grep | T19 | **T20** | full history |
|---|---|---|---|---|---|
| single-hop | 841 | 8.7 | 76.2 | 85.5 | 86.2 |
| multi-hop | 282 | 14.9 | 51.4 | 58.9 | 68.1 |
| temporal | 321 | 4.7 | 67.0 | 72.6 | 53.3 |
| open-domain | 96 | 20.8 | 38.5 | 52.1 | 51.0 |

### BEAM-100K by ability

| Ability | grep (hints) | T19 hints | T20 hints | T19 no hints | T20 no hints |
|---|---|---|---|---|---|
| abstention | 100.0 | 96.2 | 97.5 | 56.2 | 65.0 |
| contradiction resolution | 43.1 | 72.2 | 70.0 | 53.8 | 52.2 |
| event ordering | 99.2 | 100.0 | 99.2 | 54.5 | 52.3 |
| information extraction | 33.1 | 85.0 | 80.4 | 82.6 | 81.6 |
| instruction following | 85.6 | 92.5 | 96.2 | 65.6 | 78.1 |
| knowledge update | 0.0 | 84.4 | 78.1 | 66.9 | 69.4 |
| multi-session reasoning | 30.3 | 67.3 | 64.8 | 68.2 | 66.0 |
| preference following | 97.5 | 100.0 | 100.0 | 91.9 | 93.1 |
| summarization | 95.0 | 98.2 | 98.8 | 54.1 | 56.2 |
| temporal reasoning | 95.6 | 95.0 | 96.2 | 69.4 | 67.5 |

What changed T19 → T20 end to end:
- Neighbouring messages lifted LoCoMo by 8.4 and LongMemEval's assistant questions from 82 to 98.
- BEAM didn't move beyond noise, although the cited evidence returned went from 68% to 77% (below):
  better retrieval doesn't always mean better answers.
- To watch on the next runs: BEAM knowledge update (−6) and LongMemEval preference (−10, 3 questions).

## GPT-4o for everything, bigger benchmarks (2026-10-18)

Founder's request: every benchmark answered **and judged** by gpt-4o, so the numbers line up with each
other. T21 recall (commit 6969a6b), hinted protocol for BEAM. Differences from how others' numbers were
made are noted: past.dev and Smart Jelly answer and judge BEAM with gpt-5.6-luna, Mem0's LoCoMo
protocol judges with gpt-4o-mini, and LongMemEval's official judge *is* gpt-4o.

| Benchmark | History per question | Questions | **Savant** | Search time (median) | Others (their own models) |
|---|---|---|---|---|---|
| BEAM-100K | 100K tokens | 400 | **80.7** | 0.025 s | past.dev 92.1, Hindsight 86.2, Smart Jelly 87.6, Exabase 76.9, Honcho 63.0 |
| BEAM-500K | 500K | 700 | **81.9** | 0.052 s | past.dev 89.6, Hindsight 80.1 |
| BEAM-1M | 1M | 700 | **78.1** | 0.088 s | past.dev 90.7, Hindsight 79.1, Mem0 64.1 |
| BEAM-10M | 10M | 200 | **74.6** | 0.74 s | past.dev 85.0, Exabase 68.0, Mem0 48.6 |
| LongMemEval-M (official judge) | ~1.5M | 500 | **75.6** (6-type mean 74.0) | 0.158 s | none found published |
| LoCoMo (gpt-4o judge) | ~26K | 1,540 | **78.8** (F1 59.6) | 0.015 s | Mem0-protocol numbers use a gpt-4o-mini judge (Zep 75.1, Letta 74.0) |

Same model, different sizes: BEAM holds from 100K to 500K (80.7 → 81.9) and falls at 1M and 10M (78.1,
74.6). The model matters: on BEAM-100K, gpt-5.6-luna scored 88.1 with the same recall, gpt-4o 80.7.

BEAM by size (gpt-4o):

| Ability | 100K | 500K | 1M | 10M |
|---|---|---|---|---|
| abstention | 100.0 | 100.0 | 100.0 | 95.0 |
| contradiction resolution | 55.6 | 57.9 | 50.0 | 49.4 |
| event ordering | 97.0 | 96.8 | 98.6 | 97.2 |
| information extraction | 64.3 | 68.1 | 50.7 | 60.0 |
| instruction following | 87.5 | 88.6 | 90.8 | 78.8 |
| knowledge update | 76.9 | 78.3 | 78.2 | 82.5 |
| multi-session reasoning | 53.0 | 54.3 | 50.6 | 18.0 |
| preference following | 97.5 | 98.5 | 93.9 | 95.8 |
| summarization | 95.9 | 93.7 | 97.0 | 92.0 |
| temporal reasoning | 78.8 | 82.4 | 71.1 | 77.5 |

LongMemEval-M by question type (gpt-4o): single-session-user 92.9, single-session-assistant 92.9,
knowledge-update 82.1, temporal-reasoning 76.7, multi-session 63.2, single-session-preference 36.7 (30
questions). LoCoMo (gpt-4o): single-hop 86.4, temporal 81.9, multi-hop 60.6, open-domain 54.2.

Weak spots at scale: multi-session reasoning at 10M (18.0; past.dev 28.2), contradictions (~50), and
LongMemEval-M preferences.

## Diagnosis: where the GPT-4o runs lose points (2026-10-20)

For every question with cited evidence, `savant recall` (T21, the build the runs used) was re-run and
checked for the cited messages' text in what it returned. "Right" = score ≥ 0.75.

| Benchmark | Wrong | …with all evidence shown (answering) | …with some shown | …with none shown |
|---|---|---|---|---|
| LongMemEval-M | 117 of 479 | 51 (44%) | 32 (27%) | 34 (29%) |
| LongMemEval-S | 78 of 479 | 46 (59%) | 20 (26%) | 12 (15%) |
| BEAM-1M | 216 of 605 | 107 (50%) | 94 (44%) | 15 (7%) |
| BEAM-10M | 61 of 162 | 26 (43%) | 25 (41%) | 10 (16%) |
| LoCoMo | 326 of 1,535 | 182 (56%) | 81 (25%) | 63 (19%) |

What's missing, by kind of personal memory:
1. **Unstated preferences** (LongMemEval-M preferences 37%, S 70%): "suggest accessories for my
   photography setup" never says "Sony"; the preference was stated sessions earlier in other words. Half
   the misses never retrieved it.
2. **Facts spread across sessions** (LongMemEval-M multi-session 63%, BEAM-1M 29% / 10M 10%, LoCoMo
   multi-hop 61%): "total distance of my hikes on two consecutive weekends", "how old was I when Alex was
   born" need two or more facts from different places; one search with the question's words finds one.
3. **Time windows** (LongMemEval-M temporal 77%, half the misses retrieved nothing): "the trips I took in
   the past three months", "sports events I watched in January". The window isn't turned into dates,
   and "sports events" doesn't match "NBA game".
4. **Current value vs history** (knowledge update: 97% of evidence shown, 18% wrong): adds an increment to
   a total that already included it; picks the trip *mentioned* last instead of the one that *happened*
   last.
5. **Contradictions** (BEAM ~50%): spotted, but not quoted both ways and no "which is right?".
6. **Inferences about the person** (LoCoMo open-domain 53%): "would Caroline pursue writing?" answered
   "no direct evidence" instead of reasoning from what's known about her.
7. **Picking the right one among many similar memories** (LoCoMo single-hop: 89 of 114 misses had the
   evidence): another plan or workshop chosen from 8K tokens of look-alikes.

## Earlier provisional runs (BEAM-100K, 2026-10-16)

Answered and judged with gpt-5.6-luna through `codex exec` on a ChatGPT plan, which adds Codex's own
instructions: comparable with each other, not with the table above.

| Ability | Ask + grep | Ask + T19 recall | T19 recall, hinted |
|---|---|---|---|
| abstention | 61.3 | 55.0 | 96.2 |
| contradiction resolution | 52.5 | 74.1 | 68.1 |
| event ordering | 49.0 | 48.0 | 99.3 |
| information extraction | 88.1 | 87.7 | 84.1 |
| instruction following | 71.9 | 76.2 | 86.9 |
| knowledge update | 16.9 | 50.0 | 83.1 |
| multi-session reasoning | 60.9 | 71.7 | 69.6 |
| preference following | 78.5 | 78.8 | 98.8 |
| summarization | 62.6 | 66.8 | 95.9 |
| temporal reasoning | 75.6 | 75.6 | 95.0 |
| **overall** | **61.7** | **68.4** | **87.7** |
| median time per answer | 26 s | 23 s | 5 s |

Before that, a 12-question pilot (Ask + grep, conversation 1, no hints) got about 4 of 12 right.

## Retrieval only (no model calls)

The share of the messages each question cites that come back within the 8K-token budget ("found"),
and the share of their text ("text"). Measured with the lab in the session scratchpad
(`rank_lab.py`, `rust_lab_check.py`). T20 was tuned on the **dev** rows only.

| Set | Role | grep, first 100 lines | T19 Rust | **T20 Rust** | T20 design (lab) |
|---|---|---|---|---|---|
| BEAM-500K | dev | 13.1 | 63.0 / 60.0 | **69.8 / 66.3** | 69.9 / 66.3 |
| LoCoMo conversations 1–5 | dev | — | 73.9 | **89.3** | 91.0 |
| BEAM-100K | held out | — | 68.0 / 60.9 | **77.1 / 69.3** | 78.2 / 70.4 |
| LoCoMo conversations 6–10 | held out | — | 75.1 | **87.9** | 88.7 |
| LongMemEval-S | held out* | — | 92.2 / 88.5 | **94.4 / 93.4** | 95.2 / 94.6 |

\* The "full window when the question asks what the assistant said" rule was chosen while looking at
LongMemEval, so it isn't fully held out for that one rule.

Tried and left out:
- query expansion from the top results (RM3): ≤ 0.8 points, 20× the memory;
- a recency boost (also cue-triggered), a word-proximity bonus, a per-conversation boost: no effect;
- boosting assistant messages when the question says "you": worse.

## Experiment: words + EmbeddingGemma (2026-10-17)

The photo-search model (EmbeddingGemma 2, ~300M parameters, already shipped behind `photo_search`) turning
each message into a 256-number vector with its document prompt (`title: none | text: …`, cut at 512
tokens); questions with its query prompt. Combined with T20's word ranking by reciprocal rank fusion
(k 60). Retrieval and context packing in the scratchpad lab (`hybrid_e2e.py`), so "word-only" here is the
lab's copy of T20, not the Rust binary. Same answer models and judges as above. Branch `exp-text-embed`
(not merged) holds the document-vector function and the bulk tool.

Retrieval only (cited messages found):

| Set | word-only | meaning-only | words + meaning |
|---|---|---|---|
| LoCoMo 1–5 (dev) | 91.0 | 93.0 | 93.4 |
| LoCoMo 6–10 | 89.0 | 92.0 | 92.0 |
| BEAM-500K, 8 conversations (dev) | 61.0 | 65.6 | 68.0 |
| BEAM-100K | 77.4 | 81.5 | 83.0 |
| LongMemEval-S, 30 questions | 100 | 100 | 100 |

End to end:

| Benchmark | word-only (lab T20) | **words + meaning** | change |
|---|---|---|---|
| LoCoMo (J) | 76.4 | **78.4** | +2.0 (multi-hop +3.9, single-hop +2.0, temporal +1.2, open-domain −2.1) |
| BEAM-100K, hinted | 88.9 | 88.9 | 0 (information extraction +4.0, abstention −5.0) |
| BEAM-100K, no hints | 67.5 | 67.5 | 0 (event ordering +7.8, information extraction +5.2, abstention −12.5) |

Cost on this Mac (CPU, two at a time): 65 ms per short message, 115–147 ms per long one, so roughly
30–60 s of background work per 100K tokens imported (vs 0.07 s today); 256 bytes per message stored
(int8), about 12% of the text; about 50 ms more per question for the question's vector.

Reading: meaning search finds more of the evidence everywhere, but only LoCoMo's answers improve. On
BEAM the extra passages crowd out the "there's nothing about this" signal (abstention drops), which
cancels the extraction gains. A similarity floor for meaning-only matches is the obvious next try.

## Speed and memory

| Measure | Value |
|---|---|
| Import a LongMemEval history (~115K tokens, ~50 chats) | 0.07 s, no AI |
| `recall` per question, benchmark drives | 0.016–0.037 s (T19), 0.016–0.032 s (T20) |
| Whole answer, LongMemEval (recall + gpt-4o step-by-step) | 2.4 s median, 3.9 s p90 (T19) |
| 146 MB drive (250 LongMemEval histories), one question | T19 4.3–5.9 s / 63–84 MB; T20 2.2–5.1 s / 143–224 MB |

| Same drive, T21 (two passes, bounded heap) | 2.2–2.3 s / **33 MB** for both questions (T20: 144 and 224 MB) |

T21 (two passes) keeps memory flat whatever the drive size, with byte-for-byte the same results as T20
on 324 benchmark questions.

## Published numbers to compare against

Mostly self-reported, with different answer models. Same-setup comparisons are the fair ones.

| Benchmark | Others |
|---|---|
| LongMemEval-S (gpt-4o, official judge, re-run by Redis) | Redis 86.5, Mastra 84.2, Redis Remis 83.4, Emergence 81.3, AWS AgentCore 77.0 ([Redis](https://redis.io/resources/agent-memory-benchmark-report/)); self-reported Supermemory 81.6, Zep 71.2; gpt-4o with the whole history 60.2 (Zep's paper) |
| LoCoMo (J, gpt-4o-mini) | Zep 75.1 (self), Letta files 74.0, full context 72.9, Mem0ᵍ 68.4, Mem0 66.9, LangMem 58.1, OpenAI memory 52.9 (Mem0's paper, arXiv 2504.19413) |
| BEAM-100K (hinted, gpt-5.6-luna) | past.dev 91.8 / 92.1, Smart Jelly 87.6, Hindsight 86.2 (newer) / 75.0, Exabase 76.9, Honcho 63.0 |
