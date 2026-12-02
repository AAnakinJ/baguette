# Benchmark: Claude Code alone vs Baguette

> **In short (2 December 2026):** a newer test plays a client who starts vague and keeps hidden wishes, and counts everything spent until that client is satisfied, corrections included. On three requests never used before, Baguette 0.1.3 cost less and used fewer tokens than Claude Code alone at every run, and needed fewer or as many corrections; its pages are plainer. The requests were written by the maintainer, after the changes they confirm. See "Client benchmark" at the end.
>
> **In short (30 November 2026):** with three runs per task, fair checks and rules fixed in advance, quality is the same on both sides. On websites Claude Code alone is faster and cheaper; on questions Baguette is cheaper. See the same-footing comparison at the end. The early results below come from one or two runs each. In particular, the 100 % against 62 % on the vague website was **not confirmed**: see the latest update at the end.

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

## Same-footing comparison — 30 November 2026, evening

Claude Code alone, run at 18:47 with the same program, checks, version (2.1.220) and model (Sonnet 5) as the Baguette 0.1.2 runs of 18:11 to 18:28. Three runs per task and side, none discarded. The reading rules were written down before the first run: **an advantage is stated only when all three runs of one side beat all three of the other**, and the checks could no longer change.

Costs are recomputed from each run's own tokens at list price, as if nothing had been cached before the run, on both sides. In all 18 runs the tokens give back the recorded cost.

| Task | | Claude Code alone | Baguette | Rule |
|---|---|---|---|---|
| t1 website, detailed | quality | 100, 100, 100 % | 100, 100, 100 % | no difference shown |
| | cost | $0.36, $0.31, $0.35 | $0.42, $0.70, $0.42 | **Claude Code alone** |
| | time | 68, 49, 78 s | 85, 180, 99 s | **Claude Code alone** |
| t4 website, vague | quality | 88, 100, 88 % | 88, 88, 88 % | no difference shown |
| | cost | $0.34, $0.37, $0.36 | $0.50, $0.43, $1.19 | **Claude Code alone** |
| | time | 68, 72, 74 s | 148, 113, 303 s | **Claude Code alone** |
| t6 question | quality | 100, 100, 100 % | 100, 100, 100 % | no difference shown |
| | cost | $0.24, $0.24, $0.24 | $0.06, $0.06, $0.06 | **Baguette** |
| | time | 13, 26, 14 s | 16, 10, 11 s | no difference shown |

- **On websites, Claude Code alone gave the same quality, faster and for less, in every run.** The vague request no longer favours Baguette: both sides miss a clickable contact most of the time.
- **On questions, Baguette costs about four times less here**, because it loads neither the owner's connectors nor most tools. The gap depends on how many connectors someone has; anyone can get part of it with Claude Code's own `--strict-mcp-config`.
- The hidden checks do not measure what Baguette adds around the run: a price before, a spending cap, a report of what was checked, undo, the leak guard, an interface in ten languages.

Limits: three runs; the two sides did not run at the same time; Baguette's preparation and reviewer calls keep no transcript, so their cache could not be corrected (a cold cache would only make Baguette dearer, which does not change any line); one machine, with its owner's settings, memory and connectors.

## A flaw of every measurement above — found on 30 November 2026

All these runs worked in a folder inside this repository. Reading every transcript afterwards showed that agents, on both sides, loaded the Claude Code memory of this project (some read its files), that a few listed the repository, and that some pages were written outside the project folder, where the checks cannot see them. No run opened the hidden checks, but the names of hidden files appeared in two runs of Claude Code alone on 26 November. The figures are kept as they are; they compare two sides under the same flaw, not under clean conditions. The next benchmark works outside any repository, in an isolated folder.

## What reading every automatic correction showed — 1 December 2026

