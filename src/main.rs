//! Cortex — moteur de contexte code ultra-rapide pour assistants IA.
//!
//! Indexe un projet (gitignore-aware, parallèle) et permet une recherche
//! token-optimale. Conçu pour remplacer Grep/Read aveugles : on trouve le
//! contexte EXACT au lieu de tout lire.

mod activity;
mod aimd;
mod app;
mod atlas;
mod banc_agent;
mod batch;
mod bench;
mod bench_combo;
mod bench_run;
mod brain;
mod comparatif;
mod config;
mod confsym;
mod cpp;
mod dash;
mod edit;
mod engine;
mod extract;
mod fx;
mod galaxy;
mod generalisation;
mod glsl;
mod graph;
mod ids;
mod index;
mod infra;
mod kotlin;
mod lang;
mod latence;
mod lua;
mod mcp;
mod outils;
mod par;
mod peek;
mod profile;
mod rust_refs;
mod scrape;
mod script;
mod search;
mod semantic;
mod setup;
mod sourcemap;
mod stem;
mod symbol;
mod textsearch;
#[cfg(feature = "ui")]
mod ui_locate;
mod walk;
#[cfg(feature = "web")]
mod web;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "cortex",
    version = concat!(env!("CARGO_PKG_VERSION"), " — by AstroQuest"),
    about = "Cortex — code context engine for AI agents (find, card, read, impact…), by AstroQuest"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    /// Thread count for all parallel code (default: one per logical core;
    /// also `CORTEX_THREADS`).
    #[arg(long, global = true)]
    threads: Option<usize>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Indexes a project (path) under a name. E.g. cortex index . --name MyProject
    Index {
        /// Path of the project to index (default: current directory).
        path: Option<PathBuf>,
        /// Project name (default: folder name).
        #[arg(short, long)]
        name: Option<String>,
    },
    /// Updates the atlas: full walk, compares size + blake3 hash of each file on
    /// disk (independent of git: uncommitted work is seen), then writes a delta
    /// segment (or rebuilds if the change is massive).
    Update {
        /// Name of an already indexed project.
        name: String,
        /// Path (default: the root recorded in the index).
        path: Option<PathBuf>,
        /// Fast: the freshness check (mtime/size read from directories, new files
        /// under the same exclusion rules), without re-reading or hashing unchanged
        /// files. No git.
        #[arg(long)]
        changed: bool,
    },
    /// Shows the stats of an existing index (files, lines, symbols, languages).
    Stats {
        /// Name of the indexed project.
        name: String,
    },
    /// WHERE IS X? Symbols ranked for a question (BM25F: camelCase names, paths,
    /// file headers, doc-comments, file bodies; FR/EN stemming, FR<->EN synonyms,
    /// typo tolerant). One line per symbol: stable id `S:path#name`, kind, range;
    /// role of the first ones.
    Find {
        /// Natural-language question or keywords (FR or EN).
        question: String,
        #[command(flatten)]
        c: Commun,
    },
    /// ASK in one call: intent (locate / explain / impact / path / module) by rules, then
    /// the best facts for the question (definition + signature, callees, callers, tests,
    /// key body lines) picked greedily under the token budget `-b` (default 600), with a
    /// redundancy penalty. Replaces find -> card -> read.
    Ask {
        /// Question in natural language (FR or EN); may name symbols, files or folders.
        question: String,
        #[command(flatten)]
        c: Commun,
    },
    /// Alias of `find` (compatibility).
    Query {
        question: String,
        #[command(flatten)]
        c: Commun,
    },
    /// WHAT IS IT? Card of a symbol: signature, role, callees, callers (with call
    /// site), importers, tests, homonyms. Input: id, name, path:line; a file gives
    /// its outline.
    Card {
        cible: String,
        #[command(flatten)]
        c: Commun,
    },
    /// Alias of `card` (compatibility; `-d`/`-l` accepted and ignored).
    Explain {
        symbol: String,
        #[arg(short, long, default_value_t = 1)]
        depth: usize,
        #[arg(short, long, default_value = "signatures")]
        level: String,
        #[command(flatten)]
        c: Commun,
    },
    /// Alias of `card` + the docs (docs/**/*.md) that cite the symbol.
    Context {
        symbol: String,
        #[command(flatten)]
        c: Commun,
    },
    /// WHAT DOES THIS FILE CONTAIN? Role, imports, importers, nested symbols with
    /// ranges and exports. Input: F:path, path, unique suffix (`useX.ts`).
    Outline {
        cible: String,
        #[command(flatten)]
        c: Commun,
    },
    /// SHOW THE CODE: the exact lines of a symbol (doc section, file, or range
    /// `path:12-40`), numbered.
    Read {
        cible: String,
        /// Context lines on each side.
        #[arg(short = 'C', long = "contexte", default_value_t = 0)]
        contexte: u32,
        /// BIG symbol (> 80 lines): only the lines relevant to this question (signature always,
        /// then ranked line windows with ABSOLUTE line numbers, "… N lines omitted" between).
        #[arg(long = "autour")]
        autour: Option<String>,
        /// With --autour: cap on the lines shown (default min(60, a quarter of the symbol)).
        #[arg(long = "max-lignes")]
        max_lignes: Option<usize>,
        #[command(flatten)]
        c: Commun,
    },
    /// HOW DOES THIS MODULE WORK? Files and roles, entry points (imported from
    /// outside), outgoing/incoming dependencies, external packages.
    Overview {
        /// Folder (relative to the project root; `.` = whole project).
        dossier: String,
        #[command(flatten)]
        c: Commun,
    },
    /// WHAT BREAKS IF I CHANGE THIS? Transitive callers (and importers) by depth,
    /// with call sites, and tests to re-run.
    Impact {
        /// Symbol id / file / name. With `--tests`: any number (empty = uncommitted files, from git).
        cible: Vec<String>,
        /// Depth (1 to 6).
        #[arg(short, long, default_value_t = 3)]
        depth: usize,
        /// TESTS TO RUN for the change (ranked test files + the command to run them). With no target:
        /// the uncommitted files; else the given ids/files.
        #[arg(long)]
        tests: bool,
        /// With --tests: also the Spectra recipes (`.spectra/recipes/*.json`) whose screens depend on the change.
        #[arg(long)]
        parcours: bool,
        /// With --tests: files changed since this git ref (branch, `HEAD~3`...), work in progress included.
        #[arg(long)]
        depuis: Option<String>,
        /// With --tests: files changed by this commit.
        #[arg(long)]
        commit: Option<String>,
        /// With --tests: max tests listed (default 30).
        #[arg(long, default_value_t = 30)]
        max: usize,
        /// With --tests: bare output, one test path per line (`npm run test:resume -- $(cortex impact --tests --liste)`).
        #[arg(long)]
        liste: bool,
        #[command(flatten)]
        c: Commun,
    },
    /// HOW DOES A REACH B? Shortest call path (else import path), in either
    /// direction.
    Path {
        de: String,
        vers: String,
        #[command(flatten)]
        c: Commun,
    },
    /// WHAT DID I CHANGE? Uncommitted files (git), touched functions, their callers
    /// outside the work in progress and the tests to re-run.
    Changed {
        #[command(flatten)]
        c: Commun,
    },
    /// WHAT DID THE OTHER AGENTS READ? Registry of a mission (set `--mission`/`CORTEX_MISSION` on card/read): who read which ids.
    Registre {
        /// Mission id (default: `CORTEX_MISSION`).
        mission: Option<String>,
        #[arg(short, long)]
        project: Option<String>,
        /// Lines shown (most recent).
        #[arg(long, default_value_t = 30)]
        max: usize,
        /// Forget the mission.
        #[arg(long)]
        clear: bool,
    },
    /// BENCH of `pack` on git history: does the budgeted context contain the files the commit really touched?
    BenchPack {
        /// JSON: [{commit, tache?, fichiers|sources}] (bench/pack/taches.json).
        file: PathBuf,
        #[arg(short, long)]
        project: Option<String>,
        /// Budget in tokens per task.
        #[arg(short, long, default_value_t = 3000)]
        budget: usize,
        /// Take N entries spread over the file (0 = all).
        #[arg(long, default_value_t = 0)]
        echantillon: usize,
        /// Ranking only (no rendering, no baselines): mean recall at 10/20/40 files, to tune weights.
        #[arg(long)]
        rapide: bool,
        #[arg(short, long)]
        verbose: bool,
    },
    /// BENCH of `impact --tests` on git history: do the selected tests contain those the commit changed?
    BenchTests {
        /// JSON: [{commit, sources, tests}] (bench/pack/tests.json).
        file: PathBuf,
        #[arg(short, long)]
        project: Option<String>,
        #[arg(long, default_value_t = 0)]
        echantillon: usize,
        #[arg(short, long)]
        verbose: bool,
    },
    /// AGENT bench (architecture v2 §7): replays comprehension tasks with and
    /// without Cortex (rg + file reads); calls, tokens read, facts covered.
    BenchAgent {
        /// Tasks file (default: `$CORTEX_BENCH_DIR/agent_tasks.json`, else
        /// `bench/agent_tasks.json`).
        file: Option<PathBuf>,
        #[arg(short, long)]
        project: Option<String>,
        /// Prints the output of each call.
        #[arg(short, long)]
        verbose: bool,
        /// Only plays tasks whose id contains this text. `peek` = the test-log bench
        /// (`bench/agent-peek/taches.json`: full Read vs `cortex peek`, no project needed).
        #[arg(long)]
        tache: Option<String>,
        /// Token budget of the `ask` arm (default 600).
        #[arg(long, default_value_t = 600)]
        budget_ask: usize,
    },
    /// Relevance bench: runs each question of a JSON file and computes top-1,
    /// top-5 and MRR on the rank of the expected file.
    Bench {
        /// Bench JSON file ({"project": .., "queries": [{"q","expect":[..]}]}).
        file: PathBuf,
        /// Project to query (default: the file's "project" field).
        #[arg(short, long)]
        project: Option<String>,
        /// Prints the detail of each question (otherwise only failures).
        #[arg(short, long)]
        verbose: bool,
        /// Engine measured: only `atlas` exists (the old v1 engine was removed;
        /// its reference is frozen: 72.0% / 88.0% / MRR 0.776).
        #[arg(short = 'm', long, default_value = "atlas")]
        moteur: String,
    },
    /// COMPARATIVE bench (architecture v2 §11): same questions, same judge, same
    /// corpus for keyword ripgrep, pure BM25, dense RAG, RRF hybrid and Cortex.
    /// Top-1/top-5/MRR, latency, build, tokens read by the agent. Dense and hybrid
    /// need a `--features bench` build.
    BenchCompare {
        /// Bench JSON file (same format as `cortex bench`).
        file: PathBuf,
        /// Project to query (default: the file's "project" field).
        #[arg(short, long)]
        project: Option<String>,
        /// Does not measure the full build of a Cortex atlas (about 1 min).
        #[arg(long)]
        sans_construction: bool,
        /// Results JSON folder (default: `$CORTEX_BENCH_RESULTS`, else
        /// `$CORTEX_BENCH_DIR/resultats`, else `bench/resultats`).
        #[arg(long)]
        sortie: Option<PathBuf>,
    },
    /// ULTRA-FAST full-text search in file contents (replaces grep). Multithreaded,
    /// scans only indexed files (no re-walk of node_modules).
    Grep {
        /// String/word to look for in file contents.
        needle: String,
        /// Limit to one project (default: all active projects).
        #[arg(short, long)]
        project: Option<String>,
        /// Case sensitive (default: insensitive).
        #[arg(short = 's', long)]
        case_sensitive: bool,
        /// Max number of results.
        #[arg(short, long, default_value_t = 60)]
        max: usize,
        /// Output budget in approximate tokens.
        #[arg(short, long, default_value_t = 2000)]
        budget: usize,
        /// Skips the automatic freshness check (directory read) before answering.
        #[arg(long)]
        no_refresh: bool,
    },
    /// READ THE RIGHT SPOT of a big text file (test log, cargo output, server log, big JSON,
    /// big source) WITHOUT reading it all: the best-ranked numbered line windows for a question
    /// (BM25 per line + failure signals), grouped, deduplicated, capped. No question: summary
    /// (header, totals, first failures, end). `--erreurs`: failure blocks only (name, assertion,
    /// file:line). Works on ANY text file, indexed or not.
    Peek {
        /// File to read (any text file, absolute or relative to the current folder).
        fichier: PathBuf,
        /// What you look for (FR or EN; identifiers, paths and codes are searched as written).
        question: Vec<String>,
        /// Only the failure blocks (FAIL, error[E…], panic, AssertionError, ×/✗…) with context.
        #[arg(short = 'e', long)]
        erreurs: bool,
        /// Cap on the lines shown.
        #[arg(long = "max-lignes", default_value_t = peek::MAX_LIGNES_DEFAUT)]
        max_lignes: usize,
        /// Lines of context on each side (default: 2 before, 3 after; failure blocks: up to 20).
        #[arg(short = 'C', long = "contexte")]
        contexte: Option<usize>,
    },
    /// WHAT DO I NEED FOR THIS TASK? Minimal context for a task description, under a token budget
    /// (`-b`, default 3000): the likely files (task text + files that changed together before),
    /// key symbols with their callers, tests, docs, recent changes, Spectra journeys. Ids to reuse.
    Pack {
        /// The task, in words (FR or EN).
        tache: Vec<String>,
        /// History cut: only commits before this one count (benchmarks).
        #[arg(long)]
        avant: Option<String>,
        #[command(flatten)]
        c: Commun,
    },
    /// WHERE DID THIS ERROR COME FROM? From a stack trace (browser console text, Node/vitest/Rust
    /// panic, or Spectra JSON: docs/TRACE.md) to the exact source symbols: resolves source maps
    /// (Vite dev server inline maps, `.map` files, `--maps <dist>`), shows the code around and the
    /// callers. Reads FILE, `-` or stdin, or `--texte`.
    Trace {
        /// File holding the stack (text or JSON); `-` or absent: standard input.
        fichier: Option<PathBuf>,
        /// The stack given directly.
        #[arg(long)]
        texte: Option<String>,
        /// Folders (or .map files) holding the maps of a build (repeatable).
        #[arg(long)]
        maps: Vec<PathBuf>,
        /// Extra HTTP host allowed to serve maps (localhost is always allowed).
        #[arg(long)]
        hote: Vec<String>,
        /// Lines of code around each frame (default 2).
        #[arg(long)]
        contexte: Option<u32>,
        /// No network: maps on disk only.
        #[arg(long)]
        hors_ligne: bool,
        #[command(flatten)]
        c: Commun,
    },
    /// EDIT MANY FILES IN ONE CALL (atomic, all or nothing). Reads a batch from FILE or stdin:
    /// JSON (`{"editions":[{"fichier","ancien","nouveau","tous"}, {"fichier","apres"|"avant","insere"},
    /// {"fichier","ajoute"}, {"fichier","cree"}, {"symbole":"S:…","remplace"}, {"renomme","en","dans"}]}`)
    /// or the escape-free TEXT format (`@ file`, `< old lines`, `> new lines`; `@ "S:id"` = symbol;
    /// `@ file new|append|after|before|all`; `@ rename Old New [dans dir]`). Keeps CRLF/LF/BOM per file,
    /// refuses secrets/.git/outside-root paths and syntax regressions, journals the batch
    /// (`--annuler <id>`). `--essai` previews.
    Edit {
        /// Batch file (default or `-`: standard input).
        lot: Option<PathBuf>,
        /// Indexed project whose root is used (default: project containing the paths / current folder).
        #[arg(short, long)]
        project: Option<String>,
        /// Explicit root folder (no atlas: no symbol ids).
        #[arg(long)]
        racine: Option<PathBuf>,
        /// Dry run: checks everything, writes nothing.
        #[arg(long)]
        essai: bool,
        /// Detailed report (one line per edit + short diff).
        #[arg(long)]
        diff: bool,
        /// Lifts the project's soft limits (`interdits`, sizes, syntax check) — needs a reason, journaled.
        #[arg(long)]
        forcer: Option<String>,
        /// Undoes a batch (`<id>` or `dernier`).
        #[arg(long)]
        annuler: Option<String>,
        /// Lists the last batches of the journal.
        #[arg(long)]
        liste: bool,
    },
    /// WHERE IS THIS UI? From what you SEE (button text, test id, aria-label, id, React
    /// component name) to the code that renders it: resolves i18n keys and their usages,
    /// ignores comments, docs and tests. One line per candidate: stable id, file:line, why.
    Ui {
        /// Visible text (button label, heading…). May be empty if another signal is given.
        #[arg(default_value = "")]
        text: String,
        /// data-testid / data-test / data-cy value (repeatable).
        #[arg(long)]
        testid: Vec<String>,
        /// aria-label / title / placeholder value (repeatable).
        #[arg(long)]
        aria: Vec<String>,
        /// DOM id (repeatable).
        #[arg(long)]
        id: Vec<String>,
        /// React component names, nearest first, comma-separated (e.g. SubmitButton,FormFooter).
        #[arg(long, value_delimiter = ',')]
        component: Vec<String>,
        /// Limit to one project (default: all active projects).
        #[arg(short, long)]
        project: Option<String>,
        /// Max number of candidates.
        #[arg(short, long, default_value_t = 6)]
        max: usize,
        /// Skips the automatic freshness check (directory read) before answering.
        #[arg(long)]
        no_refresh: bool,
    },
    /// Finds a file by name/path fragment (replaces find -name). Instant.
    Files {
        /// Name/path fragment (case-insensitive), or glob pattern if it contains
        /// '*'/'?' (e.g. "**/*.test.ts", "src/hooks/*.ts").
        pattern: String,
        /// Limit to one project (default: all active projects).
        #[arg(short, long)]
        project: Option<String>,
        /// Max number of files shown.
        #[arg(short, long, default_value_t = 80)]
        max: usize,
        /// Skips the automatic freshness check (directory read) before answering.
        #[arg(long)]
        no_refresh: bool,
    },
    /// Lists the indexed projects.
    List,
    /// Exports all projects + docs as a 3D galaxy JSON (~/.cortex/galaxy.json).
    Galaxy {
        /// Output path (default: ~/.cortex/galaxy.json).
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Generates the galaxy and opens the 3D VIEWER in the browser (local server).
    Viewer {
        /// Local server port (default 7777).
        #[arg(short, long, default_value_t = 7777)]
        port: u16,
        /// Do not regenerate the galaxy (reuses the existing ~/.cortex/galaxy.json).
        #[arg(long)]
        no_build: bool,
    },
    /// Enables/disables a project for search (focus). No arg: shows the state.
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
    /// Runs the MCP server (stdio): tools cortex_find/card/outline/read/overview/impact/path/changed/grep/peek/files/docs/docs_list/list.
    Mcp {
        /// Expose ONLY `cortex_run` (script mode): a ~300-token tool definition instead of ~4,200.
        #[arg(long)]
        compact: bool,
        /// With --compact: also expose `cortex_find`.
        #[arg(long)]
        with_find: bool,
        /// Default profile plus `cortex_run`.
        #[arg(long)]
        with_run: bool,
    },
    /// THE HUMAN INTERFACE: a window (no browser bar) to search your indexed projects and follow what
    /// your agent does. Read-only, local (127.0.0.1, random port, per-launch token), works offline.
    /// `--install` adds a "Cortex" shortcut to the Start menu and the Desktop (Windows), `--uninstall` removes it.
    App {
        /// Port (default: a random free one).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Project to open first.
        #[arg(short, long)]
        project: Option<String>,
        /// Do not open a window: just print the URL.
        #[arg(long)]
        no_open: bool,
        /// Create the Start menu and Desktop shortcuts (Windows).
        #[arg(long)]
        install: bool,
        /// Remove the shortcuts.
        #[arg(long)]
        uninstall: bool,
        /// Detach from the console (used by the shortcut).
        #[arg(long, hide = true)]
        background: bool,
    },
    /// FIRST-TIME SETUP in one command: indexes the current project, registers the MCP server in
    /// Claude Code (compact profile, small context), installs the `cortex` skill, checks that the
    /// server answers, and prints the settings of Cursor, Codex, Gemini CLI and VS Code.
    Setup {
        /// Project folder (default: current directory).
        path: Option<PathBuf>,
        /// Project name (default: the folder name).
        #[arg(short, long)]
        name: Option<String>,
        /// Register ALL tools (plus cortex_run) instead of the compact profile.
        #[arg(long)]
        full: bool,
        /// Do not touch Claude Code's configuration (just print the command).
        #[arg(long)]
        no_register: bool,
        /// Do not install the skill in ~/.claude/skills.
        #[arg(long)]
        no_skill: bool,
        /// Re-register the MCP server even if "cortex" already exists in Claude Code.
        #[arg(long)]
        force: bool,
        /// Also add a "Cortex" app shortcut (Start menu and Desktop, Windows only).
        #[arg(long)]
        shortcut: bool,
    },
    /// SCRIPT MODE: runs a small JSON script (array of steps {id, tool, args, keep}, variables
    /// `$a.ids[0]`, `return` + `budget`) in ONE call, on the same index; only the result you ask
    /// for is printed. `cortex run script.json`, `cortex run -` (stdin), `cortex run -e '<json>'`.
    /// `cortex run -e '[{"tool":"help"}]'` lists the tools. See docs/RUN.md.
    Run {
        /// Script file, or `-` for stdin.
        script: Option<PathBuf>,
        /// The script inline (JSON).
        #[arg(short = 'e', long)]
        expr: Option<String>,
        /// Allow the `edit` tool (read-only by default).
        #[arg(long)]
        allow_write: bool,
        /// Default project of the steps.
        #[arg(short, long)]
        project: Option<String>,
    },
    /// Per-project profile (`.cortex/profile.toml`, optional): synonyms, ignored words, folder
    /// boosts and penalties, entry files. Read on every query; no re-index.
    Profile {
        #[command(subcommand)]
        action: ProfileAction,
    },
    /// Offline documentation: scrapes a doc site and makes it searchable locally.
    Docs {
        #[command(subcommand)]
        action: DocsAction,
    },
    /// EXPERIMENTAL (feature `web`): versioned library docs and web research. Subcommands: lib
    /// (docs state of a library at the installed version), find, read, fetch, search, add,
    /// update, list, ingest. All web text is printed inside `<cortex-web-data>` (untrusted data).
    #[cfg(feature = "web")]
    Web {
        #[command(subcommand)]
        action: web::cli::WebAction,
    },
    /// Snapshot of a project's server architecture (read-only SSH, else static
    /// topology). Servers read from a .env: each prefix `<P>` that has a key
    /// `<P>_IPV4` (or `<P>_HOST`); `<P>_SSH_PORT`, `<P>_LOGIN`, `<P>_SSH_KEY_PATH`,
    /// `<P>_LABEL` optional. No secret is copied.
    Infra {
        /// Name of the project the infra is attached to.
        #[arg(short, long)]
        project: String,
        /// Path of the .env holding the server coordinates (default: ./.env).
        #[arg(short, long)]
        env: Option<PathBuf>,
    },
    /// UPDATES THE WHOLE knowledge base: all indexes + the galaxy.
    UpdateAll,
    /// Script mode benchmark: the same multi-step tasks as separate tool calls vs one `cortex_run`
    /// (calls, characters, ~tokens, key ids kept, tool-definition weight). See docs/RUN.md.
    BenchRun {
        /// Task file (default bench/run/tasks.json).
        #[arg(long)]
        tasks: Option<PathBuf>,
        /// Where the raw results go (default bench/results-run).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// LATENCY bench (architecture v2 §4): open, query (median/p95 over the
    /// relevance bench), `context`, `files`, `grep`, freshness check, single-file
    /// delta update, compaction.
    BenchLatence {
        #[arg(short, long)]
        project: String,
        /// Relevance bench whose questions are used to measure `find` (default:
        /// `$CORTEX_BENCH_DIR/queries.json`, else `bench/queries.json`).
        #[arg(long)]
        questions: Option<PathBuf>,
        /// Scaling curve: each item at 1, 2, 4, 8 and 16 threads (median, min, max
        /// of the passes) + full build; JSON in `bench/resultats/`.
        #[arg(long)]
        echelle: bool,
        /// Passes per thread count (with --echelle).
        #[arg(long, default_value_t = 3)]
        passes: usize,
        /// Does not measure the full build (with --echelle).
        #[arg(long)]
        sans_construction: bool,
        /// Thread counts measured (with --echelle; default: 1,2,4,8,16).
        #[arg(long, value_delimiter = ',')]
        threads_liste: Vec<usize>,
    },
}

/// Options shared by the agent tools.
#[derive(clap::Args, Clone)]
struct Commun {
    /// Limit to one project (default: all active projects).
    #[arg(short, long)]
    project: Option<String>,
    /// Output budget in tokens (about characters / 4; default depends on the tool).
    #[arg(short, long)]
    budget: Option<usize>,
    /// Skips the automatic freshness check (directory read) before answering.
    #[arg(long)]
    no_refresh: bool,
    /// Shared reads registry: mission id (also `CORTEX_MISSION`). `card`/`read` are then noted for the mission's agents.
    #[arg(long)]
    mission: Option<String>,
    /// Name of this agent in the registry (also `CORTEX_AGENT`).
    #[arg(long)]
    agent: Option<String>,
    /// With a mission: an id already read by an agent (file unchanged) comes back as "already read by X: summary".
    #[arg(long)]
    partage: bool,
    /// With a mission: force the full output even if already read.
    #[arg(long)]
    frais: bool,
}

#[derive(Subcommand)]
enum ProfileAction {
    /// Writes a starter `.cortex/profile.toml` from the folder names, the README and the usual
    /// entry files (nothing is invented: every active rule comes from the tree).
    Init {
        /// Project root (default: root of `-p`, else the current directory).
        path: Option<PathBuf>,
        /// Indexed project whose root is used.
        #[arg(short, long)]
        project: Option<String>,
        /// Overwrites an existing profile.
        #[arg(long)]
        force: bool,
        /// Prints the skeleton instead of writing it.
        #[arg(long)]
        print: bool,
    },
    /// Parses the profile and lists its rules and warnings.
    Check {
        /// Project root (default: root of `-p`, else the current directory).
        path: Option<PathBuf>,
        /// Indexed project whose root is used.
        #[arg(short, long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
enum DocsAction {
    /// Scrapes a doc site locally. E.g. cortex docs add https://react.dev/reference --name React
    Add {
        /// Crawl start URL (same domain, doc sub-path inferred from the URL).
        url: String,
        /// Doc name (used as --source for `docs query`).
        #[arg(short, long)]
        name: String,
        /// Max number of pages to crawl (default 200).
        #[arg(short, long, default_value_t = 200)]
        max: usize,
    },
    /// Searches the scraped docs (offline).
    Query {
        /// Question / keywords.
        question: String,
        /// Limit to one doc (e.g. React, Tauri). Default: all.
        #[arg(short, long)]
        source: Option<String>,
        /// Output budget in approximate tokens.
        #[arg(short, long, default_value_t = 1500)]
        budget: usize,
    },
    /// BATCH-scrapes a list of sites (config file) with a live DASHBOARD.
    /// Config format (1 line/site): name | url | max_pages?
    /// Live controls: +/- concurrency · [ ] delay · up/down select · p pause · q quit.
    Batch {
        /// Config file (list of sites).
        config: PathBuf,
        /// Number of SITES in parallel (default: ALL). Not to be confused with
        /// --concurrency (pages in flight WITHIN a site). E.g. 14 sites x 20 pages.
        #[arg(short, long)]
        workers: Option<usize>,
        /// Limits the number of sites in parallel: light(2) | normal(all) | turbo(8).
        #[arg(short, long, default_value = "normal")]
        preset: String,
        /// Default max_pages if not set in the config (full-crawl safeguard).
        #[arg(short = 'm', long, default_value_t = 800)]
        default_max: usize,
        /// Initial intra-site concurrency (pages in flight per site). Adjustable live (left/right).
        #[arg(short, long, default_value_t = 20)]
        concurrency: usize,
        /// Min delay between request launches (ms). Adjustable live.
        #[arg(short = 'd', long, default_value_t = 120)]
        delay: u64,
        /// AUTO-resume: sites that hit their budget keep going automatically until
        /// exhausted (finish on their own). Live toggle: key a.
        #[arg(long, default_value_t = true)]
        auto: bool,
        /// Plain output (no TUI dashboard), for logs/CI/pipes.
        #[arg(long)]
        plain: bool,
    },
    /// Lists the scraped docs.
    List,
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Enables a project (included in cross-project search).
    Enable { project: String },
    /// Disables a project (excluded from search: focus + speed).
    Disable { project: String },
}

fn main() {
    let cli = Cli::parse();
    par::init_global(cli.threads);
    match cli.cmd {
        Cmd::Index { path, name } => cmd_index(path, name),
        Cmd::Update { name, path, changed } => {
            if changed {
                cmd_update_changed(&name)
            } else {
                cmd_update(&name, path)
            }
        }
        Cmd::Stats { name } => cmd_stats(&name),
        Cmd::Ask { question, c } => cmd_outil("ask", outils::Appel::Ask { question, budget: None }, c),
        Cmd::Find { question, c } | Cmd::Query { question, c } => cmd_outil("find", outils::Appel::Find { question }, c),
        Cmd::Card { cible, c } => cmd_outil("card", outils::Appel::Card { cible }, c),
        Cmd::Explain { symbol, depth: _, level: _, c } => cmd_outil("card", outils::Appel::Card { cible: symbol }, c),
        Cmd::Context { symbol, c } => cmd_outil("context", outils::Appel::Context { cible: symbol }, c),
        Cmd::Outline { cible, c } => cmd_outil("outline", outils::Appel::Outline { cible }, c),
        Cmd::Read { cible, contexte, autour: Some(question), max_lignes, c } => {
            cmd_outil("read", outils::Appel::ReadAutour { cible, contexte, question, max_lignes }, c)
        }
        Cmd::Read { cible, contexte, c, .. } => cmd_outil("read", outils::Appel::Read { cible, contexte }, c),
        Cmd::Overview { dossier, c } => cmd_outil("overview", outils::Appel::Overview { dossier }, c),
        Cmd::Impact { cible, depth, tests, parcours, depuis, commit, max, liste, c } => {
            if tests || parcours || depuis.is_some() || commit.is_some() || liste || cible.len() > 1 {
                let p = outils::selection::Params { cibles: cible, depuis, commit, parcours, max, liste };
                if liste {
                    // Sortie brute : aucune ligne de diagnostic sur la sortie standard.
                    let handles = require_handles(&c.project, c.no_refresh);
                    print!("{}", outils::executer(&handles, &outils::Appel::ImpactTests(p), c.budget));
                } else {
                    cmd_outil("impact --tests", outils::Appel::ImpactTests(p), c)
                }
            } else if let Some(cible) = cible.into_iter().next() {
                cmd_outil("impact", outils::Appel::Impact { cible, profondeur: depth }, c)
            } else {
                eprintln!("cortex impact: give a target (S:id, file, name) or use --tests for the uncommitted files");
                std::process::exit(2);
            }
        }
        Cmd::Path { de, vers, c } => cmd_outil("path", outils::Appel::Path { de, vers }, c),
        Cmd::Changed { c } => cmd_outil("changed", outils::Appel::Changed, c),
        Cmd::BenchAgent { file, project, verbose, tache, budget_ask } => {
            // `--tache peek` : le banc des logs de tests (bench/agent-peek, fixtures figées, sans projet).
            let peek = tache.as_deref() == Some("peek");
            let file = file.unwrap_or_else(|| bench::bench_file(if peek { "agent-peek/taches.json" } else { "agent_tasks.json" }));
            banc_agent::run(&file, project, verbose, tache, budget_ask)
        }
        Cmd::Registre { mission, project, max, clear } => {
            let Some(m) = mission.or_else(|| std::env::var("CORTEX_MISSION").ok()).filter(|m| !m.is_empty()) else {
                eprintln!("cortex registre: give a mission id (argument or CORTEX_MISSION)");
                std::process::exit(2);
            };
            if clear {
                print!("{}", outils::registre::effacer(project.as_deref(), &m));
            } else {
                print!("{}", outils::registre::lister(project.as_deref(), &m, max));
            }
        }
        Cmd::BenchPack { file, project, budget, echantillon, rapide, verbose } => {
            bench_combo::bench_pack(&file, project, budget, verbose, echantillon, rapide)
        }
        Cmd::BenchTests { file, project, echantillon, verbose } => bench_combo::bench_tests(&file, project, echantillon, verbose),
        Cmd::Bench { file, project, verbose, moteur } => cmd_bench(&file, project, verbose, &moteur),
        Cmd::BenchCompare { file, project, sans_construction, sortie } => {
            cmd_bench_compare(&file, project, sans_construction, sortie.unwrap_or_else(bench::results_dir))
        }
        Cmd::Grep { needle, project, case_sensitive, max, budget, no_refresh } => {
            cmd_grep(&needle, project, case_sensitive, max, budget, no_refresh)
        }
        Cmd::Peek { fichier, question, erreurs, max_lignes, contexte } => {
            let t0 = Instant::now();
            let opt = peek::Options { question: question.join(" "), erreurs, max_lignes, contexte };
            match peek::peek_fichier(&fichier.to_string_lossy(), &opt) {
                Ok(s) => {
                    print!("{}", s);
                    eprintln!("[cortex peek] {:.1}ms", t0.elapsed().as_secs_f64() * 1000.0);
                }
                Err(e) => {
                    eprintln!("cortex peek: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Cmd::Pack { tache, avant, c } => {
            let p = outils::pack::Params { tache: tache.join(" "), budget: 0, avant };
            cmd_outil("pack", outils::Appel::Pack(p), c)
        }
        Cmd::Trace { fichier, texte, maps, hote, contexte, hors_ligne, c } => {
            let pile = match (texte, fichier.as_deref().filter(|p| p.as_os_str() != "-")) {
                (Some(t), _) => t,
                (None, Some(p)) => match std::fs::read(p) {
                    Ok(b) => String::from_utf8_lossy(&b).to_string(),
                    Err(e) => {
                        eprintln!("cortex trace: « {} » illisible : {e}", p.display());
                        std::process::exit(1);
                    }
                },
                (None, None) => {
                    use std::io::{IsTerminal, Read};
                    if std::io::stdin().is_terminal() {
                        eprintln!("cortex trace: pas de pile. Exemples : cortex trace pile.txt | cortex trace --texte \"at f (http://localhost:8080/src/a.tsx:10:5)\" | cat pile.json | cortex trace");
                        std::process::exit(2);
                    }
                    let mut b = Vec::new();
                    let _ = std::io::stdin().read_to_end(&mut b);
                    String::from_utf8_lossy(&b).to_string()
                }
            };
            let opts = outils::trace::Opts { maps, hotes: hote, contexte, hors_ligne };
            cmd_outil("trace", outils::Appel::Trace { pile, opts }, c)
        }
        Cmd::Edit { lot, project, racine, essai, diff, forcer, annuler, liste } => {
            let t0 = Instant::now();
            let mut opts = edit::Options::par_defaut();
            opts.essai = essai;
            opts.diff = diff;
            opts.forcer = forcer;
            if liste {
                print!("{}", edit::liste(&opts));
                return;
            }
            let rapport = if let Some(id) = annuler {
                edit::executer_annulation(&id, opts)
            } else {
                let octets = match lot.as_deref().filter(|p| p.as_os_str() != "-") {
                    Some(p) => std::fs::read(p).map_err(|e| format!("« {} » illisible : {e}", p.display())),
                    None => {
                        use std::io::{IsTerminal, Read};
                        if std::io::stdin().is_terminal() {
                            eprintln!("cortex edit: pas de lot. Exemple : cortex edit <<'EOF'\n@ chemin/fichier\n< ancien texte\n> nouveau texte\nEOF\n(aussi : @ f tous|after|before|append|new, @ \"S:id\", @ rename A B ; --essai, --annuler <id>)");
                            std::process::exit(2);
                        }
                        let mut b = Vec::new();
                        std::io::stdin().read_to_end(&mut b).map(|_| b).map_err(|e| format!("entrée illisible : {e}"))
                    }
                };
                match octets.and_then(|b| edit::decoder_entree(&b)) {
                    Ok(t) => edit::executer_texte(&t, project.as_deref(), racine.as_deref(), opts),
                    Err(e) => {
                        eprintln!("cortex edit : {e}");
                        std::process::exit(1);
                    }
                }
            };
            print!("{}", rapport.texte);
            eprintln!("[cortex edit] {:.1}ms", t0.elapsed().as_secs_f64() * 1000.0);
            if !rapport.ok {
                std::process::exit(1);
            }
        }
        #[cfg(not(feature = "ui"))]
        Cmd::Ui { text, testid, aria, id, component, project, max, no_refresh } => {
            let mut args = vec!["ui".to_string(), text];
            for v in testid {
                args.push("--testid".into());
                args.push(v);
            }
            for v in aria {
                args.push("--aria".into());
                args.push(v);
            }
            for v in id {
                args.push("--id".into());
                args.push(v);
            }
            if !component.is_empty() {
                args.push("--component".into());
                args.push(component.join(","));
            }
            if let Some(p) = project {
                args.push("--project".into());
                args.push(p);
            }
            args.push("--max".into());
            args.push(max.to_string());
            if no_refresh {
                args.push("--no-refresh".into());
            }
            std::process::exit(lancer_cortex_ui(&args));
        }
        #[cfg(feature = "ui")]
        Cmd::Ui { text, testid, aria, id, component, project, max, no_refresh } => {
            let q = ui_locate::UiQuery { text, testid, aria, id, component };
            let t0 = Instant::now();
            let handles = require_handles(&project, no_refresh);
            print!("{}", ui_locate::run_ui_on(&handles, &q, max));
            eprintln!("[cortex ui] {:.1}ms", t0.elapsed().as_secs_f64() * 1000.0);
        }
        Cmd::Files { pattern, project, max, no_refresh } => cmd_files(&pattern, project, max, no_refresh),
        Cmd::List => cmd_list(),
        Cmd::Galaxy { out } => cmd_galaxy(out),
        Cmd::Viewer { port, no_build } => cmd_viewer(port, no_build),
        Cmd::Config { action } => cmd_config(action),
        Cmd::Mcp { compact, with_find, with_run } => {
            mcp::definir_profil(match (compact, with_find, with_run) {
                (true, true, _) => mcp::Profil::CompactEtFind,
                (true, false, _) => mcp::Profil::Compact,
                (false, _, true) => mcp::Profil::CompletEtRun,
                _ => mcp::Profil::Complet,
            });
            mcp::serve()
        }
        Cmd::Setup { path, name, full, no_register, no_skill, force, shortcut } => {
            std::process::exit(setup::run(setup::Options { path, name, full, no_register, no_skill, force, shortcut }))
        }
        Cmd::App { port, project, no_open, install, uninstall, background } => {
            let code = if install {
                app::installer_raccourcis()
            } else if uninstall {
                app::desinstaller_raccourcis()
            } else {
                app::run(app::Options { port, projet: project, no_open, arriere_plan: background })
            };
            std::process::exit(code)
        }
        Cmd::Run { script, expr, allow_write, project } => {
            let t0 = Instant::now();
            let src = match (expr, script) {
                (Some(e), _) => e,
                (None, Some(p)) if p.as_os_str() != "-" => std::fs::read_to_string(&p).unwrap_or_else(|e| {
                    eprintln!("cortex run : « {} » illisible : {e}", p.display());
                    std::process::exit(2);
                }),
                (None, Some(_)) => {
                    use std::io::Read;
                    let mut b = Vec::new();
                    let _ = std::io::stdin().read_to_end(&mut b);
                    String::from_utf8_lossy(&b).to_string()
                }
                (None, None) => {
                    eprintln!("cortex run : pas de script. Exemples : cortex run script.json | cortex run - | cortex run -e '[{{\"tool\":\"help\"}}]'");
                    std::process::exit(2);
                }
            };
            let valeur: serde_json::Value = match serde_json::from_str(src.trim_start_matches('\u{feff}').trim()) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("cortex run : script : JSON invalide ({e})");
                    std::process::exit(2);
                }
            };
            let projet_act = project.clone().unwrap_or_default();
            match script::lancer(&valeur, allow_write.then_some(true), project) {
                Ok(r) => {
                    print!("{}", r.texte);
                    eprintln!("[cortex run] {} steps, {:.1}ms", r.etapes.len(), t0.elapsed().as_secs_f64() * 1000.0);
                    activity::enregistrer(
                        "cli",
                        "run",
                        &activity::resume_args(&serde_json::json!({ "script": valeur })),
                        &projet_act,
                        t0.elapsed().as_secs_f64() * 1000.0,
                        r.texte.chars().count(),
                        &activity::ids_consultes(&r.texte),
                    );
                }
                Err(e) => {
                    eprintln!("cortex run : {e}");
                    std::process::exit(2);
                }
            }
        }
        Cmd::Profile { action } => cmd_profile(action),
        Cmd::Docs { action } => cmd_docs(action),
        #[cfg(feature = "web")]
        Cmd::Web { action } => web::cli::run(action),
        Cmd::Infra { project, env } => cmd_infra(&project, env),
        Cmd::UpdateAll => cmd_update_all(),
        Cmd::BenchRun { tasks, out } => bench_run::run(
            &tasks.unwrap_or_else(|| bench::bench_file("run/tasks.json")),
            &out.unwrap_or_else(|| PathBuf::from("bench/results-run")),
        ),
        Cmd::BenchLatence { project, questions, echelle, passes, sans_construction, threads_liste } => {
            let questions = questions.unwrap_or_else(|| bench::bench_file("queries.json"));
            if echelle {
                latence::run_echelle(&project, &questions, passes, sans_construction, &threads_liste)
            } else {
                latence::run(&project, &questions)
            }
        }
    }
}

// ─── Atlas : toutes les commandes lisent l'atlas (architecture v2 §8) ───────
//
// `query`/`explain`/`context` : lecture directe (index inversé, CSR, cartes).
// `files`/`grep` : chemins et plages de symboles lus dans l'atlas mmap-é (pas
// de matérialisation). `stats`/`list` : compteurs lus dans l'atlas. `galaxy` :
// matérialisation (`View::materialize`). Fraîcheur : `atlas::fresh` (delta).

/// Projets connus de `~/.cortex` (atlas, ou ancien index à migrer).
fn project_names(only_enabled: bool) -> Vec<String> {
    let cfg = config::Config::load();
    let mut v = Vec::new();
    if let Ok(entries) = std::fs::read_dir(index::cortex_home()) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if atlas::is_project_dir(&e.path()) && (!only_enabled || cfg.is_enabled(&n)) {
                v.push(n);
            }
        }
    }
    v.sort();
    v
}

/// Ouvre (migre/reconstruit si besoin) l'atlas de chaque projet demandé, avec
/// le contrôle de fraîcheur automatique (sauf `no_refresh`).
fn atlas_handles(project: &Option<String>, no_refresh: bool) -> Vec<atlas::Handle> {
    let names: Vec<String> = match project {
        Some(n) => vec![n.clone()],
        None => project_names(true),
    };
    let mut handles = Vec::new();
    for n in names {
        match atlas::ensure_and_open(&n) {
            Ok(mut h) => {
                if !no_refresh {
                    report_refresh(&n, atlas::fresh::refresh(&mut h));
                }
                handles.push(h);
            }
            Err(e) => eprintln!("[cortex] atlas '{}' unavailable ({}) - skipped", n, e),
        }
    }
    handles
}

/// Log discret (stderr) du coût/résultat du contrôle de fraîcheur.
fn report_refresh(project: &str, s: atlas::fresh::RefreshStats) {
    if s.read_only {
        return; // l'avertissement « lecture seule » a déjà été donné (une fois)
    }
    if s.walked {
        eprintln!("[cortex] freshness {}: exclusion rules changed (or first check), full walk", project);
    }
    if s.refreshed {
        eprintln!(
            "[cortex] freshness {}: check {:.1}ms ({} verified) then {} path(s) reindexed in {:.1}ms",
            project, s.check_ms, s.checked, s.examined, s.update_ms
        );
    } else if s.examined > 0 {
        eprintln!("[cortex] freshness {}: {} path(s) re-read, content unchanged ({:.1}ms)", project, s.examined, s.check_ms + s.update_ms);
    } else {
        eprintln!("[cortex] freshness {}: nothing changed ({:.1}ms, {} verified)", project, s.check_ms, s.checked);
    }
}

fn require_handles(project: &Option<String>, no_refresh: bool) -> Vec<atlas::Handle> {
    let handles = atlas_handles(project, no_refresh);
    if handles.is_empty() {
        match project {
            Some(n) => eprintln!("cortex: project '{}' not found. Run: cortex index <path> --name {}", n, n),
            None => eprintln!("cortex: no active project. Run: cortex index <path> (or cortex config enable <project>)"),
        }
        std::process::exit(1);
    }
    handles
}

/// Liste de fichiers de chaque atlas pour `textsearch` (chaînes mmap-ées).
fn file_sets(handles: &[atlas::Handle]) -> Vec<textsearch::FileSet<'_>> {
    handles.iter().map(|h| textsearch::FileSet { project: &h.project, root: h.root(), paths: h.file_paths() }).collect()
}

/// An agent tool (`outils`) on the CLI: open, freshness, output.
fn cmd_outil(nom: &str, appel: outils::Appel, c: Commun) {
    let t0 = Instant::now();
    let handles = require_handles(&c.project, c.no_refresh);
    outils::registre::definir(outils::registre::Ctx::depuis(c.mission.clone(), c.agent.clone(), c.partage, c.frais));
    let sortie = outils::executer(&handles, &appel, c.budget);
    print!("{}", sortie);
    // Journal d'activité (pour `cortex app`) : l'outil, le premier texte de l'appel, la durée, la taille.
    let dbg = format!("{:?}", appel);
    let resume = dbg.split('"').nth(1).unwrap_or("").chars().take(140).collect::<String>();
    activity::enregistrer(
        "cli",
        nom,
        &resume,
        c.project.as_deref().unwrap_or(""),
        t0.elapsed().as_secs_f64() * 1000.0,
        sortie.chars().count(),
        &activity::ids_consultes(&sortie),
    );
    eprintln!("[cortex {}] {:.1}ms (atlas)", nom, t0.elapsed().as_secs_f64() * 1000.0);
}

/// `grep` partagé CLI/MCP : occurrences + fonction englobante (plages de symboles).
pub(crate) fn run_grep_on(
    handles: &[atlas::Handle],
    needle: &str,
    case_sensitive: bool,
    max: usize,
    budget: usize,
) -> (String, usize, usize) {
    let sets = file_sets(handles);
    let scanned: usize = sets.iter().map(|s| s.paths.len()).sum();
    let mut hits = textsearch::grep(&sets, needle, case_sensitive, max + 1);
    let truncated = hits.len() > max;
    hits.truncate(max);
    for h in hits.iter_mut() {
        h.symbol = handles[h.set].enclosing_symbol(&h.file, h.line);
    }
    (textsearch::format_grep(&hits, budget, handles.len() > 1, truncated), hits.len(), scanned)
}

/// `files` partagé CLI/MCP.
pub(crate) fn run_files_on(handles: &[atlas::Handle], pattern: &str, max: usize) -> (String, usize) {
    let sets = file_sets(handles);
    let found = textsearch::find_files(&sets, pattern, max);
    if found.is_empty() {
        return (format!("(no file matches '{}')\n", pattern), 0);
    }
    let multi = handles.len() > 1;
    let mut out = String::new();
    for (proj, path) in &found {
        if multi {
            out.push_str(&format!("[{}] {}\n", proj, path));
        } else {
            out.push_str(&format!("{}\n", path));
        }
    }
    (out, found.len())
}

/// Met à jour TOUS les projets (parcours complet) puis régénère la galaxie.
fn cmd_update_all() {
    let t0 = Instant::now();
    let names = project_names(false);
    if names.is_empty() {
        eprintln!("cortex: no indexed project. Run first: cortex index <path> --name <Project>");
        std::process::exit(1);
    }
    println!("Updating {} project(s)…", names.len());
    let (mut ok, mut skipped) = (0, 0);
    for n in &names {
        let Some(root) = atlas::project_root(n) else {
            eprintln!("  ⚠ {}: unknown root, skipped", n);
            skipped += 1;
            continue;
        };
        let root = PathBuf::from(root);
        if !root.exists() {
            eprintln!("  ⚠ {}: source missing ({}), skipped", n, root.display());
            skipped += 1;
            continue;
        }
        match atlas::fresh::update_full(n, &root) {
            Ok((out, changed, total)) => {
                println!("  ✓ {}: {} path(s) changed out of {} → {:?}", n, changed, total, out);
                ok += 1;
            }
            Err(e) => {
                eprintln!("  ⚠ {}: {}, skipped", n, e);
                skipped += 1;
            }
        }
    }
    println!("\nRegenerating the galaxy…");
    cmd_galaxy(None);
    println!("\n✓ {} project(s) up to date ({} skipped) in {:.1}s", ok, skipped, t0.elapsed().as_secs_f64());
}

fn cmd_config(action: Option<ConfigAction>) {
    let mut cfg = config::Config::load();
    match action {
        Some(ConfigAction::Enable { project }) => {
            cfg.enable(&project);
            cfg.save().ok();
            println!("OK {} enabled", project);
        }
        Some(ConfigAction::Disable { project }) => {
            cfg.disable(&project);
            cfg.save().ok();
            println!("OK {} disabled (excluded from search)", project);
        }
        None => {
            println!("Projects (enabled/disabled):");
            for n in project_names(false) {
                let state = if cfg.is_enabled(&n) { "[ON] " } else { "[off]" };
                println!("  {} {}", state, n);
            }
        }
    }
}

fn cmd_galaxy(out: Option<PathBuf>) {
    let t0 = Instant::now();
    let mut indexes = Vec::new();
    for n in project_names(false) {
        if let Ok(h) = atlas::ensure_and_open(&n) {
            indexes.push(h.materialize());
        }
    }
    if indexes.is_empty() {
        eprintln!("cortex: no index. Run: cortex index <path>");
        std::process::exit(1);
    }
    let out = out.unwrap_or_else(|| index::cortex_home().join("galaxy.json"));
    match galaxy::build_galaxy(&indexes, &out) {
        Ok((n, p)) => {
            println!("OK galaxy: {} symbols, {} projects - {} - {:.2}s", n, p, out.display(), t0.elapsed().as_secs_f64());
        }
        Err(e) => {
            eprintln!("cortex: galaxy failed: {}", e);
            std::process::exit(1);
        }
    }
}

fn cmd_index(path: Option<PathBuf>, name: Option<String>) {
    let root = path.unwrap_or_else(|| PathBuf::from("."));
    let root = match root.canonicalize() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cortex: invalid path: {}", e);
            std::process::exit(1);
        }
    };
    let name = name.unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "project".to_string()));
    let t0 = Instant::now();
    match index::build_index(&name, &root) {
        Ok((idx, tracked)) => {
            let (nf, ns, nl) = idx.stats();
            if let Err(e) = atlas::rebuild_full(&name, &idx, tracked) {
                eprintln!("cortex: atlas write failed: {}", e);
                std::process::exit(1);
            }
            println!("OK {} indexed: {} files - {} lines - {} symbols - {:.2}s", name, nf, nl, ns, t0.elapsed().as_secs_f64());
            println!("  -> {}", atlas::atlas_root_for(&name).display());
        }
        Err(e) => {
            eprintln!("cortex: indexing failed: {}", e);
            std::process::exit(1);
        }
    }
}

