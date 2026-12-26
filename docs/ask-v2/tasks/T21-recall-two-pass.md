# T21: recall's memory stays small on any drive (two passes)

Read first: `AGENTS.md`, `docs/ask-v2/tasks/T20-recall-context.md`, `T20b-recall-memory.md`,
`crates/savant-core/src/recall.rs`.

## Why

recall keeps a `Candidate` (full text plus its context passages) for every passage that contains a
question word, until ranking is done. That's because a passage's score, and so its window, is only
known once the whole scan has counted how many passages contain each word.

On a 146 MB test drive this uses 143 MB for a specific question and 224 MB for one made of common
words. T19 used 63–84 MB. On a large drive, or in whole-Mac mode, memory would grow with the drive.

## What to build (in `recall.rs`)

1. **Pass 1, counting only.** Walk the same files the same way: same `candidate_files`, Access,
   Archive, text targets, date filter and `split`. For every passage, count N and the total length.
   For each question word, count the passages that contain it (document frequency). Keep no text and
   no per-passage records. Keep the T20b prefilter, so passages without a question word's root cost
   only a length count.
2. **Pass 2, scoring with the final weights.** Walk the files again. Score each passage that contains
   a question word with exactly today's formula: BM25, phrase bonus, own-words boost. Keep only the
   best `limit × (1 + 2 × CONTEXT_ENTRIES)` candidates (500 at the defaults) in a bounded heap. Use the
   same ordering as `ranked`: score, then newer date, then path, then line. A candidate keeps its text
   and its context passages, as today. Everything that falls out of the heap is dropped at once.
3. **Selection is unchanged:** windows, the top-5 window, partners, the assistant-question rule,
   `returned` de-duplication, the budget and `limit`. The heap's size means selection doesn't run out
   before `limit` matches, even when matches are skipped because they were already shown as context.
   If it ever does, stopping there is fine.
4. **Totals:** `passages_searched` comes from pass 1. `passages_matched` is the number of passages
   with a positive score from pass 2, counted, not kept.

## Must hold

- **Same output as T20 for the same query:** the same passages in the same order, with the same text,
  scores and context flags. A test should build a drive with many matching passages and check the
  two-pass result against a straightforward one-pass ranking written in the test.
- **Memory:** on the test drive, at most about 90 MB for both questions below. Time within about 30%
  of today's.

```sh
D=/tmp/savant-bench/bigdrive/d
OLD=/tmp/savant-bench/savant-t20-final
for Q in "How many hours did I spend on my art project last week?" "I want to know about the project and the plan for my work and time"; do
  /usr/bin/time -l $OLD --drive $D recall "$Q" --json > /tmp/old.json
  /usr/bin/time -l <your release build> --drive $D recall "$Q" --json > /tmp/new.json
  cmp /tmp/old.json /tmp/new.json && echo same
done
```

Report real time and maximum resident size for all four runs, and whether the outputs were byte-for-byte
the same. Tests named as plain sentences; keep `scripts/check.sh` green as far as the sandbox allows.
**Don't commit.**