Nine of the 92 tasks recorded so far were corrected automatically after a remark of the AI reviewer. Two remarks quoted a faulty line of code: both were right, and the corrections cost $0.06 and $0.09. The seven others came from a picture: all were wrong (six from phone pictures taken at the wrong width, fixed in 0.1.2; one from a picture that stopped at the first screen) and the corrections cost $0.33 to $1.86 each (Claude Code's own figures). Measured again in a browser, the six pages said to overflow on a phone overflow by 0 pixels. The runs of Baguette with such a correction were therefore dearer than they should have been; their figures above are kept as they are.

A tenth correction, the same day, came from two automatic searches written before the work: one refused a phone link because it was in international form, the other wanted three prices on one line. The page was right; the correction cost $0.28. A search that finds nothing is now judged by the reviewer before anything is corrected.

## What reading every review showed — 1 December 2026

Of the 44 reviews recorded with the real Claude, 39 cost $0.012 to $0.126 and five cost $0.287 to $0.458, the dearest for a page of 4 KB that had cost $0.167 to make (Claude Code's own figures). The calls of the reviewer kept no record of what they opened, so the cause is not known. Since then the reviewer gets the files of the work in its message, has a price limit ($0.15, or 20% of the work when that is more) and leaves a record. Measured since: see below.

## Client benchmark — 1 and 2 December 2026

**Why a new test.** The tasks above check the first answer. What a user pays for is everything until the result is what they wanted. So a simulated client starts with a vague request ("Make me a website for my dog grooming salon") and keeps eight hidden wishes (name, prices, colour, "no contact form"...). It answers a question only when the question touches a wish, then asks for what is still missing, at most three wishes per message, until it is satisfied. Each side is measured on everything it spent, from the first request to the last correction. Claude Code 2.1.220, Sonnet 5 on both sides, Claude subscription, each session in its own folder outside any repository. The checks read what a visitor sees; before each verdict they were compared with judgements made by eye without knowing which side made the version (1,208 judgements in all, 0 disagreement after the fixes below). An advantage counts only when the three runs of one side all beat the three runs of the other.

**Three requests, Baguette before 0.1.3** (salon website, chess club open day page, a "share" command in a small Node.js todo app). Baguette used fewer tokens for the salon and the todo app at every run, and was about twice as fast for the chess page. In dollars it was cheaper in 8 runs out of 9, but no client passed the rule. Corrections were the same, except slightly fewer for the salon. Two weaknesses showed: for a change to a program, Baguette asked fewer useful questions, so its first version met fewer wishes; and its pages were two to four times smaller than those of Claude Code alone.

**What changed in 0.1.3.** For a change to a program, Baguette now asks for an example of exactly what the user will run and get back, where the result goes, and what must happen in the unusual cases. For anything people look at, the brief asks for the finish a professional would deliver, and the agent must never invent facts (reviews, figures, names, addresses). These rules were written without looking at the three requests above, and tried on other requests.

**Three requests never used before, Baguette 0.1.3** (bike repair workshop website, workout statistics in a small Python program, garage sale page). Three runs each:

| Request | Measure | Claude Code alone | Baguette | Rule of three runs |
|---|---|---|---|---|
| Bike workshop site | Cost | $0.71 / $0.56 / $0.51 | $0.38 / $0.43 / $0.38 | Baguette |
| | Tokens | 784k / 646k / 520k | 172k / 259k / 209k | Baguette |
| | Corrections | 1 / 1 / 1 | 0 / 0 / 0 | Baguette |
| Workout statistics | Cost | $1.11 / $1.04 / $0.94 | $0.60 / $0.56 / $0.59 | Baguette |
| | Tokens | 2.38M / 2.02M / 1.93M | 718k / 641k / 750k | Baguette |
| | Corrections | 3 / 3 / 3 | 1 / 1 / 1 | Baguette |
| Garage sale page | Cost | $0.78 / $0.59 / $0.70 | $0.47 / $0.41 / $0.40 | Baguette |
| | Tokens | 861k / 517k / 534k | 306k / 275k / 197k | Baguette |
| | Corrections | 1 / 1 / 1 | 1 / 1 / 1 | same |

Costs are list prices, counting every cache read as a cache write, so that a lost cache does not change the comparison. In all: $4.21 against $6.94 (−39 %), 3.5M against 10.2M tokens (−65 %), 6 corrections against 15. Baguette was also faster for the workout statistics and the garage sale page.

**What the figures do not say.**
- The three new requests and their checks were written by the maintainer, after the changes they confirm. The words that make the client reveal a wish come from the wish itself, but a bias towards the new questions cannot be ruled out. Requests written by someone else would be a stronger test.
- The pages of Claude Code alone are richer and better looking; they also invent facts the client never gave ("free quote", "no appointment needed", "most popular"). Those of Baguette are correct and invent nothing, but they are plainer. The test does not measure looks.
- Claude Code alone asked no question at all for the workout statistics, in all three runs, and then needed three corrections each time.
- During the runs two checks were wrong: a list written to a file instead of the screen, and a command named "progress" before the client said "stats". Both were fixed and compared again with every judgement by eye; the sessions whose client messages they had changed were run again (one of Claude Code alone, two of Baguette). The results of every session, those run again included, are in `bench/results` of the maintainer and summarised here.
