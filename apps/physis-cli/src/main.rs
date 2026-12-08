//! `physis` — observe, query, context, diff, architecture, task.
//!
//! Token discipline: every list output is `--limit`-capped (default 20),
//! context packets carry a `--budget` (default 800 tokens). `--json` for
//! machines, human text otherwise.

use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Parser, Subcommand};
use physis_config::env::Env;
use physis_kernel::Observation;

mod cmd_chat;
mod cmd_control;
mod cmd_cypher;
mod cmd_declare;
mod cmd_fixture;
mod cmd_flow;
mod cmd_graph;
mod cmd_invariant;
mod cmd_jarvis;
mod cmd_language;
mod cmd_lean;
mod cmd_llm;
mod cmd_loop;
mod cmd_opaque;
mod cmd_package;
mod cmd_primitive;
mod cmd_program;
mod cmd_project;
mod cmd_report;
mod cmd_session;
mod cmd_support;
mod cmd_terminal;
mod cmd_trace;
mod cmd_transaction;
mod cmd_transcribe;
mod cmd_wallet;
mod cmd_why;
mod demo;
mod mcp;
mod render;
mod source_link;
mod update;

use cmd_chat::cmd_chat;
use cmd_flow::{cmd_flow, FlowCmd};
use cmd_invariant::{cmd_invariant, InvariantCmd};
use cmd_llm::{cmd_llm, grade_answer, llm_status, LlmCmd};
use cmd_opaque::{cmd_opaque_inspect, cmd_opaque_mint, cmd_opaque_resolve, OpaqueCmd};
use cmd_package::{
    cmd_package_caps, cmd_package_export, cmd_package_import, cmd_package_list, cmd_package_show,
    PackageCmd,
};
use cmd_primitive::{cmd_primitive, PrimitiveCmd};
use cmd_program::{cmd_program, ProgramCmd};
use cmd_session::{cmd_session, SessionCmd};
use cmd_support::{cmd_assume, cmd_support};
use cmd_terminal::{cmd_terminal, TerminalArgs};
use cmd_transaction::{cmd_transaction, TxnCmd};
use render::{
    emit, render_arch, render_cache_report, render_cache_usage, render_compiled, render_compose,
    render_diff, render_packet, render_paths, render_prefix, render_route_plan, render_run_report,
};

#[derive(Parser)]
#[command(
    name = "physis",
    version,
    about = "Physis-next: observe the machine, query its history"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    /// Machine-readable output.
    #[arg(long, global = true)]
    json: bool,
    /// Branch-scoped world (tokensave `graph_branch`): read and write
    /// `<path>/.physis-next/branches/<name>` instead of the default store, so
    /// the same tree can carry one graph per branch. Works for every
    /// subcommand; `observe --branch pr-42` fills the world that
    /// `serve --branch pr-42` then answers from.
    #[arg(long, global = true)]
    branch: Option<String>,
}