fn cmd_update(name: &str, path: Option<PathBuf>) {
    let root = match path.map(|p| p.to_string_lossy().to_string()).or_else(|| atlas::project_root(name)) {
        Some(r) => PathBuf::from(r),
        None => {
            eprintln!("cortex: project '{}' not found. Run first: cortex index <path> --name {}", name, name);
            std::process::exit(1);
        }
    };
    let root = root.canonicalize().unwrap_or(root);
    let t0 = Instant::now();
    match atlas::fresh::update_full(name, &root) {
        Ok((out, changed, total)) => {
            println!(
                "OK {} up to date: {} path(s) changed out of {} files ({:?}) - {:.2}s",
                name,
                changed,
                total,
                out,
                t0.elapsed().as_secs_f64()
            );
        }
        Err(e) => {
            eprintln!("cortex: update failed: {}", e);
            std::process::exit(1);
        }
    }
}

/// `cortex update --changed`: fast check (directory read, no git).
fn cmd_update_changed(name: &str) {
    let t0 = Instant::now();
    match atlas::fresh::update_changed(name) {
        Ok((out, n)) => {
            println!("OK {} up to date (--changed, {} path(s) re-read or removed): {:?} - {:.2}s", name, n, out, t0.elapsed().as_secs_f64())
        }
        Err(e) => {
            eprintln!("cortex: {}. Use `cortex update {}` (full).", e, name);
            std::process::exit(1);
        }
    }
}

