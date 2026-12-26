# T20b: keep recall's memory small (follow-up to T20, same worktree, uncommitted work)

The T20 change in `crates/savant-core/src/recall.rs` holds every passage of the drive in memory: full
text, per-word counts, feedback words, and a document-frequency map of the whole vocabulary. On a
146 MB test drive that is 1.35 GB of memory and 10.8 s per question. The T19 version used 63 MB and
5.9 s.

Measured on the benchmark lab, the expansion step adds ≤ 0.8 points once the other T20 changes are in,
so take it out.

1. **Remove query expansion** (FEEDBACK_* constants, `feedback_words`, the second scoring pass, the
   expansion words used for windows) and its test. Keep everything else from T20: the stemmer, K1 1.8,
   B 0.9, own words ×2.5, windows 200 / 800 for the top 5, AI-chat pairing, the assistant-question rule,
   line-entry neighbors, `context: true` hits and grouped output.
2. **Memory proportional to matches, as in T19.** Keep a record only for passages that contain a
   question word: their location, length, query-word counts and text. Document frequencies are needed
   only for the question's own words. For the neighbors and partners of a match, keep their text while
   the file is being read (only for matching passages), or read the file again at the end for the few
   files that have returned matches. Don't keep the drive's text.
3. **Speed:** within about 15% of T19 on the test drive. Count tokens for passage length without
   allocating strings, and only stem or tokenize in full the passages that can match: for example,
   skip a passage quickly when none of the question words' roots appear in it, case-insensitively.
   Every passage still counts toward N and the average length.

Check it yourself:
```sh
D=/tmp/savant-bench/bigdrive/d
OLD=/tmp/savant-bench/savant-t19
/usr/bin/time -l $OLD --drive $D recall "How many hours did I spend on my art project last week?" --json > /dev/null
/usr/bin/time -l <your release build> --drive $D recall "How many hours did I spend on my art project last week?" --json > /dev/null
```
Report both runs' real time and maximum resident size. Results for the same query must be the same
passages in the same order as T20 minus expansion (add a test if a helper changes). Keep
`scripts/check.sh` green as far as the sandbox allows. **Don't commit.**
