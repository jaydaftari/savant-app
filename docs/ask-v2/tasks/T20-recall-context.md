# T20: recall returns the conversation around a match, and ranks better

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md`, `docs/ask-v2/tasks/T19-recall.md`, `crates/savant-core/src/recall.rs`.

## Why

Measured with a retrieval lab on benchmark dev sets (BEAM-500K, LoCoMo conversations 1–5) and checked
on held-out ones (BEAM-100K, LoCoMo 6–10, LongMemEval-S). The share of the messages a question
depends on that recall returns:
- BEAM-100K: 68% → 78.5%
- LoCoMo 6–10: 75% → 89%
- LongMemEval-S: 92% → 95%

Two problems cause most of the misses today:
- a WhatsApp-style message comes back alone, but the answer is often the reply next to it;
- in AI chats, the question and its answer come back separately, and long assistant answers get cut.

No model is involved: everything below is counting.

## What to change in `recall.rs` (constants at the top, one-line comment each)

1. **Word endings.** A recall-only stemmer, used for both query words and passage tokens. It applies
   to alphabetic words longer than 4 letters; shorter or non-alphabetic words keep today's plural rule.
   Strip the first matching suffix, in this order:
   - ies→y, ied→y
   - ings, ing, edly, ed, ly, ments, ment, ness
   - ations→ate, ation→ate
   - ers, er, es, s (but not -ss or -us)

   Only strip when at least 3 letters remain. After -ing, -ed, -er or -ers, undouble a final double
   consonant other than l, s or z ("planning"→"plan", "stopped"→"stop"). `search::stem` stays as it is.
2. **BM25** k1 = 1.8, b = 0.9.
3. **Own words** ×2.5 (was 2.0).
4. **Expansion from the top results** (pseudo-relevance feedback, RM3-style), done after the first
   BM25 pass and before the own-words boost:
   - take the 5 best passages;
   - weigh every word in them by (count in passage / passage length) × idf, summed over the 5;
   - skip stopwords, the query's own words, words under 3 characters and numbers;
   - the 20 heaviest words become a second query;
   - add 0.1 × its BM25 score to every passage's score.
5. **Windows.** Each passage shows at most 200 tokens; the 5 best show up to 800.
6. **The conversation around a match:**
   - **AI chats** (files where `ai_header` lines are found): with a `You` message, also return the next
     message (its answer); with an assistant message, also return the previous `You` message. The
     partner gets half the passage's window. When the question asks what the assistant said, the
     partner gets the passage's full window. "Asks what the assistant said" means it matches, ignoring
     case: `\byou (?:\w+ )?(?:told|suggested|recommended|mentioned|said|gave|provided|listed|explained|shared|proposed|advised|described|outlined|helped)\b|\b(?:remind me|you were|your (?:suggestion|recommendation|advice|answer))\b`.
   - **Line-entry chats** (`- 09:14 · **Name**: …`): also return the 2 entries before and the 2 after,
     in the same file, each at half the window.
   - Context passages come right after the passage they belong to, in file order, as ordinary
     `RecallHit`s with a new field `context: true` (score 0). A passage already returned isn't
     repeated. They count against `max_tokens` like any other.
   - The plain output prints a context passage under its match without a blank line between them, so
     a group reads as one stretch of conversation.
7. **Unchanged:** ties go to newer passages; no recency boost; dates, `before` / `after`, permissions,
   live accounts and the `limit` (counting matches, not context passages).

## Tests (plain-sentence names)

- planning and planned match plan, and companies matches company
- a reply next to the matching chat message comes back with it
- an AI chat answer comes back with the question that asked for it, and a long answer gets the full window when the question asks what the assistant said
- context passages are not repeated and count against the token budget
- words from the best passages pull in a passage that uses them without the question's words
- the five best passages get the larger window

Files: `recall.rs`, plus the MCP and HTTP output if `context` needs adding to their schema or text.
Keep `scripts/check.sh` green. **Don't commit.** Final report as usual.