/// `cortex bench` : top-1 / top-5 / MRR du classement de query sur un banc JSON.
fn cmd_bench(file: &std::path::Path, project: Option<String>, verbose: bool, moteur: &str) {
    if moteur != "atlas" {
        eprintln!("cortex: only the 'atlas' engine exists (v1 removed: 72.0% / 88.0% / MRR 0.776, see docs/ARCHITECTURE.md)");
        std::process::exit(1);
    }
    let content = match std::fs::read_to_string(file) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cortex: cannot read {}: {}", file.display(), e);
            std::process::exit(1);
        }
    };
    let bench = match bench::parse(&content) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cortex: invalid bench ({}): {}", file.display(), e);
            std::process::exit(1);
        }
    };
    let project = project.or(bench.project.clone());
    // Index STABLE : pas de contrôle de fraîcheur (reproductible).
    let handles = require_handles(&project, true);
    let t0 = Instant::now();
    let mut results = Vec::new();
    let mut by_tag: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
    for (i, q) in bench.queries.iter().enumerate() {
        let r = bench::run_one_atlas(&handles, q);
        let ok = r.rank.map(|k| k.to_string()).unwrap_or_else(|| "-".into());
        if verbose || r.rank.map(|k| k > 5).unwrap_or(true) {
            println!("[{:>2}] rank {:>2}  {:<48} expected {}", i + 1, ok, q.q, q.expect.join(" | "));
            if r.rank != Some(1) {
                for (j, f) in r.top_files.iter().take(3).enumerate() {
                    println!("        {}. {}", j + 1, f);
                }
            }
        }
        by_tag.entry(if q.tag.is_empty() { "-".into() } else { q.tag.clone() }).or_default().push(i);
        results.push(r);
    }
    if let Ok(r) = std::env::var("CORTEX_BENCH_REP") {
        let mut all = Vec::new();
        for _ in 0..r.parse::<usize>().unwrap_or(0) {
            let t = Instant::now();
            for q in &bench.queries {
                let _ = bench::run_one_atlas(&handles, q);
            }
            all.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        all.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("REP best {:.1} median {:.1}", all[0], all[all.len() / 2]);
    }
    let s = bench::summarize(&results);
    println!("\n== atlas engine · {} questions · {:.0} ms ==", s.n, t0.elapsed().as_secs_f64() * 1000.0);
    println!("top-1 {:.1}%  top-5 {:.1}%  MRR {:.3}", s.top1 * 100.0, s.top5 * 100.0, s.mrr);
    for (tag, ids) in &by_tag {
        let sub: Vec<bench::QueryResult> =
            ids.iter().map(|&i| bench::QueryResult { rank: results[i].rank, top_files: Vec::new() }).collect();
        let t = bench::summarize(&sub);
        println!("  [{}] n={} top-1 {:.1}%  top-5 {:.1}%  MRR {:.3}", tag, t.n, t.top1 * 100.0, t.top5 * 100.0, t.mrr);
    }
}