#[derive(Subcommand)]
enum WalletCmd {
    /// Gate a claims file and write the sealed wallet artifact.
    Seal {
        file: PathBuf,
        /// Wallet path (default: `<stem>.wallet.json` beside the claims file).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Observe the world first (one-call CI use), then seal against it.
        #[arg(long)]
        observe: bool,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Re-gate a sealed wallet and report every verdict that moved.
    Verify {
        file: PathBuf,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Compare two sealed wallets: added/removed claims, verdict changes and
    /// moved receipts. Exit mirrors the NEW wallet (1 refuted, 2 no_evidence).
    Diff { old: PathBuf, new: PathBuf },
    /// Write a claims-file draft from a remembered note (`note:<a>:<o>`).
    /// The draft writes no claim on its own: every line is a comment naming
    /// the note, its text and the paths it cites; a person fills the triple.
    Draft {
        /// The observation seq of the `note:` record (`physis memory` prints it).
        seq: u64,
        /// Claims draft file to write.
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

/// Everything `physis ingest` takes. A dedicated `Args` struct (flattened
/// into the `Cmd::Ingest` variant) keeps the enum variant small — the
/// source list grows per adapter, and clippy's variant-size lint is the
/// tripwire that says when to restructure instead of allow-listing.
#[derive(clap::Args, Debug)]
struct IngestArgs {
    /// The declared source: `<provider>/<layer>`, e.g. `usgs/quakes`.
    source: String,
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Override the feed URL (mirror selection).
    #[arg(long)]
    url: Option<String>,
    /// Replay a pinned payload from the ingest cache instead of the
    /// network; always allowed regardless of cadence.
    #[arg(long)]
    from_cache: Option<PathBuf>,
    /// Parse and receipt only; the log and markers are untouched.
    #[arg(long)]
    dry_run: bool,
    /// Location latitude for location-keyed sources (open-meteo).
    #[arg(long)]
    lat: Option<f64>,
    /// Location longitude for location-keyed sources (open-meteo).
    #[arg(long)]
    lon: Option<f64>,
    /// Base currency for ecb-fx (default EUR).
    #[arg(long)]
    base: Option<String>,
    /// Comma-separated quote symbols for ecb-fx (default USD).
    #[arg(long)]
    symbols: Option<String>,
    /// ISO3 country for worldbank (e.g. ITA).
    #[arg(long)]
    country: Option<String>,
    /// Indicator code for worldbank (e.g. NY.GDP.MKTP.CD).
    #[arg(long)]
    indicator: Option<String>,
    /// Data points to request for worldbank series.
    #[arg(long, default_value_t = 5)]
    per_page: u32,
    /// Numeric CIK for sec-edgar (e.g. 320193).
    #[arg(long)]
    cik: Option<u64>,
    /// us-gaap tag for sec-edgar (e.g. Revenues).
    #[arg(long)]
    tag: Option<String>,
    /// SWPC product id (default noaa-planetary-k-index).
    #[arg(long)]
    product: Option<String>,
    /// Search query for crossref.
    #[arg(long)]
    query: Option<String>,
    /// Search term for pubmed.
    #[arg(long)]
    term: Option<String>,
    /// Result limit for crossref/pubmed (default 5).
    #[arg(long, default_value_t = 5)]
    limit: u32,
    /// Event type for gdacs (EQ, TC, FL, WF, DR, VU).
    #[arg(long)]
    eventtype: Option<String>,
    /// CelesTrak group (default stations).
    #[arg(long)]
    group: Option<String>,
    /// Eurostat dataset code (e.g. demo_pjan).
    #[arg(long)]
    dataset: Option<String>,
    /// Raw Eurostat dimension filter, e.g. "geo=IT&time=2024&sex=T".
    #[arg(long)]
    filter: Option<String>,
    /// openFDA search expression, e.g. `openfda.brand_name:"aspirin"`.
    #[arg(long)]
    search: Option<String>,
    /// Comma-separated Comtrade reporter codes (e.g. 616,703).
    #[arg(long)]
    reporter: Option<String>,
    /// HS commodity code for comtrade/trade (e.g. 842240). `--cmd` is the
    /// same flag, because that is what the source calls it.
    #[arg(long, visible_alias = "cmd")]
    code: Option<String>,
    /// One annual period for comtrade/trade (e.g. 2024).
    #[arg(long)]
    year: Option<String>,
    /// Trade flow for comtrade/trade: M imports, X exports (default M).
    #[arg(long)]
    flow: Option<String>,
    /// Comma-separated Comtrade partner codes; omitted = the source's default.
    #[arg(long)]
    partner: Option<String>,
    /// Legal name to search for gleif/entities.
    #[arg(long)]
    name: Option<String>,
    /// ISO 3166-1 alpha-2 jurisdiction to restrict a gleif/entities search.
    #[arg(long)]
    jurisdiction: Option<String>,
}

#[derive(clap::Subcommand)]
enum CanaryCmd {
    /// Write the canary file into the observed tree (self-declaring).
    Plant {
        /// Token embedded in the file name and content.
        token: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Audit one token against the loaded world.
    Audit {
        token: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

#[derive(clap::Subcommand)]
enum AttestCmd {
    /// Export the current world's derived edges as a transparency log.
    Export {
        /// Output file for the plain-text merkle chain.
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Verify a transparency log's hash chain.
    Verify {
        /// The log file to verify.
        file: PathBuf,
    },
}

#[derive(Subcommand)]
enum Cmd {
    /// Controlled multilingual perception, checked inference and canonical evidence.
    Language {
        #[command(subcommand)]
        action: cmd_language::LanguageCmd,
        #[arg(long, global = true, default_value = ".")]
        path: PathBuf,
    },
    /// First run: observe this directory and show what Physis makes of it —
    /// the world it built, one real decision trace with real scores, and the
    /// exact bounded packet an agent would receive for a task. Then stop and
    /// name the next thing to try. Never launches the TUI; that is
    /// `physis-hud`, one command away.
    ///
    /// Offline, no account, nothing sent anywhere. `--hud` re-execs the TUI
    /// instead of printing, for when you already know you want it.
    Computer {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Launch the TUI on this directory instead of printing the tour.
        #[arg(long)]
        hud: bool,
        /// Serve a browser computer page on 127.0.0.1:<port> (default 8901) —
        /// physis plus a browser is all the machine needs.
        #[arg(long)]
        web: bool,
        /// Port for --web (loopback only).
        #[arg(long, default_value_t = 8901)]
        webport: u16,
    },
    /// Unified typed/voice interface: symbolic claims, verification, safe sorting and hardware inspection.
    Jarvis {
        /// Typed or transcribed command. Omit to enter an interactive REPL.
        #[arg(num_args=0..)]
        line: Vec<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Record microphone input using local arecord and whisper.cpp.
        #[arg(long)]
        listen: bool,
        /// Send the locally transcribed voice input to the configured OpenCode harness.
        #[arg(long, requires = "listen", conflicts_with_all = ["online", "apply"])]
        opencode: bool,
        /// Persist the transcript in the open world's append-only observation log.
        #[arg(long, requires = "listen")]
        index_voice: bool,
        /// Path to whisper.cpp GGML model (local, no network).
        #[arg(long)]
        model: Option<PathBuf>,
        /// Microphone recording duration in seconds (1..=20).
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=20))]
        seconds: u8,
        /// Allow provider escalation on 'ask' only; never on assertions/actions.
        #[arg(long)]
        online: bool,
        /// Apply an explicit file sorting plan; default is preview only.
        #[arg(long)]
        apply: bool,
        /// Hard heuristic token budget for the compiled context (100..=1600).
        #[arg(long, default_value_t = 800)]
        budget: usize,
    },
    /// Run the bundled demo fixture end to end: observe → plan → act → re-observe →
    /// verify → remember. Offline, deterministic, no account. Use this to see the
    /// engine change a world and check the verdict on its own work.
    Demo {
        /// Skip the executed `cargo test` leg: stage 6 prints SKIPPED
        /// (never as executed) and the verdict rests on the structural
        /// checks alone. For machines without a Rust toolchain.
        #[arg(long)]
        no_cargo_stage: bool,
    },
    /// Scan a tree into the append-only observation log.
    Observe {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 4000)]
        max_files: usize,
        /// Also derive lower-grade `document:` primitives from source doc comments
        /// (`///`/`//!`) and natural-language text files (.md/.txt/.rst). Off by
        /// default so the canonical world — and the HUD graph golden that locks
        /// it — stays byte-stable unless explicitly opted in.
        #[arg(long = "doc-comments", default_value_t = false)]
        doc_comments: bool,
        /// Carry the file BODY into the world as `document:<path>::L<line>`
        /// chunks (string literals, error messages, behavior prose) so the
        /// semantic lane can embed what the code does. Off by default
        /// (golden-stable). Implies nothing else; bounds: 24 chunks/file.
        #[arg(long = "content", default_value_t = false)]
        content: bool,
        /// Disable content-addressed blob retention. Default on with caps
        /// (1 MiB per file, 2 GiB per store, refuse-not-evict when full) so
        /// deleted text files stay readable through `physis read`.
        #[arg(long = "no-blobs", default_value_t = false)]
        no_blobs: bool,
        /// Skip a glob, repeatable. A name (`recordings`, `*.mp3`)
        /// matches any entry's basename at any depth; a path
        /// (`state/tokensave.db`, `**/__pycache__`) matches the whole
        /// relative path. Prunes a matched directory with its whole
        /// subtree. Purely subtractive — for project-specific paths the
        /// fixed tool-state denylist cannot know.
        #[arg(long = "exclude")]
        excludes: Vec<String>,
    },
    /// Observe several trees into one world, with per-root namespaced ids, and
    /// print what it found. No store is written: this is the read-only survey
    /// of two or more directories at once (a service and its client, a mono-
    /// repo split across checkouts). Run `physis observe` on any one of them
    /// afterwards to persist that root.
    Roots {
        /// Two or more directories.
        #[arg(required = true, num_args = 2..)]
        paths: Vec<PathBuf>,
        #[arg(long, default_value_t = 4000)]
        max_files: usize,
        /// Opt into deriving lower-grade `document:` primitives from code
        /// comments and natural-language text. Off by default (golden-stable).
        #[arg(long = "doc-comments", default_value_t = false)]
        doc_comments: bool,
        /// Carry file bodies into the world as document chunks. Off by default.
        #[arg(long = "content", default_value_t = false)]
        content: bool,
        /// Skip a glob, repeatable. See `physis observe --exclude`.
        #[arg(long = "exclude")]
        excludes: Vec<String>,
        /// Write the merged world into this store (default: report only).
        #[arg(long = "store")]
        store: Option<PathBuf>,
    },
    /// Observe the local Linux host (H0, read-only): machine, boot, services,
    /// processes, listening sockets — into the same world as this tree.
    /// Re-running appends nothing unless host state actually changed.
    Host {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Skip a glob, repeatable. See `physis observe --exclude`.
        #[arg(long = "exclude")]
        excludes: Vec<String>,
        /// Print the observations as NDJSON without writing them to the store.
        #[arg(long)]
        dry_run: bool,
    },
    /// Observe the local desktop session (H1, read-only): active window, visible
    /// windows, app membership — into the same world as this tree. Opt-in only;
    /// degrades to an empty scan with a named error when there is no display
    /// server or `xprop`. See docs/ACTIVITY_CONTRACT.md.
    Activity {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Print the observations as NDJSON without writing them to the store.
        #[arg(long)]
        dry_run: bool,
    },
    /// Write the typed domain-language bindings (emit-only): `.physis/domain/
    /// physis.d.ts` + `manifest.json` from the active ontology. Plain TypeScript
    /// output, no compiler API — checks the same under tsc 6 and 7.
    Bind {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Print the artifacts instead of writing them.
        #[arg(long)]
        dry_run: bool,
        /// Check the on-disk artifacts match the active ontology (exit 1 when stale).
        #[arg(long)]
        verify: bool,
    },
    /// Print the active ontology as OWL 2 Turtle (`--shacl` for the SHACL
    /// shape set). Deterministic output, safe to diff.
    #[command(name = "ontology-export")]
    OntologyExport {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        shacl: bool,
        /// Named schema to export: `canonical` (default) or `physical` (kinetic).
        #[arg(long, default_value = "canonical")]
        schema: String,
    },
    /// Derived energy/cost projection: parse `unit:` tokens in the
    /// observation log, convert to kWh, apply a tariff. Abstains (does not
    /// print 0) when the tariff or a meter reading is missing.
    #[command(name = "cost")]
    Cost {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Tariff in currency per kWh. Omit → abstain on cost.
        #[arg(long)]
        tariff: Option<f64>,
        /// Currency symbol for output (default: EUR).
        #[arg(long, default_value = "EUR")]
        currency: String,
    },
    /// Economic forecast: project power draw over a horizon into energy and
    /// cost, assuming the observed steady state. Labelled PREDICTED
    /// (unverified) — verification needs `physis solve` against a measured
    /// after-state. Abstains when no power reading or no tariff.
    #[command(name = "forecast")]
    Forecast {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Tariff in currency per kWh.
        #[arg(long)]
        tariff: f64,
        /// Horizon in hours.
        #[arg(long, default_value_t = 24.0)]
        horizon_hours: f64,
        #[arg(long, default_value = "EUR")]
        currency: String,
        /// Verify the prediction against a measured after-state world.
        /// Prints verified|refuted|unverifiable instead of the prediction.
        #[arg(long)]
        verify_against: Option<PathBuf>,
    },
    /// Steady-state projection over an ingested numeric series: take the
    /// latest value of one prop on one subject, project it unchanged over
    /// the horizon (PREDICTED), optionally verify against a measured
    /// after-state world. Abstains — never guesses — when the prop is
    /// missing or non-numeric. Writes nothing to the log.
    #[command(name = "project")]
    Project {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Subject id as written in the log (e.g.
        /// ext:open-meteo:weather:45.5600,12.2300).
        #[arg(long)]
        subject: String,
        /// Prop key whose latest value is projected.
        #[arg(long)]
        prop: String,
        /// Horizon in hours the steady state is claimed over.
        #[arg(long)]
        horizon_hours: f64,
        /// Verify-leg tolerance, percent of |predicted| (default 5, the
        /// same basis `forecast` uses).
        #[arg(long, default_value_t = 5.0)]
        tolerance_pct: f64,
        /// Verify the projection against a measured after-state world.
        /// Prints verified|refuted|unverifiable with both values.
        #[arg(long)]
        verify_against: Option<PathBuf>,
    },
    /// Plan a deterministic visit route for one rep over distribution stores
    /// (nearest-neighbour + 2-opt; HEURISTIC, not an optimality claim).
    Route {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Rep id as written by the distribution adapter (e.g. r1).
        #[arg(long)]
        rep: String,
        /// Maximum stops for the day. 0 = every candidate with opportunity.
        #[arg(long, default_value_t = 8)]
        max_stops: usize,
        /// Route start point as "lat,lon" (default: Mogliano Veneto).
        #[arg(long, default_value = "45.561,12.235")]
        hq: String,
        /// Working-day start (HH:MM).
        #[arg(long, default_value = "08:00")]
        day_start: String,
        /// Working-day end (HH:MM).
        #[arg(long, default_value = "18:00")]
        day_end: String,
        /// Default visit duration when a store declares none.
        #[arg(long, default_value_t = 30)]
        service_min: u32,
        /// Record the plan as an observation (plan:<id>) for later act-verify.
        #[arg(long)]
        record: bool,
    },
    /// Provenance chain for one subject: its observations, corrections that
    /// name it, and which rows are superseded. Read-only.
    Subject {
        /// Canonical id (e.g. store:s003, file:src/lib.rs).
        subject: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// As-of: only rows with seq <= this value.
        #[arg(long)]
        until_seq: Option<u64>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Write an audit packet: raw observation window + manifest with a hash.
    /// Append-only evidence a third party can verify offline.
    Packet {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Directory to write the packet into (created if missing).
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        since_seq: Option<u64>,
        #[arg(long)]
        until_seq: Option<u64>,
        /// The question this packet answers (recorded in the manifest).
        #[arg(long)]
        query: Option<String>,
    },
    /// Verify an audit packet: re-hash observations.jsonl and compare with the
    /// manifest; parse every row. Exit 1 on mismatch.
    #[command(name = "packet-verify")]
    PacketVerify {
        /// Packet directory produced by `physis packet`.
        packet: PathBuf,
    },
    /// Aggregate plan-verdict calibration: met / under / over / unverifiable.
    Accuracy {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Only verdicts with seq >= this value.
        #[arg(long)]
        since_seq: Option<u64>,
    },
    /// Verify a recorded route plan against an after-state world: effect =
    /// executed visits + opportunity, compared inside a tolerance.
    #[command(name = "act-verify")]
    ActVerify {
        /// Plan id recorded by `physis route --record` (plan:<ms>).
        plan: String,
        /// World the plan was recorded in (defaults to --path).
        #[arg(long)]
        from: Option<PathBuf>,
        /// After-state world to verify against.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Opportunity tolerance in percent.
        #[arg(long, default_value_t = 5.0)]
        tolerance_pct: f64,
    },
    /// Explain a series drop only by dated events on the same subject.
    Attribute {
        subject: String,
        #[arg(long, default_value = "30")]
        lag_days: u64,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Read a subject's time series in period order with step deltas.
    Series {
        /// Subject the series belongs to (e.g. store:s001).
        subject: String,
        #[arg(long, default_value = "13")]
        window: usize,
        /// Treat the subject as a *prefix* and read any row carrying a
        /// `period` prop: the shape a connector uses when the period is part of
        /// the identity (`ext:comtrade:trade:616:842240:M:0:2024`). Value comes
        /// from `value_usd`, else the `value=` body token, and each point says
        /// which one supplied it.
        #[arg(long)]
        prefix: bool,
        /// Periods below this are `insufficient-history`, never a scaled guess.
        /// Never below 2: one point is a value, not a path.
        #[arg(long, default_value = "8")]
        min_periods: usize,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Effective declared fields for one subject: the latest observation body
    /// with typed corrections (`set:<field>` props) applied in log order.
    /// Read-only; a correction replaces a value, never a row.
    Values {
        /// Canonical id (e.g. store:s003).
        subject: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// As-of: only rows with seq <= this value.
        #[arg(long)]
        until_seq: Option<u64>,
    },
    /// Print typed-relation violations the fold found against the active
    /// ontology (domain/range/cardinality). Read-only.
    #[command(name = "ontology-check")]
    OntologyCheck {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Named schema to check: `canonical` (default, or `.physis/ontology.json`)
        /// or `physical` (the kinetic/machine ontology). A path is also accepted
        /// and treated as the ontology file location.
        #[arg(long, default_value = "canonical")]
        schema: String,
        /// Validate a `physis-pack@1` file instead of a built-in schema. Prints
        /// the contract id/version/sha256 the adapter will stamp on ingest.
        #[arg(long)]
        pack: Option<PathBuf>,
    },
    /// Materialize external OWL 2 RL input (Turtle/N-Triples) and print the
    /// entailed triples. Requires `--features owl`.
    #[cfg(feature = "owl")]
    #[command(name = "ontology-reason")]
    OntologyReason { files: Vec<PathBuf> },
    /// Transcribe existing audio files with local whisper.cpp (no network) and
    /// record the text as `doc:<rel>::transcript` evidence in this tree's
    /// observation log. Audio files are never uploaded anywhere.
    Transcribe {
        /// Audio file(s): wav/mp3/m4a/flac/ogg/opus/aac/wma.
        #[arg(required = true, num_args = 1..)]
        files: Vec<PathBuf>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Path to a whisper.cpp GGML model (or set PHYSIS_WHISPER_MODEL).
        #[arg(long)]
        model: Option<PathBuf>,
        /// Record again even when a transcript observation already exists.
        #[arg(long)]
        redo: bool,
    },
    /// Print the local host's observations as NDJSON (B1: the remote side of
    /// `fleet-scan`). Read-only.
    HostScan {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Read-only scan of a fleet node over ssh (B1). Runs `host-scan` there and
    /// namespaces the ids by node.
    FleetScan {
        /// ssh target, e.g. `air-ts`.
        node: String,
        /// Local world that receives the remote observations.
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Query a fleet service; mutations require explicit --apply and an audit receipt.
    Manage {
        /// ssh target, e.g. `air-ts`.
        node: String,
        /// restart|start|stop|status.
        #[arg(long, default_value = "status")]
        verb: String,
        /// systemd unit name.
        #[arg(long)]
        unit: String,
        /// Explicitly authorize this one mutating action.
        #[arg(long)]
        apply: bool,
    },
    /// Serve host observations on loopback or once over SSH stdio.
    NetServe {
        #[arg(long, required_unless_present = "stdio", conflicts_with = "stdio")]
        bind: Option<String>,
        /// Serve one fresh JSON snapshot on stdout; intended for SSH.
        #[arg(long)]
        stdio: bool,
    },
    /// Fetch observations from loopback or a fleet node via SSH.
    NetScan {
        /// Numeric loopback host:port, or a fleet SSH alias with --ssh.
        addr: String,
        /// Use authenticated SSH instead of loopback TCP.
        #[arg(long)]
        ssh: bool,
    },
    /// Watch a tree and re-observe when it changes (poll, Ctrl-C to stop).
    Watch {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Seconds between fingerprint checks.
        #[arg(long, default_value_t = 2)]
        interval: u64,
        /// Check once and exit (testable form of the loop).
        #[arg(long)]
        once: bool,
        /// Skip a glob, repeatable. See `physis observe --exclude`.
        #[arg(long = "exclude")]
        excludes: Vec<String>,
    },
    /// Unattended act loop (M2 option A): watch a root, run an act-loop plan
    /// against changes, verify every step in the sandbox before the live
    /// commit, record a causal row per step, and stop with a recorded reason
    /// on every exit path. No delete exists in the loop surface.
    Loop {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// The plan file (JSON). Defaults to `<root>/act-loop.json`.
        #[arg(long)]
        plan: Option<PathBuf>,
        /// Seconds between fingerprint checks.
        #[arg(long, default_value_t = 2)]
        interval: u64,
        /// Treat the current tree as the changed set, run one pass, exit
        /// (the testable and catch-up form of the loop).
        #[arg(long)]
        once: bool,
    },
    /// Ingest a real external data feed into this tree's observation log:
    /// bounded fetch, cache-pinned payload, honest receipt. Read-only toward
    /// the network; the only write is the append-only log. Re-ingesting an
    /// unchanged payload appends nothing.
    /// Ingest a connector layer into the observation log.
    Ingest(Box<IngestArgs>),
    /// List the declared connector sources with their registry facts:
    /// emit shape, minimum re-fetch seconds (the ToS-respecting cadence
    /// floor), and the byte ceiling. One line per source,
    /// `<provider>/<layer> <emit> <min_refetch_secs> <max_bytes>` — the
    /// machine-readable surface scripts parse instead of guessing a wait.
    IngestSources,
    /// Import an external observation export into this tree's log.
    Import {
        /// Declared schema of the input, e.g. `psychopomp.observation/1`.
        schema: String,
        /// JSONL file; `-` reads stdin.
        file: PathBuf,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Validate and count without writing anything.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },
    /// Typed, reversible actions on the world (the write half): preview, do,
    /// verify, history, undo. Bounded to one root; no shell.
    Act {
        #[command(subcommand)]
        cmd: ActCmd,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Call any MCP tool by name — full parity in one escape hatch.
    ///
    /// The CLI and the MCP server dispatch through the same function, so every
    /// behaviour has exactly one implementation. Use the native verbs for the
    /// common tools and this for the rest of the catalogue.
    Mcp {
        /// Tool name, e.g. `physis.explain`.
        tool: String,
        /// Arguments as key=value, repeatable. A value that parses as JSON is sent
        /// as JSON, so numbers, booleans and arrays work too.
        #[arg(long = "arg")]
        args: Vec<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Explain a structural question: what depends on X, what uses X, which tests
    /// cover X, or a search.
    Explain {
        question: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Why an object exists: the recorded events that produced it, oldest gap
    /// shown as UNKNOWN rather than filled.
    Why {
        /// Object id, e.g. `symbol:src/lib.rs::run` or `file:src/lib.rs`.
        object: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// What depends on an object.
    Dependencies {
        target: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Which tests cover an object.
    TestsFor {
        target: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// The invariant files and whether each one is defined.
    Invariants {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Read one concept through an intended use, and say what was excluded.
    ///
    /// `--role` is what you intend to do with the concept
    /// (structure|dataflow|history|evidence|behaviour), not what it is. The
    /// output always carries both counts, so a narrow role is visible as
    /// exclusions rather than as an empty world.
    Lens {
        id: String,
        #[arg(long, default_value = "structure")]
        role: String,
        /// Maximum shown rows; 0 means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Compile and validate a typed ViewSpec from the world, then render the
    /// claims a retraction moved — with the premise seqs that held them.
    ///
    /// This is the interface contract of `gui2.md` end to end: the engine returns
    /// typed data, the registry bounds which components may read which lens, and
    /// the renderer receives references and counts rather than facts. A spec the
    /// registry cannot back is refused as a whole, never partially rendered.
    Viewspec {
        /// Entity id to focus (e.g. `claim:C9`, `symbol:src/lib.rs::run`).
        id: String,
        #[arg(long, default_value = "evidence")]
        lens: String,
        /// Retract this observation range when classifying claims, as `N` or `N..=M`.
        #[arg(long)]
        retract: Option<String>,
        /// Casefile whose claims rest on observations, for a trade/macro claim
        /// that is not itself a derived edge in the world. Without it the same
        /// call answers `affected=0` on a connector-only world — the measured
        /// gap in RETRACTION-FINDING.md, not a bug.
        #[arg(long)]
        casefile: Option<PathBuf>,
        /// Comma-separated component kinds (default: the evidence set).
        #[arg(long)]
        components: Option<String>,
        /// Comma-separated actions to offer.
        #[arg(long, default_value = "inspect")]
        actions: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// How one term is used across the document passages already observed.
    LensHistory {
        concept: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// What is observed, tested, bounded, proved, refuted or unmodelled about a symbol.
    Verify {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Check one claim against the world: `source --PREDICATE--> target`.
    /// Exit 0 verified, 1 refuted, 2 no evidence (an endpoint is unknown,
    /// ambiguous, or no cited edge exists — absence does not refute).
    Claim {
        source: String,
        predicate: String,
        target: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Check a file of claims against the world. Each line is
    /// `<source> <PREDICATE> <target>`; `#` comments and blank lines are
    /// skipped. Exit 0 all verified, 1 any refuted, 2 any no-evidence,
    /// 3 invalid input.
    Gate {
        file: PathBuf,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// A sealed claims artifact: `wallet seal <claims>` records the gate's
    /// verdicts and receipts; `wallet verify <wallet.json>` re-gates them and
    /// reports every verdict that moved. Exit codes mirror `gate`.
    Wallet {
        #[command(subcommand)]
        cmd: WalletCmd,
    },
    /// Evaluate a claims file against the world and write a Markdown
    /// report (the portable evidence capsule): summary counts,
    /// per-claim verdicts with cited evidence rows, and an explicit
    /// unknowns section. Exit codes mirror `gate` (0 all verified,
    /// 1 any refuted, 2 any no-evidence, 3 invalid input). Default
    /// output: `<claims-stem>.report.md` next to the claims file, plus
    /// a machine-readable `<claims-stem>.report.json` capsule holding
    /// the same verdicts and the SHA-256 of the Markdown it describes.
    Report {
        file: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Remembered outcomes, newest first, with optional citation checks.
    Memory {
        query: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Check every repo path a note cites against the world.
        #[arg(long)]
        verify: bool,
        /// Only keep notes at most this many days old.
        #[arg(long)]
        max_age_days: Option<u64>,
        /// Rank by embedder similarity (auto when a semantic embedder is
        /// selected; `PHYSIS_EMBEDDER=rp` forces lexical).
        #[arg(long)]
        semantic: bool,
        /// Return the full revision lineage instead of current state: notes
        /// that a later note supersedes are included and marked.
        #[arg(long)]
        history: bool,
        /// Read the state at this observation sequence: later notes and
        /// successor pointers are invisible.
        #[arg(long)]
        as_of: Option<u64>,
    },
    /// One query across several roots: `federate <target> --in PRED --root A --root B`.
    Federate {
        target: String,
        #[arg(long = "in", default_value = "CALLS")]
        in_pred: String,
        #[arg(long = "root", required = true)]
        roots: Vec<PathBuf>,
        #[arg(long, default_value_t = 4000)]
        max_files: usize,
        /// Persist the multi-root world here and query the stored world.
        #[arg(long)]
        store: Option<PathBuf>,
    },
    /// The MCP tool contract as JSON (protocol version, tools, schemas).
    Protocol {},

    /// The observation log, newest first.
    History {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Only rows from this source.
        #[arg(long)]
        source: Option<String>,
    },
    /// Everything the log recorded at or after `--since-seq`.
    Changes {
        #[arg(long, default_value_t = 0)]
        since_seq: u64,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },
    /// Record an outcome note as an observation.
    ///
    /// `--outcome` is one of success|failure|inconclusive|unverified: a recorded
    /// success is reported evidence, not certified truth.
    Remember {
        text: String,
        #[arg(long)]
        actor: String,
        #[arg(long, default_value = "inconclusive")]
        outcome: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Durable, evidence-backed agent sessions: start, cards, worker,
    /// actions, receipts, review, finish, show, list.
    Session {
        #[command(subcommand)]
        cmd: SessionCmd,
    },
    /// Joined agent transaction: start (intent + lease), approve,
    /// advance (bounded edit), verify (fresh observe + oracle), resume.
    Transaction {
        #[command(subcommand)]
        cmd: TxnCmd,
    },
    /// Support fold for one subject: is its current claim still backed
    /// by its premises, or have they moved (superseded / retracted)?
    Support {
        subject: String,
        #[arg(long)]
        set: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Declare a named assumption set: premise seqs (CSV) that stay
    /// live under `support --set <name>`; premises outside the set
    /// report as moved with the set named in the reason.
    Assume {
        name: String,
        #[arg(long)]
        members: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Import or export a cognitive package: a portable bundle of
    /// assumption sets and kind/scope declarations, applied through
    /// the existing rows with `package=<name>@<version>` provenance.
    Package {
        #[command(subcommand)]
        cmd: PackageCmd,
        #[arg(long, default_value = ".", global = true)]
        path: PathBuf,
    },
    /// Opaque handles over entities: mint/resolve/inspect
    /// denotation-free ids (Semantic ABI spine). Inspect never
    /// prints names or paths.
    Opaque {
        #[command(subcommand)]
        cmd: OpaqueCmd,
        #[arg(long, default_value = ".", global = true)]
        path: PathBuf,
    },
    /// Declare one relation as a canonical observation: `source --PREDICATE--> target`.
    ///
    /// The row appends through the store's lock/seq path (source `host`,
    /// produced_by `physis declare`); the fold's admission boundary judges it.
    /// A lane-refused declaration stays in the log as a named contradiction.
    /// Exit 0 admitted (or already declared), 1 refusal, 2 invalid input
    /// (nothing written), 3 recorded but neither edge nor refusal (UNVERIFIABLE).
    Declare {
        source: String,
        predicate: String,
        target: String,
        /// RFC 3339 timestamp; rides the declared-temporality contract.
        #[arg(long)]
        valid_from: Option<String>,
        /// RFC 3339 timestamp; rides the declared-temporality contract.
        #[arg(long)]
        valid_until: Option<String>,
        /// Who declares; recorded as a typed prop on the observation.
        #[arg(long)]
        actor: Option<String>,
        /// Declaration kind (definition|prior|bias|attention|correlation|preference|rule|challenge);
        /// interpretation mode recorded as a prop, orthogonal to admission.
        #[arg(long)]
        kind: Option<String>,
        /// Declaration scope (project/personal overlay name); recorded as a prop.
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Print a file object's content.
    Read {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 2000)]
        max_bytes: usize,
    },
    /// Read the world graph: `get`, `list`, `relations`.
    Object {
        #[command(subcommand)]
        cmd: ObjectCmd,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// What this workspace can do: packages, modules, adapters, budget.
    Capabilities {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Subsystem health: store, search, reasoning, delta, registry.
    Health {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Canary entities (emergence.md): plant a self-declaring synthetic
    /// file into the observed tree, then audit whether the fold picked it
    /// up and whether every derived edge traces back to a canary
    /// observation.
    Canary {
        #[command(subcommand)]
        cmd: CanaryCmd,
    },
    /// Tamper-evident transparency log over the world's derived edges
    /// (emergence.md): export writes a plain-text merkle chain a third
    /// party can re-verify with sha256 alone; verify re-checks a chain
    /// and reports the first broken entry.
    Attest {
        #[command(subcommand)]
        cmd: AttestCmd,
    },
    /// Bitemporal read (emergence.md, the XTDB steal): one transaction-time
    /// cut × one valid-time cut. --tx folds only observations up to that
    /// seq; --valid filters edges by their validity window. Undated edges
    /// are counted separately, never merged in silently.
    Bitemporal {
        /// Valid-time cut (RFC 3339), e.g. 2026-11-01T00:00:00Z.
        #[arg(long)]
        valid: String,
        /// Transaction-time cut (observation seq). Default: the loaded
        /// world as-is.
        #[arg(long)]
        tx: Option<u64>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Bounded counterfactual (emergence.md M4): what the world would look
    /// like if observations in a seq range were retracted. Reports what the
    /// retraction would take away; nothing is written.
    Whatif {
        /// Observation seq range to retract, `from..to` (inclusive, u64s).
        range: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Justification-aware retraction analysis (durable TMS v1): refolds the
    /// log without the seq range under the SAME ontology and classifies every
    /// affected derived edge — lost / weakened / survived-as-asserted /
    /// unchanged, each citing its premise seqs. Counterfactual; nothing is
    /// written.
    Tms {
        /// Observation seq range to analyze, `from..to` (inclusive, u64s).
        range: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Evaluate a steering intent against the world (physis-steer).
    ///
    /// The intent is typed JSON (SteeringIR): a focus entity, pins citing
    /// observation seqs, machine-checkable constraints, objective knobs from
    /// a fixed catalog, and a branch spec (suppressed seqs + clearly-labelled
    /// hypothetical rows). Branches are pure counterfactual refolds —
    /// nothing canonical is written, there is nothing to revert.
    Steer {
        /// The intent: inline JSON, or a path to a JSON file (`@file.json`).
        intent: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Self-modeling loop producer: reads the loop's own artifacts (research
    /// receipts, dev cards, day ledger) and appends gate/card/experiment
    /// observations to the world model. Idempotent by content address.
    LoopModel {
        /// Max receipt files to read (newest first).
        #[arg(long, default_value_t = physis_cli::loop_model::DEFAULT_MAX_FILES)]
        files: usize,
        /// Show the row plan without writing.
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Entity-resolution candidates (emergence.md, the Splink steal):
    /// blocking + transparent scored proposals for possible duplicates.
    /// The output is a human-review queue — never edges, never merges.
    Er {
        /// Minimum heuristic score to report (0..1.2 scale).
        #[arg(long, default_value = "0.8")]
        min_score: f32,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Per-domain calibration (emergence.md): predicted-vs-observed,
    /// tracked per domain, from the projection ledger. Worst hit rate
    /// first; unverifiable outcomes count in the denominator of trust;
    /// a domain with no scored outcomes has no hit rate — absent, not zero.
    Calibration {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Structural orphanhood (emergence.md): negative-space querying —
    /// absence as a first-class result. Shadow assets (pointing at many
    /// things, nothing points back) ranked by out-degree, then isolated
    /// entities. Shapes, not verdicts.
    Orphans {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Edge-expiry forecast (emergence.md): edges predict their own
    /// breakage by aging. Expired-but-still-asserted edges first, then
    /// ones approaching `--horizon` days, then undated edges — the
    /// review-date gap, labelled as its own class, never a prediction.
    Expiry {
        #[arg(long, default_value_t = 30)]
        horizon: i64,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// The contradiction heat map (emergence.md): disagreement density per
    /// entity — typed ontology violations plus CONTRADICTS edges, hottest
    /// first. One discrepancy is noise; density is a finding.
    Contradictions {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// The ignorance map (magic track M7 substrate): where the world model
    /// does not know enough. Unresolved queries cluster on the same
    /// entities; a cluster above `--min` promotes to a named ingestion
    /// request. Suggested sources are heuristics, labelled as such.
    Ignorance {
        /// Minimum distinct unresolved questions to promote a cluster.
        #[arg(long, default_value_t = 3)]
        min: usize,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Answer a question against the world as it stood at a sequence.
    #[command(name = "as-of")]
    AsOf {
        /// Natural-language / structural question.
        question: String,
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Sequence cut (rows with seq <= this value exist; later ones do not).
        #[arg(long)]
        until_seq: u64,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Read the graph as it stood at a sequence (entities and edges only).
    #[command(name = "graph-at")]
    GraphAt {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Sequence cut (rows with seq <= this value exist; later ones do not).
        #[arg(long)]
        until_seq: u64,
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },
    /// Answer a structural question (depends-on / used-by / tests / search).
    Query {
        question: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Bounded agent-ready context packet for one object.
    Context {
        target: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 1200)]
        budget: usize,
        /// Exact target-tokenizer accounting (impossibLLM L1): a GGUF path,
        /// a directory/file slug, or an ollama-style name resolved over
        /// `PHYSIS_TOKENIZER_DIR` / `~/models`. Amounts are labelled
        /// `exact_tokens` next to the heuristic, never in place of it.
        #[arg(long)]
        tokenizer: Option<String>,
    },
    /// Discover the operations two objects support: deterministic composition
    /// (Object A × Object B × World). Each operation carries its evidence
    /// class (graph / lexical / temporal); nothing is inferred.
    Compose {
        /// First side: a canonical id or literal text (ids inside it resolve).
        a: String,
        /// Second side: a canonical id or literal text.
        b: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Embed one text through the resolved embedder (honest backend label).
    Embed {
        text: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Recover a deleted file's exact bytes from the backup repository:
    /// joins the world's tombstone (path, last-seen seq) to the newest
    /// snapshot manifest holding the file, reassembles its chunks with every
    /// hash verified, and refuses rather than emit unverified bytes.
    Dig {
        /// Workspace-relative path (or `file:<rel>` id) as the world knows it.
        path: String,
        /// Only consult the world as of this sequence.
        #[arg(long)]
        at: Option<u64>,
        /// Write the recovered bytes here instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Backup repository to dig in (default `<root>/.physis-next/backups/repository`).
        #[arg(long)]
        repository: Option<PathBuf>,
    },
    /// What changed between an earlier state of the world and now (magic
    /// track M2). With `--at <seq>`, the earlier state is the world as of
    /// that observation sequence; without it, an empty world — i.e.
    /// everything arrived.
    Changed {
        /// The observation sequence to diff from (world as of that seq).
        #[arg(long)]
        at: Option<u64>,
        /// Maximum entries printed per category (default 50).
        #[arg(long, default_value_t = 50)]
        max: usize,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// The living biography of one object (magic track M1): every
    /// observation that names it — including its document primitives and its
    /// tombstone — and every edge in or out of it, oldest first, with the
    /// entity kind, its merge status, and truncation counted and visible.
    Biography {
        /// The id as the world knows it, e.g. `file:src/main.rs`.
        id: String,
        /// Maximum entries printed before the truncation note (default 100).
        #[arg(long, default_value_t = 100)]
        max: usize,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Emit the world model as a Cypher 25 script for Relate
    /// (https://relatedb.ai): facts become node properties, typed relations
    /// become edges, provenance rides on everything. physis writes the
    /// graph; `relate query --database out.rl --file <out>` executes it.
    ExportRelate {
        /// Where to write the Cypher script (stdout when omitted).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Keep only ids containing this substring; dropped edges/facts are
        /// counted in the script's summary comment, never silent.
        #[arg(long)]
        path: Option<String>,
        /// Also write the serve projection: materialize the graph into
        /// `<store>/relate/world.rl` with a provenance sidecar, so
        /// `physis serve` can answer `physis.relate_query` from it.
        #[arg(long)]
        serve: bool,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Exact nearest-neighbour semantic search: embed the query, cosine-rank
    /// every file/symbol/document body (disk-memoized). Brute force, not ANN —
    /// the first run embeds every candidate, then the cache makes it fast.
    NnSearch {
        query: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 10)]
        k: usize,
        /// Drop hits below this cosine (0.0 keeps everything).
        #[arg(long, default_value_t = 0.0)]
        min_score: f32,
        /// Embed at most this many chars of any body (stated prefix limitation).
        #[arg(long, default_value_t = 4000)]
        max_body_chars: usize,
    },
    /// Compile a bounded, receipt-carrying context for a query (hard budget).
    Compile {
        query: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 1600)]
        budget: usize,
        /// Research mode: raise budget to 100k (no effective cap). For exploration only.
        #[arg(long)]
        research: bool,
        /// Focus entity id (structural leg anchors here).
        #[arg(long)]
        focus: Option<String>,
        /// Named lens: attention/preference declarations in this scope
        /// steer retrieval (terms augment the query; named in the receipt).
        #[arg(long)]
        lens: Option<String>,
        /// Packet rendering: `canonical` keeps the `[kind] id` receipts;
        /// `paths` strips kind-tags and `::id` text that leak crate-shaped
        /// answers on file questions (hypothesis: this form primes
        /// hallucinated `file:crate::…` paths).
        #[arg(long, default_value = "canonical", value_parser = ["canonical", "paths"])]
        render: String,
        /// Exact target-tokenizer accounting for the rendered packet
        /// (impossibLLM L1). See the `context` verb for resolution rules —
        /// the count covers exactly the text this verb prints/pastes, so
        /// `--render` changes (and exposes) the real cost of a shape.
        #[arg(long)]
        tokenizer: Option<String>,
        /// Also emit the cache-stable provider prefix: canonical id order,
        /// append-only history, no clock/query before the volatile suffix.
        /// Persistent per `--session`, so successive invocations extend one
        /// prefix the way a conversation does.
        #[arg(long)]
        cache_stable: bool,
        /// Session scope for `--cache-stable` (default: `default`).
        #[arg(long, default_value = "default")]
        session: String,
        /// Override the volatile turn clock for `--cache-stable`
        /// (default: `unix:<seconds>`). Deterministic scripts pin this.
        #[arg(long)]
        now: Option<String>,
        /// Also print the full prompt (prefix + volatile suffix), not just
        /// its hashes and byte accounting.
        #[arg(long)]
        print_prompt: bool,
        /// Containment: maximum classification the caller may see in the
        /// packet (public|internal|restricted|secret). Objects above it are
        /// withheld and counted in stats.
        #[arg(long)]
        clearance: Option<String>,
        /// Top-1 ranking objective: selection (coverage under the budget) is
        /// unchanged; the packet's selected block is ordered by file-level
        /// lexical relevance, so the first path shown is the best lexical file
        /// instead of whichever symbol filled the budget first.
        #[arg(long)]
        rank_top1: bool,
    },
    /// Price one DeepSeek response's cache usage from its own token fields.
    /// Rejects telemetry where hit + miss != prompt (incomplete is not zero).
    /// Accepts DeepSeek's own fields or the normalized OpenAI-style
    /// `prompt_tokens_details` shape some gateways return.
    CacheUsage {
        /// A JSON file holding a full chat-completion response or its `usage`.
        file: PathBuf,
        /// Model id used to pick the price table (flash or pro family).
        #[arg(long, default_value = "deepseek-v4-flash")]
        model: String,
        /// Apply DeepSeek's off-peak (50%) price.
        #[arg(long)]
        off_peak: bool,
    },
    /// Aggregate the cache-stable prefix ledger into a reuse / spend report.
    /// Measured fields are byte counts; the token and dollar columns are
    /// labeled estimates (4 bytes/token) at the chosen price tier.
    CacheReport {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Price tier for the estimated savings column.
        #[arg(long, default_value = "deepseek-v4-flash")]
        model: String,
        /// Apply DeepSeek's off-peak (50%) price.
        #[arg(long)]
        off_peak: bool,
        /// Input price per million cached (hit) tokens for your own tier.
        /// Requires --miss-per-mtok; overrides the built-in DeepSeek table so
        /// a buyer can price their real tier instead of ours.
        #[arg(long, requires = "miss_per_mtok")]
        hit_per_mtok: Option<f64>,
        /// Input price per million uncached (miss) tokens for your own tier.
        #[arg(long, requires = "hit_per_mtok")]
        miss_per_mtok: Option<f64>,
    },
    /// Analyze one Rust file with the bounded noninterference engine.
    /// Unsupported syntax returns UNKNOWN; this does not prove whole-program safety.
    Analyze {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        target: String,
        #[arg(long, default_value = "noninterference", value_parser = ["noninterference"])]
        property: String,
        #[arg(long)]
        secret: String,
        #[arg(long)]
        public: String,
    },
    /// One-shot context (S14): one bounded packet composing retrieval,
    /// impact, source fragments, receipts and freshness — the agent entrypoint.
    Explore {
        query: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 1600)]
        budget: usize,
        /// Focus entity id (flow + impact anchor here).
        #[arg(long)]
        focus: Option<String>,
        /// Explicit id-prefix exclusions (repeatable). Default: none.
        #[arg(long)]
        exclude: Vec<String>,
    },
    /// Canonical write: replace a `file:<rel>` object's content (reads stdin),
    /// then re-observe so the change becomes part of the world. Prints the
    /// WriteReceipt.
    Write {
        /// Target object id (`file:crates/x/src/lib.rs`).
        id: String,
        /// Optimistic-concurrency token: refuse unless the file is still at
        /// this hash. `physis mcp physis.object.get` reports it.
        #[arg(long)]
        expected_hash: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Airlock: release a restricted object for wider use. Append-only: the
    /// original (restricted) observation stays in the log; a new observation
    /// records actor + reason + target class. The object's effective class
    /// becomes the target class.
    Release {
        /// Target object id.
        id: String,
        /// Why the object is being released.
        #[arg(long)]
        reason: String,
        /// Target classification (default: public).
        #[arg(long, default_value = "public")]
        to: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Canonical write of one symbol: replace the bytes of
    /// `symbol:<rel>::<name>` (reads stdin), leaving the rest of the file
    /// byte-identical. Refuses when the symbol cannot be located exactly.
    WriteSymbol {
        /// Target symbol id (`symbol:crates/x/src/lib.rs::parse`).
        id: String,
        /// Optimistic-concurrency token of the *file* the symbol lives in;
        /// `physis mcp physis.object.get` on `file:<rel>` reports it.
        #[arg(long)]
        expected_hash: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Structural diff between two git refs.
    Diff {
        #[arg(default_value = "HEAD~1")]
        from: String,
        #[arg(default_value = "HEAD")]
        to: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Export the world as one self-contained HTML file: no server, no network.
    Export {
        /// Output path for the HTML file.
        #[arg(long, default_value = "physis-world.html")]
        html: PathBuf,
        /// Export one object's neighbourhood instead of the file/package graph.
        #[arg(long)]
        focus: Option<String>,
        /// Cap on listed objects.
        #[arg(long, default_value_t = 150)]
        limit: usize,
        /// Attach source snippets for symbol nodes via tokensave (optional).
        #[arg(long)]
        code: bool,
        /// Also write a Mermaid flowchart of the same graph.
        #[arg(long)]
        mermaid: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Export executed-action receipts as OpenLineage run events (JSONL).
    Lineage {
        /// Output path for the JSONL events.
        #[arg(long, default_value = "openlineage.jsonl")]
        out: PathBuf,
        /// Project root whose `.physis-next/` store is read.
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Cypher-subset backup query (disabled unless PHYSIS_CYPHER=1).
    Cypher {
        /// e.g. MATCH (n:Function) WHERE n.name CONTAINS "parse" RETURN n.id, n.name LIMIT 10
        query: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Shortest path between two objects (typed edges, BFS).
    Path {
        from: String,
        to: String,
        #[arg(long, default_value_t = 6)]
        max_hops: usize,
        #[arg(long)]
        predicate: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Entry points and the call chains they start.
    Processes {
        #[arg(long, default_value_t = 12)]
        limit: usize,
        #[arg(long, default_value_t = 4)]
        depth: usize,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Forward CALLS chain from a symbol: "show me the flow".
    Flows {
        /// Symbol id (symbol:<rel>::<name>) or file id.
        target: String,
        #[arg(long, default_value_t = 3)]
        depth: usize,
        #[arg(long, default_value_t = 40)]
        limit: usize,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Review packet for a revision range: structural diff + impact + covering tests.
    Review {
        #[arg(long, default_value = "HEAD~1")]
        base: String,
        #[arg(long, default_value = "HEAD")]
        head: String,
        #[arg(long, default_value_t = 12)]
        cap: usize,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Generate a markdown wiki of the observed world.
    Wiki {
        #[arg(long, default_value = "docs/wiki")]
        out: PathBuf,
        #[arg(long, default_value_t = 40)]
        limit: usize,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Generated architecture facts (packages, modules, symbols, tests).
    Architecture {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// BM25-ranked search over file/symbol bodies.
    Search {
        q: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Filter to entity kinds, repeatable (file, symbol, test, document,
        /// service, process, socket, machine, ...).
        #[arg(long = "kind")]
        kinds: Vec<String>,
    },
    /// List graph entries under a directory, or inside a file.
    Ls {
        /// Directory path, file path, or canonical `dir:`/`file:` id.
        #[arg(default_value = ".")]
        target: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Recursively list the graph's files and directories.
    Tree {
        #[arg(default_value = ".")]
        target: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 3)]
        depth: usize,
    },
    /// Backward edge traversal: `navigate <file> --in <predicate>`
    /// (CHANGED_IN, IMPORTS, DEPENDS_ON, CALLS, DEFINES, IMPLEMENTS, USES).
    Navigate {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Predicate to traverse backward (who points AT this target).
        #[arg(long = "in", value_name = "PREDICATE")]
        in_pred: String,
        /// Target file/symbol/module to traverse into.
        target: String,
    },
    /// Agent tool catalogue.
    Tools,
    /// List registered Physis modules.
    Modules {
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Agent tool dispatch over physis-agent (the 'magic textbox' backend).
    Agent {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Tool to call.
        tool: String,
        /// Optional free-form target (ignored by tools that don't need it).
        target: Option<String>,
        /// Optional numeric limit (for search-style tools).
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Interview primitive library: corpus status (counts, kinds, fingerprint).
    Interview {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Probe the resolved LLM provider and report it (compiled by default;
        /// provider preset via PHYSIS_LLM_PROVIDER, see docs/PROVIDERS.md).
        #[arg(long)]
        llm: bool,
    },
    /// Show one interview primitive at a chosen depth.
    Prim {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// name | invariant | 30s (default) | deep
        #[arg(long, default_value = "30s")]
        depth: String,
        /// Search by text instead of by exact id.
        #[arg(long)]
        search: bool,
    },
    /// Compose an answer to a technical interview question (`:q`).
    Q {
        question: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 5)]
        k: usize,
        #[arg(long, default_value_t = 400)]
        budget: usize,
        /// 30s (default) or deep.
        #[arg(long, default_value = "30s")]
        depth: String,
        /// Skip the retrieval cache for this call.
        #[arg(long)]
        no_cache: bool,
        /// Add the semantic retrieval leg (needs a model provider; see
        /// PHYSIS_OLLAMA_URL / PHYSIS_OPENAI_*). Compiled by default;
        /// see docs/PROVIDERS.md for the preset table.
        #[arg(long)]
        llm: bool,
    },
    /// Compose an architecture answer from recipes + primitives (`:arch`).
    Arch {
        problem: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 600)]
        budget: usize,
        #[arg(long, default_value_t = 8)]
        k: usize,
    },
    /// Ask an interview question, or grade an answer to the pending one.
    Quiz {
        /// rust | kubernetes | architecture | design | mixed
        track: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Grade this answer against the question for the track.
        #[arg(long)]
        answer: Option<String>,
        /// Print the model answer (deep payload).
        #[arg(long)]
        reveal: bool,
        /// Grade with a model filling in the declared rubric (falls back to the
        /// lexical check and says so). Compiled by default.
        #[arg(long)]
        llm: bool,
    },
    /// Compact one-line-per-primitive review sheet for a track.
    Cheat {
        #[arg(long, default_value = "mixed")]
        track: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 900)]
        budget: usize,
        /// Include each primitive's first command.
        #[arg(long)]
        commands: bool,
    },
    /// Traverse a primitive's concept graph.
    Related {
        id: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 1)]
        depth: usize,
    },
    /// Compile an action into the smallest environment it actually needs.
    /// Declares capabilities as facts, routes them deterministically to an
    /// executor (local / mirrord / ssh), and prints the structured plan.
    /// Plan mode (default) never spawns; `--run` executes the routed plan and
    /// records a world ActionReceipt.
    Exec {
        /// Semantic intent, shown in the plan. Never used to infer capabilities.
        #[arg(long, default_value = "")]
        intent: String,
        /// Required capabilities, canonical strings (repeatable):
        /// process.local, network.cluster, dns.cluster, environment.target,
        /// filesystem.target.read, filesystem.target.write, traffic.incoming,
        /// traffic.incoming.filtered, gpu, browser, hardware, privileged.
        #[arg(long = "cap", short = 'c')]
        caps: Vec<String>,
        /// Target environment (e.g. `deploy/demo-api@physis-loop`).
        #[arg(long, short = 't')]
        target: Option<String>,
        /// Executor labels to consider, comma-separated.
        /// Default: local,mirrord,ssh.
        #[arg(long, value_delimiter = ',')]
        available: Vec<String>,
        /// mirrord incoming mode: off (default) or steal (always filter-scoped).
        #[arg(long, default_value = "off", value_parser = ["off", "steal"])]
        incoming_mode: String,
        /// Ports for incoming steal (repeatable). Required when mode=steal.
        #[arg(long = "incoming-port")]
        incoming_ports: Vec<u16>,
        /// Explicit session key for filtered incoming steal (generated when absent).
        #[arg(long)]
        session_key: Option<String>,
        /// Execute the routed plan. Plan-only remains the default: the route
        /// must be visible before anything spawns.
        #[arg(long, alias = "spawn")]
        run: bool,
        /// Execution timeout, seconds.
        #[arg(long, default_value_t = 60)]
        timeout_secs: u64,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Command + args (everything after --). The local program stays argv[0].
        #[arg(last = true, required = false)]
        cmd: Vec<String>,
    },
    /// Worktree task management.
    Task {
        #[command(subcommand)]
        cmd: TaskCmd,
    },
    /// Invoke and edit the language-model surface (Tier 3/4).
    Llm {
        #[command(subcommand)]
        cmd: LlmCmd,
    },
    /// Inspect, run, edit and version cognitive primitives.
    Primitive {
        #[command(subcommand)]
        cmd: PrimitiveCmd,
    },
    /// Compile, validate, and replay bounded read-only native programs.
    Program {
        #[command(subcommand)]
        cmd: ProgramCmd,
    },
    /// MCP stdio server (P17): newline-delimited JSON-RPC 2.0 for agents.
    /// Check for, and install, a newer published release.
    /// Verifies the archive against the served SHA256SUMS.txt before replacing
    /// this binary, and keeps the previous one as `<name>.backup-<sha8>`.
    Update {
        /// Only report what is published; change nothing.
        #[arg(long)]
        check: bool,
        /// Install to this path instead of the running executable
        /// (documented test hook).
        #[arg(long, hide = true)]
        target: Option<PathBuf>,
    },
    Serve {
        /// Serve over stdin/stdout (the only stdio transport).
        #[arg(long)]
        stdio: bool,
        /// Serve over HTTP at <host:port> (P1). Ignored with --stdio.
        #[arg(long)]
        http: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Point `physis.relate_query` at a projection file outside the
        /// default `<store>/relate/world.rl` (read-only; no auto-export).
        #[arg(long, value_name = "PATH")]
        relate_store: Option<PathBuf>,
    },
    /// Impossible-AI entrypoint: interpret → primitive program →
    /// **executed evidence** → confidence gate → answer. Compiled
    /// verb steps run through the primitive registry (the same
    /// primitives `physis primitive run` executes); prose goals
    /// keep the retrieval routes. Evidence-only goals answer with
    /// the evidence rows (like `physis query`); UNKNOWN means
    /// neither a decision nor evidence exists. Model-free unless a
    /// later escalation tier fires; `llm ask` stays the raw model
    /// diagnostic.
    Ask {
        question: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Model-free dialogue over this world: multi-turn, with noun
    /// resolution, anaphora (`it`/`that`), and clarification when a name is
    /// ambiguous. Every answer carries its evidence; nothing is written.
    /// `--once` runs a single utterance and exits.
    Chat {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Run one utterance, print the reply, exit (no REPL).
        #[arg(long)]
        once: Option<String>,
    },
    /// Discovered invariants (holdout-gated) over the observed world.
    Invariant {
        #[command(subcommand)]
        cmd: InvariantCmd,
    },
    /// Read-only terminal actions behind a policy gate: deny-by-default
    /// allowlist of binaries and subcommands, bounded run, world receipt.
    /// Mutating actions belong to `physis act`, not here.
    Terminal(TerminalArgs),
    /// Approve→execute→verify flow: propose a change, explicitly approve it,
    /// then verify the world changed as claimed. All state in `proposals/`.
    Flow {
        #[command(subcommand)]
        cmd: FlowCmd,
    },
    /// Escalation cascade: pick the best option given a state description.
    /// Options are the positional args; --state sets the state, --question
    /// an optional guiding question.
    Decide {
        /// Candidate descriptions (each becomes an OptionCandidate).
        options: Vec<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// State description (e.g. "service(k3s)=running, ssh_latency=4300ms").
        #[arg(long)]
        state: Option<String>,
        /// Optional question guiding the decision.
        #[arg(long)]
        question: Option<String>,
    },
    /// Failed runs as replayable cases: list what did not succeed, and replay
    /// one to see whether the failure still reproduces. Recorded by `solve`.
    Fixture {
        #[command(subcommand)]
        action: cmd_fixture::FixtureCmd,
    },
    /// Execution traces: the typed record of one run — nested spans, timing,
    /// errors and the scores that measured it. Read-only; traces are written by
    /// `decide` (when `sys1_trace_log` is on) and by every `solve`.
    Trace {
        #[command(subcommand)]
        action: cmd_trace::TraceCmd,
    },
    /// Read-only mission control over the loop's persisted ledgers: queue
    /// lifecycle, gate verdicts, blockers and the newest events. No scheduler
    /// and no new storage; a queue `done` is reported apart from evidence.
    Control {
        #[command(subcommand)]
        cmd: cmd_control::ControlCmd,
    },
    /// Lean statements: submit a proof obligation for one symbol and list the
    /// bindings. The verify leg runs only what a human submitted.
    Lean {
        #[command(subcommand)]
        action: cmd_lean::LeanCmd,
    },
    /// Print System-One decision telemetry (counters, backends, escalations,
    /// compiled cognition ratio). With `--log`, flush a compact
    /// `cognition-summary:<n>` observation so the trend survives restart
    /// (requires `sys1_trace_log=true` in config; no-op otherwise).
    Cognition {
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Flush the current cognition counters as a summary observation now.
        #[arg(long)]
        log: bool,
        /// Activate a quarantined compiled rule by pattern (S18). Explicit:
        /// nothing is ever promoted automatically.
        #[arg(long)]
        activate: Option<String>,
        /// Crystallization confirmation: pair accepted task outcomes with
        /// their decision traces, persist the acceptances, and compile those
        /// traces into quarantine. Never activates a rule.
        #[arg(long)]
        confirm: bool,
        /// Minimum decision confidence for a trace to compile.
        #[arg(long, default_value_t = 0.9)]
        min_confidence: f32,
    },
    /// Advisory recorded PASS/FAIL/UNVERIFIABLE evidence from the newest
    /// receipt. Current completion or repair requires controller binding.
    LoopDecide {
        /// Explicit receipt path (default: the newest in
        /// research/loops/results/).
        #[arg(long)]
        receipt: Option<String>,
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Autonomous solve loop: state the desired world as a constraint,
    /// survey the affected world, open an isolated worktree, execute the
    /// act inside it, verify with one bounded test, and reconcile the
    /// delta into the constraint log.
    ///
    /// The act and the check are caller-supplied commands, run bounded
    /// with cwd pinned to the worktree: the worktree is the sandbox, so
    /// a command that edits the world edits the worktree, not this
    /// checkout. The verdict is derived — `success` requires the check
    /// to have run and passed.
    Solve {
        /// Why the work should happen.
        #[arg(long)]
        intent: String,
        /// Canonical id the constraint is about (`file:…`, `symbol:…`).
        #[arg(long)]
        target: String,
        /// The desired state: what the world looks like when the
        /// constraint is satisfied.
        #[arg(long)]
        constraint: String,
        /// The act: command + args, space-separated, run inside
        /// the worktree. Required without --editor; ignored
        /// with it.
        #[arg(long = "execute")]
        execute: Option<String>,
        /// The acceptance checks: the verification ladder. Repeatable.
        ///
        /// Three forms: `level:name:command` (e.g.
        /// `types:check:cargo check --workspace`), `name:command`
        /// (level defaults to `tests`), or a bare `command`.
        /// Levels: syntax, static, types, lint, tests, targeted,
        /// property, invariant, model, formal. Every declared check
        /// must run and pass for the verdict to be `success`; the
        /// ladder stops at the first failing rung.
        #[arg(long = "check")]
        checks: Vec<String>,
        /// The model that produces the act (v0.1): a command
        /// that reads the prompt on stdin and writes a unified
        /// diff on stdout, e.g. `physis llm ask -`. When set,
        /// --execute is ignored: a failed check re-plans with
        /// the failure in view, bounded by --attempts.
        #[arg(long)]
        editor: Option<String>,
        /// Bounded editor attempts (default 3).
        #[arg(long, default_value_t = 3)]
        attempts: u32,
        #[arg(long, default_value_t = 800)]
        budget: usize,
        /// Subprocess timeout in seconds. Generous by default: the
        /// check may compile.
        #[arg(long, default_value_t = 900)]
        timeout: u64,
        /// Working tree root for the solve. Defaults to `.`, or to the
        /// first `--roots` entry when `--roots` is given without `--path`.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Exit non-zero on a non-success verdict: 1 = failed, 2 = unverifiable,
        /// 3 = unrun. Off by default: the report is the contract, and a caller
        /// that reads `$?` today must not silently start treating every
        /// rejection as an infrastructure error.
        #[arg(long)]
        exit_code: bool,
        /// Observe multiple roots into one namespaced world before solving,
        /// so a change in one root can be validated against dependents in
        /// another. Every root feeds the shared context packet. Observation
        /// ids are namespaced `r0:`, `r1:` per root, and the CALLS resolver
        /// normalizes those prefixes back, so bare symbol names resolve
        /// across roots. `--path` defaults to the first `--roots` entry, or
        /// `.` when no roots are given.
        #[arg(long, num_args = 1..)]
        roots: Vec<PathBuf>,
    },
}

/// Graph reads, named like the MCP's `physis.object.*` tools.
#[derive(Subcommand)]
enum ObjectCmd {
    /// One object by canonical id, plus its incident relations.
    Get { id: String },
    /// Objects of a kind (file, symbol, package, test, …).
    List {
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Incident edges of an object, filtered by predicate.
    Relations {
        id: String,
        #[arg(long)]
        predicate: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
}

/// Typed, reversible actions — the write half of the computer.
#[derive(Subcommand)]
enum ActCmd {
    /// What can this computer do? The everyday-operation catalogue.
    Capabilities,
    /// Show what an operation would change, and whether it is allowed. Touches nothing.
    Preview {
        /// mkdir | write | append | move | copy | delete
        op: String,
        /// Path (for write/delete/mkdir) or source (for move/copy).
        a: String,
        /// Destination (move/copy only).
        #[arg(default_value = "")]
        b: String,
    },
    /// Execute an operation (preview -> authorize -> execute -> verify -> commit).
    Do {
        /// mkdir | write | append | move | copy | delete
        op: String,
        /// Path (for write/delete/mkdir) or source (for move/copy).
        a: String,
        /// Destination (move/copy only).
        #[arg(default_value = "")]
        b: String,
        /// File content (write only). Read from stdin when omitted.
        #[arg(long)]
        content: Option<String>,
        /// Authorize a destructive operation (delete).
        #[arg(long)]
        yes: bool,
        /// Who is requesting this action (recorded in the transaction
        /// history). Falls back to PHYSIS_ACTOR. Omitted = not declared; the
        /// record shows the absence instead of inventing a name.
        #[arg(long)]
        actor: Option<String>,
    },
    /// Execute only if declared post-state predicates hold in a sandbox first.
    ///
    /// The action and its predicates run against a copy-on-write view of the
    /// root; the live root changes only on PASS. No predicates means refusal.
    Verify {
        /// mkdir | write | append | move | copy | delete
        op: String,
        /// Path (for write/delete/mkdir) or source (for move/copy).
        a: String,
        /// Destination (move/copy only).
        #[arg(default_value = "")]
        b: String,
        /// File content (write only). Read from stdin when omitted.
        #[arg(long)]
        content: Option<String>,
        /// Authorize a destructive operation (delete).
        #[arg(long)]
        yes: bool,
        /// Declare that PATH must exist afterwards (repeatable).
        #[arg(long = "expect-present")]
        expect_present: Vec<String>,
        /// Declare that PATH must not exist afterwards (repeatable).
        #[arg(long = "expect-absent")]
        expect_absent: Vec<String>,
        /// Declare PATH=TEXT, PATH's exact content afterwards (repeatable).
        #[arg(long = "expect-content")]
        expect_content: Vec<String>,
        /// Declare PATH=N, or PATH~SUBSTR=N, exact matching line count (repeatable).
        #[arg(long = "expect-count")]
        expect_count: Vec<String>,
    },
    /// Evaluate declared post-state predicates against the live root, with no
    /// action. Report-only: nothing runs and nothing is written, so this is
    /// what a *process*'s postcondition composes with — run the command, then
    /// check. It cannot prevent a change the command already made.
    Check {
        /// Declare that PATH must exist afterwards (repeatable).
        #[arg(long = "expect-present")]
        expect_present: Vec<String>,
        /// Declare that PATH must not exist afterwards (repeatable).
        #[arg(long = "expect-absent")]
        expect_absent: Vec<String>,
        /// Declare PATH=TEXT, PATH's exact content afterwards (repeatable).
        #[arg(long = "expect-content")]
        expect_content: Vec<String>,
        /// Declare PATH=N, or PATH~SUBSTR=N, exact matching line count (repeatable).
        #[arg(long = "expect-count")]
        expect_count: Vec<String>,
    },
    /// Hidden: run the action inside the verifier's sandbox. Not a live path.
    #[command(hide = true)]
    SandboxRun {
        /// mkdir | write | append | move | copy | delete
        op: String,
        /// Path (for write/delete/mkdir) or source (for move/copy).
        a: String,
        /// Destination (move/copy only).
        #[arg(default_value = "")]
        b: String,
        /// File content (write only). Read from stdin when omitted.
        #[arg(long)]
        content: Option<String>,
        /// Authorize a destructive operation (delete).
        #[arg(long)]
        yes: bool,
        /// Declare that PATH must exist afterwards (repeatable).
        #[arg(long = "expect-present")]
        expect_present: Vec<String>,
        /// Declare that PATH must not exist afterwards (repeatable).
        #[arg(long = "expect-absent")]
        expect_absent: Vec<String>,
        /// Declare PATH=TEXT, PATH's exact content afterwards (repeatable).
        #[arg(long = "expect-content")]
        expect_content: Vec<String>,
        /// Declare PATH=N, or PATH~SUBSTR=N, exact matching line count (repeatable).
        #[arg(long = "expect-count")]
        expect_count: Vec<String>,
    },
    /// The transaction history, newest first.
    History,
    /// Undo the most recent transaction, or a specific one by id.
    Undo {
        #[arg(default_value = "")]
        id: String,
    },
}

#[derive(Subcommand)]
enum TaskCmd {
    /// Create a new task worktree with a context packet.
    New {
        goal: String,
        #[arg(long, default_value_t = 800)]
        budget: usize,
        /// Canonical id the dossier is about (`file:…`, `symbol:…`).
        ///
        /// Without it the target is inferred from the first word of the goal,
        /// which for arbitrary prose addresses nothing; the dossier then records
        /// `target_source: inferred-from-goal` so the guess is visible.
        #[arg(long)]
        target: Option<String>,
        /// A check this task promises to run. Repeatable. Related tests found in
        /// the graph are used automatically; this is for what the graph cannot
        /// know, and a task that declares nothing cannot verify as passed.
        #[arg(long = "check")]
        checks: Vec<String>,
    },
    /// List all tasks under `worktrees/`.
    List,
    /// Verify invariants for a task.
    Verify { task_id: String },
    /// Record what happened while a task was open: the observed delta and the
    /// status of each declared check.
    ///
    /// A check that was never run is recorded as `unrun`, not omitted. The
    /// verdict is derived and cannot be `success` unless every declared check
    /// passed.
    Outcome {
        task_id: String,
        /// `name=status`, repeatable. Status is passed|failed|unrun|unverifiable.
        #[arg(long = "check")]
        checks: Vec<String>,
        /// The revision the checks were run against. If the world moved since,
        /// the outcome cannot report a success: the evidence is about a state
        /// that is not the one being described.
        #[arg(long = "at-revision")]
        at_revision: Option<String>,
    },
}

/// Invoke and edit the language-model surface (`physis llm …`).
/// Say plainly when the checks were run against a different revision, so a
/// non-success is never silent about why.
fn mismatch_note(outcome: &physis_task::TaskOutcome, at_revision: Option<&str>) -> String {
    let Some(at) = at_revision else {
        return String::new();
    };
    if at == outcome.revision {
        return String::new();
    }
    format!(
        "\nchecks ran against {at}, outcome reports {}: verdict cannot be success",
        outcome.revision
    )
}

/// Dispatch an MCP tool by name and return its outcome.
///
/// The CLI deliberately keeps no second implementation of any tool behaviour:
/// this is the same `tools::call` the MCP server routes to, so parity is
/// structural rather than a promise. A value that parses as JSON is sent as JSON,
/// so numbers, booleans and arrays work and everything else is a string.
/// Parse a claims file: one `<source> <PREDICATE> <target>` per line.
///
/// `#` comments and blank lines are skipped. Anything else that does not have
/// exactly three whitespace-separated fields is refused with its line number —
/// a malformed claim must not be read as a refuted one.
fn parse_claims(text: &str) -> Result<Vec<(String, String, String)>, String> {
    let mut out = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 3 {
            return Err(format!(
                "line {}: expected `source PREDICATE target`, got {} field(s)",
                number + 1,
                parts.len()
            ));
        }
        out.push((
            parts[0].to_string(),
            parts[1].to_string(),
            parts[2].to_string(),
        ));
    }
    if out.is_empty() {
        return Err("no claims found".into());
    }
    Ok(out)
}

pub(crate) fn mcp_call(
    rt: &mut physis_runtime::Runtime,
    root: &std::path::Path,
    tool: &str,
    args: &[(&str, &str)],
) -> anyhow::Result<physis_mcp::schema::ToolOutcome> {
    let mut map = serde_json::Map::new();
    for (k, v) in args {
        if v.is_empty() {
            continue;
        }
        let value = serde_json::from_str::<serde_json::Value>(v)
            .unwrap_or_else(|_| serde_json::Value::String((*v).to_string()));
        map.insert((*k).to_string(), value);
    }
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    Ok(physis_mcp::tools::call(
        rt,
        &root,
        tool,
        &serde_json::Value::Object(map),
    ))
}

/// Trim a tool's text to `rows` lines, for CLI flags that are a display cap
/// rather than a tool argument. The structured payload is left untouched, so
/// `--json` consumers still see everything.
fn limit_rows(
    mut out: physis_mcp::schema::ToolOutcome,
    rows: usize,
) -> physis_mcp::schema::ToolOutcome {
    if rows == 0 || out.text.lines().count() <= rows {
        return out;
    }
    let kept: Vec<&str> = out.text.lines().take(rows).collect();
    out.text = format!(
        "{}\n[\u{2026} {rows}-row display cap; --json for all]",
        kept.join("\n")
    );
    out
}

/// Print a tool outcome through the CLI's own conventions, and exit non-zero on
/// an error the way the protocol does not have to.
/// Harness tools take structured args; the CLI agent surface carries one
/// free-form target, so a JSON object or a path to a JSON file is accepted.
fn json_or_file<T: serde::de::DeserializeOwned>(target: &str, what: &str) -> anyhow::Result<T> {
    let text = target.trim();
    if text.is_empty() {
        anyhow::bail!("{what}: pass a JSON object or a path to a JSON file as TARGET");
    }
    let body = if text.starts_with('{') {
        text.to_string()
    } else {
        std::fs::read_to_string(text)
            .map_err(|e| anyhow::anyhow!("{what}: cannot read {text}: {e}"))?
    };
    serde_json::from_str(&body).map_err(|e| anyhow::anyhow!("{what}: {e}"))
}

fn report(json: bool, out: physis_mcp::schema::ToolOutcome) {
    emit(json, &out.structured, &out.text);
    if out.is_error {
        std::process::exit(2);
    }
}

/// `physis computer` — the first run.
///
/// Four things a stranger needs to see, in this order, each one real output
/// from the engine rather than a description of it:
///
/// 1. the world it built from *this* directory,
/// 2. one decision trace with real candidate scores,
/// 3. the exact bounded packet an agent would receive, with receipts,
/// 4. what to press next.
///
/// Nothing here is generated prose and nothing leaves the machine. When the
/// directory holds no code the honest move is to say so and point at the
/// interview corpus, which works in any directory — so a first run in an empty
/// folder is still a success rather than a dead end.
fn cmd_computer(json: bool, path: &Path) {
    let cfg = physis_discover::DiscoverConfig::default();
    let (rt, found) = match physis_runtime::Runtime::observe(path, &cfg) {
        Ok(v) => v,
        Err(e) => {
            // An unreadable directory is a real failure and is reported as one,
            // rather than being papered over with a cheerful message.
            eprintln!("cannot observe {}: {e}", path.display());
            std::process::exit(2);
        }
    };
    let entities = rt.snap.entities.len();
    let relations = rt.snap.edges.len();

    // A real decision over the observed world. On a first run there is no
    // outcome history yet, so the honest result is an abstention: Tier-0 has
    // no prior successes for any option, confidence stays at 0, and the
    // cascade escalates rather than guessing. That is printed as-is. A
    // decision trace that manufactures a winner on an empty history would be
    // the one thing this machine must never do — `AGENTS.md` records an 11.7x
    // marketing claim withdrawn for measuring an unlicensed binary, so the
    // first screen a stranger sees reports the abstention instead of hiding it.
    let options = ["read the graph", "compile a context packet", "edit a file"];
    let candidates: Vec<physis_runtime::cognition::OptionCandidate> = options
        .iter()
        .map(|o| physis_runtime::cognition::OptionCandidate {
            id: o.to_string(),
            semantic_description: o.to_string(),
            tags: vec![],
        })
        .collect();
    let trace = rt.decide(
        physis_runtime::cognition::State {
            description: format!(
                "first run in {}: {entities} entities, {relations} relations",
                path.display()
            ),
            refs: vec![],
            metrics: std::collections::BTreeMap::new(),
        },
        candidates,
    );
    let trace_text = physis_runtime::cognition::render_decision_trace(&trace);
    let abstained = trace.decision.selected.is_none();

    // The agent handoff: the same compile_context the MCP tool dispatches
    // through, so this is literally what a delegate would be handed.
    let task = "what is this codebase and where do I start";
    let cc = rt.compile_context(task, 800, None);

    if json {
        emit(
            true,
            &serde_json::json!({
                "path": path.display().to_string(),
                "world": {
                    "files": found.files, "dirs": found.dirs,
                    "rust_files": found.rust_files, "truncated": found.truncated,
                    "entities": entities, "relations": relations,
                },
                "decision_trace": &trace,
                "agent_packet": &cc,
            }),
            "",
        );
        return;
    }

    let mut out = String::new();
    out.push_str("physis-computer — first run\n\n");
    out.push_str("1. THE WORLD\n");
    out.push_str(&format!(
        "   {} files, {} dirs → {entities} entities, {relations} relations{}\n\n",
        found.files,
        found.dirs,
        if found.truncated { " (truncated)" } else { "" }
    ));

    // The busiest symbols in this world: entities by incident-edge count. This
    // is a structural fact about the directory, it is non-empty for any real
    // repository, and it is the same ordering the HUD's relations pane walks.
    // One pass over the edges into a degree table — counting per symbol by
    // rescanning the edge list would be quadratic in symbols × edges, which a
    // first run should never be.
    out.push_str("2. THE BUSIEST SYMBOLS HERE\n");
    let mut degree: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for ed in &rt.snap.edges {
        *degree.entry(ed.source.0.clone()).or_default() += 1;
        *degree.entry(ed.target.0.clone()).or_default() += 1;
    }
    let mut ranked: Vec<(usize, String)> = degree
        .into_iter()
        .filter(|(id, _)| id.starts_with("symbol:"))
        .map(|(id, n)| (n, id))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let top: Vec<_> = ranked.into_iter().filter(|(n, _)| *n > 0).take(4).collect();
    if top.is_empty() {
        out.push_str("   (no symbols with edges — nothing to resolve here)\n\n");
    } else {
        for (n, id) in top {
            out.push_str(&format!("   {n:>3} edges  {id}\n"));
        }
        out.push('\n');
    }

    out.push_str("3. A DECISION, AND WHY IT DID NOT MAKE ONE\n");
    for line in trace_text.lines() {
        out.push_str(&format!("   {line}\n"));
    }
    if abstained {
        out.push_str(
            "   ↳ no outcome history for any option, so it escalated instead of guessing.\n     \
             a machine that answers anyway is the thing this one refuses to be.\n",
        );
    }
    out.push('\n');

    out.push_str("4. WHAT AN AGENT WOULD RECEIVE\n");
    out.push_str(&format!(
        "   task: \"{task}\"\n   {} objects · {}/{} tok · {} omitted · strategies {}\n   embedder {} (semantic: {})\n",
        cc.stats.selected_objects,
        cc.stats.selected_tokens,
        cc.stats.budget,
        cc.stats
            .candidate_objects
            .saturating_sub(cc.stats.selected_objects),
        if cc.stats.strategies.is_empty() {
            "(none — nothing to rank)".to_string()
        } else {
            cc.stats.strategies.join("+")
        },
        cc.embedder_label,
        cc.embedder_semantic
    ));
    for row in cc.candidates.iter().filter(|c| c.selected).take(5) {
        out.push_str(&format!(
            "     [{}] {} — rank {} (fused {})\n",
            row.kind,
            row.id,
            row.fused_rank
                .map(|r| r.to_string())
                .unwrap_or_else(|| "—".into()),
            row.fused_score
                .map(|s| format!("{s:.3}"))
                .unwrap_or_else(|| "—".into())
        ));
    }

    // Honest thin-world branch. A directory with no code is not an error; it
    // is the case where the interview corpus is the better entry point.
    if entities < 20 {
        out.push_str("\n5. THIS DIRECTORY IS THIN — SO START WITH KNOWLEDGE INSTEAD\n");
        out.push_str("   157 primitives ship inside the binary, so it answers anywhere:\n");
        out.push_str("     physis quiz kubernetes       ask, then grade yourself\n");
        out.push_str("     physis q \"deploy without downtime\"\n");
    } else {
        out.push_str("\n5. NEXT\n");
        out.push_str("     physis computer --web       the whole machine in your browser\n");
        out.push_str(
            "     physis-hud                 the full TUI: graph, notebook, editor, cognition\n",
        );
        out.push_str("     physis computer --hud       same, launched from here\n");
    }
    out.push_str("     physis mcp <tool> --arg k=v    call any tool an agent calls\n\n");
    out.push_str("   offline · no account · nothing sent anywhere\n");
    print!("{out}");
}

/// Build a typed [`physis_act::Op`] from CLI arguments (verb + paths + content).
fn build_act_predicates(
    present: &[String],
    absent: &[String],
    content: &[String],
    expect_count: &[String],
) -> anyhow::Result<Vec<physis_act::verifier::Predicate>> {
    physis_act::verifier::predicates_from_specs(present, absent, content, expect_count)
}

fn build_act_op(
    op: &str,
    a: &str,
    b: &str,
    content: Option<String>,
) -> anyhow::Result<physis_act::Op> {
    use physis_act::Op;
    Ok(match op {
        "mkdir" => Op::Mkdir {
            path: a.to_string(),
        },
        "write" => {
            let content = match content {
                Some(c) => c,
                None => {
                    use std::io::Read;
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s)?;
                    s
                }
            };
            Op::WriteFile {
                path: a.to_string(),
                content,
            }
        }
        "move" => Op::Move {
            from: a.to_string(),
            to: b.to_string(),
        },
        "copy" => Op::Copy {
            from: a.to_string(),
            to: b.to_string(),
        },
        "delete" => Op::Delete {
            path: a.to_string(),
        },
        "append" => {
            // A line, not a whole file: newlines inside it would make the
            // verified observable ("the log ends with this line") a lie.
            let line = match content {
                Some(c) => c,
                None => {
                    use std::io::Read;
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s)?;
                    s
                }
            };
            Op::AppendLog {
                path: a.to_string(),
                line: line.trim_end_matches(['\n', '\r']).to_string(),
            }
        }
        other => anyhow::bail!("unknown op `{other}` (mkdir|write|append|move|copy|delete)"),
    })
}

#[derive(serde::Serialize)]
struct FsRow {
    kind: String,
    id: String,
    path: String,
    marker: &'static str,
    depth: usize,
}

/// Normalise a user target to a graph-relative path. `file:`/`dir:` prefixes
/// are accepted so callers can paste an object id.
fn graph_target(target: &str) -> String {
    let t = target.trim();
    let t = t.strip_prefix("./").unwrap_or(t);
    let t = t.trim_end_matches('/');
    let t = t
        .strip_prefix("file:")
        .or_else(|| t.strip_prefix("dir:"))
        .unwrap_or(t);
    if t.is_empty() || t == "." {
        String::new()
    } else {
        t.to_string()
    }
}

fn graph_path(id: &str) -> &str {
    id.split_once(':').map(|(_, rest)| rest).unwrap_or(id)
}

fn graph_parent(path: &str) -> &str {
    path.rsplit_once('/')
        .map(|(parent, _)| parent)
        .unwrap_or("")
}

fn fs_row(entity: &physis_query::Entity, depth: usize) -> FsRow {
    let marker = match entity.kind.as_str() {
        "dir" => "d",
        "file" => "f",
        _ => "s",
    };
    let path = if entity.kind == "dir" || entity.kind == "file" {
        entity.label.clone()
    } else {
        graph_path(&entity.id.0).to_string()
    };
    FsRow {
        kind: entity.kind.clone(),
        id: entity.id.0.clone(),
        path,
        marker,
        depth,
    }
}

fn graph_children(snap: &physis_query::Snapshot, dir: &str) -> Vec<FsRow> {
    let mut rows: Vec<FsRow> = snap
        .entities
        .values()
        .filter(|e| e.kind == "file" || e.kind == "dir")
        .filter(|e| graph_parent(graph_path(&e.id.0)) == dir)
        .map(|e| fs_row(e, 0))
        .collect();
    rows.sort_by(|a, b| (a.kind != "dir", &a.path).cmp(&(b.kind != "dir", &b.path)));
    rows
}

fn graph_ls(snap: &physis_query::Snapshot, target: &str) -> Vec<FsRow> {
    let raw = target.trim();
    let explicit_file = raw.starts_with("file:");
    let path = graph_target(target);
    let file_id = format!("file:{path}");
    if explicit_file || snap.entities.contains_key(&file_id) {
        let prefix = format!("{path}::");
        let mut rows: Vec<FsRow> = snap
            .entities
            .values()
            .filter(|e| matches!(e.kind.as_str(), "symbol" | "test" | "document"))
            .filter(|e| graph_path(&e.id.0).starts_with(&prefix))
            .map(|e| fs_row(e, 0))
            .collect();
        rows.sort_by(|a, b| a.path.cmp(&b.path));
        return rows;
    }
    graph_children(snap, &path)
}

fn graph_tree(snap: &physis_query::Snapshot, target: &str, depth: usize) -> Vec<FsRow> {
    fn walk(
        snap: &physis_query::Snapshot,
        dir: &str,
        level: usize,
        max: usize,
        out: &mut Vec<FsRow>,
    ) {
        if level > max {
            return;
        }
        for mut row in graph_children(snap, dir) {
            row.depth = level;
            let is_dir = row.kind == "dir";
            let child = row.path.clone();
            out.push(row);
            if is_dir {
                walk(snap, &child, level + 1, max, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(snap, &graph_target(target), 1, depth, &mut out);
    out
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // Env reads go through the Env dependency (Law 7/8); main owns system().
    let env = physis_config::env::system();
    // Branch-scoped world: the flag is the composition root's decision. It is
    // carried as an `Env` override (never a process mutation): `observe` and
    // `serve` receive it, every other subcommand can export PHYSIS_BRANCH for
    // the same effect.
    let branch_env = cli
        .branch
        .as_deref()
        .filter(|b| !b.is_empty())
        .map(|b| physis_config::env::system_with([("PHYSIS_BRANCH", b)]));
    let store_env: &dyn physis_config::env::Env =
        branch_env.as_ref().map(|e| e as _).unwrap_or(&env);
    // Read the flag once: the arms below move out of `cli`.
    let json = cli.json;
    // Ask about updates only for interactive, non-protocol invocations. `serve`
    // owns stdin/stdout; `update` is the answer to its own prompt; `--json` is
    // for machines.
    let ask_updates = !json && !matches!(cli.cmd, Cmd::Serve { .. } | Cmd::Update { .. });
    if ask_updates {
        update::maybe_prompt();
    }
    match cli.cmd {
        Cmd::Watch {
            path,
            interval,
            once,
            excludes,
        } => {
            let cfg = physis_discover::DiscoverConfig {
                excludes,
                ..Default::default()
            };
            let mut last = physis_runtime::Runtime::tree_fingerprint(&path);
            // First observe so the store reflects the tree before watching.
            let (rt, found) = physis_runtime::Runtime::observe_with_env(&path, &cfg, store_env)?;
            emit(
                cli.json,
                &serde_json::json!({
                    "event": "initial",
                    "files": found.files,
                    "entities": rt.snap.entities.len(),
                    "relations": rt.snap.edges.len(),
                }),
                &format!(
                    "watching {} — initial: {} files → {} entities, {} relations (every {}s)",
                    path.display(),
                    found.files,
                    rt.snap.entities.len(),
                    rt.snap.edges.len(),
                    interval
                ),
            );
            loop {
                std::thread::sleep(std::time::Duration::from_secs(interval));
                let fp = physis_runtime::Runtime::tree_fingerprint(&path);
                if fp == last {
                    if once {
                        break;
                    }
                    continue;
                }
                last = fp;
                let (rt, found) =
                    physis_runtime::Runtime::observe_with_env(&path, &cfg, store_env)?;
                emit(
                    cli.json,
                    &serde_json::json!({
                        "event": "changed",
                        "files": found.files,
                        "entities": rt.snap.entities.len(),
                        "relations": rt.snap.edges.len(),
                        "observations": rt.snap.observations.len(),
                    }),
                    &format!(
                        "changed: re-observed {} files → {} entities, {} relations",
                        found.files,
                        rt.snap.entities.len(),
                        rt.snap.edges.len()
                    ),
                );
                if once {
                    break;
                }
            }
            return Ok(());
        }
        Cmd::IngestSources => {
            for s in physis_connectors::REGISTRY {
                let emit = match s.emit {
                    physis_connectors::registry::EmitShape::Geo => "geo",
                    physis_connectors::registry::EmitShape::Plain => "plain",
                };
                println!(
                    "{}/{} {} {} {}",
                    s.provider, s.layer, emit, s.min_refetch_secs, s.max_bytes
                );
            }
        }
        Cmd::Import {
            schema,
            file,
            path,
            dry_run,
        } => {
            use std::io::BufRead;
            let paths = physis_store::StorePaths::for_tree(&path);
            let reader: Box<dyn BufRead> = if file == Path::new("-") {
                Box::new(std::io::BufReader::new(std::io::stdin()))
            } else {
                Box::new(std::io::BufReader::new(
                    std::fs::File::open(&file)
                        .with_context(|| format!("open {}", file.display()))?,
                ))
            };
            let receipt = physis_store::psychopomp::import_psychopomp(
                &paths,
                &schema,
                reader,
                dry_run,
                chrono::Utc::now(),
            )?;
            emit(
                cli.json,
                &serde_json::json!({
                    "rows_read": receipt.rows_read,
                    "rows_appended": receipt.rows_appended,
                    "rows_skipped_duplicate": receipt.rows_skipped_duplicate,
                    "rows_skipped_in_batch": receipt.rows_skipped_in_batch,
                    "dry_run": receipt.dry_run,
                }),
                &format!(
                    "import: {} read, {} appended, {} duplicate, {} in-batch{}",
                    receipt.rows_read,
                    receipt.rows_appended,
                    receipt.rows_skipped_duplicate,
                    receipt.rows_skipped_in_batch,
                    if receipt.dry_run { " (dry run)" } else { "" }
                ),
            );
        }
        Cmd::Ingest(args) => {
            let IngestArgs {
                source,
                path,
                url,
                from_cache,
                dry_run,
                lat,
                lon,
                base,
                symbols,
                country,
                indicator,
                per_page,
                cik,
                tag,
                product,
                query,
                term,
                limit,
                eventtype,
                group,
                dataset,
                filter,
                search,
                reporter,
                code,
                year,
                flow,
                partner,
                name,
                jurisdiction,
            } = *args;
            let (provider, layer) = source.split_once('/').ok_or_else(|| {
                anyhow::anyhow!("source must be <provider>/<layer>, e.g. usgs/quakes")
            })?;
            let Some(spec) = physis_connectors::registry::lookup(provider, layer) else {
                let declared: Vec<String> = physis_connectors::REGISTRY
                    .iter()
                    .map(|s| format!("{}/{}", s.provider, s.layer))
                    .collect();
                anyhow::bail!(
                    "source {provider}/{layer} is not declared; declared sources: {}",
                    declared.join(", ")
                );
            };
            let _ = spec;
            let cache_dir = path.join(".physis-next/ingest-cache").join(provider);
            let now = chrono::Utc::now();
            // `--branch` is global and claims every subcommand; the store must
            // therefore resolve through the same env that carries it, or the
            // flag is silently ignored and rows land in the default world.
            let paths = physis_store::StorePaths::for_tree_with(&path, store_env);
            let receipt = match (provider, layer) {
                ("usgs", "quakes") => physis_connectors::ingest::ingest_usgs(
                    &paths,
                    url.as_deref(),
                    from_cache.as_deref(),
                    &cache_dir,
                    dry_run,
                    now,
                ),
                ("open-meteo", "weather") => {
                    let (Some(lat), Some(lon)) = (lat, lon) else {
                        anyhow::bail!(
                            "open-meteo/weather needs --lat and --lon (the location is the subject's identity)"
                        );
                    };
                    physis_connectors::ingest::ingest_weather(
                        &paths,
                        lat,
                        lon,
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("ecb-fx", "fx") => {
                    let base = base.as_deref().unwrap_or("EUR");
                    let symbols = symbols.as_deref().unwrap_or("USD");
                    physis_connectors::ingest::ingest_fx(
                        &paths,
                        base,
                        symbols,
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("worldbank", "macro") => {
                    let (Some(country), Some(indicator)) = (country.as_deref(), indicator.as_deref())
                    else {
                        anyhow::bail!("worldbank/macro needs --country ISO3 and --indicator CODE");
                    };
                    physis_connectors::ingest::ingest_macro(
                        &paths,
                        physis_connectors::ingest::MacroQuery {
                            country,
                            indicator,
                            per_page,
                        },
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("sec-edgar", "company") => {
                    let (Some(cik), Some(tag)) = (cik, tag.as_deref()) else {
                        anyhow::bail!("sec-edgar/company needs --cik and --tag (e.g. --cik 320193 --tag Revenues)");
                    };
                    physis_connectors::ingest::ingest_edgar(
                        &paths,
                        cik,
                        tag,
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("swpc", "space") => physis_connectors::ingest::ingest_swpc(
                    &paths,
                    product.as_deref().unwrap_or("noaa-planetary-k-index"),
                    from_cache.as_deref(),
                    &cache_dir,
                    dry_run,
                    now,
                ),
                ("crossref", "works") => {
                    let Some(query) = query.as_deref() else {
                        anyhow::bail!("crossref/works needs --query");
                    };
                    physis_connectors::ingest::ingest_crossref(
                        &paths,
                        query,
                        limit,
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("pubmed", "citations") => {
                    let Some(term) = term.as_deref() else {
                        anyhow::bail!("pubmed/citations needs --term");
                    };
                    physis_connectors::ingest::ingest_pubmed(
                        &paths,
                        term,
                        limit,
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("gdacs", "events") => physis_connectors::ingest::ingest_gdacs(
                    &paths,
                    eventtype.as_deref().unwrap_or("EQ"),
                    from_cache.as_deref(),
                    &cache_dir,
                    dry_run,
                    now,
                ),
                ("celestrak", "sats") => physis_connectors::ingest::ingest_celestrak(
                    &paths,
                    group.as_deref().unwrap_or("stations"),
                    from_cache.as_deref(),
                    &cache_dir,
                    dry_run,
                    now,
                ),
                ("eurostat", "stats") => {
                    let Some(dataset) = dataset.as_deref() else {
                        anyhow::bail!("eurostat/stats needs --dataset");
                    };
                    let filter = filter.as_deref().unwrap_or("");
                    physis_connectors::ingest::ingest_eurostat(
                        &paths,
                        dataset,
                        filter,
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("openfda", "drug") => {
                    let Some(search) = search.as_deref() else {
                        anyhow::bail!("openfda/drug needs --search");
                    };
                    physis_connectors::ingest::ingest_openfda(
                        &paths,
                        search,
                        limit,
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("comtrade", "trade") => {
                    let (Some(reporters), Some(code), Some(period)) =
                        (reporter.as_deref(), code.as_deref(), year.as_deref())
                    else {
                        anyhow::bail!(
                            "comtrade/trade needs --reporter 616,703 --code 842240 --year 2024"
                        );
                    };
                    physis_connectors::ingest::ingest_comtrade(
                        &paths,
                        physis_connectors::ingest::TradeQuery {
                            reporters,
                            code,
                            period,
                            flow: flow.as_deref().unwrap_or("M"),
                            partner: partner.as_deref(),
                        },
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                ("comtrade", "areas") => physis_connectors::ingest::ingest_areas(
                    &paths,
                    from_cache.as_deref(),
                    &cache_dir,
                    dry_run,
                    now,
                ),
                ("comtrade", "hs") => physis_connectors::ingest::ingest_hs(
                    &paths,
                    from_cache.as_deref(),
                    &cache_dir,
                    dry_run,
                    now,
                ),
                ("gleif", "entities") => {
                    let Some(name) = name.as_deref() else {
                        anyhow::bail!("gleif/entities needs --name (e.g. --name Nuva)");
                    };
                    physis_connectors::ingest::ingest_gleif(
                        &paths,
                        name,
                        jurisdiction.as_deref(),
                        limit,
                        from_cache.as_deref(),
                        &cache_dir,
                        dry_run,
                        now,
                    )
                }
                _ => anyhow::bail!("source {provider}/{layer} has no ingest implementation yet"),
            }
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", receipt.summary());
            if cli.json {
                println!("{}", receipt.to_json());
            }
        }
        Cmd::Loop {
            path,
            plan,
            interval,
            once,
        } => cmd_loop::run(cmd_loop::LoopArgs {
            path,
            plan,
            interval,
            once,
            json: cli.json,
        })?,
        Cmd::Computer {
            path,
            hud,
            web,
            webport,
        } => {
            if web {
                // The browser surface is the same JSON-RPC engine agents use,
                // with a read page on top: `physis` plus a browser is all a
                // user needs. Bind loopback only; Ctrl-C is the exit.
                let addr = format!("127.0.0.1:{webport}");
                println!(
                    "physis computer — browser surface on http://{addr}/ for {} (Ctrl-C to stop)",
                    path.display()
                );
                physis_mcp::serve_http(&path, &addr)?;
                return Ok(());
            }
            if hud {
                // The TUI is a separate binary (apps/physis-hud). Re-exec it
                // rather than linking it in, so `physis` stays the small CLI
                // and the HUD stays the one that owns the terminal.
                let exe = std::env::current_exe()?;
                let sibling = exe
                    .parent()
                    .map(|d| d.join("physis-hud"))
                    .filter(|p| p.is_file());
                let status = match sibling {
                    Some(bin) => std::process::Command::new(bin).arg(&path).status()?,
                    None => std::process::Command::new("physis-hud")
                        .arg(&path)
                        .status()?,
                };
                if !status.success() {
                    std::process::exit(status.code().unwrap_or(1));
                }
                return Ok(());
            }
            cmd_computer(json, &path);
            return Ok(());
        }
        Cmd::Jarvis {
            line,
            path,
            listen,
            opencode,
            index_voice,
            model,
            seconds,
            online,
            apply,
            budget,
        } => {
            cmd_jarvis::run(
                &path,
                &line,
                cmd_jarvis::Options {
                    listen,
                    opencode,
                    index_voice,
                    model: model.as_deref(),
                    seconds,
                    online,
                    apply,
                    json_output: json,
                    budget,
                },
            )?;
        }
        Cmd::Demo { no_cargo_stage } => {
            demo::cmd_demo(json, no_cargo_stage)?;
            return Ok(());
        }
        Cmd::Observe {
            path,
            max_files,
            doc_comments,
            content,
            no_blobs,
            excludes,
        } => {
            let cfg = physis_discover::DiscoverConfig {
                max_files,
                doc_comments,
                content,
                excludes,
                blobs: if no_blobs {
                    None
                } else {
                    Some(Default::default())
                },
                ..Default::default()
            };
            let (rt, found) = physis_runtime::Runtime::observe_with_env(&path, &cfg, store_env)?;
            emit(
                cli.json,
                &serde_json::json!({
                    "files": found.files, "dirs": found.dirs,
                    "rust_files": found.rust_files, "truncated": found.truncated,
                    "skipped_files": found.skipped_files,
                    "blobs_skipped": found.blobs_skipped,
                    "interpretation_refusals": found.interpretation_refusals,
                    "observations": rt.snap.observations.len(),
                    "entities": rt.snap.entities.len(),
                    "relations": rt.snap.edges.len(),
                }),
                &format!(
                "observed {} files, {} dirs, {} rust (truncated: {}, {} unchanged not re-read) → {} entities, {} relations{}",
                found.files, found.dirs, found.rust_files, found.truncated, found.skipped_files,
                rt.snap.entities.len(), rt.snap.edges.len(),
                if found.blobs_skipped > 0 {
                    format!(
                        ", {} bodies not retained (blob store full)",
                        found.blobs_skipped
                    )
                } else {
                    String::new()
                }
            ),
            );
            for (file, reason) in &found.interpretation_refusals {
                eprintln!("physis: not interpreted: {file}: {reason}");
            }
        }
        Cmd::Roots {
            paths,
            max_files,
            doc_comments,
            content,
            excludes,
            store,
        } => {
            let cfg = physis_discover::DiscoverConfig {
                max_files,
                doc_comments,
                content,
                excludes,
                ..Default::default()
            };
            let (snap, merged, interpretation_refusals) = match &store {
                Some(store) => {
                    let mut merge = physis_runtime::observe_roots_into(store, &paths, &cfg)?;
                    let snapshot = std::mem::take(&mut merge.snapshot);
                    let refusals = std::mem::take(&mut merge.interpretation_refusals);
                    (snapshot, Some(merge), refusals)
                }
                None => {
                    let (snapshot, report) = physis_runtime::observe_roots_reported(&paths, &cfg)?;
                    (snapshot, None, report.interpretation_refusals)
                }
            };
            let written = merged.as_ref().map(|m| m.written);
            let removed = merged.as_ref().map(|m| m.removed).unwrap_or(0);
            let root_ids: Vec<Option<usize>> = match &merged {
                Some(merge) => paths
                    .iter()
                    .map(|p| {
                        let canonical = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
                        merge
                            .roots
                            .iter()
                            .find(|(_, path)| *path == canonical)
                            .map(|(id, _)| *id)
                    })
                    .collect(),
                None => paths.iter().map(|_| None).collect(),
            };
            let mut per_root: Vec<serde_json::Value> = Vec::new();
            let mut lines = Vec::new();
            for (i, p) in paths.iter().enumerate() {
                // The id the store assigned, not the argument position.
                let index = root_ids[i].unwrap_or(i);
                let tag = format!("r{index}:");
                // Entity ids are `kind:r{i}:rest`. Matching the tag
                // against the whole id would also count a path that
                // merely contains `r1:` somewhere later in it, so
                // the tag is matched where it actually lives: right
                // after the kind tag.
                let n = snap
                    .entities
                    .keys()
                    .filter(|id| {
                        id.split_once(':')
                            .map(|(_, rest)| rest.starts_with(&tag))
                            .unwrap_or(false)
                    })
                    .count();
                per_root.push(serde_json::json!({ "root": p.display().to_string(), "index": index, "entities": n }));
                lines.push(format!("  r{index}  {} — {n} entities", p.display()));
            }
            emit(
                cli.json,
                &serde_json::json!({
                    "roots": paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                    "per_root": per_root,
                    "entities": snap.entities.len(),
                    "relations": snap.edges.len(),
                    "persisted": written.is_some(),
                    "observations_written": written,
                    "interpretation_refusals": interpretation_refusals,
                    "removed": removed,
                }),
                &format!(
                    "{} roots → {} entities, {} relations\n  ids namespaced by stored root id {}\n{}",
                    paths.len(),
                    snap.entities.len(),
                    snap.edges.len(),
                    match written {
                        Some(n) => format!("— {n} observations written, {removed} removed"),
                        None => "— nothing written to disk".to_string(),
                    },
                    lines.join("\n")
                ),
            );
            for (file, reason) in &interpretation_refusals {
                eprintln!("physis: not interpreted: {file}: {reason}");
            }
        }
        Cmd::Transcribe {
            files,
            path,
            model,
            redo,
        } => {
            if !files.is_empty() {
                cmd_transcribe::cmd_transcribe(cmd_transcribe::Options {
                    files,
                    root: &path,
                    model: model.as_deref(),
                    redo,
                    json_output: cli.json,
                })?;
            }
            return Ok(());
        }
        Cmd::Host {
            path,
            excludes,
            dry_run,
        } => {
            if dry_run {
                // Preview only: same read-only scan as `host-scan`, no store.
                let scan = physis_discover::collect_host();
                for obs in &scan.observations {
                    println!("{}", serde_json::to_string(obs)?);
                }
                return Ok(());
            }
            let cfg = physis_discover::DiscoverConfig {
                host: true,
                excludes,
                ..Default::default()
            };
            let t0 = std::time::Instant::now();
            let (rt, found) = physis_runtime::Runtime::observe_with_env(&path, &cfg, store_env)?;
            let elapsed = t0.elapsed().as_millis();
            let census = found.host.as_ref();
            let count = |kind: &str| rt.snap.entities.values().filter(|e| e.kind == kind).count();
            let mut rel_counts: Vec<(String, usize)> = Vec::new();
            for e in &rt.snap.edges {
                let entry = rel_counts
                    .iter_mut()
                    .find(|(p, _)| *p == e.predicate.as_str());
                match entry {
                    Some((_, n)) => *n += 1,
                    None => rel_counts.push((e.predicate.as_str().to_string(), 1)),
                }
            }
            rel_counts.sort();
            let (machines, services, processes, sockets, boots) = (
                count("machine"),
                count("service"),
                count("process"),
                count("socket"),
                count("boot"),
            );
            let (inaccessible, errors) = census
                .map(|c| (c.inaccessible, c.errors.clone()))
                .unwrap_or((0, vec![]));
            let host_rels: Vec<(String, usize)> = rel_counts
                .into_iter()
                .filter(|(p, _)| {
                    matches!(
                        p.as_str(),
                        "RUNS" | "OWNS" | "EXECUTES" | "WORKS_IN" | "LISTENS"
                    )
                })
                .collect();
            emit(
                cli.json,
                &serde_json::json!({
                    "machines": machines, "boots": boots,
                    "services": services, "processes": processes, "sockets": sockets,
                    "ifaces": census.map(|c| c.ifaces).unwrap_or(0),
                    "routes": census.map(|c| c.routes).unwrap_or(0),
                    "source_files": found.files, "source_dirs": found.dirs,
                    "rust_files": found.rust_files, "source_truncated": found.truncated,
                    "host_relations": host_rels,
                    "inaccessible": inaccessible, "errors": errors,
                    "collect_ms": census.map(|c| c.elapsed_ms),
                    "observe_ms": elapsed,
                    "entities": rt.snap.entities.len(),
                    "relations": rt.snap.edges.len(),
                }),
                &{
                    let mut out = format!(
                        "host observed in {elapsed} ms (collect {} ms)\n",
                        census.map(|c| c.elapsed_ms).unwrap_or(0)
                    );
                    out.push_str(&format!(
                        "  machine:{} boot(s):{} services:{} processes:{} listening-sockets:{}\n",
                        machines, boots, services, processes, sockets
                    ));
                    out.push_str(&format!(
                        "  interfaces:{} routes:{}\n",
                        census.map(|c| c.ifaces).unwrap_or(0),
                        census.map(|c| c.routes).unwrap_or(0)
                    ));
                    out.push_str(&format!(
                        "  source files:{} dirs:{} rust:{} truncated:{}\n",
                        found.files, found.dirs, found.rust_files, found.truncated
                    ));
                    for (p, n) in &host_rels {
                        out.push_str(&format!("  {p} {n}\n"));
                    }
                    if inaccessible > 0 || !errors.is_empty() {
                        out.push_str(&format!("  inaccessible observations: {inaccessible}\n"));
                        for e in &errors {
                            out.push_str(&format!("  degraded: {e}\n"));
                        }
                    }
                    out.push_str(&format!(
                        "world: {} entities, {} relations total",
                        rt.snap.entities.len(),
                        rt.snap.edges.len()
                    ));
                    out
                },
            );
        }
        Cmd::Activity { path, dry_run } => {
            if dry_run {
                // Preview only: same read-only scan as `activity-scan`, no store.
                let scan = physis_discover::collect_activity();
                for obs in &scan.observations {
                    println!("{}", serde_json::to_string(obs)?);
                }
                let c = &scan.census;
                eprintln!(
                    "activity: sessions={} apps={} windows={} inaccessible={} errors={:?} elapsed_ms={}",
                    c.sessions, c.apps, c.windows, c.inaccessible, c.errors, c.elapsed_ms
                );
                return Ok(());
            }
            let cfg = physis_discover::DiscoverConfig {
                activity: true,
                ..Default::default()
            };
            let t0 = std::time::Instant::now();
            let (rt, found) = physis_runtime::Runtime::observe(&path, &cfg)?;
            let elapsed = t0.elapsed().as_millis();
            let census = found.activity.as_ref();
            let count = |kind: &str| rt.snap.entities.values().filter(|e| e.kind == kind).count();
            let (sessions, apps, windows) = (count("activity"), count("app"), count("window"));
            let mut rel_counts: Vec<(String, usize)> = Vec::new();
            for e in &rt.snap.edges {
                let entry = rel_counts
                    .iter_mut()
                    .find(|(p, _)| *p == e.predicate.as_str());
                match entry {
                    Some((_, n)) => *n += 1,
                    None => rel_counts.push((e.predicate.as_str().to_string(), 1)),
                }
            }
            rel_counts.sort();
            let activity_rels: Vec<(String, usize)> = rel_counts
                .into_iter()
                .filter(|(p, _)| matches!(p.as_str(), "RUNS_APP" | "HAS_WINDOW" | "FOCUSED_ON"))
                .collect();
            let (inaccessible, errors) = census
                .map(|c| (c.inaccessible, c.errors.clone()))
                .unwrap_or((0, vec![]));
            emit(
                cli.json,
                &serde_json::json!({
                    "sessions": sessions, "apps": apps, "windows": windows,
                    "activity_relations": activity_rels,
                    "inaccessible": inaccessible, "errors": errors,
                    "collect_ms": census.map(|c| c.elapsed_ms),
                    "observe_ms": elapsed,
                    "entities": rt.snap.entities.len(),
                    "relations": rt.snap.edges.len(),
                }),
                &{
                    let mut out = format!(
                        "activity observed in {elapsed} ms (collect {} ms)\n",
                        census.map(|c| c.elapsed_ms).unwrap_or(0)
                    );
                    out.push_str(&format!(
                        "  sessions:{} apps:{} windows:{}\n",
                        sessions, apps, windows
                    ));
                    for (p, n) in &activity_rels {
                        out.push_str(&format!("  {p} {n}\n"));
                    }
                    if inaccessible > 0 || !errors.is_empty() {
                        out.push_str(&format!("  inaccessible observations: {inaccessible}\n"));
                        for e in &errors {
                            out.push_str(&format!("  degraded: {e}\n"));
                        }
                    }
                    out.push_str(&format!(
                        "world: {} entities, {} relations total",
                        rt.snap.entities.len(),
                        rt.snap.edges.len()
                    ));
                    out
                },
            );
        }
        Cmd::Bind {
            path,
            dry_run,
            verify,
        } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let ontology = rt.ontology();
            let dts = ontology.to_typescript();
            let manifest = serde_json::json!({
                "ontology": ontology.name,
                "hash": ontology.hash,
                "entities": ontology.entities.values().map(|e| serde_json::json!({
                    "id": e.id, "kind": e.id_kind, "label": e.name,
                    "parent": e.parent, "props": e.props,
                })).collect::<Vec<_>>(),
                "relations": ontology.relations.values().map(|r| serde_json::json!({
                    "id": r.id, "verb": r.name, "from": r.from, "to": r.to,
                    "cardinality": r.cardinality, "transitive": r.transitive,
                    "allowed_from": r.allowed_from, "allowed_to": r.allowed_to,
                    "phrase": physis_runtime::language::relations::english_phrase(&r.name),
                    "phrase_it": physis_runtime::language::relations::italian_phrase(&r.name),
                })).collect::<Vec<_>>(),
            });
            let manifest_text = serde_json::to_string_pretty(&manifest)?;
            if dry_run {
                println!("{dts}");
                println!("{manifest_text}");
                return Ok(());
            }
            let dir = rt.tree.join(".physis").join("domain");
            if verify {
                let dts_now = std::fs::read_to_string(dir.join("physis.d.ts")).ok();
                let manifest_now = std::fs::read_to_string(dir.join("manifest.json")).ok();
                if dts_now.as_deref() == Some(dts.as_str())
                    && manifest_now.as_deref() == Some(manifest_text.as_str())
                {
                    // Optional code anchors: each binding pins an ontology term
                    // to a live world object. A dangling or mistyped anchor
                    // fails the gate; an absent file means "no anchors yet",
                    // which is not drift.
                    let anchors_path = rt.tree.join(".physis").join("bindings.json");
                    let mut anchors = 0usize;
                    if anchors_path.exists() {
                        let raw = std::fs::read_to_string(&anchors_path)?;
                        let parsed: serde_json::Value = serde_json::from_str(&raw)
                            .map_err(|e| anyhow::anyhow!("{}: {e}", anchors_path.display()))?;
                        let list = parsed
                            .get("bindings")
                            .and_then(|v| v.as_array())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "{}: missing `bindings` array",
                                    anchors_path.display()
                                )
                            })?;
                        let mut dangling: Vec<String> = Vec::new();
                        for b in list {
                            let term = b.get("term").and_then(|v| v.as_str()).unwrap_or_default();
                            let object =
                                b.get("object").and_then(|v| v.as_str()).unwrap_or_default();
                            let term_ok = ontology.entities.contains_key(term)
                                || ontology.relations.contains_key(term);
                            if !term_ok || !rt.snap.entities.contains_key(object) {
                                dangling.push(format!("{term} -> {object}"));
                            }
                            anchors += 1;
                        }
                        if !dangling.is_empty() {
                            anyhow::bail!(
                                "{} dangling anchor(s) in {}: {}",
                                dangling.len(),
                                anchors_path.display(),
                                dangling.join(", ")
                            );
                        }
                    }
                    emit(
                        cli.json,
                        &serde_json::json!({
                            "verified": true,
                            "dir": dir.display().to_string(),
                            "anchors": anchors,
                        }),
                        &format!(
                            "bindings verified: in sync with the ontology ({anchors} anchors)"
                        ),
                    );
                    return Ok(());
                }
                anyhow::bail!(
                    "bindings are stale or missing in {} — run `physis bind`",
                    dir.display()
                );
            }
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("physis.d.ts"), &dts)?;
            std::fs::write(dir.join("manifest.json"), &manifest_text)?;
            emit(
                cli.json,
                &serde_json::json!({"written": dir.display().to_string(), "bytes": dts.len()}),
                &format!("bindings written to {}", dir.display()),
            );
        }
        Cmd::OntologyExport {
            path,
            shacl,
            schema,
        } => {
            let ontology = match schema.as_str() {
                "physical" => physis_ontology::Ontology::physical(),
                "geo" => physis_ontology::Ontology::geo(),
                "compliance" => physis_ontology::Ontology::compliance(),
                "cyber" => physis_ontology::Ontology::cyber(),
                "distribution" => physis_ontology::Ontology::distribution(),
                _ => {
                    let rt = physis_runtime::Runtime::load(&path)?;
                    rt.ontology()
                }
            };
            print!(
                "{}",
                if shacl {
                    ontology.to_shacl()
                } else {
                    ontology.to_turtle()
                }
            );
        }
        Cmd::Cost {
            path,
            tariff,
            currency,
        } => {
            use std::collections::BTreeMap;
            let rt = physis_runtime::Runtime::load(&path)?;
            // Parse energy from observation bodies: "value:<n> unit:<u>".
            let mut unsupported_units: std::collections::BTreeSet<String> = Default::default();
            let mut energy_kwh_by_subject: BTreeMap<String, f64> = BTreeMap::new();
            let mut power_by_subject: BTreeMap<String, f64> = BTreeMap::new();
            for obs in &rt.snap.observations {
                // Skip self-recorded forecast verdicts — a verify appends an
                // observation whose body holds no meter reading, but excluding
                // it here keeps the heuristics independent of body format.
                if obs.subject.starts_with("forecast:") {
                    continue;
                }
                let mut value: Option<f64> = None;
                let mut unit: Option<String> = None;
                for tok in obs.body.split_whitespace() {
                    if let Some(v) = tok.strip_prefix("value:") {
                        value = v.parse().ok();
                    } else if let Some(u) = tok.strip_prefix("unit:") {
                        unit = Some(u.to_string());
                    }
                }
                let (Some(v), Some(u)) = (value, unit) else {
                    continue;
                };
                match u.as_str() {
                    "J" => {
                        energy_kwh_by_subject
                            .entry(obs.subject.clone())
                            .and_modify(|e| *e += v / 3_600_000.0)
                            .or_insert(v / 3_600_000.0);
                    }
                    "kWh" => {
                        energy_kwh_by_subject
                            .entry(obs.subject.clone())
                            .and_modify(|e| *e += v)
                            .or_insert(v);
                    }
                    "W" => {
                        power_by_subject
                            .entry(obs.subject.clone())
                            .and_modify(|e| *e += v)
                            .or_insert(v);
                    }
                    other => {
                        unsupported_units.insert(other.to_string());
                    }
                }
            }
            // Keep everything printed in one text so emit() has real text to
            // show instead of its "(no results)" empty fallback.
            let mut text = String::new();
            text.push_str("ENERGY (derived, not stored)\n");
            for (subj, kwh) in &energy_kwh_by_subject {
                text.push_str(&format!("  {}  {:.6} kWh\n", subj, kwh));
            }
            if !power_by_subject.is_empty() {
                text.push_str("POWER (no time base → no energy, reported only)\n");
                for (subj, w) in &power_by_subject {
                    text.push_str(&format!("  {}  {:.1} W\n", subj, w));
                }
            }
            // sum::<f64> over an empty map yields -0.0, which would print as
            // "-0.000000"; normalize the signed zero.
            let cost_of = |map: &BTreeMap<String, f64>, t: f64| {
                let total = map.values().sum::<f64>() * t;
                if total == 0.0 {
                    0.0
                } else {
                    total
                }
            };
            if !unsupported_units.is_empty() {
                text.push_str(&format!(
                    "NOTE: unsupported units ignored (not converted): {}\n",
                    unsupported_units
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if energy_kwh_by_subject.is_empty() && power_by_subject.is_empty() {
                if unsupported_units.is_empty() {
                    text.push_str("COST: INCONCLUSIVE — no meter observations (nothing to cost; run physis observe or an adapter ingest)\n");
                } else {
                    text.push_str("COST: INCONCLUSIVE — only unsupported units present (no conversion is assumed)\n");
                }
            } else if tariff.is_none() {
                text.push_str(
                    "COST: INCONCLUSIVE — tariff missing (pass --tariff <currency/kWh>)\n",
                );
            } else {
                let t = tariff.unwrap();
                text.push_str(&format!(
                    "COST: {:.6} {} (tariff {:.6} {}/kWh)\n",
                    cost_of(&energy_kwh_by_subject, t),
                    currency,
                    t,
                    currency
                ));
                for (subj, kwh) in &energy_kwh_by_subject {
                    text.push_str(&format!("  {}  {:.6} {}\n", subj, kwh * t, currency));
                }
            }
            emit(
                cli.json,
                &serde_json::json!({
                    "energy_kwh": energy_kwh_by_subject,
                    "power_w": power_by_subject,
                    "tariff": tariff,
                    "currency": currency,
                    "total_cost": tariff.map(|t| cost_of(&energy_kwh_by_subject, t)),
                    "unsupported_units": unsupported_units,
                }),
                text.trim_end(),
            );
        }
        Cmd::Forecast {
            path,
            tariff,
            horizon_hours,
            currency,
            verify_against,
        } => {
            // Power draw (W) summed from observations. Shared by predict + verify.
            let power_draw = |p: &std::path::Path| -> (f64, usize) {
                let Ok(rt) = physis_runtime::Runtime::load(p) else {
                    return (0.0, 0);
                };
                let mut total_w: f64 = 0.0;
                let mut n = 0usize;
                for obs in &rt.snap.observations {
                    let mut value: Option<f64> = None;
                    let mut unit: Option<String> = None;
                    for tok in obs.body.split_whitespace() {
                        if let Some(v) = tok.strip_prefix("value:") {
                            value = v.parse().ok();
                        } else if let Some(u) = tok.strip_prefix("unit:") {
                            unit = Some(u.to_string());
                        }
                    }
                    if unit.as_deref() == Some("W") {
                        if let Some(v) = value {
                            total_w += v;
                            n += 1;
                        }
                    }
                }
                (total_w, n)
            };

            let (pred_w, pred_n) = power_draw(&path);
            if pred_n == 0 {
                println!("FORECAST: INCONCLUSIVE — no power (W) readings in the world");
                return Ok(());
            }
            let pred_energy = pred_w * horizon_hours / 1000.0;
            let pred_cost = pred_energy * tariff;

            // Verification half: recompute from the measured after-state and
            // compare within a 5% tolerance. A rung that never ran is never
            // evidence — UNVERIFIED when there is no after-state to check.
            if let Some(after) = &verify_against {
                let (meas_w, meas_n) = power_draw(after);
                if meas_n == 0 {
                    println!("FORECAST: UNVERIFIABLE — no power (W) readings in the after-state");
                    return Ok(());
                }
                let meas_energy = meas_w * horizon_hours / 1000.0;
                let meas_cost = meas_energy * tariff;
                let tol = 0.05 * pred_cost.abs().max(1e-9);
                // Ladder (mirrors physis solve): each rung must pass; an unreached
                // rung is never evidence.
                let r1 = pred_n > 0; // prediction computable
                let r2 = meas_n > 0; // after-state readable
                let r3 = (meas_cost - pred_cost).abs() <= tol; // within tolerance
                let verdict = if !r1 || !r2 {
                    "UNVERIFIABLE"
                } else if r3 {
                    "VERIFIED"
                } else {
                    "REFUTED"
                };
                println!("FORECAST ({})", verdict);
                println!(
                    "  rung 1 (prediction computable): {}",
                    if r1 { "PASS" } else { "FAIL" }
                );
                println!(
                    "  rung 2 (after-state readable):  {}",
                    if r2 { "PASS" } else { "FAIL" }
                );
                println!(
                    "  rung 3 (within 5% tolerance):   {}",
                    if r3 { "PASS" } else { "FAIL" }
                );
                println!("  predicted: {:.6} {} ({} W)", pred_cost, currency, pred_w);
                println!("  measured:  {:.6} {} ({} W)", meas_cost, currency, meas_w);
                println!("  tolerance: {:.6} {} (5%)", tol, currency);
                // Record the verification in the source world's append-only log so
                // it is auditable via `physis history` / `physis lineage`. The
                // after-state world is never mutated by a verify.
                let paths = physis_store::StorePaths::for_tree(&path);
                let rec = physis_store::append_observation(
                    &paths,
                    physis_kernel::Observation::new(
                        "forecast",
                        format!("forecast:{}", path.display()),
                    )
                    .with_body(format!(
                        "verdict:{} predicted:{:.6} measured:{:.6} tolerance:{:.6}",
                        verdict, pred_cost, meas_cost, tol
                    ))
                    .prop("kind", "forecast".to_string())
                    .prop("class", "internal".to_string())
                    .prop("verdict", verdict.to_string())
                    .prop("predicted", format!("{:.6}", pred_cost))
                    .prop("measured", format!("{:.6}", meas_cost)),
                );
                if let Ok(o) = rec {
                    println!(
                        "  recorded: seq {} in {}",
                        o.seq,
                        paths.observations().display()
                    );
                }
                emit(
                    cli.json,
                    &serde_json::json!({
                        "verdict": verdict,
                        "predicted_cost": pred_cost,
                        "measured_cost": meas_cost,
                        "predicted_power_w": pred_w,
                        "measured_power_w": meas_w,
                        "tolerance": tol,
                        "currency": currency,
                    }),
                    "",
                );
                return Ok(());
            }

            println!("FORECAST (PREDICTED, unverified)");
            println!("  power draw:  {:.1} W over {} readings", pred_w, pred_n);
            println!("  horizon:     {} h", horizon_hours);
            println!("  energy:      {:.6} kWh", pred_energy);
            println!("  cost:        {:.6} {}", pred_cost, currency);
            println!("  status:      PREDICTED — verify with --verify-against <world>");
            emit(
                cli.json,
                &serde_json::json!({
                    "power_w": pred_w,
                    "readings": pred_n,
                    "horizon_hours": horizon_hours,
                    "energy_kwh": pred_energy,
                    "cost": pred_cost,
                    "currency": currency,
                    "status": "predicted_unverified",
                }),
                "",
            );
        }
        Cmd::Project {
            path,
            subject,
            prop,
            horizon_hours,
            tolerance_pct,
            verify_against,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            cmd_project::run(
                &path,
                &subject,
                &prop,
                horizon_hours,
                tolerance_pct,
                verify_against.as_deref(),
                Some(&rt.paths),
            )?;
        }
        Cmd::Route {
            path,
            rep,
            max_stops,
            hq,
            day_start,
            day_end,
            service_min,
            record,
        } => {
            let hq: (f64, f64) = {
                let mut it = hq.split(',');
                let lat = it.next().and_then(|v| v.trim().parse::<f64>().ok());
                let lon = it.next().and_then(|v| v.trim().parse::<f64>().ok());
                match (lat, lon) {
                    (Some(a), Some(b)) => (a, b),
                    _ => anyhow::bail!("--hq must be \"lat,lon\" (e.g. 45.561,12.235)"),
                }
            };
            let start = physis_runtime::parse_hhmm(&day_start)
                .ok_or_else(|| anyhow::anyhow!("--day-start must be HH:MM"))?;
            let end = physis_runtime::parse_hhmm(&day_end)
                .ok_or_else(|| anyhow::anyhow!("--day-end must be HH:MM"))?;
            if end <= start {
                anyhow::bail!("--day-end must be after --day-start");
            }
            let cfg = physis_runtime::RouteConfig {
                day_start: start,
                day_end: end,
                default_service: service_min,
                ..Default::default()
            };
            let rt = physis_runtime::Runtime::load(&path)?;
            let plan = physis_runtime::plan_route_with(&rt.snap, &rep, max_stops, hq, &cfg);
            let mut recorded: Option<(String, u64)> = None;
            if record {
                use sha2::{Digest, Sha256};
                let plan_json = serde_json::to_string(&plan).unwrap_or_default();
                let mut h = Sha256::new();
                h.update(plan_json.as_bytes());
                let hash = format!("{:x}", h.finalize());
                let ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let id = format!("plan:{ms}");
                let stops = plan
                    .stops
                    .iter()
                    .map(|s| s.id.clone())
                    .collect::<Vec<_>>()
                    .join(",");
                let expected_opportunity: f64 = plan.stops.iter().map(|s| s.opportunity).sum();
                let body = format!(
                    "objective=opportunity constraints=day_{}-{}_max_{}_service_{} solver=nn2opt day_start={} day_end={} expected_visits={} expected_opportunity={:.2} stops={} hash={}",
                    plan.day_start, plan.day_end, max_stops, service_min,
                    plan.day_start, plan.day_end, plan.stops.len(), expected_opportunity, stops, hash
                );
                let obs = physis_kernel::Observation::new("mcp", id.clone())
                    .with_body(body)
                    .prop("kind", "plan".to_string())
                    .prop("class", "internal".to_string());
                let paths = physis_store::StorePaths::for_tree(&path);
                match physis_store::append_observation(&paths, obs) {
                    Ok(saved) => recorded = Some((id.clone(), saved.seq)),
                    Err(e) => anyhow::bail!("record plan failed: {e}"),
                }
            }
            let mut text = format!(
                "ROUTE rep={} · {} candidates · {} stops\n  method: {}\n",
                plan.rep,
                plan.considered,
                plan.stops.len(),
                plan.method
            );
            if let Some((id, seq)) = &recorded {
                text.push_str(&format!("  recorded: {id} (obs #{seq})\n"));
            }
            for (i, s) in plan.stops.iter().enumerate() {
                text.push_str(&format!(
                    "  {:02} {:>5.1} km  arrive {}  {} — {} · opp €{:.0} · {}{}{}\n",
                    i + 1,
                    s.leg_km,
                    s.arrive,
                    s.name,
                    s.city,
                    s.opportunity,
                    s.id,
                    if s.wait_min > 0 {
                        format!(" · wait {}m", s.wait_min)
                    } else {
                        String::new()
                    },
                    if s.late { " · LATE" } else { "" }
                ));
            }
            text.push_str(&format!(
                "  day {}–{} · {} of {} min used · {} late · {} unplaced · {:.1} km · ~{:.2} h drive · skipped (no coords) {}\n  NOTE: {}",
                plan.day_start, plan.day_end, plan.used_minutes, plan.capacity_minutes,
                plan.late_stops, plan.unplaced, plan.total_km, plan.drive_hours,
                plan.skipped_no_coords, plan.note
            ));
            emit(cli.json, &plan, &text);
        }
        Cmd::Subject {
            subject,
            path,
            until_seq,
            limit,
        } => {
            use std::collections::BTreeMap;
            let rt = physis_runtime::Runtime::load(&path)?;
            let until = until_seq.unwrap_or(u64::MAX);
            let mut superseded_by: BTreeMap<u64, u64> = BTreeMap::new();
            for o in &rt.snap.observations {
                if let Some(prev) = o
                    .props
                    .get("supersedes")
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    superseded_by.insert(prev, o.seq);
                }
            }
            let mut rows: Vec<serde_json::Value> = Vec::new();
            for o in &rt.snap.observations {
                if o.seq > until {
                    continue;
                }
                let about = o.subject == subject
                    || o.props.get("ref").map(|r| r == &subject).unwrap_or(false);
                if !about {
                    continue;
                }
                rows.push(serde_json::json!({
                    "seq": o.seq,
                    "at": o.at.to_rfc3339(),
                    "source": o.source.0,
                    "subject": o.subject,
                    "kind": o.props.get("kind"),
                    "body": o.body,
                    // Connector rows carry their evidence in `props`: without
                    // them an ingested observation is an empty body, and a
                    // report cannot read what it cannot see.
                    "props": o.props,
                    "superseded_by": superseded_by.get(&o.seq),
                }));
            }
            if rows.len() > limit {
                rows = rows.split_off(rows.len() - limit);
            }
            let mut text = format!(
                "SUBJECT {subject} — {} row(s) {}\n",
                rows.len(),
                match until_seq {
                    Some(n) => format!("as of seq {n}"),
                    None => "at head".to_string(),
                }
            );
            for r in &rows {
                text.push_str(&format!(
                    "  #{:<6} [{}] {}{}\n      {}\n",
                    r["seq"],
                    r["source"].as_str().unwrap_or(""),
                    r["subject"].as_str().unwrap_or(""),
                    match r["kind"].as_str() {
                        Some(k) => format!(" kind={k}"),
                        None => String::new(),
                    },
                    r["body"].as_str().unwrap_or("")
                ));
                if let Some(props) = r["props"].as_object() {
                    // Bounded: the fields a row is *about*, not the whole body.
                    const SHOWN: usize = 8;
                    if !props.is_empty() {
                        let rendered: Vec<String> = props
                            .iter()
                            .take(SHOWN)
                            .map(|(k, v)| match v.as_str() {
                                Some(s) => format!("{k}={s}"),
                                None => format!("{k}={v}"),
                            })
                            .collect();
                        text.push_str(&format!("      {}\n", rendered.join(" ")));
                        if props.len() > SHOWN {
                            text.push_str(&format!("      (+{} more)\n", props.len() - SHOWN));
                        }
                    }
                }
                if let Some(by) = r["superseded_by"].as_u64() {
                    text.push_str(&format!("      SUPERSEDED by #{by}\n"));
                }
            }
            emit(
                cli.json,
                &serde_json::json!({"subject": subject, "until_seq": until, "rows": rows}),
                &text,
            );
        }
        Cmd::Packet {
            path,
            out,
            since_seq,
            until_seq,
            query,
        } => {
            use sha2::{Digest, Sha256};
            use std::io::Write;
            let paths = physis_store::StorePaths::for_tree(&path);
            let raw = std::fs::read_to_string(paths.observations())?;
            std::fs::create_dir_all(&out)?;
            let since = since_seq.unwrap_or(0);
            let until = until_seq.unwrap_or(u64::MAX);
            let mut hasher = Sha256::new();
            let mut kept = 0u64;
            let mut min_seq: Option<u64> = None;
            let mut max_seq: Option<u64> = None;
            let mut file = std::fs::File::create(out.join("observations.jsonl"))?;
            for line in raw.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let v: serde_json::Value = serde_json::from_str(line)?;
                let seq = v.get("seq").and_then(|s| s.as_u64()).unwrap_or(0);
                if seq < since || seq > until {
                    continue;
                }
                file.write_all(line.as_bytes())?;
                file.write_all(b"\n")?;
                hasher.update(line.as_bytes());
                hasher.update(b"\n");
                kept += 1;
                min_seq = Some(min_seq.map_or(seq, |m| m.min(seq)));
                max_seq = Some(max_seq.map_or(seq, |m| m.max(seq)));
            }
            let digest = format!("{:x}", hasher.finalize());
            let revision =
                std::fs::read_to_string(path.join(".physis-next").join("snapshot-cache.json"))
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .and_then(|v| v.get("revision").and_then(|r| r.as_str()).map(String::from))
                    .unwrap_or_else(|| "uncommitted".to_string());
            // Derived view for the same window: store values with typed
            // corrections applied. The derivation is restated here (versioned
            // fields in the manifest) so a reviewer can recompute offline.
            let kept_raw = std::fs::read_to_string(out.join("observations.jsonl"))?;
            let mut corrections: Vec<(u64, String, String, String)> = Vec::new();
            let mut store_rows: Vec<(u64, String, String)> = Vec::new();
            for line in kept_raw.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let v: serde_json::Value = serde_json::from_str(line)?;
                let seq = v.get("seq").and_then(|s| s.as_u64()).unwrap_or(0);
                let subject = v.get("subject").and_then(|s| s.as_str()).unwrap_or("");
                let body = v.get("body").and_then(|s| s.as_str()).unwrap_or("");
                if subject.starts_with("store:") {
                    store_rows.push((seq, subject.to_string(), body.to_string()));
                }
                let props = v.get("props").and_then(|p| p.as_object());
                let is_corr = props
                    .and_then(|p| p.get("kind"))
                    .and_then(|k| k.as_str())
                    .map(|k| k == "correction")
                    .unwrap_or(false);
                if is_corr {
                    if let (Some(r), Some(p)) = (
                        props.and_then(|p| p.get("ref")).and_then(|r| r.as_str()),
                        props,
                    ) {
                        for (k, val) in p {
                            if let Some(field) = k.strip_prefix("set:") {
                                if let Some(sv) = val.as_str() {
                                    corrections.push((
                                        seq,
                                        r.to_string(),
                                        field.to_string(),
                                        sv.to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            let mut derived: Vec<serde_json::Value> = Vec::new();
            for (seq, id, body) in &store_rows {
                let mut fields: std::collections::BTreeMap<String, String> =
                    std::collections::BTreeMap::new();
                for t in body.split_whitespace() {
                    if let Some((k, v)) = t.split_once('=') {
                        fields.insert(k.to_string(), v.to_string());
                    } else if let Some((k, v)) = t.split_once(':') {
                        fields.insert(k.to_string(), v.to_string());
                    }
                }
                let mut used: Vec<u64> = Vec::new();
                for (cseq, cref, cfield, cval) in &corrections {
                    if cref == id && cseq > seq {
                        fields.insert(cfield.clone(), cval.clone());
                        if !used.contains(cseq) {
                            used.push(*cseq);
                        }
                    }
                }
                let fnum = |k: &str| -> Option<f64> {
                    fields.get(k).and_then(|v| {
                        if v == "none" {
                            None
                        } else {
                            v.parse::<f64>().ok()
                        }
                    })
                };
                let (sales, potential) = (fnum("sales_90d"), fnum("potential_90d"));
                let opp = match (sales, potential) {
                    (Some(s), Some(p)) => Some((p - s).max(0.0)),
                    _ => None,
                };
                let rep = fields.get("rep").filter(|r| r.as_str() != "none").cloned();
                let visit = fnum("last_visit_days");
                let status = if rep.is_none() {
                    "uncovered"
                } else if opp.is_none() || visit.is_none() {
                    "inconclusive"
                } else if visit.unwrap() >= 90.0 && opp.unwrap() >= 3000.0 {
                    "urgent"
                } else if visit.unwrap() >= 60.0 {
                    "due"
                } else {
                    "covered"
                };
                derived.push(serde_json::json!({
                    "id": id,
                    "seq": seq,
                    "name": fields.get("name"),
                    "city": fields.get("city"),
                    "rep": rep,
                    "sales_90d": sales,
                    "potential_90d": potential,
                    "opportunity": opp,
                    "last_visit_days": visit,
                    "outdoor_led_pct": fnum("outdoor_led_pct"),
                    "status": status,
                    "corrections": used,
                }));
            }
            derived.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
            let derived_text = serde_json::to_string_pretty(&derived)?;
            let mut derived_hasher = Sha256::new();
            derived_hasher.update(derived_text.as_bytes());
            let derived_digest = format!("{:x}", derived_hasher.finalize());
            std::fs::write(out.join("stores.json"), &derived_text)?;
            let manifest = serde_json::json!({
                "format": "physis-audit-packet@1",
                "tool_version": env!("CARGO_PKG_VERSION"),
                "revision": revision,
                "since_seq": since,
                "until_seq": if until == u64::MAX { serde_json::Value::Null } else { serde_json::json!(until) },
                "query": query.clone(),
                "observations": kept,
                "min_seq": min_seq,
                "max_seq": max_seq,
                "sha256": digest,
                "derived": {
                    "file": "stores.json",
                    "rule": "opportunity = max(0, potential_90d - sales_90d); status = uncovered|inconclusive|urgent|due|covered",
                    "version": "store-view@1",
                    "rows": derived.len(),
                    "sha256": derived_digest,
                },
                "note": "observations are recorded facts, not certified truth; the hash fixes the bytes, not the interpretation",
            });
            std::fs::write(
                out.join("manifest.json"),
                serde_json::to_string_pretty(&manifest)?,
            )?;
            std::fs::write(
                out.join("README.md"),
                "# Physis audit packet\n\n\
                 `manifest.json` fixes this window's bytes with sha256 over\n\
                 `observations.jsonl`; `stores.json` is the derived store view\n\
                 (rule + version in the manifest). Verify offline with:\n\n    \
                 physis packet-verify <this-directory>\n\n\
                 A packet is evidence, not certification: it answers \"what was\n\
                 recorded, when, by which source\", and every row keeps its seq.\n",
            )?;
            println!(
                "packet written to {} — {kept} observations, sha256 {digest}",
                out.display()
            );
        }
        Cmd::PacketVerify { packet } => {
            use sha2::{Digest, Sha256};
            let manifest: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(packet.join("manifest.json"))
                    .map_err(|e| anyhow::anyhow!("read manifest: {e}"))?,
            )?;
            let expect = manifest
                .get("sha256")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("manifest lacks sha256"))?;
            let bytes = std::fs::read(packet.join("observations.jsonl"))?;
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            let got = format!("{:x}", hasher.finalize());
            let mut rows = 0u64;
            for line in bytes.split(|b| *b == b'\n') {
                if line.is_empty() {
                    continue;
                }
                serde_json::from_slice::<serde_json::Value>(line)
                    .map_err(|e| anyhow::anyhow!("row {rows} is not valid JSON: {e}"))?;
                rows += 1;
            }
            if got == expect {
                println!("VERIFIED packet: {rows} rows parse, sha256 {got}");
                if let Some(derived) = manifest.get("derived") {
                    if let (Some(file), Some(exp)) = (
                        derived.get("file").and_then(|v| v.as_str()),
                        derived.get("sha256").and_then(|v| v.as_str()),
                    ) {
                        let bytes = std::fs::read(packet.join(file))?;
                        let mut h = Sha256::new();
                        h.update(&bytes);
                        let g = format!("{:x}", h.finalize());
                        if g == exp {
                            println!(
                                "VERIFIED derived {file}: {} rows, sha256 {g}",
                                derived.get("rows").and_then(|v| v.as_u64()).unwrap_or(0)
                            );
                        } else {
                            println!("FAILED derived {file}: expected {exp}\n  got      {g}");
                            std::process::exit(1);
                        }
                    }
                }
            } else {
                println!("FAILED packet: hash mismatch\n  expected {expect}\n  got      {got}");
                std::process::exit(1);
            }
        }
        Cmd::Accuracy { path, since_seq } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let since = since_seq.unwrap_or(0);
            let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
            for o in &rt.snap.observations {
                if o.seq < since || !o.subject.starts_with("plan-verdict:") {
                    continue;
                }
                let verdict = o
                    .body
                    .split_whitespace()
                    .find_map(|t| t.strip_prefix("verdict="))
                    .unwrap_or("unknown")
                    .to_string();
                *counts.entry(verdict).or_insert(0) += 1;
            }
            let scored = ["met", "under", "over"]
                .iter()
                .filter_map(|k| counts.get(*k).copied())
                .sum::<usize>();
            let met = counts.get("met").copied().unwrap_or(0);
            let unverifiable = counts.get("unverifiable").copied().unwrap_or(0);
            let rate = if scored > 0 {
                met as f64 / scored as f64
            } else {
                f64::NAN
            };
            let mut text = format!("ACCURACY — {scored} scored, {unverifiable} unverifiable\n");
            for (k, v) in &counts {
                text.push_str(&format!("  {k}: {v}\n"));
            }
            text.push_str(&format!(
                "  met rate: {}\n",
                if rate.is_nan() {
                    "INCONCLUSIVE (no scored verdicts)".to_string()
                } else {
                    format!("{:.1}%", rate * 100.0)
                }
            ));
            emit(
                cli.json,
                &serde_json::json!({"counts": counts, "scored": scored,
                    "unverifiable": unverifiable, "met_rate": if rate.is_nan() { serde_json::Value::Null } else { serde_json::json!(rate) }}),
                &text,
            );
        }
        Cmd::ActVerify {
            plan,
            from,
            path,
            tolerance_pct,
        } => {
            let plan_world = from.clone().unwrap_or_else(|| path.clone());
            let id = if plan.starts_with("plan:") {
                plan.clone()
            } else {
                format!("plan:{plan}")
            };
            let plan_rt = physis_runtime::Runtime::load(&plan_world)?;
            let row = plan_rt.snap.observations.iter().find(|o| o.subject == id);
            let Some(row) = row else {
                anyhow::bail!("plan {id} not found in {}", plan_world.display());
            };
            let mut expected_visits = None;
            let mut expected_opportunity = None;
            let mut stops: Vec<String> = Vec::new();
            for t in row.body.split_whitespace() {
                if let Some(v) = t.strip_prefix("expected_visits=") {
                    expected_visits = v.parse::<usize>().ok();
                } else if let Some(v) = t.strip_prefix("expected_opportunity=") {
                    expected_opportunity = v.parse::<f64>().ok();
                } else if let Some(v) = t.strip_prefix("stops=") {
                    stops = v
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect();
                }
            }
            let (Some(expected_visits), Some(expected_opportunity)) =
                (expected_visits, expected_opportunity)
            else {
                anyhow::bail!("plan {id} lacks expected_visits/expected_opportunity");
            };
            let after = physis_runtime::Runtime::load(&path)?;
            let mut actual_visits = 0usize;
            let mut actual_opportunity = 0.0f64;
            let mut missing: Vec<String> = Vec::new();
            for stop in &stops {
                let ev = after.effective_values(stop, None);
                let get = |f: &str| {
                    ev.fields
                        .iter()
                        .find(|x| x.field == f)
                        .and_then(|x| x.value.parse::<f64>().ok())
                };
                let (visit, sales, potential) = (
                    get("last_visit_days"),
                    get("sales_90d"),
                    get("potential_90d"),
                );
                match (visit, sales, potential) {
                    (Some(v), Some(s), Some(p)) => {
                        if v <= 7.0 {
                            actual_visits += 1;
                        }
                        actual_opportunity += (p - s).max(0.0);
                    }
                    _ => missing.push(stop.clone()),
                }
            }
            let tol = (tolerance_pct / 100.0) * expected_opportunity.abs().max(1.0);
            let verdict = if !missing.is_empty() {
                "unverifiable"
            } else if actual_visits < expected_visits {
                "under"
            } else if actual_visits > expected_visits {
                "over"
            } else if (actual_opportunity - expected_opportunity).abs() <= tol {
                "met"
            } else if actual_opportunity < expected_opportunity {
                "under"
            } else {
                "over"
            };
            let mut text = format!(
                "PLAN VERIFY {id} — {verdict}\n  expected: {} visits · opportunity {:.2}\n  actual:   {} visits · opportunity {:.2} ({} store rows)\n  tolerance: {:.2} ({:.0}%)\n",
                expected_visits, expected_opportunity, actual_visits, actual_opportunity,
                stops.len() - missing.len(), tol, tolerance_pct
            );
            if !missing.is_empty() {
                text.push_str(&format!("  missing values: {}\n", missing.join(", ")));
            }
            let obs = physis_kernel::Observation::new("mcp", format!("plan-verdict:{id}"))
                .with_body(format!(
                    "verdict={verdict} expected_visits={expected_visits} actual_visits={actual_visits} expected_opportunity={expected_opportunity:.2} actual_opportunity={actual_opportunity:.2} tolerance={tol:.2} missing={}",
                    missing.len()
                ))
                .prop("kind", "plan-verdict".to_string())
                .prop("class", "internal".to_string());
            let paths = physis_store::StorePaths::for_tree(&path);
            let seq = physis_store::append_observation(&paths, obs)
                .map(|s| s.seq)
                .unwrap_or(0);
            emit(
                cli.json,
                &serde_json::json!({"plan": id, "verdict": verdict,
                    "expected_visits": expected_visits, "actual_visits": actual_visits,
                    "expected_opportunity": expected_opportunity, "actual_opportunity": actual_opportunity,
                    "tolerance": tol, "missing": missing, "seq": seq}),
                &text,
            );
        }
        Cmd::Attribute {
            subject,
            lag_days,
            path,
        } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let mut series: Vec<(String, f64, Option<chrono::DateTime<chrono::Utc>>)> = rt
                .snap
                .observations
                .iter()
                .filter(|o| {
                    o.props
                        .get("series_subject")
                        .map(|s| s == &subject)
                        .unwrap_or(false)
                })
                .filter_map(|o| {
                    let mut value = None;
                    let mut as_of = None;
                    for t in o.body.split_whitespace() {
                        if let Some(v) = t.strip_prefix("value=") {
                            value = v.parse::<f64>().ok();
                        } else if let Some(v) = t.strip_prefix("as_of=") {
                            as_of = chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d")
                                .ok()
                                .and_then(|d| d.and_hms_opt(12, 0, 0))
                                .map(|dt| {
                                    chrono::DateTime::from_naive_utc_and_offset(dt, chrono::Utc)
                                });
                        }
                    }
                    let period = o.props.get("period")?.clone();
                    Some((period, value?, as_of.or(Some(o.at))))
                })
                .collect();
            series.sort_by(|a, b| a.0.cmp(&b.0));
            if series.len() < 2 {
                println!("ATTRIBUTION {subject} — insufficient-history");
                return Ok(());
            }
            let last = series.last().unwrap();
            let prev = &series[series.len() - 2];
            let delta = last.1 - prev.1;
            let anchor = last.2.unwrap_or_else(chrono::Utc::now);
            let lag = chrono::Duration::days(lag_days as i64);
            let events: Vec<&physis_kernel::Observation> = rt
                .snap
                .observations
                .iter()
                .filter(|o| {
                    o.props
                        .get("event_subject")
                        .map(|s| s == &subject)
                        .unwrap_or(false)
                        && o.at >= anchor - lag
                        && o.at <= anchor + lag
                })
                .collect();
            let verdict = if delta >= 0.0 {
                "no-drop"
            } else if events.is_empty() {
                "unattributed"
            } else {
                "attributed"
            };
            let mut text = format!(
                "ATTRIBUTION {subject} — {verdict}\n  last {} {} -> {} (Δ{:+.2}) in window ±{}d\n",
                prev.0, prev.1, last.1, delta, lag_days
            );
            if events.is_empty() {
                text.push_str("  no dated events for this subject\n");
            } else {
                for e in &events {
                    text.push_str(&format!(
                        "  #{} [{}] {}\n",
                        e.seq,
                        e.props.get("event_kind").cloned().unwrap_or_default(),
                        e.body.replace('_', " ")
                    ));
                }
            }
            emit(
                cli.json,
                &serde_json::json!({"subject": subject, "verdict": verdict, "delta": delta,
                    "window": [prev.0, last.0], "events": events.iter().map(|e| e.seq).collect::<Vec<_>>()}),
                &text,
            );
        }
        Cmd::Series {
            subject,
            window,
            prefix,
            min_periods,
            path,
        } => {
            let min_periods =
                physis_runtime::validate_floor(min_periods).map_err(|e| anyhow::anyhow!(e))?;
            let rt = physis_runtime::Runtime::load(&path)?;
            let all = physis_runtime::read_series(&rt.snap.observations, &subject, prefix);
            let total = all.len();
            let rows = &all[all.len().saturating_sub(window)..];
            let (insufficient, status) = physis_runtime::floor_status(total, min_periods);
            let mut text = format!(
                "SERIES {subject} — {status}{}{}\n",
                if prefix { " · prefix" } else { "" },
                if total > window {
                    format!(" · last {window}")
                } else {
                    String::new()
                }
            );
            let mut prev: Option<f64> = None;
            let mut json_rows: Vec<serde_json::Value> = Vec::new();
            for p in rows {
                let delta = prev.map(|q| p.value - q);
                text.push_str(&format!(
                    "  {}  {}{}\n",
                    p.period,
                    p.value,
                    delta.map(|d| format!("  Δ{d:+.2}")).unwrap_or_default()
                ));
                json_rows.push(serde_json::json!({"period": p.period, "value": p.value,
                    "delta": delta, "as_of": p.as_of, "source": p.source}));
                prev = Some(p.value);
            }
            emit(
                cli.json,
                &serde_json::json!({"subject": subject, "periods": total,
                    "mode": if prefix { "prefix" } else { "series" },
                    "min_periods": min_periods,
                    "status": if insufficient { "insufficient-history" } else { "ok" },
                    "series": json_rows}),
                &text,
            );
        }
        Cmd::Values {
            subject,
            path,
            until_seq,
        } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let ev = rt.effective_values(&subject, until_seq);
            let text = match ev.base_seq {
                None => format!(
                    "VALUES {subject}: no base observation at or before seq {}",
                    until_seq
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "head".into())
                ),
                Some(bs) => {
                    let mut t = format!(
                        "VALUES {subject} — base #{bs}, {} correction(s) {}\n",
                        ev.corrections,
                        match until_seq {
                            Some(n) => format!("as of seq {n}"),
                            None => "at head".to_string(),
                        }
                    );
                    for f in &ev.fields {
                        t.push_str(&format!(
                            "  {}={} (seq {}{})\n",
                            f.field,
                            f.value,
                            f.seq,
                            if f.overridden { ", overridden" } else { "" }
                        ));
                    }
                    t
                }
            };
            emit(cli.json, &ev, &text);
        }
        Cmd::OntologyCheck { path, schema, pack } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            // The schema in use, not only the fold: a hand-written ontology
            // that names an undeclared endpoint, or a file that fails to load
            // and is silently replaced, are both "ontology broken" and neither
            // shows up in the contradiction list.
            let (mut ontology, mut source, mut source_label) = if schema == "physical" {
                (
                    physis_ontology::Ontology::physical(),
                    physis_ontology::LoadSource::Absent,
                    "physical (built-in)".to_string(),
                )
            } else if schema == "geo" {
                (
                    physis_ontology::Ontology::geo(),
                    physis_ontology::LoadSource::Absent,
                    "geo (built-in)".to_string(),
                )
            } else if schema == "compliance" {
                (
                    physis_ontology::Ontology::compliance(),
                    physis_ontology::LoadSource::Absent,
                    "compliance (built-in)".to_string(),
                )
            } else if schema == "cyber" {
                (
                    physis_ontology::Ontology::cyber(),
                    physis_ontology::LoadSource::Absent,
                    "cyber (built-in)".to_string(),
                )
            } else {
                let ontology_path = path.join(".physis").join("ontology.json");
                let (o, s) = physis_ontology::Ontology::load_reporting(&ontology_path);
                (o, s.clone(), s.to_string())
            };
            let mut pack_line: Option<String> = None;
            if let Some(p) = &pack {
                let loaded =
                    physis_ontology::pack::load_pack(p).map_err(|e| anyhow::anyhow!("{e}"))?;
                pack_line = Some(format!(
                    "pack {}@{} sha256 {}",
                    loaded.id, loaded.version, loaded.sha256
                ));
                ontology = loaded.ontology;
                source = physis_ontology::LoadSource::File;
                source_label = format!("pack {}", p.display());
            }
            let problems = ontology.problems();
            let gaps = rt.prop_gaps();
            let stale_fps = rt.stale_fingerprints();
            let violations = rt.snap.contradictions.len();

            let mut lines = vec![format!("ontology check: schema from {source_label}")];
            if let Some(line) = &pack_line {
                lines.push(format!("  {line}"));
            }
            lines.push(format!(
                "  schema problems: {} · property gaps: {} · fold violations: {} · stale fingerprints: {}",
                problems.len(),
                gaps.len(),
                violations,
                stale_fps.len()
            ));
            for problem in &problems {
                lines.push(format!("  [schema] {problem}"));
            }
            for gap in &gaps {
                if !gap.missing.is_empty() {
                    lines.push(format!(
                        "  [props]  {}: no producer supplied {}",
                        gap.kind,
                        gap.missing.join(", ")
                    ));
                }
                for (prop, absent) in &gap.partial {
                    lines.push(format!(
                        "  [props]  {}: {absent} of {} records lack {prop}",
                        gap.kind, gap.records
                    ));
                }
            }
            for finding in &stale_fps {
                match &finding.actual {
                    Some(actual) => lines.push(format!(
                        "  [stale]  {}: record says {} but the file is now {} (seq {})",
                        finding.subject, finding.declared, actual, finding.seq
                    )),
                    None => lines.push(format!(
                        "  [stale]  {}: cannot verify {} — the file is gone or outside the tree (seq {})",
                        finding.subject, finding.declared, finding.seq
                    )),
                }
            }
            for violation in &rt.snap.contradictions {
                lines.push(format!("  [fold]   {violation}"));
            }
            if problems.is_empty() && gaps.is_empty() && violations == 0 && stale_fps.is_empty() {
                if matches!(source, physis_ontology::LoadSource::Replaced { .. }) {
                    lines.push(
                        "  the canonical schema is clean; the ontology you wrote never loaded"
                            .into(),
                    );
                } else {
                    lines.push(
                        "  clean: the schema declares its endpoints and the fold found no violation"
                            .into(),
                    );
                }
            }

            emit(
                cli.json,
                &serde_json::json!({
                    "schema_source": source.to_string(),
                    "pack": pack_line,
                    "schema_problems": problems,
                    "prop_gaps": gaps,
                    "stale_fingerprints": stale_fps.iter().map(|f| serde_json::json!({
                        "subject": f.subject,
                        "declared": f.declared,
                        "actual": f.actual,
                        "seq": f.seq,
                    })).collect::<Vec<_>>(),
                    "violation_count": violations,
                    "violations": rt.snap.contradictions.iter().map(|v| serde_json::json!({
                        "predicate": v.predicate,
                        "source": v.source,
                        "target": v.target,
                        "reason": v.reason,
                        "seq": v.seq,
                    })).collect::<Vec<_>>(),
                }),
                &lines.join("\n"),
            );
        }
        #[cfg(feature = "owl")]
        Cmd::OntologyReason { files } => {
            let report =
                physis_ontology::owl::materialize(&files).map_err(|e| anyhow::anyhow!(e))?;
            emit(
                cli.json,
                &serde_json::json!({
                    "input_triples": report.input_triples,
                    "entailed": report.entailed.len(),
                    "errors": report.errors,
                    "triples": report.entailed.iter().map(|e| serde_json::json!({
                        "subject": e.subject, "predicate": e.predicate, "object": e.object,
                    })).collect::<Vec<_>>(),
                }),
                &format!(
                    "materialized {} triples ({} input, {} diagnostics)",
                    report.entailed.len(),
                    report.input_triples,
                    report.errors.len()
                ),
            );
        }
        Cmd::HostScan { path: _ } => {
            // B1 remote side: NDJSON observations only, no store write.
            let scan = physis_discover::collect_host();
            for obs in &scan.observations {
                println!("{}", serde_json::to_string(obs)?);
            }
        }
        Cmd::FleetScan { node, path } => {
            let ssh_bin = env.get_or("SSH_BIN", "ssh");
            let obs =
                physis_exec::fleet::scan_node(&physis_exec::fleet::SystemRunner, &ssh_bin, &node)?;
            let canonical = physis_exec::fleet::canonical_node(&node)?;
            let receipt =
                physis_runtime::Runtime::load(&path)?.ingest_remote_host(canonical, &obs)?;
            let mut kinds: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for o in &obs {
                let kind = if o.subject.starts_with("rel|") {
                    "relation".to_string()
                } else {
                    o.subject.split(':').next().unwrap_or("?").to_string()
                };
                *kinds.entry(kind).or_default() += 1;
            }
            let text = format!(
                "fleet scan {node}: {} observations (receipt {})\n{}",
                obs.len(),
                receipt.subject,
                kinds
                    .iter()
                    .map(|(k, v)| format!("  {k} {v}\n"))
                    .collect::<String>()
            );
            emit(
                cli.json,
                &serde_json::json!({"node": canonical, "observations": obs.len(), "kinds": kinds, "receipt": receipt.subject}),
                &text,
            );
        }
        Cmd::Manage {
            node,
            verb,
            unit,
            apply,
        } => {
            struct ExplicitApproval;
            impl physis_exec::manage::Authorizer for ExplicitApproval {
                fn may_mutate(&self, _: &str, _: &str, _: &str) -> bool {
                    true
                }
            }
            let verb = physis_exec::manage::Verb::parse(&verb)?;
            let req = physis_exec::manage::Request {
                node: node.clone(),
                verb,
                unit,
            };
            let ssh_bin = env.get_or("SSH_BIN", "ssh");
            let authorizer = if apply {
                Some(&ExplicitApproval as &dyn physis_exec::manage::Authorizer)
            } else {
                None
            };
            let out = physis_exec::manage::manage_node(
                &std::env::current_dir()?,
                &ssh_bin,
                authorizer,
                &req,
            )?;
            let text = format!(
                "manage {} {} {}: exit={:?} receipt={}\n{}{}",
                node,
                req.verb.as_str(),
                req.unit,
                out.exit_code,
                out.receipt_id.as_deref().unwrap_or("none (read-only)"),
                out.stdout,
                out.stderr
            );
            emit(
                cli.json,
                &serde_json::json!({
                    "node": node, "verb": req.verb.as_str(), "unit": req.unit,
                    "allowed": out.allowed, "exit_code": out.exit_code,
                    "stdout": out.stdout, "stderr": out.stderr, "receipt_id": out.receipt_id,
                }),
                &text,
            );
            anyhow::ensure!(
                out.exit_code == Some(0),
                "remote service command failed (exit {:?})",
                out.exit_code
            );
        }
        Cmd::NetServe { bind, stdio } => {
            let scan = physis_discover::collect_host();
            let node = scan
                .census
                .machine
                .clone()
                .unwrap_or_else(|| "node".to_string());
            if stdio {
                let payload = physis_exec::net::ScanPayload {
                    node,
                    observations: scan.observations,
                };
                println!("{}", serde_json::to_string(&payload)?);
                return Ok(());
            }
            let bind = bind.context("--bind is required without --stdio")?;
            let token = env
                .get("PHYSIS_NET_TOKEN")
                .context("set PHYSIS_NET_TOKEN for loopback access")?;
            let listener = physis_exec::net::bind_listener(&bind)?;
            eprintln!(
                "physis net: serving {} observations for {node} on {bind}",
                scan.observations.len()
            );
            physis_exec::net::serve_forever(listener, token, node, scan.observations)?;
        }
        Cmd::NetScan { addr, ssh } => {
            let payload = if ssh {
                let ssh_bin = env.get_or("SSH_BIN", "ssh");
                physis_exec::net::fetch_ssh(&physis_exec::fleet::SystemRunner, &ssh_bin, &addr)?
            } else {
                let token = env
                    .get("PHYSIS_NET_TOKEN")
                    .context("set PHYSIS_NET_TOKEN for loopback access")?;
                physis_exec::net::fetch(&addr, &token)?
            };
            let text = format!(
                "net scan {addr} (node {}): {} observations",
                payload.node,
                payload.observations.len()
            );
            emit(cli.json, &payload, &text);
        }
        // ---- the write half -------------------------------------------------
        Cmd::Act { cmd, root } => {
            use physis_act::ActEngine;
            let eng = ActEngine::new(&root);
            match cmd {
                ActCmd::Capabilities => {
                    for c in physis_act::capabilities() {
                        let flags = match (c.reversible, c.destructive) {
                            (true, true) => " [reversible, needs authorization]",
                            (true, false) => " [reversible]",
                            (false, _) => " [irreversible]",
                        };
                        println!(
                            "{}{}  —  {}  args: {}",
                            c.name,
                            flags,
                            c.summary,
                            c.args.join(", ")
                        );
                    }
                }
                ActCmd::Preview { op, a, b } => {
                    let op = build_act_op(&op, &a, &b, None)?;
                    let p = eng.preview(&op)?;
                    println!("PLAN  {}", p.description);
                    println!(
                        "  reversible: {}   destructive: {}",
                        p.reversible, p.destructive
                    );
                    for e in &p.entries {
                        println!(
                            "  {} — {} ({}){}",
                            e.path,
                            if e.exists { "present" } else { "absent" },
                            e.kind,
                            e.bytes.map(|b| format!(", {b} bytes")).unwrap_or_default()
                        );
                    }
                    if p.ok() {
                        println!("  ALLOWED — no blockers");
                    } else {
                        println!("  BLOCKED — {}", p.blockers.join("; "));
                    }
                }
                ActCmd::Do {
                    op,
                    a,
                    b,
                    content,
                    yes,
                    actor,
                } => {
                    let op_name = op.clone();
                    let content_len = content.as_ref().map(|c| c.len());
                    let op = build_act_op(&op, &a, &b, content)?;
                    let p = eng.preview(&op)?;
                    println!("PLAN  {}", p.description);
                    if !p.ok() {
                        println!("  BLOCKED — {}", p.blockers.join("; "));
                        std::process::exit(2);
                    }
                    let actor = actor.or_else(|| physis_config::env::system().get("PHYSIS_ACTOR"));
                    let receipt = eng.execute_preview(&p, yes, actor.as_deref())?;
                    println!(
                        "  {}  (transaction {})",
                        if receipt.verified {
                            "DONE and verified"
                        } else {
                            "DONE but NOT verified — the world does not match the plan"
                        },
                        receipt.transaction.id
                    );
                    println!("  observed: {}", receipt.transaction.observed);
                    // Causal record (Slice 2): intention, choice, measured
                    // effect, the verifier's verdict. Grounds stay honest-empty
                    // until act cites observations; pin the world revision when known.
                    let world_before = cmd_trace::pinned_world_revision(&root);
                    let record = cmd_trace::causal_record_for_act_pinned(
                        format!("act-{}", receipt.transaction.id),
                        p.description.clone(),
                        cmd_trace::act_chosen(&op_name, &a, &b, content_len),
                        None,
                        receipt.transaction.id.clone(),
                        receipt.verified,
                        receipt.transaction.actor.clone(),
                        world_before,
                    );
                    if let Err(e) = cmd_trace::append_causal_act(&root, &record) {
                        eprintln!(
                            "  COMMITTED (transaction {}) but causal audit append failed: {e}",
                            receipt.transaction.id
                        );
                        std::process::exit(4);
                    }
                    println!("  causal: {}", record.id);
                }
                ActCmd::Verify {
                    op,
                    a,
                    b,
                    content,
                    yes,
                    expect_present,
                    expect_absent,
                    expect_content,
                    expect_count,
                } => {
                    use physis_act::verifier::{OverlaySandbox, Verdict};
                    let op_name = op.clone();
                    let content_len = content.as_ref().map(|c| c.len());
                    let op = build_act_op(&op, &a, &b, content)?;
                    let predicates = build_act_predicates(
                        &expect_present,
                        &expect_absent,
                        &expect_content,
                        &expect_count,
                    )?;
                    let p = eng.preview(&op)?;
                    println!("PLAN  {}", p.description);
                    if !p.ok() {
                        println!("  BLOCKED — {}", p.blockers.join("; "));
                        std::process::exit(2);
                    }
                    if predicates.is_empty() {
                        println!(
                            "  REFUSED — the proposal declares no post-state predicates; \
                             pass --expect-present, --expect-absent or --expect-content"
                        );
                        std::process::exit(2);
                    }
                    let sandbox = OverlaySandbox::for_current_binary(&root, &env)?;
                    let outcome = eng.verified_execute(&p, &predicates, yes, &sandbox)?;
                    for o in &outcome.outcomes {
                        println!(
                            "  {}  {} — {}",
                            o.verdict.as_str(),
                            o.predicate.describe(),
                            o.detail
                        );
                    }
                    println!("SANDBOX {} — {}", outcome.verdict.as_str(), outcome.detail);
                    match &outcome.transaction {
                        Some(tx) => {
                            println!("COMMITTED  ({})", tx.id);
                            println!("  observed: {}", tx.observed);
                            // Causal record (Slice 2): the declared predicates
                            // are the expected effect; the sandbox verdict is
                            // the verification — a three-valued one, where
                            // unverifiable stays unverifiable.
                            let expected = outcome
                                .outcomes
                                .iter()
                                .map(|o| o.predicate.describe())
                                .collect::<Vec<_>>()
                                .join("; ");
                            let verification = match outcome.verdict {
                                Verdict::Pass => physis_cognition::Verification::Passed,
                                Verdict::Fail => physis_cognition::Verification::Failed,
                                Verdict::Unverifiable => physis_cognition::Verification::Unverified,
                            };
                            let world_before = cmd_trace::pinned_world_revision(&root);
                            let mut record = cmd_trace::causal_record_for_act_pinned(
                                format!("act-{}", tx.id),
                                p.description.clone(),
                                cmd_trace::act_chosen(&op_name, &a, &b, content_len),
                                (!expected.is_empty()).then_some(expected),
                                tx.id.clone(),
                                matches!(outcome.verdict, Verdict::Pass),
                                tx.actor.clone(),
                                world_before,
                            );
                            record.verification = verification;
                            if let Err(e) = cmd_trace::append_causal_act(&root, &record) {
                                eprintln!(
                                    "  COMMITTED ({}) but causal audit append failed: {e}",
                                    tx.id
                                );
                                std::process::exit(4);
                            }
                            println!("  causal: {}", record.id);
                        }
                        None => println!("NOT COMMITTED — the live world is unchanged"),
                    }
                    match outcome.verdict {
                        Verdict::Pass => {}
                        Verdict::Fail => std::process::exit(2),
                        // A skipped check is not a pass, so it is not exit 0.
                        Verdict::Unverifiable => std::process::exit(3),
                    }
                }
                ActCmd::Check {
                    expect_present,
                    expect_absent,
                    expect_content,
                    expect_count,
                } => {
                    use physis_act::verifier::Verdict;
                    let predicates = build_act_predicates(
                        &expect_present,
                        &expect_absent,
                        &expect_content,
                        &expect_count,
                    )?;
                    if predicates.is_empty() {
                        println!(
                            "  REFUSED — no predicates declared; pass --expect-present, \
                             --expect-absent, --expect-content or --expect-count"
                        );
                        std::process::exit(2);
                    }
                    let outcomes: Vec<_> = predicates
                        .iter()
                        .map(|predicate| eng.evaluate(predicate))
                        .collect();
                    let verdict = ActEngine::verdict_for(&outcomes);
                    for o in &outcomes {
                        println!(
                            "  {}  {} — {}",
                            o.verdict.as_str(),
                            o.predicate.describe(),
                            o.detail
                        );
                    }
                    println!(
                        "CHECK {} — report-only: nothing ran, nothing was written; \
                         a change made before this check is not undone",
                        verdict.as_str()
                    );
                    match verdict {
                        Verdict::Pass => {}
                        Verdict::Fail => std::process::exit(2),
                        Verdict::Unverifiable => std::process::exit(3),
                    }
                }
                ActCmd::SandboxRun {
                    op,
                    a,
                    b,
                    content,
                    yes,
                    expect_present,
                    expect_absent,
                    expect_content,
                    expect_count,
                } => {
                    use physis_act::verifier::{SandboxOutcome, Verdict};
                    anyhow::ensure!(
                        env.get_raw("PHYSIS_ACT_SANDBOX").is_some(),
                        "refused: sandbox-run is only available inside the verifier's sandbox"
                    );
                    let op = build_act_op(&op, &a, &b, content)?;
                    let predicates = build_act_predicates(
                        &expect_present,
                        &expect_absent,
                        &expect_content,
                        &expect_count,
                    )?;
                    let executed = eng.execute(&op, yes, None);
                    let outcomes: Vec<_> = predicates
                        .iter()
                        .map(|predicate| eng.evaluate(predicate))
                        .collect();
                    let evaluated = ActEngine::verdict_for(&outcomes);
                    let (verdict, detail) = match &executed {
                        Ok(receipt) => (
                            evaluated,
                            format!("action ran: {}", receipt.transaction.observed),
                        ),
                        Err(error) => (
                            Verdict::Fail.worse(evaluated),
                            format!("action failed: {error}"),
                        ),
                    };
                    println!(
                        "{}",
                        serde_json::to_string(&SandboxOutcome {
                            verdict,
                            detail,
                            outcomes,
                        })?
                    );
                }
                ActCmd::History => {
                    let h = eng.history()?;
                    if h.is_empty() {
                        println!("No actions recorded yet.");
                    }
                    for tx in h {
                        println!(
                            "{}  {}  [{}]  {}",
                            tx.at,
                            tx.description,
                            match tx.status {
                                Some(physis_act::ActionStatus::Partial) => "PARTIAL",
                                _ if tx.verified => "verified",
                                _ => "UNVERIFIED",
                            },
                            tx.id
                        );
                    }
                }
                ActCmd::Undo { id } => {
                    let which = if id.is_empty() {
                        None
                    } else {
                        Some(id.as_str())
                    };
                    let tx = eng.undo(which)?;
                    println!("UNDONE  {}  ({})", tx.description, tx.id);
                }
            }
        }
        // ---- parity surface -------------------------------------------------
        // Each arm below mirrors one MCP tool and dispatches through the same
        // `physis_mcp::tools::call` the server routes to, so no behaviour is
        // implemented twice and the two surfaces cannot drift.
        Cmd::Language { action, path } => {
            let root = path.canonicalize()?;
            let mut rt = physis_runtime::Runtime::load_with_env(&root, store_env)?;
            action.run(&mut rt, &root, json)?;
        }
        Cmd::Mcp { tool, args, path } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let pairs: Vec<(&str, &str)> = args.iter().filter_map(|a| a.split_once('=')).collect();
            let out = mcp_call(&mut rt, &path, &tool, &pairs)?;
            report(json, out);
        }
        Cmd::Explain {
            question,
            path,
            limit,
        } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            // `limit` is a CLI-side cap on rows printed, not a tool argument:
            // passing it through was rejected by the tool's own inputSchema, which
            // takes only `question` and `verbose`.
            let out = mcp_call(
                &mut rt,
                &path,
                "physis.explain",
                &[("question", question.as_str())],
            )?;
            let printed = limit_rows(out, limit);
            report(json, printed);
        }
        Cmd::Why { object, path } => {
            println!("{}", cmd_why::run(&path, &object, json)?);
        }
        Cmd::Dependencies { target, path } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let out = mcp_call(
                &mut rt,
                &path,
                "physis.dependencies",
                &[("target", &target)],
            )?;
            report(json, out);
        }
        Cmd::TestsFor { target, path } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let out = mcp_call(&mut rt, &path, "physis.tests_for", &[("target", &target)])?;
            report(json, out);
        }
        Cmd::Invariants { path } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let out = mcp_call(&mut rt, &path, "physis.invariants", &[])?;
            report(json, out);
        }
        Cmd::Lens {
            id,
            role,
            limit,
            path,
        } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let n = limit.to_string();
            let out = mcp_call(
                &mut rt,
                &path,
                "physis.lens.focus",
                &[
                    ("id", id.as_str()),
                    ("role", role.as_str()),
                    ("limit", n.as_str()),
                ],
            )?;
            report(json, out);
        }
        Cmd::LensHistory {
            concept,
            limit,
            path,
        } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let n = limit.to_string();
            let out = mcp_call(
                &mut rt,
                &path,
                "physis.lens.history",
                &[("concept", concept.as_str()), ("limit", n.as_str())],
            )?;
            report(json, out);
        }
        Cmd::Verify { id, path } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let out = mcp_call(&mut rt, &path, "physis.lens.verify", &[("id", id.as_str())])?;
            report(json, out);
        }
        Cmd::History {
            path,
            limit,
            source,
        } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let n = limit.to_string();
            let src = source.clone().unwrap_or_default();
            let out = mcp_call(
                &mut rt,
                &path,
                "physis.history",
                &[("limit", n.as_str()), ("source", src.as_str())],
            )?;
            report(json, out);
        }
        Cmd::Changes {
            since_seq,
            path,
            limit,
        } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let s = since_seq.to_string();
            let n = limit.to_string();
            let out = mcp_call(
                &mut rt,
                &path,
                "physis.changes",
                &[("since_seq", s.as_str()), ("limit", n.as_str())],
            )?;
            report(json, out);
        }
        Cmd::Remember {
            text,
            actor,
            outcome,
            path,
        } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let out = mcp_call(
                &mut rt,
                &path,
                "physis.remember",
                &[
                    ("text", text.as_str()),
                    ("actor", actor.as_str()),
                    ("outcome", outcome.as_str()),
                ],
            )?;
            report(json, out);
        }
        Cmd::Session { cmd } => {
            cmd_session(cmd, cli.json, store_env)?;
        }
        Cmd::Transaction { cmd } => {
            cmd_transaction(cmd, cli.json, store_env)?;
        }
        Cmd::Support { subject, path, set } => {
            cmd_support(subject, path, cli.json, store_env, set)?;
        }
        Cmd::Package { cmd, path } => match cmd {
            PackageCmd::Import { file, dry_run } => {
                cmd_package_import(file, dry_run, path, cli.json, store_env)?;
            }
            PackageCmd::Export { name, version, out } => {
                cmd_package_export(name, version, out, path, cli.json, store_env)?;
            }
            PackageCmd::List => {
                cmd_package_list(path, cli.json, store_env)?;
            }
            PackageCmd::Show { name, version } => {
                cmd_package_show(name, version, path, cli.json, store_env)?;
            }
            PackageCmd::Caps => {
                cmd_package_caps(path, cli.json, store_env)?;
            }
        },
        Cmd::Opaque { cmd, path } => match cmd {
            OpaqueCmd::Mint { entity } => {
                cmd_opaque_mint(entity, path, cli.json, store_env)?;
            }
            OpaqueCmd::Resolve { handle } => {
                cmd_opaque_resolve(handle, path, cli.json, store_env)?;
            }
            OpaqueCmd::Inspect { handle } => {
                cmd_opaque_inspect(handle, path, cli.json, store_env)?;
            }
        },
        Cmd::Assume {
            name,
            members,
            path,
        } => {
            cmd_assume(name, members, path, store_env)?;
        }
        Cmd::Read {
            id,
            path,
            max_bytes,
        } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let n = max_bytes.to_string();
            let out = mcp_call(
                &mut rt,
                &path,
                "physis.read",
                &[("path", &id), ("max_bytes", n.as_str())],
            )?;
            if cli.json {
                report(true, out);
            } else {
                // The tool's text is a one-line summary; this verb's
                // contract ("Print a file object's content") is the
                // content in the structured payload.
                let content = out
                    .structured
                    .get("content")
                    .and_then(|c| c.as_str())
                    .unwrap_or(&out.text);
                println!("{content}");
            }
        }
        Cmd::Object { cmd, path } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            // Owned strings, because the pairs borrow across both match arms.
            let (tool, pairs): (&str, Vec<(String, String)>) = match cmd {
                ObjectCmd::Get { id } => ("physis.object.get", vec![("id".into(), id)]),
                ObjectCmd::List { kind, limit } => (
                    "physis.object.list",
                    vec![
                        ("kind".into(), kind.unwrap_or_default()),
                        ("limit".into(), limit.to_string()),
                    ],
                ),
                ObjectCmd::Relations {
                    id,
                    predicate,
                    limit,
                } => (
                    "physis.object.relations",
                    vec![
                        ("id".into(), id),
                        ("predicate".into(), predicate.unwrap_or_default()),
                        ("limit".into(), limit.to_string()),
                    ],
                ),
            };
            let borrowed: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let out = mcp_call(&mut rt, &path, tool, &borrowed)?;
            report(json, out);
        }
        Cmd::Capabilities { path } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let out = mcp_call(&mut rt, &path, "physis.capabilities", &[])?;
            report(json, out);
        }
        Cmd::Health { path } => {
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let out = mcp_call(&mut rt, &path, "physis.health", &[])?;
            report(json, out);
        }
        Cmd::Canary { cmd } => match cmd {
            CanaryCmd::Plant { token, path } => {
                let p = physis_runtime::canary::plant(&path, &token)?;
                println!("canary planted: {}", p.display());
                println!(
                    "re-observe the tree, then: physis canary audit {token} --path {}",
                    path.display()
                );
            }
            CanaryCmd::Audit { token, path } => {
                let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
                let r = physis_runtime::canary::audit(&rt.snap, &token);
                if cli.json {
                    emit(
                        cli.json,
                        &serde_json::to_value(&r).expect("canary report serializes"),
                        "canary",
                    );
                } else if !r.ingested() {
                    println!(
                        "canary {token}: NOT ingested — plant it where the world observes, then re-observe"
                    );
                } else {
                    println!(
                        "canary {token}: {} obs, {} entities, {} edges, {} unprovenanced",
                        r.observations, r.entities, r.edges, r.unprovenanced_edges
                    );
                    if r.unprovenanced_edges > 0 {
                        println!("RED FLAG: edges touch the canary without canary provenance");
                    }
                }
            }
        },
        Cmd::Attest { cmd } => match cmd {
            AttestCmd::Export { out, path } => {
                let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
                let payloads: Vec<String> = rt
                    .snap
                    .edges
                    .iter()
                    .map(|e| {
                        physis_store::transparency::edge_payload(
                            &e.source.0,
                            e.predicate.as_str(),
                            &e.target.0,
                            &e.provenance,
                        )
                    })
                    .collect();
                let log =
                    physis_store::transparency::build_log(payloads.iter().map(|s| s.as_str()));
                std::fs::write(&out, physis_store::transparency::render(&log))?;
                let head =
                    physis_store::transparency::verify_chain(&log).expect("fresh chain verifies");
                println!(
                    "attest export: {} edges -> {} (head {})",
                    log.len(),
                    out.display(),
                    &head[..16]
                );
            }
            AttestCmd::Verify { file } => {
                let text = std::fs::read_to_string(&file)?;
                let log: Vec<physis_store::transparency::TransparencyEntry> = text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| {
                        let mut it = l.splitn(3, ' ');
                        let index: u64 = it.next().expect("index").parse().expect("index parses");
                        let hash = it.next().expect("hash").to_string();
                        let payload = it.next().expect("payload").to_string();
                        physis_store::transparency::TransparencyEntry {
                            index,
                            hash,
                            payload,
                        }
                    })
                    .collect();
                match physis_store::transparency::verify_chain(&log) {
                    Ok(head) => println!(
                        "attest verify: OK ({} entries, head {})",
                        log.len(),
                        &head[..16]
                    ),
                    Err(i) => {
                        println!("attest verify: FAILED at entry {i} — the log was tampered with")
                    }
                }
            }
        },
        Cmd::Bitemporal { valid, tx, path } => {
            let valid_at = chrono::DateTime::parse_from_rfc3339(&valid)
                .map_err(|e| anyhow::anyhow!("--valid must be RFC 3339: {e}"))?
                .with_timezone(&chrono::Utc);
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let view = match tx {
                None => physis_query::bitemporal::bitemporal_view(&rt.snap, valid_at),
                Some(seq) => {
                    let obs: Vec<physis_kernel::Observation> = rt
                        .snap
                        .observations
                        .iter()
                        .filter(|o| o.seq <= seq)
                        .cloned()
                        .collect();
                    let sub = physis_query::build_snapshot(&obs, None, None);
                    physis_query::bitemporal::bitemporal_view(&sub, valid_at)
                }
            };
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&view).expect("bitemporal view serializes"),
                    "bitemporal",
                );
            } else {
                let tx_label = tx
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("loaded world (head seq {})", view.tx_seq));
                println!(
                    "bitemporal: tx={} valid={} — {} edges valid, {} outside, {} undated (treated as always-valid, stated), {} entities touched",
                    tx_label,
                    view.valid_at.to_rfc3339(),
                    view.edges_valid,
                    view.edges_outside,
                    view.edges_undated,
                    view.entities_touched
                );
            }
        }
        Cmd::Whatif { range, path } => {
            let (from_s, to_s) = range.split_once("..").ok_or_else(|| {
                anyhow::anyhow!("--range/`range` must be `from..to` (u64s), got: {range}")
            })?;
            let from: u64 = from_s.parse().map_err(|_| {
                anyhow::anyhow!("--range/`range` must be `from..to` (u64s), got: {range}")
            })?;
            let to: u64 = to_s.parse().map_err(|_| {
                anyhow::anyhow!("--range/`range` must be `from..to` (u64s), got: {range}")
            })?;
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let report = physis_query::whatif::retract(&rt.snap, from, to);
            let summary = format!(
                "what-if: retracting seqs {from}..{to} would remove {} entities, {} edges (counterfactual — nothing written)",
                report.entities_added.len(),
                report.edges_added.len()
            );
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&report).expect("whatif ChangeReport serializes"),
                    &summary,
                );
            } else {
                println!("{summary}");
            }
        }
        Cmd::Viewspec {
            id,
            lens,
            retract,
            casefile,
            components,
            actions,
            path,
        } => {
            let role = physis_projection::UseRole::parse(&lens).ok_or_else(|| {
                anyhow::anyhow!(
                    "`--lens` must be one of structure|dataflow|history|evidence|behaviour, got: {lens}"
                )
            })?;
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            // Same rule as `tms`: classify under the ontology the real fold ran
            // with, or entailments would be missing from the counterfactual.
            let analysis = match &retract {
                Some(range) => {
                    let (from_s, to_s) = range.split_once("..").ok_or_else(|| {
                        anyhow::anyhow!("`--retract` must be `from..to` (u64s), got: {range}")
                    })?;
                    let from: u64 = from_s.trim_start_matches('=').parse().map_err(|_| {
                        anyhow::anyhow!("`--retract` must be `from..to` (u64s), got: {range}")
                    })?;
                    let to: u64 = to_s.trim_start_matches('=').parse().map_err(|_| {
                        anyhow::anyhow!("`--retract` must be `from..to` (u64s), got: {range}")
                    })?;
                    let ontology = rt.ontology();
                    match &casefile {
                        Some(file) => {
                            let json = std::fs::read_to_string(file).map_err(|e| {
                                anyhow::anyhow!("cannot read casefile {}: {e}", file.display())
                            })?;
                            let linked = physis_query::claims::claims_as_edges(&json, &rt.snap)
                                .map_err(|e| anyhow::anyhow!("casefile refused: {e}"))?;
                            physis_query::tms::retraction_analysis_with_claims(
                                &rt.snap,
                                &linked.edges,
                                from,
                                to,
                                Some(&ontology),
                            )
                        }
                        None => physis_query::tms::retraction_analysis(
                            &rt.snap,
                            from,
                            to,
                            Some(&ontology),
                        ),
                    }
                }
                // No range: an honest empty report. The spec still renders its
                // lens counts, and a claim row simply is not claimed.
                None => physis_query::tms::RetractionAnalysis::empty(0, 0),
            };
            let component_names: Vec<&str> = match &components {
                Some(list) => list
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect(),
                None => vec!["exclusion_list", "retraction_inspector"],
            };
            let action_names: Vec<&str> = actions
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let spec = physis_projection::compile_named(
                &rt.snap,
                &analysis,
                &id,
                role,
                &component_names,
                &action_names,
            )
            .map_err(|refusals| {
                let joined = refusals
                    .iter()
                    .map(|r| r.label())
                    .collect::<Vec<_>>()
                    .join("; ");
                anyhow::anyhow!("viewspec refused: {joined}")
            })?;
            let lines = spec.render();
            let text = lines.join("\n");
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&spec).expect("ViewSpec serializes"),
                    &text,
                );
            } else {
                println!("{text}");
            }
        }
        Cmd::Tms { range, path } => {
            let (from_s, to_s) = range.split_once("..").ok_or_else(|| {
                anyhow::anyhow!("`range` must be `from..to` (u64s), got: {range}")
            })?;
            let from: u64 = from_s
                .parse()
                .map_err(|_| anyhow::anyhow!("`range` must be `from..to` (u64s), got: {range}"))?;
            let to: u64 = to_s
                .parse()
                .map_err(|_| anyhow::anyhow!("`range` must be `from..to` (u64s), got: {range}"))?;
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            // The refold must run under the SAME ontology the real fold ran
            // with, or entailments would not fire in the counterfactual and
            // every owl-derived edge would misclassify as lost.
            let ontology = rt.ontology();
            let report =
                physis_query::tms::retraction_analysis(&rt.snap, from, to, Some(&ontology));
            let summary = format!(
                "tms: retracting seqs {from}..{to} affects {} derived edges — {} lost, {} weakened, {} now asserted directly, {} unchanged (counterfactual — nothing written)",
                report.affected,
                report.lost.len(),
                report.weakened.len(),
                report.survived_as_asserted.len(),
                report.unchanged
            );
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&report).expect("tms RetractionAnalysis serializes"),
                    &summary,
                );
            } else {
                println!("{summary}");
            }
        }
        Cmd::Steer { intent, path } => {
            let json = if let Some(file) = intent.strip_prefix('@') {
                std::fs::read_to_string(file)
                    .map_err(|e| anyhow::anyhow!("cannot read intent file {file}: {e}"))?
            } else {
                intent.clone()
            };
            let parsed =
                physis_steer::SteeringIntent::parse(&json).map_err(|e| anyhow::anyhow!("{e}"))?;
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            // Same rule as `tms`: the branch must refold under the SAME
            // ontology the canonical fold ran under, or entailments would not
            // fire on the branch and every owl-derived edge would vanish.
            let ontology = rt.ontology();
            let report = physis_steer::evaluate(&parsed, &rt.snap, Some(&ontology));
            let best = report.candidates.iter().find(|c| c.rank == Some(1));
            let summary = match best {
                Some(best) => format!(
                    "steer: {} candidates for `{}`, ranked #1 = `{}` ({} constraints checked, {} lost pins) — counterfactual, nothing written",
                    report.candidates.len(),
                    report.focus,
                    best.name,
                    best.constraints.len(),
                    report.lost_pins.len()
                ),
                None => format!(
                    "steer: {} candidates for `{}`, none satisfies every constraint ({} lost pins) — counterfactual, nothing written",
                    report.candidates.len(),
                    report.focus,
                    report.lost_pins.len()
                ),
            };
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&report).expect("steer SteerReport serializes"),
                    &summary,
                );
            } else {
                println!("{summary}");
                for c in &report.candidates {
                    let rank = c
                        .rank
                        .map(|r| format!("#{r}"))
                        .unwrap_or_else(|| "unranked".into());
                    println!(
                        "  [{}] {} — edges -{}/+{}, entities -{}/+{}, spec_hash {:016x}",
                        rank,
                        c.name,
                        c.diff.edges_removed,
                        c.diff.edges_added,
                        c.diff.entities_removed,
                        c.diff.entities_added,
                        c.spec_hash
                    );
                    for v in &c.constraints {
                        println!(
                            "      {} {} — {}",
                            if v.passed { "PASS" } else { "FAIL" },
                            v.constraint,
                            v.receipt
                        );
                    }
                    for s in &c.scores {
                        println!(
                            "      {} = {:.2} (proxy: {})",
                            s.dimension, s.score, s.proxy
                        );
                    }
                    for u in &c.unresolved {
                        println!("      unresolved: {u}");
                    }
                }
                for l in &report.lost_pins {
                    println!("  lost pin: {l}");
                }
                for a in &report.seq_ambiguities {
                    println!("  seq ambiguity: {a}");
                }
                if report.candidates_truncated {
                    println!(
                        "  (candidate enumeration truncated at {} — counted, not silent)",
                        physis_steer::MAX_CANDIDATES
                    );
                }
            }
        }
        Cmd::LoopModel {
            files,
            dry_run,
            json,
            path,
        } => {
            let rows = physis_cli::loop_model::collect(&path, files)?;
            let summary = format!(
                "loop-model: {} observation(s) planned from the loop artifacts (bounded to newest {} receipt files)",
                rows.len(),
                files
            );
            if dry_run {
                let payload = serde_json::json!({
                    "planned": rows.len(),
                    "max_files": files,
                    "rows": rows.iter().map(|r| serde_json::json!({
                        "source": r.source, "subject": r.subject, "body": r.body
                    })).collect::<Vec<_>>(),
                });
                emit(json, &payload, &summary);
            } else {
                let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
                let existing: std::collections::BTreeSet<String> = rt
                    .snap
                    .observations
                    .iter()
                    .map(|o| format!("{}\u{1f}{}", o.subject, o.body))
                    .collect();
                let pending: Vec<Observation> = rows
                    .iter()
                    .map(physis_cli::loop_model::to_observation)
                    .filter(|o| {
                        !existing.contains(&physis_cli::loop_model::dedupe_key_from(
                            &o.subject, &o.body,
                        ))
                    })
                    .collect();
                if pending.is_empty() {
                    let payload = serde_json::json!({
                        "planned": rows.len(), "appended": 0,
                        "note": "nothing new: every row is already in the log (idempotent re-run)"
                    });
                    emit(
                        json,
                        &payload,
                        &format!("{summary} — nothing new to append"),
                    );
                } else {
                    let paths = physis_store::StorePaths::for_tree(&path);
                    let saved =
                        physis_store::append_observations_if(&paths, pending, |_| Ok(true))?
                            .unwrap_or_default();
                    let payload = serde_json::json!({
                        "planned": rows.len(), "appended": saved.len(),
                        "seqs": saved.iter().map(|o| o.seq).collect::<Vec<_>>(),
                    });
                    emit(
                        json,
                        &payload,
                        &format!(
                            "loop-model: {} row(s) appended ({} planned) — loop artifacts now in the world model",
                            saved.len(),
                            rows.len()
                        ),
                    );
                }
            }
        }
        Cmd::Er { min_score, path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let report = physis_query::er::candidates_report(&rt.snap, min_score);
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&report).expect("er report serializes"),
                    "er",
                );
            } else {
                if report.dirs_excluded > 0 {
                    println!(
                        "er: {} dir entit(y/ies) excluded — containment is structure, not identity",
                        report.dirs_excluded
                    );
                }
                if report.skipped_blocks > 0 {
                    println!(
                        "er: {} block(s) skipped for exceeding the {}-entity cap (largest {}) — pairs inside them were never considered, stated out loud",
                        report.skipped_blocks,
                        physis_query::er::MAX_BLOCK,
                        report.largest_skipped_block
                    );
                }
                if report.pairs.is_empty() {
                    println!(
                        "er: no candidates above {min_score} — no duplicate claims, stated out loud"
                    );
                } else {
                    println!(
                        "er: {} candidate pair(s) above {min_score} — HEURISTIC scores, human review required, nothing merged:",
                        report.pairs.len()
                    );
                    for c in &report.pairs {
                        println!("  {:.2}  {}  <->  {}", c.score, c.a, c.b);
                        for r in &c.reasons {
                            println!("        {r}");
                        }
                    }
                }
            }
        }
        Cmd::Calibration { path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let events = physis_runtime::calibration::load_outcomes(&rt.paths);
            let cal = physis_runtime::calibration::calibrate(&events);
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&cal).expect("calibration serializes"),
                    "calibration",
                );
            } else if cal.is_empty() {
                println!("no projection outcomes recorded: nothing is calibrated yet");
            } else {
                for c in &cal {
                    let rate = match c.hit_rate {
                        Some(r) => format!("{:.0}%", r * 100.0),
                        None => "no scored outcomes".to_string(),
                    };
                    let err = match c.mean_abs_rel_error {
                        Some(e) => format!("mean |Δ| {:.2}%", e * 100.0),
                        None => String::new(),
                    };
                    println!(
                        "{} · {} outcomes · hit rate {rate} · unverifiable {} {err}",
                        c.domain, c.outcomes, c.unverifiable
                    );
                }
            }
        }
        Cmd::Orphans { path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let map = physis_query::orphans::orphans(&rt.snap);
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&map).expect("orphans serialize"),
                    "orphans",
                );
            } else if map.is_empty() {
                println!("no shadow assets, no isolated entities: every edge-bearing entity is referenced back");
            } else {
                for o in &map {
                    println!(
                        "{:<13} {} [{}] out {} in {}",
                        o.class,
                        o.entity,
                        o.kind.as_deref().unwrap_or("?"),
                        o.out_degree,
                        o.in_degree
                    );
                }
            }
        }
        Cmd::Expiry { horizon, path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let now = chrono::Utc::now();
            let f = physis_query::expiry::expiry_forecast(&rt.snap, now, horizon);
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&f).expect("forecasts serialize"),
                    "expiry",
                );
            } else if f.is_empty() {
                println!("no expiring, expired or undated edges within the {horizon}-day horizon");
            } else {
                for e in &f {
                    let when = match (e.class, e.days_remaining) {
                        ("expired", Some(d)) => format!("expired {}d ago", -d),
                        ("approaching", Some(d)) => format!("in {d}d"),
                        _ => e.class.to_string(),
                    };
                    println!(
                        "{:<11} {} --{}--> {} ({when})",
                        e.class, e.source, e.predicate, e.target
                    );
                }
            }
        }
        Cmd::Contradictions { path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let map = physis_query::contradictions::heat_map(&rt.snap);
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&map).expect("heat map serializes"),
                    "contradictions",
                );
            } else if map.is_empty() {
                println!("no disagreement observed: no violations, no CONTRADICTS edges");
            } else {
                for c in &map {
                    println!(
                        "{:>3}  {}  (violations {}, contradicts {})",
                        c.mass(),
                        c.entity,
                        c.violations,
                        c.contradicts
                    );
                    for r in &c.reasons {
                        println!("      · {r}");
                    }
                }
            }
        }
        Cmd::Ignorance { min, path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let events = physis_runtime::ignorance::load_queries(&rt.paths);
            let map = physis_runtime::ignorance::ignorance_map(&events);
            let promoted = physis_runtime::ignorance::promote(&map, min);
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&promoted).expect("clusters serialize"),
                    "ignorance",
                );
            } else if promoted.is_empty() {
                let unresolved = events
                    .iter()
                    .filter(|e| e.returned == 0 || e.resolved == Some(false))
                    .count();
                println!(
                    "no ignorance cluster above {min} unresolved questions ({unresolved} unresolved logged)"
                );
            } else {
                for c in promoted {
                    println!(
                        "{} · {} unresolved · suggested (heuristic): {}",
                        c.entity,
                        c.questions.len(),
                        c.suggested_source
                    );
                    for q in &c.questions {
                        println!("    ? {q}");
                    }
                }
            }
        }
        Cmd::AsOf {
            question,
            path,
            until_seq,
            limit,
        } => {
            let mut rt = physis_runtime::Runtime::load(&path)?;
            let items = rt.answer_as_of(until_seq, &question, limit);
            let text = if items.is_empty() {
                "no results at that sequence".to_string()
            } else {
                items.join("\n")
            };
            emit(
                cli.json,
                &serde_json::json!({"question": question, "until_seq": until_seq, "results": items}),
                &text,
            );
        }
        Cmd::GraphAt {
            path,
            until_seq,
            limit,
        } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let snap = rt.snapshot_as_of(until_seq);
            let entities: Vec<serde_json::Value> = snap
                .entities
                .values()
                .take(limit)
                .map(|e| serde_json::json!({"id": e.id.0, "kind": e.kind, "label": e.label}))
                .collect();
            let edges: Vec<serde_json::Value> = snap
                .edges
                .iter()
                .take(limit)
                .map(|r| {
                    serde_json::json!({
                        "source": r.source.0,
                        "predicate": r.predicate.as_str(),
                        "target": r.target.0,
                    })
                })
                .collect();
            let text = format!(
                "{} entities, {} edges at seq {until_seq}",
                entities.len(),
                edges.len()
            );
            emit(
                cli.json,
                &serde_json::json!({
                    "until_seq": until_seq,
                    "revision": snap.revision,
                    "entities": entities,
                    "edges": edges,
                }),
                &text,
            );
        }
        Cmd::Query {
            question,
            path,
            limit,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let items = rt.answer(&question, limit);
            emit(
                cli.json,
                &serde_json::json!({"question": question, "results": items}),
                &items.join("\n"),
            );
        }
        Cmd::Context {
            target,
            path,
            budget,
            tokenizer,
        } => {
            // Accept `./x` and absolute paths. World ids are relative to the
            // observed root, so an unnormalised spelling silently answers
            // "none recorded" while the same object under its bare path resolves.
            let normalise = |target: &str, root: &std::path::Path| -> String {
                if target.starts_with("file:")
                    || target.starts_with("symbol:")
                    || target.starts_with("dep:")
                    || target.starts_with("package:")
                {
                    return target.to_string();
                }
                let p = std::path::Path::new(target);
                let mut rel = p.to_path_buf();
                if p.is_absolute() {
                    if let Ok(base) = root.canonicalize() {
                        if let Ok(r) = p.strip_prefix(&base) {
                            rel = r.to_path_buf();
                        }
                    } else if let Ok(cwd) = std::env::current_dir() {
                        if let Ok(r) = p.strip_prefix(&cwd) {
                            rel = r.to_path_buf();
                        }
                    }
                }
                if let Ok(r) = rel.strip_prefix(".") {
                    rel = r.to_path_buf();
                }
                rel.to_string_lossy().into_owned()
            };
            let target = normalise(&target, &path);
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let packet = rt.context(&target, budget);
            let mut text = render_packet(&packet);
            if let Some(spec) = tokenizer.as_deref() {
                text.push_str(&tokenizer_block(spec, &text, cli.json));
            }
            emit(cli.json, &packet, &text);
        }
        Cmd::Compose { a, b, path } => {
            use physis_runtime::WorldView;
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let report = rt.compose(
                &physis_runtime::ComposeInput::new("a", a, vec![]),
                &physis_runtime::ComposeInput::new("b", b, vec![]),
            );
            emit(cli.json, &report, &render_compose(&report));
        }
        Cmd::Compile {
            query,
            path,
            budget,
            research,
            focus,
            lens,
            render,
            tokenizer,
            cache_stable,
            session,
            now,
            print_prompt,
            clearance,
            rank_top1,
        } => {
            let budget = if research { 100_000 } else { budget };
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            if let Some(c) = &clearance {
                if !physis_search::valid_clearance(c) {
                    return Err(anyhow::anyhow!(
                        "unknown clearance `{c}`: must be one of {}",
                        physis_search::CLEARANCE_LEVELS.join("|")
                    ));
                }
            } else {
                // Safe by default: no clearance declared means the packet is
                // limited to internal-and-below. Say so on stderr so the
                // omission is visible in every terminal and script log.
                eprintln!(
                    "note: no --clearance declared; defaulting to internal (restricted/secret withheld; pass --clearance <{}> to change)",
                    physis_search::CLEARANCE_LEVELS.join("|")
                );
            }
            let lens_block = lens.as_deref().map(|name| {
                let (terms, declarations) = cmd_declare::lens_terms(&rt.snap, name);
                (name.to_string(), terms, declarations)
            });
            let effective_query = match &lens_block {
                Some((_, terms, _)) if !terms.is_empty() => {
                    format!("{query} {}", terms.join(" "))
                }
                _ => query.clone(),
            };
            let cc = rt.compile_context_clearance_ranked(
                &effective_query,
                budget,
                focus.as_deref(),
                clearance,
                rank_top1,
            );
            let mut text = match render.as_str() {
                "paths" => render_paths(&cc, &rt.snap),
                _ => render_compiled(&cc),
            };
            if let Some((name, terms, declarations)) = &lens_block {
                text.push_str(&format!(
                    "\nLENS {name} ({declarations} declarations): {}\n",
                    terms.join(" ")
                ));
            }
            let advance = if cache_stable {
                let now = now.unwrap_or_else(|| {
                    format!(
                        "unix:{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0)
                    )
                });
                let adv = rt
                    .advance_session_prefix(&session, &cc, &now, &query)
                    .map_err(|e| anyhow::anyhow!("--cache-stable: {e}"))?;
                text.push_str("\n\n");
                text.push_str(&render_prefix(&adv));
                if print_prompt {
                    text.push_str("\n\nPROMPT\n");
                    text.push_str(&adv.prompt);
                }
                Some(adv)
            } else {
                None
            };
            if let Some(spec) = tokenizer.as_deref() {
                text.push_str(&tokenizer_block(spec, &text, cli.json));
            }
            let lens_json = lens_block.as_ref().map(|(name, terms, declarations)| {
                serde_json::json!({
                    "name": name,
                    "terms": terms,
                    "declarations": declarations,
                })
            });
            match (advance, cli.json) {
                (Some(adv), true) => {
                    let mut cs = serde_json::json!({
                        "session": adv.session,
                        "generation": adv.generation,
                        "prefix_hash": adv.prefix_hash,
                        "prompt_bytes": adv.prompt_bytes,
                        "prefix_bytes": adv.prefix_bytes,
                        "volatile_bytes": adv.volatile_bytes,
                        "shared_bytes_with_previous": adv.shared_bytes_with_previous,
                        "reuse_ratio": adv.reuse_ratio,
                        "lines_added": adv.lines_added,
                        "first_turn": adv.first_turn,
                        "world_changed": adv.world_changed,
                        "cap_reached": adv.cap_reached,
                        "ledgered": adv.ledgered,
                    });
                    if print_prompt {
                        cs["prompt"] = serde_json::json!(adv.prompt);
                    }
                    if let Some(lj) = &lens_json {
                        cs["lens"] = lj.clone();
                    }
                    let value = serde_json::json!({ "packet": cc, "cache_stable": cs });
                    emit(true, &value, &text);
                }
                (_, true) if lens_json.is_some() => {
                    let value = serde_json::json!({ "packet": cc, "lens": lens_json.unwrap() });
                    emit(true, &value, &text);
                }
                _ => emit(cli.json, &cc, &text),
            }
        }
        Cmd::CacheUsage {
            file,
            model,
            off_peak,
        } => {
            let body = std::fs::read_to_string(&file)
                .map_err(|e| anyhow::anyhow!("cannot read {file:?}: {e}"))?;
            let (usage, format) = physis_search::parse_usage_auto(&body)
                .map_err(|e| anyhow::anyhow!("{file:?}: {e}"))?;
            let base = physis_search::rates_for(&model).ok_or_else(|| {
                anyhow::anyhow!(
                    "no DeepSeek price table for `{model}`; use a flash or pro model id"
                )
            })?;
            let rates = if off_peak {
                physis_search::off_peak(base)
            } else {
                base
            };
            let cost = physis_search::cost(&usage, rates);
            let text = format!(
                "{}\n  usage format: {}",
                render_cache_usage(&usage, rates, &cost, &model),
                match format {
                    physis_search::UsageFormat::DeepSeek => "deepseek (prompt_cache_hit/miss_tokens)",
                    physis_search::UsageFormat::OpenAiNormalized =>
                        "normalized gateway (prompt_tokens_details.cached_tokens; miss is the remainder)",
                    physis_search::UsageFormat::Anthropic =>
                        "anthropic (input + cache_creation as miss, cache_read as hit)",
                }
            );
            let value = serde_json::json!({
                "model": model,
                "off_peak": off_peak,
                "usage_format": match format {
                    physis_search::UsageFormat::DeepSeek => "deepseek",
                    physis_search::UsageFormat::OpenAiNormalized => "openai_normalized",
                    physis_search::UsageFormat::Anthropic => "anthropic",
                },
                "prompt_tokens": usage.prompt_tokens,
                "hit_tokens": usage.hit_tokens,
                "miss_tokens": usage.miss_tokens,
                "completion_tokens": usage.completion_tokens,
                "hit_rate": usage.hit_rate(),
                "rates_per_mtok": {
                    "hit": rates.hit_per_mtok,
                    "miss": rates.miss_per_mtok,
                    "output": rates.output_per_mtok,
                },
                "cost": {
                    "input_usd": cost.input_usd,
                    "output_usd": cost.output_usd,
                    "total_usd": cost.total_usd,
                    "saved_input_usd": cost.saved_usd,
                },
            });
            emit(cli.json, &value, &text);
        }
        Cmd::CacheReport {
            path,
            model,
            off_peak,
            hit_per_mtok,
            miss_per_mtok,
        } => {
            let (hit_rate, miss_rate) = match (hit_per_mtok, miss_per_mtok) {
                (Some(h), Some(m)) => {
                    if h < 0.0 || m < 0.0 || m < h {
                        anyhow::bail!("invalid tier: need 0 <= hit ({h}) <= miss ({m}) per Mtok");
                    }
                    // An explicit tier is priced as given; off_peak is a
                    // DeepSeek table concept and must not silently halve it.
                    (h, m)
                }
                _ => {
                    let base = physis_search::rates_for(&model).ok_or_else(|| {
                        anyhow::anyhow!(
                            "no DeepSeek price table for `{model}`; pass --hit-per-mtok/--miss-per-mtok for your own tier, or use a flash or pro model id"
                        )
                    })?;
                    let rates = if off_peak {
                        physis_search::off_peak(base)
                    } else {
                        base
                    };
                    (rates.hit_per_mtok, rates.miss_per_mtok)
                }
            };
            let store_root = physis_store::StorePaths::for_tree(&path).root;
            let (rows, skipped) = physis_runtime::read_ledger(&store_root);
            let label = if hit_per_mtok.is_some() {
                format!("custom(hit {hit_rate}/Mtok, miss {miss_rate}/Mtok)")
            } else {
                model.clone()
            };
            let report = physis_runtime::summarize(
                &rows,
                skipped,
                &label,
                hit_rate,
                miss_rate,
                off_peak && hit_per_mtok.is_none(),
            );
            let text = render_cache_report(&report);
            emit(cli.json, &report, &text);
        }
        Cmd::Analyze {
            file,
            target,
            property: _,
            secret,
            public,
        } => {
            let source = std::fs::read_to_string(&file)?;
            let source_id = file.to_string_lossy();
            let analysis = physis_discover::semantic::analyze_noninterference(
                physis_discover::semantic::NoninterferenceRequest {
                    source_id: &source_id,
                    source: &source,
                    target: &target,
                    secret_param: &secret,
                    public_param: &public,
                },
            );
            emit(cli.json, &analysis, &analysis.render());
        }
        Cmd::Explore {
            query,
            path,
            budget,
            focus,
            exclude,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let engine = rt.engine();
            let packet = physis_search::explore(
                &rt.snap,
                &engine,
                &query,
                focus.as_deref(),
                &physis_search::ExploreConfig {
                    budget,
                    exclude_prefixes: exclude,
                    ..Default::default()
                },
            );
            emit(cli.json, &packet, &physis_search::render_packet(&packet));
        }
        Cmd::Embed { text, path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let (label, semantic) = rt.embedder_status();
            let v = rt.embedder.embedder.embed(&text);
            let out = format!(
                "EMBEDDER: {label} (semantic: {semantic})\nDIM: {}\nNORM: {:.4}\nFIRST4: {:?}\nfinite: {}",
                v.len(),
                v.iter().map(|x| x * x).sum::<f32>().sqrt(),
                v.iter().take(4).collect::<Vec<_>>(),
                v.iter().all(|x| x.is_finite()));
            #[derive(serde::Serialize)]
            struct EmbedInfo {
                label: &'static str,
                semantic: bool,
                dim: usize,
                norm: f32,
                finite: bool,
            }
            let info = EmbedInfo {
                label,
                semantic,
                dim: v.len(),
                norm: v.iter().map(|x| x * x).sum::<f32>().sqrt(),
                finite: v.iter().all(|x| x.is_finite()),
            };
            emit(cli.json, &info, &out);
        }
        Cmd::Changed { at, max, root } => {
            let rt = physis_runtime::Runtime::load_with_env(&root, store_env)?;
            let old = match at {
                Some(cut) => {
                    let upto: Vec<_> = rt
                        .snap
                        .observations
                        .iter()
                        .filter(|o| o.seq <= cut)
                        .cloned()
                        .collect();
                    physis_query::engine::build_snapshot(&upto, None, Some(root.clone()))
                }
                None => physis_query::engine::Snapshot::default(),
            };
            let report = physis_query::diff::changed_between(&old, &rt.snap);
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&report).expect("change report serializes"),
                    "changed",
                );
            } else if report.is_empty() {
                println!("no change: the two states agree");
            } else {
                let cap = |v: &[String]| {
                    let shown: Vec<&str> = v.iter().take(max).map(|s| s.as_str()).collect();
                    let more = v.len().saturating_sub(max);
                    if more > 0 {
                        format!("{} (+{} more)", shown.join(", "), more)
                    } else {
                        shown.join(", ")
                    }
                };
                if !report.entities_added.is_empty() {
                    println!("added:   {}", cap(&report.entities_added));
                }
                if !report.entities_removed.is_empty() {
                    println!("removed: {}", cap(&report.entities_removed));
                }
                if !report.entities_changed.is_empty() {
                    println!("changed: {}", cap(&report.entities_changed));
                }
                for e in report.edges_added.iter().take(max) {
                    println!("edge+    {} --{}--> {}", e.source, e.predicate, e.target);
                }
                for e in report.edges_removed.iter().take(max) {
                    println!("edge-    {} --{}--> {}", e.source, e.predicate, e.target);
                }
                let ea = report.edges_added.len().saturating_sub(max);
                let er = report.edges_removed.len().saturating_sub(max);
                if ea > 0 {
                    println!("… +{ea} more edges added");
                }
                if er > 0 {
                    println!("… +{er} more edges removed");
                }
                match report.observations_new_from {
                    Some(from) => println!(
                        "observations: {} new, from seq {}",
                        report.observations_new_count, from
                    ),
                    None if report.observations_new_count > 0 => {
                        println!("observations: {} new", report.observations_new_count)
                    }
                    None => {}
                }
            }
        }
        Cmd::Biography { id, max, root } => {
            let rt = physis_runtime::Runtime::load_with_env(&root, store_env)?;
            let bio = physis_cli::biography::biography(&rt.snap, &id, max);
            if cli.json {
                emit(
                    cli.json,
                    &serde_json::to_value(&bio).expect("biography serializes"),
                    "biography",
                );
            } else {
                match (&bio.kind, &bio.label) {
                    (Some(k), Some(l)) if k == l => println!("{} · {}", bio.id, k),
                    (Some(k), Some(l)) => println!("{} · {} · {}", bio.id, k, l),
                    _ => println!("{} · (no entity in the fold)", bio.id),
                }
                if bio.merged {
                    println!("merged: this id collapsed out of more than one source definition");
                }
                for e in &bio.entries {
                    println!("{:>6}  {:<11} {}", e.seq, e.kind, e.summary);
                }
                if bio.truncated {
                    println!(
                        "… truncated: showing {} of {} entries (raise --max)",
                        bio.entries.len(),
                        bio.total
                    );
                }
                if bio.entries.is_empty() {
                    println!("no observation names this id and no edge touches it");
                }
            }
        }
        Cmd::ExportRelate {
            out,
            path,
            serve,
            root,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&root, store_env)?;
            let opts = physis_cli::export_relate::ExportOpts {
                path_filter: path.clone(),
            };
            let (script, report) = physis_cli::export_relate::export_relate(&rt.snap, &opts)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if serve {
                // The projection carries the moment it was taken: the
                // world's high-water seq, so every later query answer can
                // say how far the world has moved past the graph.
                let exported_at_seq = rt.snap.observations.last().map(|o| o.seq).unwrap_or(0);
                let dir = rt.paths.root.join("relate");
                physis_cli::export_relate::write_serve_projection(
                    &script,
                    &report,
                    exported_at_seq,
                    opts.path_filter.clone(),
                    &dir,
                )
                .map_err(|e| anyhow::anyhow!("{e}"))?;
                eprintln!(
                    "serve projection: {} (world.rl + export.json)",
                    dir.display()
                );
            }
            match &out {
                Some(dest) => {
                    std::fs::write(dest, &script)
                        .with_context(|| format!("write {}", dest.display()))?;
                    println!(
                        "wrote {} ({} nodes, {} edges, {} edges dropped by scope, {} facts out of scope)",
                        dest.display(),
                        report.nodes,
                        report.edges,
                        report.dropped_edges,
                        report.dropped_entities
                    );
                }
                None => {
                    print!("{script}");
                }
            }
            emit(
                cli.json,
                &serde_json::json!({
                    "nodes": report.nodes,
                    "edges": report.edges,
                    "dropped_edges": report.dropped_edges,
                    "dropped_entities": report.dropped_entities,
                "merged_entities": report.merged_entities,
                }),
                "export-relate",
            );
        }
        Cmd::Dig {
            path,
            at,
            out,
            root,
            repository,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&root, store_env)?;
            let rel = rt
                .snap
                .opaque_path_of(&path)
                .map(str::to_string)
                .unwrap_or_else(|| path.strip_prefix("file:").unwrap_or(&path).to_string());
            let mut fact = physis_cli::dig_world_fact(&rt, &rel);
            // --at keeps only facts at or before the cut.
            if let Some(cut) = at {
                if fact.last_seen_seq.is_some_and(|s| s > cut) {
                    fact.last_seen_seq = None;
                    fact.size = None;
                }
                if fact.tombstone_seq.is_some_and(|s| s > cut) {
                    fact.tombstone_seq = None;
                }
            }
            let repo =
                repository.unwrap_or_else(|| rt.paths.root.join("backups").join("repository"));
            match physis_cli::dig::dig(&repo, &rel, &fact) {
                Ok(report) => {
                    match &out {
                        Some(dest) => std::fs::write(dest, &report.bytes)
                            .with_context(|| format!("write {}", dest.display()))?,
                        None => {
                            use std::io::Write;
                            std::io::stdout()
                                .write_all(&report.bytes)
                                .context("write recovered bytes to stdout")?;
                        }
                    }
                    let tombstone_note = match report.tombstone_seq {
                        Some(seq) => format!("; deleted, last seen seq {seq}"),
                        None => String::new(),
                    };
                    let text = format!(
                        "restored {rel} from {} ({} bytes{})",
                        report.source_snapshot, report.size, tombstone_note
                    );
                    emit(
                        cli.json,
                        &serde_json::json!({
                            "path": rel,
                            "source_snapshot": report.source_snapshot,
                            "size": report.size,
                            "last_seen_seq": report.last_seen_seq,
                            "tombstone_seq": report.tombstone_seq,
                            "written_to": out.as_ref().map(|p| p.display().to_string()),
                        }),
                        &text,
                    );
                }
                Err(e) => {
                    let absence = e
                        .downcast_ref::<physis_cli::dig::DigError>()
                        .map(|d| d.to_string())
                        .unwrap_or_else(|| e.to_string());
                    eprintln!("physis dig: {absence}");
                    std::process::exit(2);
                }
            }
        }
        Cmd::NnSearch {
            query,
            path,
            k,
            min_score,
            max_body_chars,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let (label, semantic) = rt.embedder_status();
            let started = std::time::Instant::now();
            let candidates = physis_projection::nn::nn_candidate_count(&rt.snap);
            let cfg = physis_projection::nn::NnConfig {
                k,
                min_score,
                max_body_chars,
            };
            let hits = physis_projection::nn::nn_search(
                &rt.snap,
                rt.embedder.embedder.as_ref(),
                &query,
                &cfg,
            );
            #[derive(serde::Serialize)]
            struct NnOut<'a> {
                embedder: &'a str,
                semantic: bool,
                mode: &'static str,
                candidates_scanned: usize,
                returned: usize,
                elapsed_ms: u128,
                hits: &'a [physis_projection::nn::NnHit],
            }
            let out = NnOut {
                embedder: label,
                semantic,
                mode: "exact-brute-force-cosine",
                candidates_scanned: candidates,
                returned: hits.len(),
                elapsed_ms: started.elapsed().as_millis(),
                hits: &hits,
            };
            let mut text = format!(
                "NN-SEARCH: exact brute-force cosine over {candidates} embedded texts (not ANN)\nEMBEDDER: {label} (semantic: {semantic})\nreturned {} of {candidates} in {}ms\n",
                hits.len(),
                started.elapsed().as_millis()
            );
            for h in &hits {
                text.push_str(&format!(
                    "{:.4} [{}] {} — {}\n",
                    h.score, h.kind, h.entity_id, h.snippet
                ));
            }
            if hits.is_empty() {
                text.push_str("no hits\n");
            }
            emit(cli.json, &out, &text);
        }
        Cmd::Export {
            html,
            focus,
            limit,
            code,
            mermaid,
            path,
        } => {
            let summary = cmd_graph::export(&path, &html, focus, limit, code, mermaid.as_deref())?;
            emit(
                json,
                &serde_json::json!({ "out": html, "summary": summary }),
                &summary,
            );
        }
        Cmd::Lineage { out, path } => {
            let paths = physis_store::StorePaths::for_tree(&path);
            let log = paths.observations();
            if !log.exists() {
                anyhow::bail!(
                    "no observation log at {} — run `physis observe {}` first",
                    log.display(),
                    path.display()
                );
            }
            // Writing the export over the store would destroy the log the
            // export was just read from.
            let out_abs = if out.is_absolute() {
                out.clone()
            } else {
                std::env::current_dir()?.join(&out)
            };
            if out_abs.starts_with(&paths.root) {
                anyhow::bail!(
                    "refusing to write into Physis state: {} is inside {}",
                    out.display(),
                    paths.root.display()
                );
            }
            let (observations, truncated) = physis_store::load_observations(&log);
            let events = physis_exec::openlineage::events(&observations);
            let rejected = physis_exec::openlineage::rejected(&observations);
            let mut body = String::new();
            for event in &events {
                body.push_str(&serde_json::to_string(event)?);
                body.push('\n');
            }
            std::fs::write(&out, &body)?;
            // Denominators, not a bare success: a torn log tail means the
            // export is short, and a rejected receipt means the export is
            // incomplete. Both are visible here.
            let summary = serde_json::json!({
                "out": out,
                "events": events.len(),
                "runs": events.len() / 2,
                "rejected": rejected,
                "observations": observations.len(),
                "log_truncated": truncated,
            });
            emit(
                json,
                &summary,
                &format!(
                    "{} event(s) for {} run(s), {} rejected, from {} observation(s) → {}{}",
                    events.len(),
                    events.len() / 2,
                    rejected,
                    observations.len(),
                    out.display(),
                    if truncated {
                        " (log tail truncated)"
                    } else {
                        ""
                    }
                ),
            );
        }
        Cmd::Cypher { query, path } => {
            let out = cmd_cypher::run(&path, &query, json)?;
            println!("{out}");
        }
        Cmd::Path {
            from,
            to,
            max_hops,
            predicate,
            path,
        } => {
            let out =
                cmd_graph::path_between(&path, &from, &to, max_hops, predicate.as_deref(), json)?;
            println!("{out}");
        }
        Cmd::Processes { limit, depth, path } => {
            let out = cmd_graph::processes(&path, limit, depth, json)?;
            println!("{out}");
        }
        Cmd::Flows {
            target,
            depth,
            limit,
            path,
        } => {
            let out = cmd_graph::flows(&path, &target, depth, limit, json)?;
            println!("{out}");
        }
        Cmd::Review {
            base,
            head,
            cap,
            path,
        } => {
            let out = cmd_graph::review(&path, &base, &head, json, cap)?;
            println!("{out}");
        }
        Cmd::Wiki { out, limit, path } => {
            let summary = cmd_graph::wiki(&path, &out, limit)?;
            emit(
                json,
                &serde_json::json!({ "out": out, "summary": summary }),
                &summary,
            );
        }
        Cmd::Diff { from, to, path } => {
            // `A..B` is documented as one positional; split it so the
            // range form does not reach git as a three-part ref.
            let (from, to) = if to == "HEAD" && from.contains("..") {
                let mut parts = from.splitn(2, "..");
                (
                    parts.next().unwrap_or("HEAD~1").to_string(),
                    parts.next().unwrap_or("HEAD").to_string(),
                )
            } else {
                (from, to)
            };
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let d = rt.diff(&from, &to)?;
            emit(cli.json, &d, &render_diff(&d));
        }
        Cmd::Write {
            id,
            expected_hash,
            path,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            use std::io::Read;
            let mut content = String::new();
            std::io::stdin().read_to_string(&mut content)?;
            let rec = rt.write_object_checked(&id, &content, expected_hash.as_deref())?;
            emit(cli.json, &rec, &format!(
                "wrote {} ({} bytes) · action {} → +{} observations, revision {}\nadded symbols: {:?}\nremoved symbols: {:?}",
                rec.id, rec.bytes_written,
                rec.action_id.as_deref().unwrap_or("unknown"),
                rec.observations_added,
                rec.new_revision.as_deref().unwrap_or("uncommitted"),
                rec.added_symbols, rec.removed_symbols));
        }
        Cmd::WriteSymbol {
            id,
            expected_hash,
            path,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            use std::io::Read;
            let mut content = String::new();
            std::io::stdin().read_to_string(&mut content)?;
            let rec = rt.write_symbol_checked(&id, &content, expected_hash.as_deref())?;
            emit(cli.json, &rec, &format!(
                "wrote symbol {} ({} bytes) → +{} observations, revision {}\nadded symbols: {:?}\nremoved symbols: {:?}",
                rec.id, rec.bytes_written, rec.observations_added,
                rec.new_revision.as_deref().unwrap_or("uncommitted"),
                rec.added_symbols, rec.removed_symbols));
        }
        Cmd::Release {
            id,
            reason,
            to,
            path,
        } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let obs = rt.release_object(&id, &reason, &to)?;
            emit(
                cli.json,
                &obs,
                &format!(
                    "released {} → {} (seq {}) · reason: {}",
                    id, to, obs.seq, reason
                ),
            );
        }
        Cmd::Architecture { path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let a = rt.architecture();
            emit(cli.json, &a, &render_arch(&a));
        }
        Cmd::Search {
            q,
            path,
            limit,
            kinds,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let items = rt.search_kinds(&q, limit, &kinds);
            // Same floor as the MCP arm: a 0.02-scored row is noise, and a model
            // that reads it answers with a filename that does not match the
            // question. Kept in step with `physis_mcp::tools::search_text`.
            // The confidence floor judges the RAW lane score, never the
            // fused rank points: fusion emits 1/(60+rank) scores whose
            // scale sits below any cosine-calibrated floor, so a floor
            // read off the fused score abstains on every fused result —
            // the pipeline's own hits included.
            let best = items
                .first()
                .map(|i| i.lane_score.unwrap_or(i.score))
                .unwrap_or(0.0);
            let text = if items.is_empty() {
                // The empty case is an honest abstention, not a blank: the
                // scorer's registered markers must be able to read it, and
                // the reader must be told what it means.
                format!(
                    "no match for \"{q}\" — nothing in this world's evidence names these terms; treat the answer as UNKNOWN, not as a list of files."
                )
            } else if best < physis_mcp::tools::SEARCH_CONFIDENCE_FLOOR {
                format!(
                    "no confident match for \"{q}\" (best score {best:.2}). The rows below \
                     are noise, not evidence: treat the answer as UNKNOWN, not as a list of files.",
                )
            } else {
                items
                    .iter()
                    .map(|i| format!("{:.2} {} {}", i.score, i.entity_id, i.snippet))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            emit(
                cli.json,
                &serde_json::json!({ "q": q, "kinds": kinds, "backend": "search-service(auto)", "results": items }),
                &text,
            );
        }
        Cmd::Ls { target, path } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let rows = graph_ls(&rt.snap, &target);
            let text = rows
                .iter()
                .map(|r| format!("{} {}", r.marker, r.path))
                .collect::<Vec<_>>()
                .join("\n");
            emit(
                cli.json,
                &serde_json::json!({ "target": target, "entries": rows }),
                &text,
            );
        }
        Cmd::Tree {
            target,
            path,
            depth,
        } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let rows = graph_tree(&rt.snap, &target, depth);
            let text = rows
                .iter()
                .map(|r| format!("{}{} {}", "  ".repeat(r.depth), r.marker, r.path))
                .collect::<Vec<_>>()
                .join("\n");
            emit(
                cli.json,
                &serde_json::json!({ "target": target, "depth": depth, "entries": rows }),
                &text,
            );
        }
        Cmd::Navigate {
            path,
            in_pred,
            target,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let pred = physis_kernel::RelationType::parse(&in_pred)
                .ok_or_else(|| anyhow::anyhow!("unknown predicate: {in_pred}"))?;
            let (incoming, outgoing) = rt.engine().neighbors_oriented(&target, pred);
            let count = incoming.len() + outgoing.len();
            let mut text = format!("{count} edge(s) for {target} --{in_pred}--\n");
            let group = |text: &mut String, title: &str, rows: &[String]| {
                if rows.is_empty() {
                    return;
                }
                text.push_str(&format!("\n{title}\n"));
                for row in rows {
                    text.push_str(&format!("- {row}\n"));
                }
            };
            group(
                &mut text,
                &format!("INTO <{target}> — edges ending here (callers, importers, dependents)"),
                &incoming,
            );
            group(
                &mut text,
                &format!("FROM <{target}> — edges starting here (what it calls, imports)"),
                &outgoing,
            );
            emit(
                cli.json,
                &serde_json::json!({
                    "target": target,
                    "edge": in_pred,
                    "count": count,
                    "incoming": incoming,
                    "outgoing": outgoing,
                }),
                &text,
            );
        }
        Cmd::Claim {
            source,
            predicate,
            target,
            path,
        } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            let pred = physis_kernel::RelationType::parse(&predicate)
                .ok_or_else(|| anyhow::anyhow!("unknown predicate: {predicate}"))?;
            let check = rt.engine().claim(&source, pred, &target);
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "state": check.state,
                        "detail": check.detail,
                        "rows": check.rows,
                    })
                );
            } else {
                println!("{}: {}", check.state.to_uppercase(), check.detail);
                for row in &check.rows {
                    println!("- {row}");
                }
            }
            std::process::exit(match check.state {
                "verified" => 0,
                "refuted" => 1,
                _ => 2,
            });
        }
        Cmd::Declare {
            source,
            predicate,
            target,
            valid_from,
            valid_until,
            actor,
            kind,
            scope,
            path,
        } => {
            let d = match cmd_declare::validate(
                &source,
                &predicate,
                &target,
                valid_from.as_deref(),
                valid_until.as_deref(),
                actor.as_deref(),
                kind.as_deref(),
                scope.as_deref(),
            ) {
                Ok(d) => d,
                Err(detail) => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({"state": "invalid", "detail": detail})
                        );
                    } else {
                        eprintln!("INVALID: {detail}");
                    }
                    std::process::exit(2);
                }
            };
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let appended =
                physis_store::append_observation(&rt.paths, cmd_declare::observation(&d))?;
            let seq = appended.seq;
            // Judge from the re-folded world, never from the append's success.
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let verdict = cmd_declare::judge(&rt.snap, &d, seq);
            let exit = match &verdict {
                cmd_declare::Verdict::Admitted { provenance } => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "state": "admitted", "seq": seq,
                                "subject": appended.subject, "provenance": provenance,
                            })
                        );
                    } else {
                        println!(
                            "ADMITTED: {} at seq {seq} (provenance {provenance:?})",
                            appended.subject
                        );
                    }
                    0
                }
                cmd_declare::Verdict::AlreadyDeclared { first_seqs } => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "state": "already-declared", "seq": seq,
                                "subject": appended.subject, "first_seqs": first_seqs,
                            })
                        );
                    } else {
                        println!(
                            "ALREADY DECLARED: {} first declared at seq {first_seqs:?}; \
                             this declaration recorded at seq {seq} (the first owns the edge)",
                            appended.subject
                        );
                    }
                    0
                }
                cmd_declare::Verdict::Refused { reasons } => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "state": "refused", "seq": seq,
                                "subject": appended.subject, "reasons": reasons,
                            })
                        );
                    } else {
                        println!("REFUSED: {} at seq {seq}", appended.subject);
                        for reason in reasons {
                            println!("- {reason}");
                        }
                        println!(
                            "the declaration stays in the log at seq {seq} — \
                             a refusal is a record, not a deletion"
                        );
                    }
                    1
                }
                cmd_declare::Verdict::Unverifiable => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "state": "unverifiable", "seq": seq,
                                "subject": appended.subject,
                            })
                        );
                    } else {
                        println!(
                            "UNVERIFIABLE: {} recorded at seq {seq}, but the fold shows \
                             neither an edge nor a named refusal citing it",
                            appended.subject
                        );
                    }
                    3
                }
            };
            std::process::exit(exit);
        }
        Cmd::Gate { file, path } => {
            let text = std::fs::read_to_string(&file).map_err(|error| {
                anyhow::anyhow!("cannot read claims file {}: {error}", file.display())
            })?;
            let claims = match parse_claims(&text) {
                Ok(claims) => claims,
                Err(error) => {
                    eprintln!("INVALID: {error}");
                    std::process::exit(3);
                }
            };
            let rt = physis_runtime::Runtime::load(&path)?;
            let engine = rt.engine();
            let mut refuted = 0usize;
            let mut unknown = 0usize;
            let mut rows: Vec<serde_json::Value> = Vec::new();
            for (source, predicate, target) in &claims {
                let Some(pred) = physis_kernel::RelationType::parse(predicate) else {
                    eprintln!("INVALID: unknown predicate `{predicate}`");
                    std::process::exit(3);
                };
                let check = engine.claim(source, pred, target);
                match check.state {
                    "refuted" => refuted += 1,
                    "no_evidence" => unknown += 1,
                    _ => {}
                }
                if cli.json {
                    rows.push(serde_json::json!({
                        "claim": format!("{source} {predicate} {target}"),
                        "state": check.state,
                        "detail": check.detail,
                        "rows": check.rows,
                    }));
                } else {
                    println!(
                        "{}: {} --{}--> {}",
                        check.state.to_uppercase(),
                        source,
                        predicate,
                        target
                    );
                    for row in &check.rows {
                        println!("  {row}");
                    }
                }
            }
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "claims": rows,
                        "verified": claims.len() - refuted - unknown,
                        "refuted": refuted,
                        "no_evidence": unknown,
                    })
                );
            } else {
                println!(
                    "{} claim(s): {} verified, {refuted} refuted, {unknown} no evidence",
                    claims.len(),
                    claims.len() - refuted - unknown
                );
            }
            std::process::exit(if refuted > 0 {
                1
            } else if unknown > 0 {
                2
            } else {
                0
            });
        }
        Cmd::Report { file, out, path } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            match cmd_report::write_report(&rt, &file, out.as_deref()) {
                Ok(written) => {
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "report": written.report.display().to_string(),
                                "capsule": written.capsule.display().to_string(),
                                "exit": written.exit,
                            })
                        );
                    } else {
                        println!("REPORT: {}", written.report.display());
                        println!("CAPSULE: {}", written.capsule.display());
                    }
                    std::process::exit(written.exit);
                }
                Err(error) => {
                    eprintln!("INVALID: {error}");
                    std::process::exit(3);
                }
            }
        }
        Cmd::Wallet { cmd } => match cmd {
            WalletCmd::Seal {
                file,
                out,
                observe,
                path,
            } => {
                if observe {
                    // The wallet must name the world CI actually checked out:
                    // observe is incremental, so this costs a scan, not a full
                    // re-read, and cannot gate a stale tree by accident.
                    let exe = std::env::current_exe()?;
                    let scan = std::process::Command::new(exe)
                        .arg("observe")
                        .arg(&path)
                        .output()?;
                    if !scan.status.success() {
                        anyhow::bail!(
                            "observe before seal failed (exit {:?}): {}",
                            scan.status.code(),
                            String::from_utf8_lossy(&scan.stderr).trim()
                        );
                    }
                }
                let rt = physis_runtime::Runtime::load(&path)?;
                match cmd_wallet::seal_wallet(&rt, &file, out.as_deref()) {
                    Ok((out_path, wallet, exit)) => {
                        if cli.json {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "wallet": wallet,
                                    "path": out_path.display().to_string(),
                                    "exit": exit,
                                })
                            );
                        } else {
                            let s = &wallet["summary"];
                            println!(
                                "WALLET sealed {} claim(s): {} verified, {} refuted, {} no evidence · exit {exit} · {}",
                                wallet["claims"].as_array().map(|v| v.len()).unwrap_or(0),
                                s["verified"],
                                s["refuted"],
                                s["no_evidence"],
                                out_path.display()
                            );
                        }
                        std::process::exit(exit);
                    }
                    Err(e) => {
                        eprintln!("INVALID: {e}");
                        std::process::exit(3);
                    }
                }
            }
            WalletCmd::Verify { file, path } => {
                let rt = physis_runtime::Runtime::load(&path)?;
                match cmd_wallet::verify_wallet(&rt, &file) {
                    Ok(v) => {
                        if cli.json {
                            println!("{}", v.as_json());
                        } else {
                            print!("{}", v.render_text());
                        }
                        std::process::exit(v.exit);
                    }
                    Err(e) => {
                        eprintln!("INVALID: {e}");
                        std::process::exit(3);
                    }
                }
            }
            WalletCmd::Draft { seq, out, path } => {
                let rt = physis_runtime::Runtime::load(&path)?;
                match cmd_wallet::draft_note(&rt, seq, &out) {
                    Ok(_) => {
                        if cli.json {
                            println!(
                                "{}",
                                serde_json::json!({ "draft": out.display().to_string() })
                            );
                        } else {
                            println!(
                                "draft written to {} — fill the commented lines with claim triples, then re-seal",
                                out.display()
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("INVALID: {e}");
                        std::process::exit(3);
                    }
                }
            }
            WalletCmd::Diff { old, new } => match cmd_wallet::diff_wallets(&old, &new) {
                Ok(diff) => {
                    if cli.json {
                        println!("{}", diff.as_json());
                    } else {
                        print!("{}", diff.render_text());
                    }
                    std::process::exit(diff.exit);
                }
                Err(e) => {
                    eprintln!("INVALID: {e}");
                    std::process::exit(3);
                }
            },
        },
        Cmd::Memory {
            query,
            path,
            limit,
            verify,
            max_age_days,
            semantic,
            history,
            as_of,
        } => {
            let rt = physis_runtime::Runtime::load(&path)?;
            // Encoder on by default: an unspecified flag auto-selects the
            // semantic leg when the selected embedder can answer it, and the
            // runtime degrades to lexical otherwise. Refusal only fires when
            // `--semantic` was asked for explicitly.
            let explicit = semantic;
            let effective = explicit || rt.semantic_recall_available();
            if explicit && !rt.semantic_recall_available() {
                anyhow::bail!(
                    "semantic recall unavailable: embedder `{}`. Build with `--features semantic` (or unset PHYSIS_EMBEDDER=rp) and set PHYSIS_EMBEDDER=ollama PHYSIS_EMBED_MODEL=nomic-embed-text:latest",
                    rt.embedder_label()
                );
            }
            let page = rt.recall_page(&physis_runtime::RecallSpec {
                query: query.unwrap_or_default(),
                limit,
                verify,
                max_age_days,
                semantic: effective,
                include_superseded: history,
                as_of,
            });
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "notes": page.rows,
                        "embedder": rt.embedder_label(),
                        "semantic": effective,
                        "history": history,
                        "as_of": page.as_of,
                        "head_seq": page.head_seq,
                        "superseded_hidden": page.superseded_hidden,
                        "conflicted_rows": page.conflicted_rows,
                    })
                );
            } else {
                for row in &page.rows {
                    println!("#{} {} {} {}", row.seq, row.outcome, row.actor, row.at);
                    println!("  {}", row.text.replace('\n', " "));
                    for p in &row.stale {
                        println!("  STALE {p} (not in the world)");
                    }
                    if !row.superseded_by.is_empty() {
                        println!(
                            "  SUPERSEDED by {}",
                            row.superseded_by
                                .iter()
                                .map(|s| format!("#{s}"))
                                .collect::<Vec<_>>()
                                .join(",")
                        );
                    }
                    if !row.conflicts_with.is_empty() {
                        println!(
                            "  CONFLICT with {}",
                            row.conflicts_with
                                .iter()
                                .map(|s| format!("#{s}"))
                                .collect::<Vec<_>>()
                                .join(",")
                        );
                    }
                }
                let mut summary = match page.as_of {
                    Some(cut) => format!(
                        "{} note(s) as of #{cut} (head #{})",
                        page.rows.len(),
                        page.head_seq
                    ),
                    None => format!("{} note(s)", page.rows.len()),
                };
                if page.superseded_hidden > 0 {
                    summary.push_str(&format!(
                        " · {} superseded hidden (--history to include)",
                        page.superseded_hidden
                    ));
                }
                if page.conflicted_rows > 0 {
                    summary.push_str(&format!(" · {} conflicted", page.conflicted_rows));
                }
                println!("{summary}");
            }
        }
        Cmd::Federate {
            target,
            in_pred,
            roots,
            max_files,
            store,
        } => {
            if roots.len() < 2 {
                anyhow::bail!("federate needs at least two --root directories");
            }
            let cfg = physis_discover::DiscoverConfig {
                max_files,
                ..Default::default()
            };
            let pred = physis_kernel::RelationType::parse(&in_pred)
                .ok_or_else(|| anyhow::anyhow!("unknown predicate: {in_pred}"))?;
            let (incoming, outgoing) = match &store {
                Some(store) => {
                    physis_runtime::observe_roots_into(store, &roots, &cfg)?;
                    let rt = physis_runtime::Runtime::load(store)?;
                    rt.engine().neighbors_oriented(&target, pred)
                }
                None => {
                    let snap = physis_runtime::observe_roots(&roots, &cfg)?;
                    let engine = physis_query::QueryEngine::new(&snap);
                    engine.neighbors_oriented(&target, pred)
                }
            };
            let count = incoming.len() + outgoing.len();
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "roots": roots, "target": target, "edge": in_pred,
                        "count": count, "incoming": incoming, "outgoing": outgoing,
                    })
                );
            } else {
                println!(
                    "{count} edge(s) for {target} --{in_pred}-- across {} root(s)",
                    roots.len()
                );
                if !incoming.is_empty() {
                    println!("\nINTO <{target}>");
                    for row in &incoming {
                        println!("- {row}");
                    }
                }
                if !outgoing.is_empty() {
                    println!("\nFROM <{target}>");
                    for row in &outgoing {
                        println!("- {row}");
                    }
                }
            }
        }
        Cmd::Protocol {} => {
            let defs = physis_mcp::tools::tools();
            if cli.json {
                let tools: Vec<serde_json::Value> =
                    defs.iter().map(physis_mcp::tools::tool_json).collect();
                println!(
                    "{}",
                    serde_json::json!({
                        "protocol": physis_mcp::PROTOCOL_VERSION,
                        "contract": physis_mcp::tools::CATALOGUE_CONTRACT,
                        "count": tools.len(),
                        "tools": tools,
                    })
                );
            } else {
                println!(
                    "MCP {} · contract {} · {} tools",
                    physis_mcp::PROTOCOL_VERSION,
                    physis_mcp::tools::CATALOGUE_CONTRACT,
                    defs.len()
                );
                for def in &defs {
                    println!(
                        "{} [{}] {}",
                        def.name,
                        def.area,
                        def.description.lines().next().unwrap_or("")
                    );
                }
            }
        }
        Cmd::Tools => {
            emit(
                cli.json,
                &serde_json::json!({"tools": physis_agent::TOOLS}),
                &physis_agent::TOOLS
                    .iter()
                    .map(|(n, d)| format!("{n} — {d}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        Cmd::Agent {
            path,
            tool,
            target,
            limit,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let lim = limit.unwrap_or(20);
            match tool.as_str() {
                "modules" => {
                    let r = physis_agent::modules(&rt);
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "navigate" => {
                    let t = target.unwrap_or_default();
                    let r = physis_agent::navigate(&rt, &t);
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "delegate" => {
                    // target = "<adapter-id> [args...]"; binary resolved from
                    // the registry so the caller cannot invent a command.
                    let t = target.unwrap_or_default();
                    let mut parts = t.split_whitespace();
                    let id = parts.next().unwrap_or_default();
                    let args: Vec<String> = parts.map(String::from).collect();
                    let r = physis_agent::delegate(id, &args, 20)?;
                    let (_next, delta) = rt.ingest_delegate_result(id, &r.items)?;
                    if cli.json {
                        let payload = serde_json::json!({
                            "result": &r,
                            "delta": &delta,
                        });
                        emit(true, &payload, "")
                    } else {
                        let mut lines = r.items.clone();
                        lines.push(format!(
                            "delta: {} · {} changed · {} removed · +{} observations",
                            delta.delta_id,
                            delta.changed_files.len(),
                            delta.removed_files.len(),
                            delta.observations_added
                        ));
                        emit(false, &r, &lines.join("\n"))
                    }
                }
                // Self-editing harness surface (physis-agent). The six tools
                // plus regain were implemented but unreachable from any
                // surface; this is the CLI path. Structured ones accept a
                // JSON object or a path to a JSON file.
                "harness_read" => {
                    let args = physis_agent::HarnessReadArgs {
                        surface: target.filter(|t| !t.trim().is_empty()),
                    };
                    let r = physis_agent::harness_read(&rt, args)?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "harness_validate" => {
                    let t = target.unwrap_or_default();
                    let args: physis_agent::HarnessValidateArgs =
                        json_or_file(&t, "harness_validate")?;
                    let r = physis_agent::harness_validate(&rt, args)?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "harness_snapshot" => {
                    let args = physis_agent::HarnessSnapshotArgs {
                        label: target.filter(|t| !t.trim().is_empty()),
                    };
                    let r = physis_agent::harness_snapshot(&rt, args)?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "harness_history" => {
                    let args = physis_agent::HarnessHistoryArgs {
                        limit: target.and_then(|t| t.trim().parse::<usize>().ok()),
                    };
                    let r = physis_agent::harness_history(&rt, args)?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "harness_apply" => {
                    let t = target.unwrap_or_default();
                    let args: physis_agent::HarnessApplyArgs = json_or_file(&t, "harness_apply")?;
                    let r = physis_agent::harness_apply(&rt, args)?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "harness_ppc" => {
                    let t = target.unwrap_or_default();
                    let args: physis_agent::HarnessPpcArgs = json_or_file(&t, "harness_ppc")?;
                    let r = physis_agent::harness_ppc(&rt, args)?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "harness_regain" => {
                    let t = target.unwrap_or_default();
                    let args = physis_agent::HarnessRegainArgs { tree_id: t };
                    let r = physis_agent::harness_regain(&rt, args)?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "search" => {
                    let q = target.unwrap_or_default();
                    let r = physis_agent::search(
                        &rt,
                        physis_agent::SearchArgs {
                            q,
                            limit: lim,
                            kinds: vec![],
                        },
                    );
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                #[cfg(feature = "quarry")]
                "embed" => {
                    let q = target.unwrap_or_default();
                    let r = physis_agent::embed(&rt, &q, 384)?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "explain" => {
                    let q = target.unwrap_or_default();
                    let r = physis_agent::explain(&rt, &q);
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "context" => {
                    let r = physis_agent::context(&rt, &target.unwrap_or_default(), 800);
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "dependencies" => {
                    let r = physis_agent::dependencies(&rt, &target.unwrap_or_default());
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "tests_for" => {
                    let r = physis_agent::tests_for(&rt, &target.unwrap_or_default());
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "history" => {
                    let r = physis_agent::history(&rt, &target.unwrap_or_default(), lim);
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "diff" => {
                    let r = physis_agent::diff(&rt, "HEAD~1", "HEAD")?;
                    emit(cli.json, &r, &r.items.join("\n"))
                }
                "invariants" => {
                    let inv = physis_agent::invariants(&rt);
                    emit(
                        cli.json,
                        &serde_json::json!({"tool":"physis.invariants","passed": inv.iter().filter(|i| i.status=="PASS").count(), "total": inv.len()}),
                        &inv.iter()
                            .map(|i| format!("{}={}", i.id, i.status))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                }
                other => anyhow::bail!("unknown agent tool: {other}; see 'physis tools'"),
            }
        }
        Cmd::Interview { path, llm } => {
            let corpus = physis_interview::Corpus::load_for_tree(&path)?;
            let s = corpus.stats();
            let kinds = s
                .kinds
                .iter()
                .map(|(k, n)| format!("{k} {n}"))
                .collect::<Vec<_>>()
                .join(" · ");
            emit(
                cli.json,
                &serde_json::json!({
                    "corpus": corpus.dir().display().to_string(),
                    "fingerprint": corpus.fingerprint(),
                    "primitives": s.primitives,
                    "recipes": s.recipes,
                    "quiz_items": s.quiz_items,
                    "kinds": s.kinds.clone(),
                    "default_tokens": s.default_tokens,
                    "deep_tokens": s.deep_tokens,
                }),
                &format!(
                    "interview corpus {}\n  {} objects: {} primitives · {} recipes · {} quiz\n  types {}\n  retrieval surface {} tokens (default depth) · {} tokens deep — deep is on demand only\n  fingerprint {}\n  llm {}",
                    corpus.dir().display(),
                    corpus.len(),
                    s.primitives,
                    s.recipes,
                    s.quiz_items,
                    kinds,
                    s.default_tokens,
                    s.deep_tokens,
                    corpus.fingerprint(),
                    if llm { llm_status(&path) } else { "not requested (--llm)".to_string() },
                ),
            );
        }
        Cmd::Prim {
            id,
            path,
            depth,
            search,
        } => {
            let corpus = physis_interview::Corpus::load_for_tree(&path)?;
            let depth = physis_interview::Depth::parse(&depth).ok_or_else(|| {
                anyhow::anyhow!("unknown depth `{depth}` (name|invariant|30s|deep)")
            })?;
            let text = if search {
                let index = physis_interview::InterviewIndex::build(&corpus);
                let hits = physis_interview::retrieve(&corpus, &index, &id, 5);
                let mut out = String::new();
                for h in &hits {
                    if let Some(p) = corpus.by_id(&h.id) {
                        out.push_str(&p.render(depth));
                        out.push_str(&format!("  [why: {}]\n", h.why.join(", ")));
                    }
                }
                if out.is_empty() {
                    out = format!("nothing in the corpus matches `{id}`\n");
                }
                out
            } else {
                match corpus.by_id(&id) {
                    Some(p) => p.render(depth),
                    None => {
                        format!("unknown primitive `{id}` — try: physis prim \"{id}\" --search\n")
                    }
                }
            };
            emit(
                cli.json,
                &serde_json::json!({ "query": id, "text": text }),
                &text,
            );
        }
        Cmd::Exec {
            intent,
            caps,
            target,
            available,
            incoming_mode,
            incoming_ports,
            session_key,
            run,
            timeout_secs,
            path,
            cmd,
        } => {
            let request = physis_exec::ExecRequest {
                intent: intent.clone(),
                caps: caps.clone(),
                target,
                command: cmd,
                incoming_mode: match incoming_mode.as_str() {
                    "steal" => physis_exec::IncomingMode::Steal,
                    _ => physis_exec::IncomingMode::Off,
                },
                incoming_ports,
                session_key,
                available,
            };
            // Fail closed: unknown capabilities or an unsafe mirrord request
            // abort before any route is printed.
            let mut plan = physis_exec::plan(&request)?;
            plan.will_execute = run;

            // Observe the routing decision through the existing world path so
            // the Live spine shows it alongside events/memory. Best-effort:
            // a read-only store never blocks the receipt.
            let paths = physis_store::StorePaths::for_tree(&path);
            let obs_subject = match plan.executor.as_deref() {
                Some(name) => format!("executor:{name}"),
                None => "executor:none".to_string(),
            };
            let obs_body = format!(
                "intent: {}\ncaps: {}\ntarget: {}",
                plan.intent,
                plan.requirements.join(", "),
                plan.target.as_deref().unwrap_or("-"),
            );
            let _ = physis_store::append_observation(
                &paths,
                physis_kernel::Observation::new("exec", obs_subject).with_body(obs_body),
            );

            if !run {
                let plan_json = serde_json::to_value(&plan)?;
                emit(cli.json, &plan_json, &render_route_plan(&plan));
                return Ok(());
            }

            // Run mode requires a successful route first.
            let config_dir = paths.root.join("exec");
            let report = physis_exec::run_plan(
                &plan,
                std::time::Duration::from_secs(timeout_secs),
                &config_dir,
            )?;
            let receipt = physis_exec::record_action_receipt(&path, &plan, &report);
            let combined = serde_json::json!({
                "plan": serde_json::to_value(&plan)?,
                "run": serde_json::to_value(&report)?,
                "receipt": receipt,
            });
            emit(
                cli.json,
                &combined,
                &render_run_report(&plan, &report, &receipt),
            );
        }
        Cmd::Related { id, path, depth } => {
            let corpus = physis_interview::Corpus::load_for_tree(&path)?;
            let text = corpus.render_tree(&id, depth);
            emit(
                cli.json,
                &serde_json::json!({ "id": id, "tree": text }),
                &text,
            );
        }
        Cmd::Cheat {
            track,
            path,
            budget,
            commands,
        } => {
            let corpus = physis_interview::Corpus::load_for_tree(&path)?;
            let text = physis_interview::cheatsheet(&corpus, &track, budget, commands);
            emit(
                cli.json,
                &serde_json::json!({ "track": track, "text": text }),
                &text,
            );
        }
        Cmd::Q {
            question,
            path,
            k,
            budget,
            depth,
            no_cache,
            llm,
        } => {
            let corpus = physis_interview::Corpus::load_for_tree(&path)?;
            let index = physis_interview::InterviewIndex::build(&corpus);
            let depth = physis_interview::Depth::parse(&depth)
                .ok_or_else(|| anyhow::anyhow!("unknown depth `{depth}` (30s|deep)"))?;
            let opts = physis_interview::ComposeOptions::default()
                .k(k)
                .budget(budget)
                .depth(depth);
            let cache = if no_cache {
                None
            } else {
                Some(physis_interview::InterviewCache::open_for_tree(&path))
            };
            #[cfg(feature = "llm")]
            let (ans, text, llm_note) = {
                if llm {
                    let mut model = physis_interview::Llm::from_env(&path);
                    let (ans, text, note) = physis_interview::answer_q_with_llm(
                        &corpus,
                        &index,
                        cache.as_ref(),
                        &mut model,
                        &question,
                        &opts,
                    );
                    (
                        ans,
                        text,
                        note.or_else(|| Some(format!("semantic leg via {}", model.label()))),
                    )
                } else {
                    let (ans, text) = physis_interview::answer_q_with_cache(
                        &corpus,
                        &index,
                        cache.as_ref(),
                        &question,
                        &opts,
                    );
                    (ans, text, None)
                }
            };
            #[cfg(not(feature = "llm"))]
            let (ans, text, llm_note) = {
                if llm {
                    anyhow::bail!("--llm needs a build with `--features llm`");
                }
                let (ans, text) = physis_interview::answer_q_with_cache(
                    &corpus,
                    &index,
                    cache.as_ref(),
                    &question,
                    &opts,
                );
                (ans, text, Option::<String>::None)
            };
            emit(
                cli.json,
                &serde_json::json!({
                    "question": ans.question,
                    "cache": ans.cache.label(),
                    "tokens": ans.tokens,
                    "primitives": ans.primitives.iter().map(|p| p.id.clone()).collect::<Vec<_>>(),
                    "recipes": ans.recipes,
                    "truncated": ans.truncated,
                    "llm": llm_note,
                }),
                &text,
            );
        }
        Cmd::Arch {
            problem,
            path,
            budget,
            k,
        } => {
            let corpus = physis_interview::Corpus::load_for_tree(&path)?;
            let index = physis_interview::InterviewIndex::build(&corpus);
            let opts = physis_interview::ComposeOptions::for_arch()
                .budget(budget)
                .k(k);
            let (ans, text) = physis_interview::answer_arch(&corpus, &index, &problem, &opts);
            emit(
                cli.json,
                &serde_json::json!({
                    "problem": ans.problem,
                    "recipe": ans.recipe,
                    "steps": ans.steps,
                    "properties": ans.properties,
                    "note": ans.note,
                    "tokens": ans.tokens,
                    "truncated": ans.truncated,
                }),
                &text,
            );
        }
        Cmd::Quiz {
            track,
            path,
            answer,
            reveal,
            llm,
        } => {
            let corpus = physis_interview::Corpus::load_for_tree(&path)?;
            let q = physis_interview::quiz_ask(&corpus, &track, 0)
                .ok_or_else(|| anyhow::anyhow!("no quiz items for track `{track}`"))?;
            let text = match (&answer, reveal) {
                (Some(a), _) => {
                    let r = grade_answer(&corpus, &q, a, llm, &path);
                    physis_interview::render_result(&corpus, &q, &r)
                }
                (None, true) => format!(
                    "{}{}",
                    physis_interview::render_question(&q, &Default::default()),
                    physis_interview::render_reveal(&q)
                ),
                (None, false) => physis_interview::render_question(&q, &Default::default()),
            };
            emit(
                cli.json,
                &serde_json::json!({
                    "id": q.id, "track": q.track, "question": q.question,
                    "expects": q.expects, "graded": answer.is_some(),
                }),
                &text,
            );
        }
        Cmd::Modules { path } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let reg = rt.registry();
            let modules: Vec<_> = reg.modules().collect();
            emit(
                cli.json,
                &serde_json::json!({"modules": modules, "count": modules.len()}),
                &modules
                    .iter()
                    .map(|m| {
                        let id = &m.id;
                        let cat = &m.category;
                        let st = match m.status {
                            physis_registry::ModuleStatus::Available => "available",
                            physis_registry::ModuleStatus::Experimental => "experimental",
                            physis_registry::ModuleStatus::Legacy => "legacy",
                            physis_registry::ModuleStatus::Disabled => "disabled",
                            physis_registry::ModuleStatus::Degraded => "degraded",
                            physis_registry::ModuleStatus::Blocked => "blocked",
                            physis_registry::ModuleStatus::Research => "research",
                            physis_registry::ModuleStatus::UnknownAndIgnored => "UNKNOWN",
                        };
                        let q = m.quarry.as_deref().unwrap_or("");
                        let qtag = if q.is_empty() {
                            String::new()
                        } else {
                            format!(" @ {q}")
                        };
                        format!("{id} [{cat}] {st}{qtag}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        Cmd::Update { check, target } => {
            update::run(check, target)?;
        }
        Cmd::Serve {
            stdio,
            http,
            path,
            relate_store,
        } => {
            // Absent flag: the existing entry points, unchanged. Present: the
            // option-carrying entry point, so the default path is not silently
            // re-routed through new code just because the flag exists.
            let options = physis_mcp::ToolOptions { relate_store };
            if let Some(addr) = http {
                if options.relate_store.is_some() {
                    physis_mcp::serve_http_with_options(&path, &addr, store_env, &options)?;
                } else {
                    physis_mcp::serve_http_with_env(&path, &addr, store_env)?;
                }
            } else if stdio {
                if options.relate_store.is_some() {
                    physis_mcp::serve_with_options(&path, store_env, &options)?;
                } else {
                    mcp::serve_with_env(&path, store_env)?;
                }
            } else {
                anyhow::bail!("pass --stdio (NDJSON stdio) or --http <host:port> (P1)");
            }
        }
        Cmd::Ask {
            question,
            path,
            limit,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let report = rt.ask(&question, limit);
            let _ = physis_runtime::ignorance::log_query(
                &rt.paths,
                &physis_runtime::ignorance::QueryEvent {
                    at: chrono::Utc::now().to_rfc3339(),
                    surface: "cli".into(),
                    question: question.clone(),
                    returned: report.trace.evidence.len(),
                    resolved: None,
                    entity_ids: report
                        .trace
                        .evidence
                        .iter()
                        .take(5)
                        .filter(|e| e.contains(':'))
                        .cloned()
                        .collect(),
                },
            );
            if cli.json {
                emit(true, &report, "");
            } else {
                let text = physis_runtime::cognition::render_ask_report(&report);
                emit(false, &report, &text);
            }
        }
        Cmd::Chat { path, once } => {
            cmd_chat(path, once, cli.json)?;
        }
        Cmd::Invariant { cmd } => {
            cmd_invariant(cmd, cli.json)?;
        }
        Cmd::Terminal(args) => {
            cmd_terminal(args, cli.json)?;
        }
        Cmd::Flow { cmd } => {
            cmd_flow(cmd, cli.json)?;
        }
        Cmd::Decide {
            options,
            path,
            state,
            question,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let state_desc = state.unwrap_or_else(|| question.unwrap_or_default());
            let st = physis_runtime::cognition::State {
                description: state_desc,
                refs: vec![],
                metrics: std::collections::BTreeMap::new(),
            };
            let candidates: Vec<physis_runtime::cognition::OptionCandidate> = options
                .iter()
                .map(|o| {
                    // Same contract as `physis.decide`: `<id>|<description>`.
                    // A bare string is both id and description, which is what
                    // the old CLI accepted.
                    let (id, description) = o.split_once('|').unwrap_or((o, o));
                    physis_runtime::cognition::OptionCandidate {
                        id: id.trim().to_string(),
                        semantic_description: description.trim().to_string(),
                        tags: vec![],
                    }
                })
                .collect();
            let trace = rt.decide(st, candidates);
            if cli.json {
                emit(true, &trace, "");
            } else {
                let text = physis_runtime::cognition::render_decision_trace(&trace);
                emit(false, &trace, &text);
            }
        }
        Cmd::Fixture { action } => {
            cmd_fixture::cmd_fixture(action, cli.json)?;
        }
        Cmd::Trace { action } => {
            cmd_trace::cmd_trace(action, cli.json)?;
        }
        Cmd::Control { cmd } => {
            cmd_control::cmd_control(cmd, cli.json)?;
        }
        Cmd::Lean { action } => {
            cmd_lean::cmd_lean(action, cli.json)?;
        }
        Cmd::Cognition {
            path,
            log,
            activate,
            confirm,
            min_confidence,
        } => {
            let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            if let Some(pattern) = activate {
                // S18: the explicit activation path. A rule that is not in
                // the world is not invented: the answer names the gap.
                let activated = rt.activate_compiled_rule(&pattern)?;
                if !activated {
                    emit(
                        false,
                        &serde_json::json!({"activated": false, "pattern": pattern}),
                        &format!("no quarantined rule matches that pattern: {pattern}"),
                    );
                    return Ok(());
                }
                emit(
                    false,
                    &serde_json::json!({"activated": true, "pattern": pattern}),
                    &format!("activated compiled rule: {pattern}"),
                );
                return Ok(());
            }
            if confirm {
                let written = rt.record_accepted_outcomes()?;
                let evidence = rt.record_rule_evidence()?;
                let accepted = rt.accepted_outcomes();
                let rules = rt.confirm_compiled_rules(min_confidence);
                let compiled: Vec<_> = rules
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "pattern": r.rule.pattern,
                            "candidate": r.rule.candidate_id,
                            "confidence": r.rule.confidence,
                            "validated": r.validated,
                        })
                    })
                    .collect();
                emit(
                    cli.json,
                    &serde_json::json!({
                        "accepted_total": accepted.len(),
                        "accepted_new": written.len(),
                        "rule_evidence": evidence,
                        "compiled": compiled,
                        "min_confidence": min_confidence,
                    }),
                    &format!(
                        "accepted {} outcome(s) ({} new) · {} rule replay(s) recorded\ncompiled {} rule(s) into quarantine (activation stays explicit)\n{}",
                        accepted.len(),
                        written.len(),
                        evidence,
                        rules.len(),
                        rules
                            .iter()
                            .map(|r| format!(
                                "  {} -> {} (confidence {:.2})\n",
                                r.rule.pattern, r.rule.candidate_id, r.rule.confidence
                            ))
                            .collect::<String>()
                    ),
                );
                return Ok(());
            }
            // Explicit summary flush (WO-9): `physis cognition --log`. Gated on
            // sys1_trace_log inside Runtime; returns None when the flag is off.
            let flushed = if log {
                rt.append_cognition_summary()
            } else {
                None
            };
            let telemetry = rt.cognition_snapshot();
            let ratio = rt.compile_cognition_ratio();
            if cli.json {
                let mut obj = serde_json::json!({
                    "telemetry": &telemetry,
                    "compiled_cognition_ratio": ratio,
                });
                match flushed {
                    Some(n) => {
                        obj["flushed"] = serde_json::json!({
                            "subject": format!("cognition-summary:{n}"),
                            "trace_log": rt.config.sys1_trace_log,
                        });
                    }
                    None if log => {
                        obj["flushed"] = serde_json::json!({
                            "appended": false,
                            "reason": "sys1_trace_log is false",
                        });
                    }
                    _ => {}
                }
                emit(true, &obj, "");
            } else {
                let mut text = physis_runtime::cognition::render_cognition_telemetry(&telemetry);
                if log {
                    match flushed {
                        Some(n) => text.push_str(&format!("FLUSHED\n  cognition-summary:{n}\n")),
                        None => text.push_str("FLUSHED\n  (skipped: sys1_trace_log is false)\n"),
                    }
                }
                emit(false, &telemetry, &text);
            }
        }
        Cmd::LoopDecide { receipt, path } => {
            // Parity: the verb delegates to the MCP tool through
            // the same `tools::call` the server routes to; the
            // behaviour lives in exactly one place.
            let mut rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
            let pairs: Vec<(&str, &str)> = match receipt.as_deref() {
                Some(r) if !r.is_empty() => vec![("receipt", r)],
                _ => Vec::new(),
            };
            let out = mcp_call(&mut rt, &path, "physis.loop.decide", &pairs)?;
            report(json, out);
        }
        Cmd::Llm { cmd } => cmd_llm(cmd, cli.json)?,
        Cmd::Primitive { cmd } => cmd_primitive(cmd, cli.json)?,
        Cmd::Program { cmd } => cmd_program(cmd, cli.json)?,
        Cmd::Task { cmd } => {
            let path = std::path::PathBuf::from(".");
            match cmd {
                TaskCmd::New {
                    goal,
                    budget,
                    target,
                    checks,
                } => {
                    let rt = physis_runtime::Runtime::load_with_env(&path, store_env)?;
                    let task = physis_task::new_task_for(
                        &path,
                        &goal,
                        target.as_deref(),
                        &checks,
                        &rt.engine(),
                        budget,
                    )?;
                    // Say plainly when the dossier has nothing to run, rather than
                    // printing an empty list that reads as "nothing to do".
                    let checks_note = if task.checks_declared {
                        String::new()
                    } else {
                        "\nNO CHECKS DECLARED: this task cannot verify as passed until it declares one (--check, or a related test in the graph)".to_string()
                    };
                    emit(cli.json, &serde_json::json!({
                        "id": task.id,
                        "path": task.path,
                        "goal": task.goal,
                        "target": task.target,
                        "target_source": task.target_source,
                        "affected": task.affected_entities,
                        "expected_tests": task.expected_tests,
                        "declared_checks": task.declared_checks,
                        "checks_declared": task.checks_declared,
                    }), &format!("created worktree {} at {:?}\ngoal: {}\ntarget: {} ({})\naffected: {}\nexpected_tests: {}{}",
                        task.id, task.path, task.goal,
                        task.target, task.target_source,
                        task.affected_entities.join(", "),
                        task.expected_tests.join(", "),
                        checks_note));
                }
                TaskCmd::List => {
                    // "Is anything failing right now?", answered in one line each,
                    // worst verdict first.
                    let summaries = physis_task::list_tasks(&path);
                    if summaries.is_empty() {
                        emit(
                            cli.json,
                            &serde_json::json!({"message": "no tasks under worktrees/"}),
                            "no tasks under worktrees/",
                        );
                        return Ok(());
                    }
                    let text = summaries
                        .iter()
                        .map(|s| {
                            // No outcome is its own state, spelled out. It is not
                            // a pass and it is not a failure.
                            let verdict = s
                                .verdict
                                .map(|v| format!("{v:?}").to_lowercase())
                                .unwrap_or_else(|| "no outcome".to_string());
                            // Truncate by characters: slicing bytes would panic on
                            // a goal written in any non-ASCII language.
                            let goal: String = s.goal.chars().take(48).collect();
                            format!(
                                "{:<10} {:<13} {:<10} {:>7}  {}",
                                s.id,
                                verdict,
                                s.revision.as_deref().unwrap_or("-"),
                                s.changed,
                                goal,
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let header = format!(
                        "{:<10} {:<13} {:<10} {:>7}  {}",
                        "TASK", "VERDICT", "REVISION", "CHANGED", "GOAL"
                    );
                    emit(cli.json, &summaries, &format!("{header}\n{text}"));
                }
                TaskCmd::Outcome {
                    task_id,
                    checks,
                    at_revision,
                } => {
                    let dir = path.join("worktrees").join(&task_id);
                    if !dir.exists() {
                        anyhow::bail!("task {task_id} not found at {dir:?}");
                    }
                    let task_meta: physis_task::Task =
                        serde_json::from_str(&std::fs::read_to_string(dir.join("task.json"))?)?;

                    // Parse first, and refuse anything unrecognised: a mistyped
                    // status must not become an unrun check that reads as calm.
                    let mut reported: Vec<physis_task::CheckOutcome> = Vec::new();
                    for c in &checks {
                        let Some((name, status)) = c.split_once('=') else {
                            anyhow::bail!("--check wants name=status, got {c:?}");
                        };
                        let Some(st) = physis_task::CheckStatus::parse(status) else {
                            anyhow::bail!(
                                "unknown check status {status:?}: use passed|failed|unrun|unverifiable"
                            );
                        };
                        reported.push(physis_task::CheckOutcome {
                            name: name.trim().to_string(),
                            status: st,
                            detail: None,
                        });
                    }

                    // Observe the task worktree as it is now: the delta comes from
                    // the canonical log, not from what the task claims.
                    let cfg = physis_discover::DiscoverConfig::default();
                    let (task_rt, _) = physis_runtime::Runtime::observe(&dir, &cfg)?;
                    let outcome = physis_task::record_outcome(
                        &path,
                        &task_meta,
                        &reported,
                        &task_rt.snap,
                        at_revision.as_deref(),
                    )?;

                    // Anything declared and not reported is explicitly unrun.
                    let declared = {
                        let mut d = task_meta.declared_checks.clone();
                        for t in &task_meta.expected_tests {
                            if !d.contains(t) {
                                d.push(t.clone());
                            }
                        }
                        d
                    };
                    let unreported = outcome.unreported(&declared);
                    emit(
                        cli.json,
                        &outcome,
                        &format!(
                            "task {task_id} outcome\nrevision: {}\nobserved_seq: {}\ndelta: {} subject(s){}\nverdict: {:?}{}{}",
                            outcome.revision,
                            outcome.observed_seq,
                            outcome.changed_subjects.len(),
                            if outcome.changed_subjects.is_empty() {
                                String::new()
                            } else {
                                format!("\n  - {}", outcome.changed_subjects.join("\n  - "))
                            },
                            outcome.verdict,
                            if unreported.is_empty() {
                                String::new()
                            } else {
                                format!(
                                    "\nnot reported (counted as unrun): {}",
                                    unreported.join(", ")
                                )
                            },
                            mismatch_note(&outcome, at_revision.as_deref()),
                        ),
                    );
                }
                TaskCmd::Verify { task_id } => {
                    let dir = path.join("worktrees").join(&task_id);
                    if !dir.exists() {
                        anyhow::bail!("task {} not found at {:?}", task_id, dir);
                    }
                    let task_meta: physis_task::Task =
                        serde_json::from_str(&std::fs::read_to_string(dir.join("task.json"))?)?;
                    let cfg = physis_discover::DiscoverConfig::default();
                    let (task_rt, _) = physis_runtime::Runtime::observe(&dir, &cfg)?;
                    let report = physis_task::verify_task(&path, &task_meta, &task_rt.snap)?;
                    emit(
                        cli.json,
                        &report,
                        &format!(
                            "verify {}: passed={}\ninvs: {}",
                            task_id,
                            report.passed,
                            report
                                .invariants
                                .iter()
                                .map(|i| format!("{}={}", i.id, i.status))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    );
                }
            }
        }
        Cmd::Solve {
            intent,
            target,
            constraint,
            execute,
            checks,
            editor,
            attempts,
            budget,
            timeout,
            path,
            roots,
            exit_code,
        } => {
            let cfg = physis_discover::DiscoverConfig::default();
            // Resolve the worktree root: --path if given, else the first
            // --roots entry, else ".". Then observe all roots into one
            // namespaced snapshot so the context packet, affected-entity
            // survey and related-test survey span every root.
            let path = path
                .unwrap_or_else(|| roots.first().cloned().unwrap_or_else(|| PathBuf::from(".")));
            let mut all_roots = vec![path.clone()];
            all_roots.extend(
                roots
                    .iter()
                    .filter(|r| r.as_path() != path.as_path())
                    .cloned(),
            );
            let snap = physis_runtime::observe_roots(&all_roots, &cfg)?;
            let engine = physis_query::QueryEngine::new(&snap);
            let argv =
                |s: &String| -> Vec<String> { s.split_whitespace().map(String::from).collect() };
            let editor = editor.map(|e| argv(&e)).unwrap_or_default();
            let execute = execute.unwrap_or_default();
            let specs: Vec<physis_task::solve::CheckSpec> = checks
                .iter()
                .map(|c| physis_task::solve::CheckSpec::parse(c))
                .collect::<anyhow::Result<_>>()?;
            let report = physis_task::solve::solve(
                physis_task::solve::SolveRequest {
                    root: path,
                    intent,
                    target,
                    desired_state: constraint,
                    execute: argv(&execute),
                    checks: specs,
                    editor,
                    attempts,
                    budget,
                    timeout_secs: timeout,
                    record_fixture: true,
                },
                &engine,
            )?;
            let verdict = format!("{:?}", report.outcome.verdict).to_lowercase();
            let attempts_json: Vec<_> = report
                .attempts
                .iter()
                .map(|a| {
                    serde_json::json!({
                        "n": a.n,
                        "editor": a.editor.status,
                        "apply": a.apply.status,
                        "checks": a.checks.iter().map(|c| {
                            serde_json::json!({
                                "name": c.name,
                                "level": c.level.to_string(),
                                "status": c.result.status,
                            })
                        }).collect::<Vec<_>>(),
                        "added_lines": a.added_lines,
                        "removed_lines": a.removed_lines,
                    })
                })
                .collect();
            let mut attempts_text = String::new();
            for a in &report.attempts {
                let results: Vec<String> = a
                    .checks
                    .iter()
                    .map(|c| format!("{}[{}]:{}", c.name, c.level, c.result.status))
                    .collect();
                attempts_text.push_str(&format!(
                    "attempt {}: editor {} apply {} checks [{}] (+{} -{})\n",
                    a.n,
                    a.editor.status,
                    a.apply.status,
                    results.join(" "),
                    a.added_lines,
                    a.removed_lines
                ));
            }
            let checks_json: Vec<_> = report
                .checks
                .iter()
                .map(|c| {
                    serde_json::json!({
                        "name": c.name,
                        "status": format!("{:?}", c.status).to_lowercase(),
                        "detail": c.detail,
                    })
                })
                .collect();
            emit(
                cli.json,
                &serde_json::json!({
                    "constraint": report.log_entry.constraint_id,
                    "task": report.task.id,
                    "worktree": report.task.path,
                    "target": report.task.target,
                    "execution": report.execution.status,
                    "execution_ms": report.execution.duration_ms,
                    "checks": checks_json,
                    "verdict": verdict,
                    "declared_floor": report.declared_floor,
                    "declared_floor_source": "declared by the caller — the ladder proves the commands ran and passed, never what they are",
                    "revision": report.outcome.revision,
                    "changed_subjects": report.outcome.changed_subjects,
                    "attempts": attempts_json,
                    "delta_score": report.delta_score,
                    "constraint_log_seq": report.log_entry.seq,
                    "trace_id": report.trace_id,
                    "fixture_id": report.fixture_id,
                }),
                &format!(
                    "solved {} in {}\nworktree: {:?}\nexecution: {} ({} ms)\n{}checks:\n{}\nverdict: {}\n{}delta: {} subject(s)\ndelta score: {}\nconstraint log: seq {}\ntrace: physis trace show {}{}",
                    report.log_entry.constraint_id,
                    report.task.id,
                    report.task.path,
                    report.execution.status,
                    report.execution.duration_ms,
                    attempts_text,
                    report
                        .checks
                        .iter()
                        .map(|c| {
                            format!(
                                "  {} -> {} ({})\n",
                                c.name,
                                format!("{:?}", c.status).to_lowercase(),
                                c.detail.as_deref().unwrap_or("")
                            )
                        })
                        .collect::<String>(),
                    verdict,
                    {
                        match report.declared_floor {
                            Some(level) => format!(
                                "declared floor: {level} (weakest of {} declared rung(s); what the caller declared, not what the ladder proved)\n",
                                report.checks.len()
                            ),
                            None => String::new(),
                        }
                    },
                    report.outcome.changed_subjects.len(),
                    report.delta_score,
                    report.log_entry.seq,
                    report.trace_id,
                    match &report.fixture_id {
                        Some(id) => format!("\nfixture: physis fixture replay {id}"),
                        None => String::new(),
                    },
                ),
            );
            if exit_code {
                std::process::exit(exit_code_for(&verdict));
            }
        }
    }
    Ok(())
}

/// The opt-in exit status for `solve --exit-code`. Only reached when the flag
/// is passed: the default path returns 0 like every other verb, because the
/// report is the contract and `$?` was never the gate.
fn exit_code_for(verdict: &str) -> i32 {
    match verdict {
        "success" => 0,
        "failed" => 1,
        "unverifiable" => 2,
        _ => 3, // unrun: nothing failed, but something never ran
    }
}

/// Exact target-tokenizer accounting for `--tokenizer` (impossibLLM L1).
///
/// Counts the exact text this verb would print/paste with the resolved GGUF
/// vocabulary and prints both units side by side, each named (budget.rs'
/// NAMING LAW: the heuristic is `heuristic_tokens`, never "tokens"). A
/// missing or unreadable vocabulary is an honest `unavailable` reason, not a
/// zero. In `--json` mode stdout stays protocol-clean: the same account line
/// goes to stderr.
fn tokenizer_block(spec: &str, text: &str, json: bool) -> String {
    use physis_runtime::{GgufTokenizer, RepresentationCost};
    // Env reads go through the Env provider (Law 7/8); the CLI is the
    // entrypoint, so it owns the Env::system() call.
    let env = physis_config::env::system();
    let account = match physis_runtime::resolve_tokenizer(&env, spec) {
        Err(e) => format!("TOKENIZERS {spec}: unavailable ({e})"),
        Ok(path) => match GgufTokenizer::open(&path) {
            Err(e) => format!("TOKENIZERS {spec}: unavailable ({e})"),
            Ok(t) => {
                let rc = RepresentationCost::measure(text);
                let exact = t.count(text);
                let ratio = if rc.heuristic_tokens > 0 {
                    format!("{:.2}x", exact as f64 / rc.heuristic_tokens as f64)
                } else {
                    "n/a".to_string()
                };
                format!(
                    "TOKENIZERS {} exact_tokens={} heuristic_tokens={} ratio={} | {} | file {}",
                    t.id(),
                    exact,
                    rc.heuristic_tokens,
                    ratio,
                    t.engine(),
                    t.file().display()
                )
            }
        },
    };
    if json {
        eprintln!("{account}");
        String::new()
    } else {
        format!("\n{account}")
    }
}

#[cfg(test)]
mod claim_file_tests {
    use super::parse_claims;

    #[test]
    fn claims_parse_comments_blank_lines_and_exactly_three_fields() {
        let text = "# a comment\n\nsymbol:a CALLS symbol:b\nsymbol:c CALLS symbol:d\n";
        let claims = parse_claims(text).expect("two claims");
        assert_eq!(claims.len(), 2);
        assert_eq!(
            claims[0],
            ("symbol:a".into(), "CALLS".into(), "symbol:b".into())
        );
        // A trailing comment is a fourth field -> refused, not guessed.
        assert!(parse_claims("symbol:a CALLS symbol:b # note").is_err());
        assert!(parse_claims("symbol:a CALLS").is_err());
        assert!(parse_claims("# only comments").is_err());
    }
}

#[cfg(test)]
mod exit_code_tests {
    use super::exit_code_for;

    #[test]
    fn the_opt_in_exit_code_keeps_the_verdicts_apart() {
        // The table a future default flip would land on. `unrun` is not
        // `unverifiable`: nothing failed and something never ran.
        assert_eq!(exit_code_for("success"), 0);
        assert_eq!(exit_code_for("failed"), 1);
        assert_eq!(exit_code_for("unverifiable"), 2);
        assert_eq!(exit_code_for("unrun"), 3);
    }
}

#[cfg(test)]
mod serve_relate_store_tests {
    use super::Cli;
    use clap::CommandFactory;

    /// The override is a documented flag or it does not exist: an operator who
    /// exported the projection elsewhere has to discover the path here, not by
    /// reading the source.
    #[test]
    fn serve_help_shows_the_relate_store_override() {
        // Building the full clap tree is deep (every subcommand and its
        // long_about); a default 2 MiB test stack overflows inside clap, so
        // the assertion runs on a thread with room to recurse.
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                let mut cli = Cli::command();
                let help = cli
                    .find_subcommand_mut("serve")
                    .expect("serve subcommand")
                    .render_long_help()
                    .to_string();
                assert!(help.contains("--relate-store"), "{help}");
                assert!(
                    help.contains("relate_query"),
                    "the flag says what it feeds: {help}"
                );
            })
            .expect("spawn help-rendering thread")
            .join()
            .expect("help assertions");
    }
}

#[cfg(test)]
mod ingest_sources_tests {
    use super::Cli;
    use clap::CommandFactory;

    /// The registry's cadence floor has a CLI surface, or scripts guess a
    /// wait — which is how a ToS-respecting cadence gets violated. The verb
    /// exists as parseable output, not just as an internal constant.
    #[test]
    fn ingest_sources_is_a_declared_verb() {
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                let cli = Cli::command();
                assert!(
                    cli.find_subcommand("ingest-sources").is_some(),
                    "ingest-sources must be a declared subcommand"
                );
            })
            .expect("spawn help-rendering thread")
            .join()
            .expect("test assertions");
    }
}
