# Quickstart: from zero to "my agent uses Cortex"

Cortex gives your coding agent (Claude Code, Cursor, Codex CLI, Gemini CLI, VS Code…) a local
index of your code, so it finds, reads and checks things in a few small answers instead of
grepping and opening whole files. This page takes about two minutes. You do not need to understand
anything first.

## 1. Install (one line)

```sh
# Linux, macOS
curl -fsSL https://raw.githubusercontent.com/AstroQuestStudio/cortex/main/install.sh | sh
# Windows (PowerShell)
irm https://raw.githubusercontent.com/AstroQuestStudio/cortex/main/install.ps1 | iex
```

Open a **new terminal** afterwards so that `cortex` is on your `PATH` (`cortex --version` should
answer).

## 2. Set up your project (one command)

```sh
cd your-project
cortex setup
```

That single command, in order:

1. **indexes** the project (seconds; the index then refreshes itself on every call),
2. **registers** the Cortex MCP server in Claude Code (`claude mcp add --scope user …`), in the
   *compact* profile (see below), and prints the settings for Cursor, Codex CLI, Gemini CLI and
   VS Code,
3. **installs the `cortex` skill** (`~/.claude/skills/cortex/SKILL.md`), which teaches the agent
   when and how to use it,
4. **checks that everything answers**: it starts the real MCP server, asks it for its tools and
   runs a two-step script, then tells you what it saw.

It ends with a message like:

```
Ready. Restart your agent session (the MCP server is loaded when it starts), then try:
  In your agent:   "Use cortex_run to find where router is handled and who calls it."
  In a terminal:   cortex find "router"
```

Nothing is interactive and nothing leaves your machine. Useful options: `cortex setup <path>`,
`--name <Name>`, `--full` (register all tools), `--no-register` (do not touch Claude Code),
`--no-skill`, `--force` (re-register), `--shortcut` (also add the app icon to the Start menu and Desktop, Windows).

## 3. Use it

Restart your agent, then just ask it questions about your code, e.g.

> *Where is the session cookie signed, and what breaks if I change it?*

The agent calls Cortex instead of grepping. You can also try it by hand:

```sh
cortex find "where are sessions signed"      # where is X?
cortex card S:src/session.ts#sign            # what is it, who calls it, which tests (id copied from find)
cortex impact S:src/session.ts#sign --tests  # what breaks, which tests to rerun
```

## Prefer to look? `cortex app`

```sh
cortex app
```

opens a window (no browser bar) on the **Brain**, the visible graph of your code, where the symbols
your agent touches light up live; **you** search your indexed projects over it with Ctrl K, read a
symbol's card and code, export a PNG or a standalone HTML page. Read-only, local, works offline
([APP.md](APP.md)). On Windows, `cortex app --install` (or `cortex setup --shortcut`) adds a
**Cortex** icon to the Start menu and the Desktop.

## The compact profile (small context, on purpose)

Every tool an MCP server offers costs the agent context tokens at every session, before you have
typed anything. Cortex's full set of tool definitions weighs about 4,200 tokens. The profile
`cortex setup` registers, `cortex mcp --compact --with-find`, exposes just two tools (about 500 tokens in all): `cortex_find`
and **`cortex_run`**, which runs a small JSON script made of any Cortex tool, in one call, and
returns only what the agent asked to keep (see [RUN.md](RUN.md); measured numbers are there too).
Prefer the classic one-tool-per-question layout? `cortex setup --full`.

## Cortex + Spectra: see, locate, fix, prove

Cortex understands the **code**. [Spectra](https://github.com/AstroQuestStudio) (AstroQuest's
browser-driving MCP server; no public release yet, follow the AstroQuestStudio organisation for its
repository) lets an agent **see and check the screen**: open the app, read the console, replay a
recipe, take a snapshot. Together they close the loop an agent needs to fix a UI bug without
guessing:

1. **See**: Spectra loads the page and captures the broken screen or the console error (with its
   stack).
2. **Locate**: Cortex turns that evidence into code. `cortex trace pile.json` maps a stack (browser
   console, Node, vitest, Rust panic, or Spectra's console JSON) to the exact source symbols through
   source maps; `cortex ui "Save changes" --testid save-btn` goes from what is on screen to the
   component that renders it; `cortex pack "<bug description>"` lists likely files, tests and docs.
3. **Fix**: `cortex card` / `cortex read` for the code, `cortex impact <id>` before the edit,
   `cortex edit` for atomic changes.
4. **Prove**: Spectra replays the recipe and shows the error is gone; `cortex impact --tests` says
   which tests to run.

The loop is already written as a ready-made skill (`skills/aq-boucle/SKILL.md`, in French), and
`cortex trace` and `cortex pack` work today with or without Spectra (any stack text or bug description will do).

## Other agents, by hand

`cortex setup` prints these with the right path for your machine. The server is always
`cortex mcp --compact --with-find` (compact) or `cortex mcp --with-run` (all tools):

| Agent | Where | What |
|---|---|---|
| Claude Code | command | `claude mcp add --scope user cortex -- cortex mcp --compact --with-find` |
| Cursor | `~/.cursor/mcp.json` | `{ "mcpServers": { "cortex": { "command": "cortex", "args": ["mcp", "--compact", "--with-find"] } } }` |
| Gemini CLI | `~/.gemini/settings.json` | same JSON as Cursor |
| Codex CLI | `~/.codex/config.toml` | `[mcp_servers.cortex]` with `command = "cortex"`, `args = ["mcp", "--compact", "--with-find"]` |
| VS Code (agent mode) | `.vscode/mcp.json` | `{ "servers": { "cortex": { "type": "stdio", "command": "cortex", "args": ["mcp", "--compact", "--with-find"] } } }` |

For agents without MCP (or a skill), paste [skills/cortex/SKILL.md](../skills/cortex/SKILL.md) into
`AGENTS.md` / `CLAUDE.md` / your rules file: everything is also available from the shell
(`cortex find`, `cortex run -e '<json>'`…).

## If something does not work

| Symptom | Fix |
|---|---|
| `cortex: command not found` | open a new terminal; or run the install line again |
| `cortex setup` says Claude Code was not found | it printed the exact `claude mcp add …` line to run once Claude Code is installed |
| the agent does not seem to use Cortex | restart the agent session; check `claude mcp list` shows `cortex`; ask it explicitly once ("use cortex_run") |
| answers look outdated | they cannot: the index refreshes on each call; `cortex update <Name>` forces it |
| two projects share a name | `cortex setup --name <OtherName>` |
| remove everything | `claude mcp remove cortex --scope user`, delete `~/.claude/skills/cortex`, and `~/.cortex` for the indexes |

More: [RUN.md](RUN.md) (script mode), [PACK.md](PACK.md), [TRACE.md](TRACE.md),
[BENCHMARKS.md](BENCHMARKS.md).