/// `cortex bench-compare` : banc comparatif (voir `comparatif`).
fn cmd_bench_compare(file: &std::path::Path, project: Option<String>, sans_construction: bool, sortie: PathBuf) {
    let bench = match std::fs::read_to_string(file).map_err(|e| e.to_string()).and_then(|c| bench::parse(&c)) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cortex: unreadable bench ({}): {}", file.display(), e);
            std::process::exit(1);
        }
    };
    let Some(project) = project.or(bench.project.clone()) else {
        eprintln!("cortex: give the project (-p) or the bench \"project\" field");
        std::process::exit(1);
    };
    // Index STABLE : pas de contrôle de fraîcheur (reproductible, comme `bench`).
    let handles = require_handles(&Some(project), true);
    comparatif::run(&bench, &handles, &comparatif::Options { measure_cortex_build: !sans_construction, out_dir: sortie });
}

fn cmd_stats(name: &str) {
    match atlas::ensure_and_open(name) {
        Ok(h) => {
            let (nf, ns, nl) = h.counts();
            println!("Project : {}", h.project);
            println!("Root    : {}", h.root());
            println!("Files   : {}", nf);
            println!("Lines   : {}", nl);
            println!("Symbols : {}", ns);
            println!("Segments: {}", h.segment_count());
            let mut by_lang: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
            for r in h.file_langs() {
                *by_lang.entry(r.as_str()).or_insert(0) += 1;
            }
            let mut langs: Vec<_> = by_lang.into_iter().collect();
            langs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            print!("Languages: ");
            for (l, c) in langs.iter().take(8) {
                print!("{}({}) ", l, c);
            }
            println!();
        }
        Err(e) => {
            eprintln!("cortex: project '{}' not found ({}). Run: cortex index <path> --name {}", name, e, name);
            std::process::exit(1);
        }
    }
}

