# T19: `recall`, a ranked search over messages and passages

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (rules), `crates/savant-core/src/search.rs`, `tally.rs`
(how chat entries, senders and day headings are read), and `tools.rs` (`grep`, `walk`, `text_target`).

## Why

On a long-memory benchmark (BEAM), Ask misses answers that are in the drive. `grep` returns its first
100 matching lines in file order, so a broad search ("daily quota|API key") fills the page with early
lines and the one that matters is cut. In an offline test on BEAM's 500K conversations, the messages a
question depends on were within grep's first page 13% of the time. With the ranking below, they were
within 8,000 tokens of results 64% of the time (knowledge updates: 2% → 92%). Ask also needs ~9 searches
per question today. One ranked call should replace most of them.

## What to build

A read-only tool, `recall(query, …)`, in a new `crates/savant-core/src/recall.rs`. It returns the
passages that best match a question in plain words, ranked, within a token budget. No index is kept
yet: it scans at query time like `grep` (same `walk`, same `Access`, Excluded and Archive rules, same
extracted text for PDFs and Office files). Live accounts aren't scanned; say which were left out, the way
`tally` does.

**Passages** (the unit that is scored and returned):
- AI chats (ChatGPT, Claude, …: blocks that start with `**You** · 2024-03-15 08:00` or
  `**ChatGPT** · …`): one passage per message block, dated and with its sender.
- Line-entry chats and histories (`- 09:14 · **Sarah Chen**: …` under `## Friday 1 May`): one passage
  per entry, dated by its day heading (reuse tally's reader, don't write a second one).
- Emails (`message.md`): one passage per email, dated and with `from` taken from the headers.
- Anything else: paragraphs (blank-line separated), merged up to about 200 words, dated by the file.

**Scoring:** BM25 over passages (k1 = 1.2, b = 0.75), with document frequency, passage count and average
length computed in the same scan over everything in scope. Query words come from `search::terms`
(stopwords dropped; quoted text is a phrase), and `|` counts as a space so `quota|limit` works like
grep. Words match by `search::stem`. Then:
- **The person's own words count double** (`OWN_WORDS_BOOST = 2.0`): `You` in AI chats; in emails, a
  `from` that is the account the folder belongs to; in other chats, the owner's name where Savant
  knows it. The same facts get echoed by the assistant, and the person's statement is what matters.
- Ties go to the newer passage. No other recency boost (it lowered recall in testing).
- A phrase found exactly adds its words' scores again.

**What's returned**, best first, until `max_tokens` (default 8,000; estimate 4 characters per token)
or `limit` (default 100):
- `path`, `line` (where the passage starts), `date` (ISO date, plus time when known), `sender`,
  `score`
- `text`: the passage, but at most `WINDOW_TOKENS = 250` tokens of it: the lines with the most query
  words and one line on each side, in their original order, with `…` where lines were cut. A short
  passage is returned whole.
- Totals: passages searched, passages matched, and accounts not searched (live).

**Options:** `path` (folder to search, default everything), `after` / `before` (YYYY-MM-DD, the same
date parsing as grep; `before` is how "as of" works), `max_tokens`, `limit`, `include_archive`.
Constants go at the top of the file with a one-line comment each so they can be tuned.

## Where it shows up

1. **CLI:** `savant recall <QUERY> [PATH] [--after] [--before] [--max-tokens] [--limit] [--include-archive]
   [--as CLIENT] [--json]`. Plain output: one block per passage, its header line
   (`path:line · date · sender`) then the text.
2. **MCP** (`savant-mcp/src/lib.rs`) and **HTTP** `/api` (`http.rs`): a `recall` tool, with the same
   permission checks and activity logging as `grep`. Add it to the tool list tests. In `INSTRUCTIONS`,
   change "To answer a question: grep for distinctive words" to: start with recall (ranked, dated
   passages, the person's own words first); then use grep, find and cat to check exact wording, read
   around a passage, or look for more; tally for counts.
3. **Ask** (`savant-ask`): a `recall` tool for both Claude and ChatGPT (`chatgpt.rs` lists tools in a test),
   `describe` shows "Recalled “<query>”". In `SYSTEM`'s "How to search", say the same as the MCP
   instructions. Don't change anything else in the prompt (answer rules are the next task; we want to
   measure recall alone first).

## Tests (plain-sentence names)

- a message with the question's rare words ranks above many messages with only common ones
- the person's own message ranks above the assistant repeating the same words
- results stop at max_tokens, and a long message comes back as a window around its matching lines
- AI chat blocks, line-entry chats, emails and plain paragraphs each split into passages with their dates and senders
- before and after keep only passages in range (inside one chat file too)
- excluded and hidden folders are never searched; archive only with include_archive; an app sees only what it's allowed
- quota|limit finds passages with either word
- MCP, HTTP and Ask list the new tool

Files: the ones named above, plus `lib.rs` exports and `search.rs` / `tally.rs` if a helper needs to
become `pub(crate)`. Keep the module doc comment short and plain, like the others. Run
`scripts/check.sh` until it's green. **Don't commit.** Final report as usual: what changed, test
names, anything you weren't sure about.
