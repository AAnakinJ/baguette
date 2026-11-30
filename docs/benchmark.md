# Benchmark: Claude Code alone vs Baguette

> **In short (30 November 2026):** with three runs per task and fair checks, quality is close on both sides, and Baguette usually takes longer and costs more. The early results below come from one or two runs each. In particular, the 100 % against 62 % on the vague website was **not confirmed**: see the latest update at the end.

Run on 24–25 November 2026, Claude Code 2.1.220, same default model on both sides, Claude subscription. These runs used the same five requests written in French, with the language checks looking for French pages; `bench/tasks.json` now holds them in English.

## Method

- **A** = Claude Code alone, given the raw request. **B** = Baguette, given exactly the same request.
- Five tasks in `bench/tasks.json`: a showcase website from a detailed request, a function with tests, a rounding bug, a showcase website from a **vague** request, and a CSV export with a trap.
- Success criteria are written in advance and **hidden from both A and B** (`bench/hidden/`). They are checked automatically.
- Answers to Baguette's questions are scripted, so runs are reproducible: `cargo run -p baguette-core --example bench`.

## Results

| Task | Claude Code alone | Baguette |
|---|---|---|
| Website, detailed request | 100 %, $0.34, 58 s | 100 %, $0.72, 86 s |
| Function + tests | 100 %, $0.27, 28 s | 100 %, $0.29, 42 s |
| Rounding bug (2 runs) | 2/2, $0.25, 29 s | 2/2, $0.32, 143 s |
| **Website, vague request** | **62 %**: no contact form, not adapted to phones, page language not declared — $0.82, 247 s | **100 %**, $0.78, 197 s |
| CSV export with a trap | works, no test added, $0.28, 29 s | works + 3 tests, $0.48, 167 s |

## What it says

- **Vague requests**: in this single run, Baguette met every hidden criterion where Claude Code alone met 62 %. *Not confirmed since (30 November).*
- **Precise requests**: same quality, but Baguette costs more and takes longer, because it prepares a brief and checks the result. Reducing that overhead is ongoing work.
- The verification caught a real false "done" during development (files written to the wrong folder).

Small sample: 5 tasks, 1 to 2 runs each. The next benchmark will use 3 runs per task and report the median.

## Update — 26 November 2026

Changes measured: project commands and the AI reviewer now run **in parallel** during verification; one automatic correction in the same session when a criterion fails; briefs prefer test commands over the AI reviewer for behaviour; agents reuse the user's own names.

| Task (Baguette) | Before | After |
|---|---|---|
| Rounding bug | 2/2, $0.32, 143 s | 1/1, **$0.25, 90 s** |
| Function + tests | 1/1, $0.29, 42 s | 3/4 runs at 100 %; the miss named a field `completed` where the hidden test expected `done`. With the naming rule: **2/2, $0.29–0.31, 42–49 s** |

Where the time goes now on a precise task (function + tests): about 12–14 s of preparation, 25–30 s of Claude Code work, 8–11 s of verification.

## Update — 30 November 2026

Claude Code 2.1.220, same default model on both sides (Sonnet 5), three runs per cell on 26 and 30 November. All runs listed completed.

| Task | Claude Code alone: scores, median cost, median time | Baguette: scores, median cost, median time |
|---|---|---|
| t1 website, detailed request | 100, 100, 100 %, $0.74, 139 s (26 Nov) | 100, 100, 100 %, at least $1.25\*, 271 s |
| t2 function + tests | 100, 100, 100 %, $0.29, 23 s (26 Nov) | 100, 100, 100 %, $0.35, 39 s |
| t3 rounding bug (26 Nov) | 100, 100, 100 %, $0.29, 31 s | 100, 100, 100 %, $0.32, 73 s |
| t4 website, vague request | 100, 88, 0 %, $0.49, 105 s | 88, 100, 100 %, at least $1.07\*, 219 s |
| t5 CSV export with a trap | 100, 100, 100 %, $0.39, 41 s | 100, 100, 100 %, $0.34, 44 s |
| t6 question | 100, 100, 100 %, $0.21, 12 s | 100, 100, 100 %, $1.13, 11 s |
| t7 follow-up (both requests) | 100, 100, 100 %, $0.62, 56 s | 100, 100, 100 %, $0.64, 77 s |