fn cmd_grep(needle: &str, project: Option<String>, case_sensitive: bool, max: usize, budget: usize, no_refresh: bool) {
    let t0 = Instant::now();
    let handles = require_handles(&project, no_refresh);
    let (out, n, scanned) = run_grep_on(&handles, needle, case_sensitive, max, budget);
    print!("{}", out);
    eprintln!("[cortex grep] {} occurrence(s) in {:.1}ms ({} files scanned)", n, t0.elapsed().as_secs_f64() * 1000.0, scanned);
    activity::enregistrer(
        "cli",
        "grep",
        needle,
        project.as_deref().unwrap_or(""),
        t0.elapsed().as_secs_f64() * 1000.0,
        out.chars().count(),
        &activity::ids_consultes(&out),
    );
}

fn cmd_files(pattern: &str, project: Option<String>, max: usize, no_refresh: bool) {
    let t0 = Instant::now();
    let handles = require_handles(&project, no_refresh);
    let (out, n) = run_files_on(&handles, pattern, max);
    print!("{}", out);
    eprintln!("[cortex files] {} file(s) in {:.1}ms", n, t0.elapsed().as_secs_f64() * 1000.0);
    activity::enregistrer(
        "cli",
        "files",
        pattern,
        project.as_deref().unwrap_or(""),
        t0.elapsed().as_secs_f64() * 1000.0,
        out.chars().count(),
        &[],
    );
}

