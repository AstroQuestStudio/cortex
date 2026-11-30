# Script mode: `cortex run` / `cortex_run`

> One call instead of five. You send a small JSON script; Cortex runs its own tools in the same
> process, on the same index, and returns **only what you asked to keep**.

An agent that explores code usually chains calls: `find`, then `card` on the first hit, then
`impact` on it, then a `read`. Every call is a round trip, and every full output enters the model's
context even when only three lines of it mattered. Script mode lets the agent say the whole chain
once and decide, step by step, how much of each answer comes back.

It is **not** a code interpreter. A script is data: an array of steps, each one calling an existing
Cortex tool. There is no loop, no condition, no network, no file access of its own, and nothing is
executed that you did not already have as a tool. That is what makes it safe to expose to any agent
and deterministic to test.

## Quick example

```sh
cortex run -p MyProject -e '[
  {"id":"a","tool":"find","args":{"q":"where is the request body parsed"},"keep":{"ids":1}},
  {"id":"b","tool":"card","args":{"id":"$a.ids[0]"},"keep":{"lines":12}},
  {"id":"c","tool":"impact","args":{"id":"$a.ids[0]","tests":true},"keep":{"lines":8}},
  {"return":["b","c"],"budget":600}
]'
```

Step `a` finds the symbol; `$a.ids[0]` is its stable id (`S:path#symbol`), passed to `b` and `c`
without the agent copying anything; only `b` (the card, 12 lines) and `c` (the tests to rerun,
8 lines) come back, under 600 tokens.

Three ways to run a script:

| | |
|---|---|
| `cortex run script.json` | from a file (`-` reads standard input) |
| `cortex run -e '<json>'` | inline |
| MCP `cortex_run` | `{"script": [...], "project": "P", "allow_write": false}` |

On Windows PowerShell, quotes inside arguments to native programs are mangled: pass the script on
standard input instead, `'[{"tool":"help"}]' | cortex run -`, or from a file.

`cortex run -e '[{"tool":"help"}]'` lists the available tools (one line each). That is the only
thing an agent has to remember: the tool list does not need to sit in its context.

## The language

A script is a JSON array of **steps**. Alternatively an object `{"steps":[...], "return":[...],
"budget":N, "allow_write":true, "project":"P"}`. A step:

```json
{"id":"a", "tool":"find", "args":{"q":"…"}, "keep":{"ids":2}}
```

| Key | Meaning |
|---|---|
| `id` | Name of the step (letters, digits, `_`). Default `s1`, `s2`… Unique. |
| `tool` | `find ask card outline read overview impact path changed trace pack grep peek files docs docs_list list registre ui edit`, or `help`. A `cortex_` prefix is accepted. These are the MCP tools, with the same arguments. |
| `args` | The tool's arguments (see `{"tool":"help"}`). Short aliases are accepted: `q` for `question`, `id` for `cible`/`symbol`, `from`/`to` for `de`/`vers`, `dir`, `pattern`… |
| `keep` | Reduces the step's output before it counts toward the answer (see below). |

A step without `tool` configures the script: `{"return":["b","c"],"budget":600}`,
`{"allow_write":true}`, `{"project":"P"}`.

### Variables

Any string inside `args` (nested ones too) can use:

| | |
|---|---|
| `$a.ids[n]` | the n-th stable identifier (`S:`, `D:`, `F:`) printed by step `a`, in order of appearance, no duplicates; same extraction as the agent benchmark |
| `$a.files[n]` | the n-th file mentioned (from ids, or bare path lines such as `files` output) |
| `$a.lines[n]` | the n-th non-empty line |
| `$a.text` | the whole output |

Variables read the step's **full** output, not the reduced one: `keep` shapes what comes back, never
what the next step can use. `$$` is a literal `$`; a `$` that does not form a variable is left as
is. Referencing an unknown step, or an index that does not exist (`$a.ids[9]` when there are 3), is
an error of that step, with the count in the message.

### `keep`: reduce a step's output