Costs are what Claude Code 2.1.220 reports. It counts Sonnet 5 at $3 / $15 per million tokens, while the list price is $2 / $10 (the planned increase was cancelled): real API costs are about a third lower, on both sides. \* Recomputed from the session transcripts; Baguette had recorded $0.81 and $0.92 (see below).

**The checks were corrected after the runs, and every stored run was scored again on both sides.** The earlier checks were unfair, mostly to Claude Code alone:

- t1: the opening hours were only recognised as "7am", not "7:00 AM". Claude Code alone was shown at 78 %; its pages were right.
- t5: a check counted added tests, which the request does not ask for. Claude Code alone was shown at 50 %; its code passed the hidden CSV test every time.
- t4: the hours were only recognised in English, on pages that can be in French.
- t7: "a leading !" was accepted before the number only. Each side had lost one run to that reading.

With fair checks most tasks reach 100 % on both sides: this benchmark no longer tells them apart on quality.

What it says:

- **Quality**: no measured advantage for Baguette. On t4, adding the valid runs of 26 November, Claude Code alone scored 100, 100, 88 and 0 %, Baguette 88, 88, 100 and 100 %. In the 0 % run Claude Code alone stopped to ask questions, which nobody answers in the benchmark.
- **Express path** (no preparation call for a request that names code): no quality loss seen on 12 requests, and **no gain either**. It saves about 13 s of preparation, but Claude Code then works longer (39 s against 36 s before on t2).
- **t6**: Question mode cost over five times more, because limiting the tools removed ToolSearch and loaded every connector of the user (160,000 to 190,000 tokens written to the cache).
- **Automatic correction**: it answered a false alarm. Headless Edge lays a "390 px" window out at 492 px and cuts the picture at 390, so the AI reviewer saw text overflowing. Whether the hidden checks already passed before these corrections was not measured: they only run at the end.
- **Correction limit**: it stopped all three corrections it applied to, but the recorded cost ($0.33–0.41) missed most of the output, so each one spent more than its limit.

Fixed the same evening and measured again (next section): phone screenshots at the true 390 px, no connectors in Question mode, and the cost of stopped runs counted from the full stream at Claude Code's own prices.

Limits: small sample. Both sides load the machine owner's own Claude Code settings, memory and connectors, which inflates t6 and can influence answers: the figures are for this machine rather than a clean one.

## After the fixes — 30 November 2026, evening

Baguette only, three runs per task, same checks, Claude Code 2.1.220, Sonnet 5.

| Task (Baguette) | Scores | Cost of each run | Time of each run | Median that morning |
|---|---|---|---|---|
| t1 website, detailed request | 100, 100, 100 % | $0.48, $0.89, $0.48 | 85, 180, 99 s | at least $1.25, 271 s |
| t4 website, vague request | 88, 88, 88 % | $0.60, $0.49, $1.63 | 148, 113, 303 s | at least $1.07, 219 s |
| t6 question | 100, 100, 100 % | $0.06, $0.06, $0.06 | 16, 10, 11 s | $1.13, 11 s |

- **No automatic correction was triggered in the six website runs**, against three in six that morning: the reviewer no longer sees cut-off text on phones.
- **Question mode** writes about 7,400 tokens to the cache instead of about 178,000.
- **The recorded cost is now exact**: in all nine runs it equals the cost recomputed from the run's own tokens.
- **t4 got no better**: all three pages miss a way to contact the bakery with a click. Two show an invented phone number, e-mail and address as plain text, one shows only an address. The check was written before the runs and is fair; Baguette's own reviewer accepted these pages.
- **Claude Code alone was not run again that evening.** Its figures above come from other days or hours, with another cache state (part of the prompt was already cached here, which lowers Baguette's cost). These runs show that Baguette improved on itself; they do not show that it beats Claude Code alone.