fn cmd_list() {
    let names = project_names(false);
    if names.is_empty() {
        println!("No indexed project. Run: cortex index <path>");
        return;
    }
    println!("Indexed projects (~/.cortex/):");
    for name in names {
        match atlas::Handle::open(&name) {
            Ok(h) => {
                let (nf, ns, _) = h.counts();
                println!("  - {:<20} {} files, {} symbols", name, nf, ns);
            }
            Err(_) => println!("  - {:<20} (to migrate: reindexed on next use)", name),
        }
    }
}

fn cmd_infra(project: &str, env: Option<PathBuf>) {
    let env_path = env.unwrap_or_else(|| PathBuf::from(".env"));
    if !env_path.exists() {
        eprintln!("cortex infra: .env not found: {} (give --env)", env_path.display());
        std::process::exit(1);
    }
    println!("Infra snapshot of {} (env: {})…", project, env_path.display());
    match infra::snapshot(project, &env_path) {
        Ok(n) => println!("OK: {} server(s) → ~/.cortex/infra/ (searchable + in the galaxy)", n),
        Err(e) => {
            eprintln!("cortex infra: {}", e);
            std::process::exit(1);
        }
    }
}

/// Racine d'un projet pour `profile` : chemin donné, sinon racine inscrite dans l'index du projet
/// `-p`, sinon dossier courant.
fn profile_root(path: Option<PathBuf>, project: &Option<String>) -> (PathBuf, String) {
    if let Some(p) = path {
        let name = project.clone().unwrap_or_else(|| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        return (p, name);
    }
    if let Some(name) = project {
        match atlas::manifest::Manifest::load(name) {
            Ok(m) => return (PathBuf::from(m.root), name.clone()),
            Err(_) => {
                eprintln!("cortex: project '{name}' is not indexed (cortex list)");
                std::process::exit(1);
            }
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let name = cwd.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    (cwd, name)
}

fn cmd_profile(action: ProfileAction) {
    match action {
        ProfileAction::Init { path, project, force, print } => {
            let (root, name) = profile_root(path, &project);
            let text = profile::skeleton(&root, &name);
            if print {
                print!("{text}");
                return;
            }
            let file = profile::profile_path(&root.to_string_lossy());
            if file.exists() && !force {
                eprintln!("cortex: {} already exists (use --force to overwrite, or `cortex profile check`)", file.display());
                std::process::exit(1);
            }
            if let Some(dir) = file.parent() {
                if let Err(e) = std::fs::create_dir_all(dir) {
                    eprintln!("cortex: cannot create {}: {e}", dir.display());
                    std::process::exit(1);
                }
            }
            if let Err(e) = std::fs::write(&file, text) {
                eprintln!("cortex: cannot write {}: {e}", file.display());
                std::process::exit(1);
            }
            println!("Wrote {}", file.display());
            println!("Edit it (synonyms, boosts, penalties), then `cortex profile check`; `cortex find` uses it at once.");
        }
        ProfileAction::Check { path, project } => {
            let (root, _) = profile_root(path, &project);
            let file = profile::profile_path(&root.to_string_lossy());
            match std::fs::read_to_string(&file) {
                Ok(t) => {
                    println!("{}", file.display());
                    print!("{}", profile::report(&profile::parse(&t)));
                }
                Err(_) => println!("No profile at {} (optional: `cortex profile init`).", file.display()),
            }
        }
    }
}

fn cmd_docs(action: DocsAction) {
    match action {
        DocsAction::Add { url, name, max } => {
            let t0 = Instant::now();
            println!("Scraping {} → doc '{}' (max {} pages)…", url, name, max);
            match scrape::scrape_site(&url, &name, max) {
                Ok(n) => println!("OK {}: {} pages scraped in {:.0}s → ~/.cortex/docs/{}", name, n, t0.elapsed().as_secs_f64(), name),
                Err(e) => {
                    eprintln!("cortex: scrape failed: {}", e);
                    std::process::exit(1);
                }
            }
        }
        DocsAction::Query { question, source, budget } => {
            print!("{}", scrape::search_docs(&question, source.as_deref(), budget));
        }
        DocsAction::Batch { config, workers, preset, default_max, concurrency, delay, auto, plain } => {
            let content = match std::fs::read_to_string(&config) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("cortex: cannot read {}: {}", config.display(), e);
                    std::process::exit(1);
                }
            };
            let (jobs, errors) = batch::parse_config(&content, default_max);
            for err in &errors {
                eprintln!("  ⚠ {}", err);
            }
            if jobs.is_empty() {
                eprintln!("cortex: no valid site in {}. Format: name | url | max_pages?", config.display());
                std::process::exit(1);
            }
            // Workers = sites en parallèle. Par défaut : TOUS les sites d'un coup
            // (scraping I/O-bound → on joue sur le temps, pas le CPU). --workers N
            // ou --preset light/normal/turbo pour limiter si besoin (réseau/RAM).
            let n_workers = workers.unwrap_or_else(|| if preset == "normal" { jobs.len() } else { batch::preset_workers(&preset) });
            if plain {
                // Mode simple (pipe/CI) : ancien affichage ligne-à-ligne.
                println!("Sites to scrape ({}):", jobs.len());
                for j in &jobs {
                    println!("  • {:<16} {} (max {})", j.name, j.url, j.max_pages);
                }
                println!();
                let results = batch::run_batch(&jobs, n_workers);
                println!("\n── Recap ──");
                for (name, res) in &results {
                    match res {
                        Ok(p) => println!("  ✓ {:<16} {} pages", name, p),
                        Err(e) => println!("  ✗ {:<16} FAILED: {}", name, e),
                    }
                }
            } else {
                // Dashboard TUI live (UI fixe + contrôles clavier).
                dash::run_dashboard(&jobs, n_workers, concurrency, delay, auto);
            }
        }
        DocsAction::List => {
            let docs = scrape::list_docs();
            if docs.is_empty() {
                println!("No scraped doc. Run: cortex docs add <url> --name <name>");
            } else {
                println!("Scraped docs (~/.cortex/docs/):");
                for (name, pages) in docs {
                    println!("  - {:<20} {} pages", name, pages);
                }
            }
        }
    }
}

/// Génère la galaxie (sauf --no-build) et sert le viewer 3D sur un port local.
fn cmd_viewer(port: u16, no_build: bool) {
    let galaxy_path = index::cortex_home().join("galaxy.json");
    if !no_build {
        cmd_galaxy(Some(galaxy_path.clone()));
    } else if !galaxy_path.exists() {
        eprintln!("cortex: no galaxy.json; drop --no-build to generate it.");
        std::process::exit(1);
    }
    let url = format!("http://127.0.0.1:{}/", port);
    println!("Cortex viewer → {}\n(Ctrl+C to stop)", url);
    open_browser(&url);
    serve_viewer(port, &galaxy_path);
}

/// Le viewer 3D est embarqué dans le binaire : rien à installer à côté.
/// `CORTEX_VIEWER_HTML` permet de servir une copie locale (développement du viewer).
const VIEWER_HTML: &str = include_str!("../viewer/cortex-viewer.html");

/// Ouvre l'URL dans le navigateur par défaut (Windows, macOS, Linux).
fn open_browser(url: &str) {
    let r = if cfg!(target_os = "windows") {
        std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if r.is_err() {
        eprintln!("cortex: open {} in your browser", url);
    }
}

/// Serveur HTTP minimal (std::net, zéro dépendance) : sert le HTML + galaxy.json.
fn serve_viewer(port: u16, galaxy_path: &std::path::Path) {
    use std::io::{Read, Write};
    let listener = match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cortex: port {} is busy ({}). Try another --port.", port, e);
            std::process::exit(1);
        }
    };
    let html: Vec<u8> =
        std::env::var_os("CORTEX_VIEWER_HTML").and_then(|p| std::fs::read(p).ok()).unwrap_or_else(|| VIEWER_HTML.as_bytes().to_vec());
    for stream in listener.incoming() {
        let mut s = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let mut buf = [0u8; 2048];
        let nread = s.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..nread]);
        let path = req.split_whitespace().nth(1).unwrap_or("/");
        let (ctype, body): (&str, Vec<u8>) = if path.starts_with("/galaxy.json") {
            ("application/json", std::fs::read(galaxy_path).unwrap_or_default())
        } else {
            ("text/html; charset=utf-8", html.clone())
        };
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
            ctype,
            body.len()
        );
        let _ = s.write_all(header.as_bytes());
        let _ = s.write_all(&body);
        let _ = s.flush();
    }
}