Applied in this order, then a single line `… (N lines omitted)` says how much was removed:

| | |
|---|---|
| `ids:N` | keep the first N distinct ids; drop every line that mentions a later id (lines without ids stay) |
| `grep:"text"` | keep the lines containing the text (case-insensitive) |
| `lines:N` | keep the first N lines |
| `max_tokens:N` | keep whole lines up to about N tokens (chars / 4); only a single oversized line is cut |

### `return` and `budget`

`{"return":["b","c"],"budget":600}` returns steps `b` then `c` (default: every step, in order). The
budget is in tokens (about characters / 4; default 4000). When it is exceeded the answer is cut **by
whole lines**, never in the middle of one: the step in progress is truncated with `… (N lines
omitted)`, the next ones are dropped, and one last line names them
(`[budget 600 tokens reached: steps truncated or omitted: c]`). Steps that failed or were skipped
are always reported (one line each), even when not listed in `return`.

Each returned step appears as `== <id> <tool>` followed by its output.

### Errors never abort the script

| Situation | What you get |
|---|---|
| a tool answers with an error | `erreur : <message>` for that step |
| unknown tool, `run` itself, `web_*` | `erreur : outil inconnu « x »` |
| a step depends (`$a…`) on a failed or skipped step | `sautée : dépend de l'étape « a » (erreur ou sautée)` |
| `$a.ids[9]` out of range | `erreur : $a.ids[9] : seulement 3 élément(s)`; dependents are skipped |
| more than 10 s elapsed | remaining steps skipped: `délai de 10 s dépassé` (checked before each step) |
| malformed script (JSON, unknown key, duplicate id, more than 20 steps, `return` of an unknown step) | the script is refused as a whole with a precise message; nothing runs |

(Messages keep the French labels of the other Cortex outputs.)

## Safety

* **Read-only by default.** `edit` is refused unless the script says `"allow_write":true` (CLI:
  `--allow-write`). With it, `edit` behaves exactly like `cortex_edit` (atomic, undoable, guarded).
* **Same guard-rails as the original tools**: the steps call the very same code as the MCP server
  and the CLI, so `.env*` and secret paths are never read and nothing outside the indexed project is
  indexed. Script mode adds no capability that a tool call did not already have.
* **No code, no network.** The language cannot loop or branch, cannot spawn a process and has no
  I/O of its own. The `web` tools are not reachable from a script.
* **Limits**: 20 steps, 10 s (checked between steps; a single tool call is not interrupted), a
  4000-token return unless you set a budget.
* No recursion: a script cannot call `run`.

## Profiles: how little context the agent needs

`cortex mcp` keeps its default profile unchanged (all tools). Two switches shrink what the agent
has to carry:

| Command | Exposes | Definitions sent at every session start |
|---|---|---|
| `cortex mcp` (default) | the tools of always (23) | about 4,200 tokens |
| `cortex mcp --with-run` | default + `cortex_run` | about 4,500 tokens |
| `cortex mcp --compact` | `cortex_run` only | about 290 tokens |
| `cortex mcp --compact --with-find` | `cortex_run` + `cortex_find` | about 510 tokens |

In the compact profiles the other tools are not callable directly (a client cannot be surprised by
a tool it was not told about); scripts still reach all of them.
`cortex setup` registers the compact profile with `cortex_find` by default (`--full` for the
others).

## Benchmark

`cortex bench-run` replays 10 multi-step tasks on three public repositories (hono, flask, ripgrep;
commits pinned in `bench/public/*.json`, tasks in `bench/run/tasks.json`). Each task is run twice
with the **same steps**: once as separate tool calls (every full output comes back to the agent)
and once as one script with `keep` + `return` + `budget`. It counts calls, characters and tokens
returned (**tokens are characters / 4, an approximation**), checks that the key ids of the separate
run (the first three ids of each returned step) are present in the script's answer, and weighs the
tool definitions of each profile. Raw outputs: `bench/results-run/`.

