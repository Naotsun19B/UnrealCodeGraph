# AI benchmark · C++ declaration lookup

**English** · [日本語](BENCHMARK_JP.md) · [README](README.md)

How many tool calls does an AI agent need to answer six questions about C++ declarations?
With compact, batched evidence, the median was **one call for Codex and Claude Code,
and four for Antigravity**. Under this condition, all three clients answered 18 of 18 items
correctly, though time and token savings varied by client.

These measurements were recorded on December 26, 2026, using a pre-v0.1.0 development build.
The workload combines private project headers with Unreal Engine headers; project names,
symbol names, source text, file paths, and transcripts are omitted.

## Results for one six-question batch

The table below shows median reductions for **Brief** relative to **Search**.
Each percentage is calculated as `100 × (1 − Brief / Search)` and rounded to one decimal place.

| Client | Fewer MCP calls | Less elapsed time | Fewer processed tokens |
|---|---:|---:|---:|
| Codex | 92.9% | 15.7% | 40.4% |
| Claude Code | 95.0% | 59.5% | 55.5% |
| Antigravity | 81.8% | 32.1% | 7.3% |

### Measurements by configuration

Each run answers all six questions. Calls, seconds, and tokens are independent medians across
three runs; correct answers and strict JSON compliance are totals.

| Client | Mode | MCP calls | Seconds | Tokens | Correct answers | JSON only |
|---|---|---:|---:|---:|---:|---:|
| Codex | Search | 14 | 20.39 | 86,679 | 18/18 | 3/3 |
| Codex | Inspect | 3 | 22.60 | 88,583 | 18/18 | 3/3 |
| Codex | Brief | 1 | 17.19 | 51,678 | 18/18 | 3/3 |
| Claude Code | Search | 20 | 15.63 | 14,809 | 17/18 | 3/3 |
| Claude Code | Inspect | 3 | 7.65 | 11,441 | 18/18 | 3/3 |
| Claude Code | Brief | 1 | 6.33 | 6,592 | 18/18 | 3/3 |
| Antigravity | Search | 22 | 113.80 | 48,300 | 18/18 | 0/3 |
| Antigravity | Inspect | 5 | 77.07 | 46,526 | 18/18 | 0/3 |
| Antigravity | Brief | 4 | 77.24 | 44,789 | 18/18 | 0/3 |

With Codex, **Inspect** reduced tool calls compared to **Search**, yet elapsed time increased
from 20.39 to 22.60 seconds and token usage rose by 2.2%. With **Brief**, both dropped below
the Search baseline. For Antigravity, **Brief** and **Inspect** took roughly the same time.
See the per-run table below for trial-to-trial variation.

## What was measured

- **Task.** A single Japanese prompt asked six questions about five pre-indexed C++ headers:
  four questions covered overloads, declaration lines, access specifiers, argument types and
  counts, and return types; two compared signatures and deprecation attributes between
  UE 5.8.4 and 5.9.0.
- **Search.** The agent had access to the benchmark's MCP text-search and file-read tools.
  Shell commands, web search, and file edits were disabled.
- **Inspect.** The same tools plus UnrealCodeGraph's batched `inspect` call.
  The prompt instructed the agent to verify original source files for items marked `fallback`.
- **Brief.** The adapter ran `mcp --inspect-only --brief`. The prompt allowed source evidence
  already included in the response to satisfy verification, while keeping search and read
  available when evidence was missing.
- **Timing and scope.** The runner timed the agent CLI process from launch to exit, including
  model responses and tool execution. Initial indexing and build time were excluded. Call
  counts include failed attempts and retries.
- **Scoring.** Answers were compared against expected values. Claude Code included an extra
  type in one Search answer. For Antigravity, the scorer extracted the single JSON array from
  surrounding prose; a consumer requiring bare JSON would have rejected all nine responses.
- **Tokens.** Codex reports input (including cached tokens) plus output; Claude Code reports
  input, cache reads, cache creation, and output; Antigravity reports `total_tokens`. Compare
  modes only within the same client—these totals cannot be used to calculate billing or quota
  savings.

Search and Inspect used identical instructions, whereas Brief was run later with revised
instructions. Run order was fixed, the sample size was small, and cache state, provider
behavior, and model versions were not controlled across runs. These figures describe the
tested workflows only; they do not isolate the effect of response compression alone, nor do
they predict time savings across an entire development task.

## Counterexample · editing C++ code

A separate synthetic editing task required changing specific behavior while preserving
unrelated behavior. Each client ran once per condition, and all six runs passed all six checks.
Although the code compiled and ran as expected, all three clients processed **more** tokens
with the graph tools despite making fewer calls.

Each cell shows search-only → graph-assisted results. Seconds cover the full CLI run.

| Client | Calls | Seconds | Tokens |
|---|---:|---:|---:|
| Codex | 6 → 4 | 17.96 → 19.72 | 67,285 → 84,901 |
| Claude Code | 7 → 6 | 6.89 → 7.34 | 6,799 → 8,705 |
| Antigravity | 9 → 6 | 52.27 → 50.17 | 38,585 → 40,010 |

## Per-run data for the lookup task

Values are listed in trial order, separated by slashes. Failed calls are included in total calls.

| Client | Mode | Calls | Seconds | Tokens | Failed calls |
|---|---|---:|---:|---:|---:|
| Codex | Search | 14 / 14 / 16 | 20.36 / 20.39 / 24.44 | 70081 / 86828 / 86679 | 0 / 0 / 0 |
| Codex | Inspect | 3 / 3 / 3 | 22.60 / 26.26 / 20.25 | 88583 / 88611 / 88579 | 0 / 0 / 0 |
| Codex | Brief | 1 / 1 / 1 | 17.57 / 15.98 / 17.19 | 51662 / 51876 / 51678 | 0 / 0 / 0 |
| Claude Code | Search | 20 / 19 / 21 | 15.84 / 14.23 / 15.63 | 14894 / 14209 / 14809 | 0 / 0 / 0 |
| Claude Code | Inspect | 3 / 3 / 5 | 7.17 / 7.65 / 8.60 | 11423 / 11441 / 12578 | 0 / 0 / 0 |
| Claude Code | Brief | 1 / 1 / 1 | 6.85 / 5.82 / 6.33 | 6592 / 6540 / 6594 | 0 / 0 / 0 |
| Antigravity | Search | 22 / 22 / 37 | 124.27 / 93.42 / 113.80 | 53152 / 48300 / 35078 | 0 / 0 / 14 |
| Antigravity | Inspect | 5 / 5 / 3 | 64.53 / 84.09 / 77.07 | 42742 / 46526 / 47695 | 0 / 0 / 0 |
| Antigravity | Brief | 4 / 5 / 2 | 71.54 / 83.23 / 77.24 | 44789 / 23030 / 45032 | 0 / 1 / 1 |

To benchmark on your own project, prepare an index and an answer key first. Keep the client,
model, question set, and cache policy fixed, alternate the order of modes, and record answer
accuracy alongside elapsed time and tokens. See [MCP setup](REFERENCE.md#mcp-over-stdio)
for the compact configuration. The original private inputs cannot be shared for an exact replay.