/// `cortex ui` et l'outil MCP `cortex_ui` : délèguent au binaire compagnon `cortex-ui` (même dossier).
#[cfg(not(feature = "ui"))]
pub fn lancer_cortex_ui(args: &[String]) -> i32 {
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(format!("cortex-ui{}", std::env::consts::EXE_SUFFIX))));
    match exe.filter(|p| p.exists()) {
        Some(p) => std::process::Command::new(p).args(args).status().map(|s| s.code().unwrap_or(1)).unwrap_or(1),
        None => {
            eprintln!("cortex ui : binaire cortex-ui introuvable. Construire : cargo build --release --features ui --bin cortex-ui");
            1
        }
    }
}

/// Sortie texte du binaire compagnon (pour l'outil MCP `cortex_ui`).
#[cfg(not(feature = "ui"))]
pub fn sortie_cortex_ui(args: &[String]) -> String {
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(format!("cortex-ui{}", std::env::consts::EXE_SUFFIX))));
    match exe.filter(|p| p.exists()) {
        Some(p) => match std::process::Command::new(p).args(args).output() {
            Ok(o) => format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
            Err(e) => format!("(cortex) cortex-ui inaccessible : {e}"),
        },
        None => "(cortex) cortex-ui introuvable. Construire : cargo build --release --features ui --bin cortex-ui".to_string(),
    }
}