Reproduce: `bench/run/run.sh` (fetches the pinned commits, indexes them in a private
`CORTEX_HOME`, runs the bench).

### Results (Cortex 0.8.0 + script mode, measured on 2026-11-30)

| | separate tool calls | one `cortex_run` |
|---|---|---|
| calls (10 tasks) | 28 | 10 |
| characters returned | 49,617 | 17,665 (**-64.4 %**) |
| tokens returned (chars / 4, approx.) | 12,405 | 4,417 |
| key ids kept (first 3 ids of every returned step) | | 51 / 51 |
| top-1 `find` id still in the answer | | 10 / 10 |

Per task, saved characters range from **0.1 %** (`flask-04-ask_tests`: `ask` already returns a
budgeted answer, so there was nothing to cut) to **87.7 %** (`hono-02-read_impact`: a 30-line
`read` and a 10-line `impact` out of full outputs). The full table is in
`bench/results-run/results.txt`, raw outputs of both modes per task in the same folder.

Weight of the tool definitions (what the agent carries from the first message of every session):

| Profile | Tools | Definitions (chars / 4, approx.) |
|---|---|---|
| default (`cortex mcp`, unchanged) | 23 | 4,235 tokens |
| default + `cortex_run` (`--with-run`) | 24 | 4,524 tokens |
| `--compact` | 1 | 290 tokens |
| `--compact --with-find` (what `cortex setup` registers) | 2 | 511 tokens |

What these numbers do **not** say, honestly:

* The saving comes from the `keep` choices of the script author. They are reasonable ones (the
  first 3 hits of a `find`, 8 to 30 lines of a card, a read or an impact list), but an agent that
  already limits every call (`budget`, short questions) would save less; the unavoidable part is
  the full output of intermediate steps that the agent never needed to see.
* The "facts" check is deliberately modest: ids kept, not "answer quality". Two things come out of
  it: all the key ids survive, and one `find` (`hono-02`) did not put the expected file in its top
  hits in either mode, which is a ranking miss of `find`, not of script mode.
* Writing the script costs the agent output tokens: 3,460 characters for the 10 scripts (about 86
  tokens each, `bench-run` sums them as `chars_in`), against 1,416 characters of tool-call
  arguments in the separate mode (a lower bound: it does not count the ids the agent has to copy
  from the previous answers, which the script passes by variable).
* Engine time in the same process is not the point: 292 ms (separate) vs 341 ms (script) over the
  10 tasks, after a warm-up pass. What disappears are the model round trips (28 → 10 here), which
  `bench-run` cannot measure.
* Tokens are characters / 4: an approximation, not a tokenizer.


## Where the idea comes from

Script mode applies to *reading code* a principle that others have shown for tool calls in
general: let the model write one small program instead of N round trips, and keep intermediate
data out of its context.

* Cloudflare, *Code Mode: the better way to use MCP* and the Cloudflare MCP server
  ([blog.cloudflare.com/code-mode-mcp](https://blog.cloudflare.com/code-mode-mcp/)): two tools
  (`search`, `execute`) whose code runs in a sandbox, so the tool surface stays at about a thousand
  tokens whatever the API size.
* Anthropic, *Code execution with MCP: building more efficient agents*
  ([anthropic.com/engineering/code-execution-with-mcp](https://www.anthropic.com/engineering/code-execution-with-mcp)):
  progressive disclosure of tools, filtering large results in the execution environment before the
  model sees them.
* mcp-use, *Code Mode* ([docs.mcp-use.com/python/client/code-mode](https://docs.mcp-use.com/python/client/code-mode)):
  `search_tools` + `execute_code` over MCP servers.

Cortex takes the idea, not the code (none was copied). The difference is deliberate: where those
systems run model-written JavaScript or Python in a sandbox, Cortex runs a **declarative** script
(no interpreter to sandbox, deterministic, testable), because the thing being chained here is a
fixed, small family of read-only tools. `{"tool":"help"}` plays the role of their tool search.
