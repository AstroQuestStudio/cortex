# `cortex app`: Cortex for humans

> The **brain** of your code, drawn live, and a small search engine for your own projects. One
> window, no browser bar, nothing to install, read-only.

![The Brain view of Recoil: 78,059 symbols and 75,965 resolved calls, grouped by folder](assets/brain.png)

<sub>The Brain view on [Recoil](https://github.com/beyond-all-reason/RecoilEngine) (3,141 files):
78,059 symbols, 75,965 resolved calls. Every dot is a function, a class or a type of the real index;
every line is a call Cortex resolved. Nothing is invented.</sub>

Your agent talks to Cortex through MCP or the command line, as before. `cortex app` is the other
side of the table. It opens on the **Brain**, the visible graph of your code; **Ctrl K** searches on
top of it; and when your agent calls Cortex, **the nodes it touches light up in real time**, so you
watch it think through your code.

```sh
cortex app                   # opens the window
cortex app --project MyApp   # starts on a given project
cortex app --no-open         # only prints the URL (open it in any browser)
```

On Windows, `cortex app --install` adds a **Cortex** shortcut (with the Cortex icon) to the Start
menu and the Desktop; `cortex setup --shortcut` does the same at the end of the setup.
`cortex app --uninstall` removes them. Shortcuts are **Windows-only for now**: on Linux and macOS
the window opens the same way (Edge or Chrome in `--app` mode, else your default browser), but there
is no launcher entry yet.

## The Brain

The home screen. Nodes are the symbols of the project (functions, methods, classes, types,
constants; not imports or doc headings), lines are the **calls Cortex resolved** (never a guessed
one), and everything is grouped **folder > file > symbols**: a folder is a disc, its files are discs
inside it, its symbols are the dots inside those. The bar at the bottom says the real numbers:
symbols, resolved calls, files, how long the layout took and whether it came from the cache, and how
many symbols are not drawn (imports and doc headings).

* **Move**: drag to pan, wheel to zoom (towards the cursor), double-click a node to zoom on it or
  the background to fit the whole project (`0` or `H`).
* **Levels of detail**: far away you see the folders as clusters with their names; closer, the
  files; closer still, the names of the functions (the most connected first, collisions avoided).
* **Hover** a node to light its neighbours (its callers and callees) and see its name, kind, file and
  number of links. **Click** it to open its card, code and impact in the panel on the right (`Esc`
  closes it).
* **Ctrl K** (or `/`) opens a search palette over the brain: pick a result and the view flies to the
  node.
* **Live**: every call your agent makes (MCP or command line: `find`, `card`, `read`, `impact`,
  `cortex_run`...) lights the symbols it returned or consulted, with a trail between successive
  points of attention and the name of the node while it glows. A small caption says what the agent
  did (`Agent · find · where is X · 12 ids`). The app only reads: see *The activity journal* below.
* **Export** (top right): a **high-resolution PNG** of the current view (3840 px wide, labels
  included), or a **standalone HTML page** with the data embedded (one file, works offline, nothing
  to host: send it, attach it or publish it as is).
* **Capture** (`C`): full-screen without any interface, with a slow rotation, for screen recording.
  `Esc` leaves it.
* `F` shows the live frame rate.

### How it is made

* **The layout is computed in Rust**, not in the browser, on all cores (rayon). Each folder is packed
  from its children (sub-folders and files) by a small force simulation (no overlap, springs between
  children that call each other, gravity), from the deepest folders up to the root; the symbols of a
  file are then laid in a sunflower inside its disc. It is deterministic, and it is **a drawing**:
  proximity means "same folder" and "calls each other", the distances mean nothing else.
* **Cached in the index**: the result is stored next to the project's index (`brain-v1.bin`) and
  reused until the index changes (it is keyed on the index segments and the layout version); a chip
  offers to update the graph when the index moved.
* **Compact binary**, not JSON: `GET /api/brain` returns a 64-byte header and typed arrays
  (positions as `Float32`, links as `Uint32` pairs, kinds as bytes, then the names), which the page
  reads as `Float32Array` / `Uint32Array` views without parsing.
* **WebGL2, written by hand** (no 3D framework, no CDN): one draw call per layer: folder halos, file
  halos, all the links (one `LINES` call, long links fainter), all the nodes (one instanced
  quad call, additive so that density becomes brightness), and the glow of the lit nodes. Labels are
  a 2D layer on top. Picking uses a spatial grid on the CPU. WebGPU is not used (WebGL2 only).

### Measured

Real projects, release build, a laptop-class **integrated GPU** (AMD Radeon Graphics, Direct3D 11
through ANGLE), a 1344 x 745 window at device pixel ratio 1. The frame rate comes from a scripted
8-second camera path (zoom from the whole project to node level and back, with a sideways sweep,
so every level of detail is drawn); times come from the page and the server, not from estimates.

| Project | Nodes | Links | Layout in Rust (extract + layout, fresh) | First frame, fresh / cached | Frame rate (vsync, 144 Hz screen) | Frame rate (vsync off) |
|---|---|---|---|---|---|---|
| ripgrep | 3,728 | 7,554 | 6 + 2 ms | 91 / 65 ms | 139 fps | 745 fps |
| hono | 3,108 | 2,132 | 10 + 5 ms | 66 / 54 ms | 139 fps | 497 fps |
| Recoil | 78,059 | 75,965 | 32 + 174 ms | 422 / 150 ms | 144 fps (p95 7.0 ms) | 767 fps |
| DCS-Modding (Lua) | 85,792 | 48,830 | 43 + 112 ms | 438 / 143 ms | 143 fps (p95 7.0 ms) | 595 fps |
| a large private monorepo | 174,606 | 403,191 | 43 + 296 ms | 737 / 427 ms | 144 fps (p95 7.0 ms) | 626 fps (p95 4.6 ms) |

"First frame" is counted from the start of the request (including the server's layout when it is not
cached, and the transfer) to the first image drawn. With the screen's refresh rate as the ceiling
(144 Hz here), every run holds it with a 7 ms 95th percentile; "vsync off" lifts the cap to show the
headroom (it counts animation-frame callbacks, a measure of what the GPU can be fed, not of what a
screen can show). Where the 100,000 nodes target is concerned, the largest real project available
here, 174,606 nodes and 403,191 calls, runs at 626 fps uncapped. The biggest index of the machine
has 507,907 symbols but they are almost all documentation headings, which the Brain does not draw
(357 nodes), so it says nothing about rendering speed; no real project beyond 175,000 drawn nodes
was available to measure. These are numbers from one machine, one GPU and one window size.


![Zoomed in on the pathfinding code of Recoil: folders, files and function names appear as you get closer; the glowing node is the symbol an agent just asked about](assets/brain-zoom.png)

## The other views

![cortex app: search results on the left, code of the selected symbol on the right](assets/app.png)

<sub>The Search view on [hono](https://github.com/honojs/hono) (422 files): the search "verify
signature", the code of the first result. The pill next to the result count is the real time of the
engine.</sub>

## What you can do

| View | |
|---|---|
| **Brain** | The home screen, described above. |
| **Search** | Type, results appear as you type (60 ms debounce), with the **real engine time** of each search (`6 ms`) next to the count. Three modes: *Symbols* (`find`: natural language, English or French, or keywords), *Text* (`grep`, with the enclosing function), *Files* (name fragment or glob). |
| **Card / Code / Impact** | The right panel shows what Cortex says about the selected result: the **card** (signature, role, callers, callees, tests), the **code** (exact lines, lightly colored), the **impact** (dependents by depth, or the tests to run). Every blue identifier (`S:path#symbol`) is clickable; *Copy id* puts it on your clipboard so you can paste it to your agent. For a file, the card is its outline. |
| **Script** | Write a [`cortex_run`](RUN.md) script, run it, see the result with its size in tokens (about characters / 4) and the status of each step. Always read-only: `edit` is refused, whatever the script says. |
| **Activity** | The calls your agent makes (tool, argument, project, time, size), live. Click one to open it. |

The footer shows the size of the index (files, symbols, lines) and its **freshness**, measured for
real every few seconds: how long ago it was checked, how long the check took, how many files it had
to re-read. The index refreshes itself exactly as it does for your agent.

Keyboard first: `Ctrl K` (or `/`) search, `↑` `↓` move, `Enter` open the code, `1` `2` `3` card /
code / impact, `Alt 1 2 3` mode, `Alt ←` back, `Esc` clear, `Ctrl Enter` run the script, `?` help.
The interface follows your browser language (French or English).

Everything shown is a real output of Cortex's tools, only styled: nothing is generated or invented.

## How it works

`cortex app` is part of the main binary (no companion program). It starts a tiny HTTP server (the
standard library only, four worker threads) on `127.0.0.1`, serves **one embedded HTML file** (plain
JavaScript, no framework, no CDN, no font download: it works offline), and answers a JSON API by
calling directly the same internal functions as the MCP server and the CLI: no subprocess, no second
implementation. The index is memory-mapped, so it stays loaded between requests. Calls are
serialized (one tool call at a time), which costs nothing at these durations and keeps the
incremental index update safe.

| Endpoint (all `GET`, except one) | Calls |
|---|---|
| `/api/projects`, `/api/status?project=` | the indexed projects; size and freshness of one |
| `/api/find`, `/api/grep`, `/api/files` | `cortex_find`, `cortex_grep`, `cortex_files` |
| `/api/card`, `/api/read`, `/api/outline`, `/api/impact`, `/api/overview` | the tools of the same name |
| `/api/activity` | the activity journal (with the symbols each call touched) |
| `/api/brain?project=` | the Brain: layout computed in Rust, cached, returned as a binary blob |
| `POST /api/script` | `cortex_run`, **read-only** |

## Security

The window is a web page served from your machine, so it is locked down:

* **Local only**: the server listens on `127.0.0.1` and on a **random free port** (`--port` to
  force one).
* **A token per launch**: 128 random bits in the URL (`?t=…`). Without it the page and the API answer
  `403`. The page keeps it in memory and sends it in a header; nothing is stored.
* **`Host` header checked** (`127.0.0.1:<port>` or `localhost:<port>` only), which defeats **DNS
  rebinding**; `Origin`, when present, must be the same origin.
* **No CORS**: no `Access-Control-*` header is ever sent, so no other web page can read the answers.
* **Read-only**: every endpoint is a `GET`; any other method answers `405`. The only `POST`,
  `/api/script`, runs a script with writing disabled (the `edit` tool is refused even if the script
  says `allow_write`). The only thing the app ever writes is what any Cortex call already writes:
  the index refresh in `~/.cortex`, and the activity journal below.
* **Strict CSP** (`default-src 'none'`, scripts with a per-launch nonce, no framing), **no external
  resource**: the page contains no URL to the outside world. All file contents are HTML-escaped.
* Same guard-rails as the tools: `.env*` and secret paths are never read, nothing outside the
  indexed projects is reachable.

These rules are covered by unit tests (routing, token, `Host`, `Origin`, method refusal, no CORS,
read-only script) and by an end-to-end test that starts the server on a free port and queries the
API.

## The activity journal

To show what your agent does, every Cortex tool call (MCP or CLI) appends one line to
`~/.cortex/activity.jsonl`: the tool, a short summary of its main argument (the question, the id…),
the project, the duration and the size of the answer, and the first 24 identifiers the call returned
(`S:path#symbol`: the symbols it **touched**, which the Brain lights up). **Never the answer itself,
never code.** The file stays on your machine, is capped (the last 500 lines are kept above 512 KB),
and is switched off with `CORTEX_NO_ACTIVITY=1`.

## The window

`cortex app` opens Microsoft Edge or Google Chrome in `--app` mode (a window without a browser bar)
with a profile of its own (`~/.cortex/app-profile`), so closing the window ends the program; Edge is
tried first on Windows (it is always there). If neither is found, your default browser opens the page
and the program stops by itself a few minutes after the page is closed. Usual install paths are
searched on Windows, macOS and Linux.

## Cost

Nothing changes for searches done by your agent: `cortex app` adds no work to them (the activity
journal is one small append per call).

Measured with `cortex bench-latence -p bench-hono --questions bench/public/hono.json` (hono, 422
files, release builds, four alternated runs of the binary without and with the app, medians; run to
run the noise is about 1 ms):

| | without the app | with the app |
|---|---|---|
| open the index | 0.38 ms | 0.45 ms |
| median query (`find`) | 4.70 ms | 5.01 ms (ranges 3.77 to 5.28 and 4.54 to 5.61: indistinguishable) |
| query p95 | 7.89 ms | 7.40 ms |
| `card` | 0.63 ms | 0.58 ms |
| `grep` | 9.29 ms | 8.38 ms |
| release binary | 30,766,592 bytes | 31,006,720 bytes (+240,128, +0.8 %: the server, the page, the icon) |

The search code itself is untouched: the app is a separate module on top of the existing tools.
