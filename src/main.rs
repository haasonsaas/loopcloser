#![recursion_limit = "256"]

use base64::Engine;
use clap::{Args, Parser, Subcommand, ValueEnum};
use chrono::{DateTime, FixedOffset, Local};
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

use loopcloser::apply::{apply_proposal, ApplyOptions};
use loopcloser::llm::provider_hint;
use loopcloser::calendar::build_calendar_report;
use loopcloser::capture::{capture_text, CaptureOptions};
use loopcloser::errors::{AppError, AppResult};
use loopcloser::loops::{build_loops, LoopsOptions};
use loopcloser::gh::set_cache_override;
use loopcloser::policy::{lint_policy, policy_path, Policy};
use loopcloser::review::{build_review, ReviewOptions};
use loopcloser::storage::{
    data_dir,
    ensure_path_dir,
    list_proposal_summaries,
    load_idempotency,
    load_proposal,
    prune_proposals,
    save_proposal,
    store_idempotency,
};
use loopcloser::things::{brief, nudge};
use loopcloser::tui::{run_tui, TuiOptions};
use loopcloser::sources::{external_source_schema, list_sources, show_source, validate_sources};
use loopcloser::types::{ApplyResult, CalendarReport, LoopItem, LoopReport, Proposal, ProposalSummary, PruneResult};
use loopcloser::util::read_stdin;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Parser)]
#[command(name = "lc", version, about = "LoopCloser CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Distill inbox text into edits or proposals
    Capture(CaptureOpts),
    /// Apply a stored proposal
    Apply(ApplyOpts),
    /// Show loop radar items
    Loops(LoopsOpts),
    /// Merge things brief + loops + nudge
    Brief(BriefOpts),
    /// Weekly cleanup review
    Review(ReviewOpts),
    /// Calendar follow-up report
    Calendar(CalendarOpts),
    /// Proposal lifecycle commands
    Proposals(ProposalsOpts),
    /// External sources utilities
    Sources(SourcesOpts),
    /// List available schemas
    Schemas(SchemasOpts),
    /// Agent-friendly metadata and capabilities
    AgentHelp(AgentHelpOpts),
    /// Show resolved configuration
    Config(ConfigOpts),
    /// System diagnostics
    Doctor(DoctorOpts),
    /// Minimal TUI
    Tui(TuiOpts),
    /// Show policy path or contents
    Policy(PolicyOpts),
}

#[derive(Args, Clone)]
struct OutputOpts {
    /// Output format (json|text|tsv|jsonl)
    #[arg(long, value_enum)]
    format: Option<OutputFormat>,
    /// Optional trace id to echo in outputs
    #[arg(long)]
    trace_id: Option<String>,
    /// Write last JSON envelope to a file
    #[arg(long, value_name = "PATH")]
    output_last_message: Option<PathBuf>,
    /// Exit non-zero if warnings are present
    #[arg(long)]
    fail_on_warnings: bool,
    /// Write command schema to a file and exit
    #[arg(long, value_name = "PATH")]
    output_schema: Option<PathBuf>,
    /// Schema name override for --output-schema
    #[arg(long, value_name = "NAME")]
    schema_name: Option<String>,
    /// Schema variant for --output-schema (default|stream)
    #[arg(long, value_enum)]
    schema_variant: Option<SchemaVariant>,
    /// Emit streaming JSON envelopes (start/item/done)
    #[arg(long)]
    json_stream: bool,
    /// Force JSON output
    #[arg(long)]
    json: bool,
    /// Force text output
    #[arg(long)]
    text: bool,
}

#[derive(ValueEnum, Clone, Copy)]
enum OutputFormat {
    Json,
    Text,
    Tsv,
    Jsonl,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum SchemaVariant {
    Default,
    Stream,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum LoopsOrder {
    #[value(alias = "updatedAt", alias = "updated_at")]
    UpdatedAt,
    Source,
    Title,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum ProposalsOrder {
    #[value(alias = "createdAt", alias = "created_at")]
    CreatedAt,
    Summary,
    Id,
}

#[derive(Args, Clone)]
struct CaptureOpts {
    /// Raw text input
    #[arg(value_name = "TEXT")]
    input: Option<String>,
    /// Read text from stdin
    #[arg(long)]
    stdin: bool,
    /// Allow proposing new tasks
    #[arg(long)]
    create: bool,
    /// Apply safe edits immediately
    #[arg(long)]
    apply: bool,
    /// Idempotency key for capture/apply (optional)
    #[arg(long)]
    idempotency_key: Option<String>,
    /// Target task id(s)
    #[arg(long, value_name = "ID")]
    target: Vec<String>,
    /// Disable auto-matching by title
    #[arg(long)]
    no_auto: bool,
    /// Use external LLM parser (requires LC_LLM_CMD)
    #[arg(long)]
    llm: bool,
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct ApplyOpts {
    /// Proposal id(s)
    #[arg(value_name = "ID", required = true)]
    proposal_ids: Vec<String>,
    /// Confirm dangerous changes (create, deadline, complete)
    #[arg(long)]
    confirm: bool,
    /// Preview changes without writing
    #[arg(long)]
    dry_run: bool,
    /// Idempotency key for safe retries
    #[arg(long)]
    idempotency_key: Option<String>,
    /// Continue when one proposal fails
    #[arg(long)]
    continue_on_error: bool,
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct LoopsOpts {
    /// Disable GitHub loops
    #[arg(long)]
    no_gh: bool,
    /// Disable Things loops
    #[arg(long)]
    no_things: bool,
    /// Waiting tag age threshold
    #[arg(long, default_value_t = 7)]
    waiting_days: i64,
    /// Include calendar follow-up checks
    #[arg(long)]
    calendar: bool,
    /// Calendar lookback window in days
    #[arg(long, default_value_t = 3)]
    calendar_lookback_days: i64,
    /// Limit number of loop items
    #[arg(long)]
    limit: Option<usize>,
    /// Maximum number of items to return (pre-pagination)
    #[arg(long)]
    max_items: Option<usize>,
    /// Only include items updated within N days
    #[arg(long)]
    max_age_days: Option<i64>,
    /// Pagination cursor (offset)
    #[arg(long)]
    cursor: Option<String>,
    /// Only include items updated since RFC3339 timestamp
    #[arg(long)]
    since: Option<String>,
    /// Disable GitHub cache for this run
    #[arg(long)]
    no_cache: bool,
    /// Override GitHub cache TTL seconds for this run
    #[arg(long)]
    cache_ttl: Option<u64>,
    /// Output order (updated-at|source|title)
    #[arg(long, value_enum)]
    order: Option<LoopsOrder>,
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct BriefOpts {
    /// Include calendar follow-up checks
    #[arg(long)]
    calendar: bool,
    /// Calendar lookback window in days
    #[arg(long, default_value_t = 3)]
    calendar_lookback_days: i64,
    /// Disable GitHub cache for this run
    #[arg(long)]
    no_cache: bool,
    /// Override GitHub cache TTL seconds for this run
    #[arg(long)]
    cache_ttl: Option<u64>,
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct ReviewOpts {
    /// Stale age threshold
    #[arg(long, default_value_t = 14)]
    stale_days: i64,
    /// Waiting age threshold
    #[arg(long, default_value_t = 7)]
    waiting_days: i64,
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct CalendarOpts {
    /// Lookback window in days
    #[arg(long, default_value_t = 3)]
    lookback_days: i64,
    /// Dry-run only (always true; no writes)
    #[arg(long)]
    dry_run: bool,
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct ProposalsOpts {
    #[command(subcommand)]
    command: ProposalsCommand,
}

#[derive(Subcommand, Clone)]
enum ProposalsCommand {
    /// List stored proposals
    List(ProposalsListOpts),
    /// Show a proposal JSON
    Show(ProposalsShowOpts),
    /// Prune old proposals
    Prune(ProposalsPruneOpts),
}

#[derive(Args, Clone)]
struct ProposalsListOpts {
    /// Limit number of proposals
    #[arg(long)]
    limit: Option<usize>,
    /// Pagination cursor (offset)
    #[arg(long)]
    cursor: Option<String>,
    /// Only include proposals created since RFC3339 timestamp
    #[arg(long)]
    since: Option<String>,
    /// Output order (created-at|summary|id)
    #[arg(long, value_enum)]
    order: Option<ProposalsOrder>,
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct ProposalsShowOpts {
    /// Proposal id
    proposal_id: String,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct ProposalsPruneOpts {
    /// Keep proposals newer than N days
    #[arg(long, default_value_t = 30)]
    keep_days: i64,
    /// Keep newest N proposals regardless of age
    #[arg(long, default_value_t = 50)]
    keep_last: usize,
    /// Preview without deleting
    #[arg(long)]
    dry_run: bool,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct SchemasOpts {
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct SourcesOpts {
    #[command(subcommand)]
    command: SourcesCommand,
}

#[derive(Subcommand, Clone)]
enum SourcesCommand {
    /// Validate external sources config
    Validate(SourcesValidateOpts),
    /// List external sources
    List(SourcesListOpts),
    /// Show a specific external source
    Show(SourcesShowOpts),
}

#[derive(Args, Clone)]
struct SourcesValidateOpts {
    /// Path to a source file or directory (defaults to sources.d)
    #[arg(long)]
    path: Option<PathBuf>,
    /// Filter by source name, source id, or filename (repeatable, comma-separated)
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// Fail with error if any source is invalid
    #[arg(long)]
    strict: bool,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct SourcesListOpts {
    /// Path to a source file or directory (defaults to sources.d)
    #[arg(long)]
    path: Option<PathBuf>,
    /// Filter by source name, source id, or filename (repeatable, comma-separated)
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// Field selection for JSON outputs (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct SourcesShowOpts {
    /// Name, source id, filename, or path
    target: String,
    /// Path to a source directory (defaults to sources.d)
    #[arg(long)]
    path: Option<PathBuf>,
    /// Emit raw file contents without schema validation
    #[arg(long)]
    raw: bool,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct TuiOpts {
    /// Disable GitHub loops
    #[arg(long)]
    no_gh: bool,
    /// Disable Things loops
    #[arg(long)]
    no_things: bool,
    /// Waiting tag age threshold
    #[arg(long, default_value_t = 7)]
    waiting_days: i64,
    /// Include calendar follow-up checks
    #[arg(long)]
    calendar: bool,
    /// Calendar lookback window in days
    #[arg(long, default_value_t = 3)]
    calendar_lookback_days: i64,
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
}

#[derive(Args, Clone)]
struct PolicyOpts {
    /// Print policy contents
    #[arg(long)]
    show: bool,
    /// Lint policy file (JSON output with warnings)
    #[arg(long)]
    lint: bool,
    /// Explain which rules match the provided text or JSON input
    #[arg(long, value_name = "TEXT|JSON")]
    explain: Option<String>,
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct AgentHelpOpts {
    /// Emit schemas instead of capability listing
    #[arg(long)]
    schema: bool,
    /// Write schema to disk
    #[arg(long)]
    write: bool,
    /// Output path for schema
    #[arg(long)]
    out: Option<PathBuf>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct ConfigOpts {
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Args, Clone)]
struct DoctorOpts {
    /// Only include selected fields in JSON output (comma-separated)
    #[arg(long)]
    fields: Option<String>,
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum OutputMode {
    Json,
    Text,
    Tsv,
    Jsonl,
    JsonStream,
}

const API_VERSION: &str = "2026-01-25";
const SCHEMA_VERSION: &str = "2026-01-25";

struct OutputMeta<'a> {
    command: &'static str,
    dry_run: bool,
    warnings: &'a [String],
    trace_id: Option<String>,
    idempotency_key: Option<String>,
    output_last_message: Option<PathBuf>,
    fail_on_warnings: bool,
    cache: Option<serde_json::Value>,
    page: Option<PageInfo>,
    started: Instant,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    total: usize,
    limit: usize,
    cursor: Option<String>,
    next_cursor: Option<String>,
    has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor_type: Option<String>,
}

fn main() {
    let cli = Cli::parse();
    let cmd_name = command_name(&cli.command);
    let started = Instant::now();
    let trace_id = trace_id_from_command(&cli.command);
    let idempotency_key = idempotency_from_command(&cli.command);
    let output_mode = output_mode_from_command(&cli.command);
    let output_last_message = output_last_message_from_command(&cli.command);
    let output_schema = output_schema_from_command(&cli.command);
    let schema_name = schema_name_from_command(&cli.command);
    let schema_variant = schema_variant_from_command(&cli.command);
    let dry_run = dry_run_from_command(&cli.command);

    log_event(
        "info",
        "start",
        cmd_name,
        trace_id.as_deref(),
        json!({ "dryRun": dry_run }),
    );

    if let Some(path) = output_schema.as_deref() {
        let schema = if let Some(name) = schema_name.as_deref() {
            schema_for_name(name).ok_or_else(|| {
                AppError::validation_field("schema_not_found", "No schema for name.", "schema-name")
            })
        } else if let Some(variant) = schema_variant {
            schema_for_variant(&cli.command, variant).ok_or_else(|| {
                AppError::validation_field("schema_not_found", "No schema for variant.", "schema-variant")
            })
        } else {
            schema_for_command(&cli.command).ok_or_else(|| {
                AppError::validation_field("schema_not_found", "No schema for command.", "output-schema")
            })
        };
        match schema {
            Ok(schema) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).ok();
                }
                let _ = std::fs::write(path, serde_json::to_string_pretty(&schema).unwrap_or_else(|_| "{}".to_string()));
                return;
            }
            Err(err) => {
                let output = err.to_output(loopcloser::errors::ErrorMeta {
                    command: cmd_name,
                    api_version: API_VERSION,
                    schema_version: SCHEMA_VERSION,
                    trace_id: trace_id.clone(),
                    idempotency_key: idempotency_key.clone(),
                    dry_run,
                    started,
                });
                emit_error_output(&output, output_mode, output_last_message.as_deref());
                std::process::exit(err.exit_code());
            }
        }
    }

    let result = match cli.command {
        Commands::Capture(opts) => cmd_capture(opts, started),
        Commands::Apply(opts) => cmd_apply(opts, started),
        Commands::Loops(opts) => cmd_loops(opts, started),
        Commands::Brief(opts) => cmd_brief(opts, started),
        Commands::Review(opts) => cmd_review(opts, started),
        Commands::Calendar(opts) => cmd_calendar(opts, started),
        Commands::Proposals(opts) => cmd_proposals(opts, started),
        Commands::Sources(opts) => cmd_sources(opts, started),
        Commands::Schemas(opts) => cmd_schemas(opts, started),
        Commands::AgentHelp(opts) => cmd_agent_help(opts, started),
        Commands::Config(opts) => cmd_config(opts, started),
        Commands::Doctor(opts) => cmd_doctor(opts, started),
        Commands::Tui(opts) => cmd_tui(opts),
        Commands::Policy(opts) => cmd_policy(opts, started),
    };

    if let Err(err) = result {
        let output = err.to_output(loopcloser::errors::ErrorMeta {
            command: cmd_name,
            api_version: API_VERSION,
            schema_version: SCHEMA_VERSION,
            trace_id: trace_id.clone(),
            idempotency_key: idempotency_key.clone(),
            dry_run,
            started,
        });
        emit_error_output(&output, output_mode, output_last_message.as_deref());
        log_event(
            "error",
            "error",
            cmd_name,
            trace_id.as_deref(),
            json!({
                "errorCode": output.error.error_code,
                "errorType": output.error.error_type,
                "exitCode": output.error.exit_code,
                "durationMs": output.duration_ms
            }),
        );
        std::process::exit(err.exit_code());
    }
}

fn resolve_output(opts: &OutputOpts) -> OutputMode {
    if opts.json_stream {
        return OutputMode::JsonStream;
    }
    if let Some(format) = opts.format {
        return match format {
            OutputFormat::Json => OutputMode::Json,
            OutputFormat::Text => OutputMode::Text,
            OutputFormat::Tsv => OutputMode::Tsv,
            OutputFormat::Jsonl => OutputMode::Jsonl,
        };
    }
    if opts.text {
        OutputMode::Text
    } else if opts.json {
        OutputMode::Json
    } else {
        OutputMode::Json
    }
}

fn build_meta<'a>(
    command: &'static str,
    dry_run: bool,
    opts: &OutputOpts,
    warnings: &'a [String],
    idempotency_key: Option<String>,
    cache: Option<serde_json::Value>,
    page: Option<PageInfo>,
    started: Instant,
) -> OutputMeta<'a> {
    OutputMeta {
        command,
        dry_run,
        warnings,
        trace_id: opts.trace_id.clone(),
        idempotency_key,
        output_last_message: opts.output_last_message.clone(),
        fail_on_warnings: opts.fail_on_warnings,
        cache,
        page,
        started,
    }
}

fn cmd_capture(opts: CaptureOpts, started: Instant) -> AppResult<()> {
    let mode = resolve_output(&opts.output);
    let idempotency_key = opts.idempotency_key.clone();
    if let Some(key) = idempotency_key.as_deref() {
        if let Some(stored) = load_idempotency(key)? {
            let warnings = warnings_from_value(&stored);
            let result = stored.get("result").cloned().unwrap_or_else(|| json!({}));
            trace_request(
                "capture",
                opts.output.trace_id.as_deref(),
                &json!({
                    "idempotencyKey": key,
                    "cached": true,
                    "create": opts.create,
                    "apply": opts.apply,
                    "targets": opts.target.clone(),
                    "noAuto": opts.no_auto,
                    "llm": opts.llm,
                    "stdin": opts.stdin
                }),
            );
            let meta = build_meta(
                "capture",
                false,
                &opts.output,
                &warnings,
                Some(key.to_string()),
                None,
                None,
                started,
            );
            match mode {
                OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream => output_json_or_text(&meta, &result, mode),
                OutputMode::Text | OutputMode::Tsv => {
                    output_capture_from_value(&result, mode);
                    log_end(&meta);
                }
            }
            return Ok(());
        }
    }

    let policy_path = opts.policy.clone();
    let policy = Policy::load(opts.policy)?;
    let input = if opts.stdin || opts.input.is_none() {
        read_stdin().map_err(|err| AppError::Other(err.into()))?
    } else {
        opts.input.unwrap_or_default()
    };

    // Convenience: many shells don't interpret "\n" inside quotes.
    // Treat literal backslash sequences as newlines/tabs so:
    //   lc capture "Title\n- a\n- b" --create
    // behaves like a multi-line paste.
    let input = input.replace("\\n", "\n").replace("\\t", "\t");

    trace_request(
        "capture",
        opts.output.trace_id.as_deref(),
        &json!({
            "create": opts.create,
            "apply": opts.apply,
            "targets": opts.target.clone(),
            "noAuto": opts.no_auto,
            "llm": opts.llm,
            "stdin": opts.stdin,
            "policy": policy_path,
            "fields": opts.fields.clone(),
            "input": input.clone()
        }),
    );

    let proposal = capture_text(
        &input,
        &policy,
        CaptureOptions {
            allow_create: opts.create,
            auto_match: !opts.no_auto,
            targets: opts.target,
            use_llm: opts.llm,
        },
    )?;

    let saved = save_proposal(&proposal)?;
    let warnings = proposal.warnings.clone();

    if opts.apply {
        let applied = apply_proposal(
            &proposal,
            ApplyOptions {
                confirm: false,
                dry_run: false,
            },
            &policy,
        )?;
        let mut result = json!({
            "proposal": &proposal,
            "path": &saved,
            "applied": &applied
        });
        let fields = parse_fields(&opts.fields, &["proposal", "path", "applied"])?;
        if let Some(fields) = fields.as_deref() {
            result = project_value_fields(&result, fields);
        }
        let meta = build_meta(
            "capture",
            false,
            &opts.output,
            &warnings,
            idempotency_key.clone(),
            None,
            None,
            started,
        );
        match mode {
            OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream => output_json_or_text(&meta, &result, mode),
            OutputMode::Text | OutputMode::Tsv => {
                output_capture_applied(&meta, &proposal, &saved, &applied, mode);
                log_end(&meta);
            }
        }
        if let Some(key) = idempotency_key {
            let store = json!({
                "result": result,
                "warnings": warnings,
                "storedAt": loopcloser::util::now_rfc3339()
            });
            store_idempotency(&key, &store)?;
        }
    } else {
        let mut result = json!({
            "proposal": &proposal,
            "path": &saved
        });
        let fields = parse_fields(&opts.fields, &["proposal", "path", "applied"])?;
        if let Some(fields) = fields.as_deref() {
            result = project_value_fields(&result, fields);
        }
        let meta = build_meta(
            "capture",
            false,
            &opts.output,
            &warnings,
            idempotency_key.clone(),
            None,
            None,
            started,
        );
        match mode {
            OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream => output_json_or_text(&meta, &result, mode),
            OutputMode::Text | OutputMode::Tsv => {
                output_capture(&meta, &proposal, &saved, mode);
                log_end(&meta);
            }
        }
        if let Some(key) = idempotency_key {
            let store = json!({
                "result": result,
                "warnings": warnings,
                "storedAt": loopcloser::util::now_rfc3339()
            });
            store_idempotency(&key, &store)?;
        }
    }

    Ok(())
}

fn cmd_apply(opts: ApplyOpts, started: Instant) -> AppResult<()> {
    let mode = resolve_output(&opts.output);
    let idempotency_key = opts.idempotency_key.clone();
    if let Some(key) = idempotency_key.as_deref() {
        if let Some(stored) = load_idempotency(key)? {
            let warnings = warnings_from_value(&stored);
            let result = stored.get("result").cloned().unwrap_or_else(|| json!({}));
            trace_request(
                "apply",
                opts.output.trace_id.as_deref(),
                &json!({
                    "idempotencyKey": key,
                    "cached": true,
                    "proposalIds": opts.proposal_ids.clone(),
                    "confirm": opts.confirm,
                    "dryRun": opts.dry_run,
                    "continueOnError": opts.continue_on_error,
                    "policy": opts.policy.clone()
                }),
            );
            let meta = build_meta(
                "apply",
                opts.dry_run,
                &opts.output,
                &warnings,
                Some(key.to_string()),
                None,
                None,
                started,
            );
            match mode {
                OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream => output_json_or_text(&meta, &result, mode),
                OutputMode::Text | OutputMode::Tsv => {
                    output_apply_from_value(&result);
                    log_end(&meta);
                }
            }
            return Ok(());
        }
    }

    trace_request(
        "apply",
        opts.output.trace_id.as_deref(),
        &json!({
            "proposalIds": opts.proposal_ids.clone(),
            "confirm": opts.confirm,
            "dryRun": opts.dry_run,
            "continueOnError": opts.continue_on_error,
            "policy": opts.policy.clone(),
            "fields": opts.fields.clone()
        }),
    );

    let policy = Policy::load(opts.policy)?;
    let mut results = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for proposal_id in opts.proposal_ids {
        match load_proposal(&proposal_id)
            .and_then(|proposal| {
                apply_proposal(
                    &proposal,
                    ApplyOptions {
                        confirm: opts.confirm,
                        dry_run: opts.dry_run,
                    },
                    &policy,
                )
            }) {
            Ok(result) => {
                warnings.extend(result.warnings.clone());
                results.push(serde_json::json!({ "proposalId": proposal_id, "result": result }))
            }
            Err(err) => {
                if opts.continue_on_error {
                    let error = err.to_output(loopcloser::errors::ErrorMeta {
                        command: "apply",
                        api_version: API_VERSION,
                        schema_version: SCHEMA_VERSION,
                        trace_id: opts.output.trace_id.clone(),
                        idempotency_key: idempotency_key.clone(),
                        dry_run: opts.dry_run,
                        started,
                    });
                    results.push(serde_json::json!({ "proposalId": proposal_id, "error": error }));
                } else {
                    return Err(err);
                }
            }
        }
    }
    let mut output = serde_json::json!({ "results": results });
    let fields = parse_fields(&opts.fields, &["results"])?;
    if let Some(fields) = fields.as_deref() {
        output = project_value_fields(&output, fields);
    }
    let meta = build_meta(
        "apply",
        opts.dry_run,
        &opts.output,
        &warnings,
        idempotency_key.clone(),
        None,
        None,
        started,
    );
    match mode {
        OutputMode::Text | OutputMode::Tsv => {
            output_apply_text(&results);
            log_end(&meta);
        }
        OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream => output_json_or_text(&meta, &output, mode),
    }
    if let Some(key) = idempotency_key {
        let store = json!({
            "result": output,
            "warnings": warnings,
            "storedAt": loopcloser::util::now_rfc3339()
        });
        store_idempotency(&key, &store)?;
    }
    Ok(())
}

fn cmd_loops(opts: LoopsOpts, started: Instant) -> AppResult<()> {
    let mode = resolve_output(&opts.output);
    trace_request(
        "loops",
        opts.output.trace_id.as_deref(),
        &json!({
            "noGh": opts.no_gh,
            "noThings": opts.no_things,
            "waitingDays": opts.waiting_days,
            "calendar": opts.calendar,
            "calendarLookbackDays": opts.calendar_lookback_days,
            "limit": opts.limit,
            "maxItems": opts.max_items,
            "maxAgeDays": opts.max_age_days,
            "cursor": opts.cursor.clone(),
            "since": opts.since.clone(),
            "noCache": opts.no_cache,
            "cacheTtl": opts.cache_ttl,
            "order": opts.order.map(|o| format!("{:?}", o)),
            "fields": opts.fields.clone(),
            "jsonStream": opts.output.json_stream,
            "policy": opts.policy.clone()
        }),
    );
    if opts.no_cache || opts.cache_ttl.is_some() {
        set_cache_override(
            if opts.no_cache { Some(true) } else { None },
            opts.cache_ttl.map(std::time::Duration::from_secs),
        );
    }
    let policy = Policy::load(opts.policy)?;
    let (report, cache_status, loop_warnings) = build_loops(
        &policy,
        LoopsOptions {
            include_gh: !opts.no_gh,
            include_things: !opts.no_things,
            waiting_days: opts.waiting_days,
            include_calendar: opts.calendar,
            calendar_lookback_days: opts.calendar_lookback_days,
        },
    )?;

    let mut warnings = Vec::new();
    warnings.extend(loop_warnings);
    let LoopReport {
        generated_at,
        items: report_items,
        ..
    } = report;

    let mut items = report_items;
    if let Some(since) = parse_since(&opts.since)? {
        let (filtered, warn) = filter_loops_since(items, since);
        items = filtered;
        warnings.extend(warn);
    }
    if let Some(max_age_days) = opts.max_age_days {
        let (filtered, warn) = filter_loops_max_age(items, max_age_days);
        items = filtered;
        warnings.extend(warn);
    }
    let order = opts.order.unwrap_or(LoopsOrder::UpdatedAt);
    sort_loops(&mut items, order);
    if let Some(max_items) = opts.max_items {
        if items.len() > max_items {
            items.truncate(max_items);
        }
    }
    let counts = counts_from_items(&items);
    let mut cache = json!({
        "key": loops_cache_key(&items)
    });
    let mut sources = serde_json::Map::new();
    let mut github = serde_json::Map::new();
    let mut max_age_seconds: Option<u64> = None;
    let mut max_ttl_seconds: Option<u64> = None;
    let mut oldest_last_updated: Option<String> = None;
    let mut any_stale = false;

    if let Some(status) = cache_status.github_review_requests {
        if let Some(age) = status.age_seconds {
            max_age_seconds = Some(max_age_seconds.map_or(age, |current| current.max(age)));
        }
        if let Some(ttl) = status.ttl_seconds {
            max_ttl_seconds = Some(max_ttl_seconds.map_or(ttl, |current| current.max(ttl)));
        }
        if let Some(stale) = status.stale {
            any_stale = any_stale || stale;
        }
        if let Some(updated) = status.last_updated_at.as_ref() {
            oldest_last_updated = match oldest_last_updated.take() {
                Some(existing) => Some(if updated < &existing { updated.clone() } else { existing }),
                None => Some(updated.clone()),
            };
        }
        github.insert(
            "reviewRequests".to_string(),
            json!({
                "hit": status.hit,
                "ageSeconds": status.age_seconds,
                "ttlSeconds": status.ttl_seconds,
                "stale": status.stale,
                "lastUpdatedAt": status.last_updated_at
            }),
        );
    }
    if let Some(status) = cache_status.github_assigned_issues {
        if let Some(age) = status.age_seconds {
            max_age_seconds = Some(max_age_seconds.map_or(age, |current| current.max(age)));
        }
        if let Some(ttl) = status.ttl_seconds {
            max_ttl_seconds = Some(max_ttl_seconds.map_or(ttl, |current| current.max(ttl)));
        }
        if let Some(stale) = status.stale {
            any_stale = any_stale || stale;
        }
        if let Some(updated) = status.last_updated_at.as_ref() {
            oldest_last_updated = match oldest_last_updated.take() {
                Some(existing) => Some(if updated < &existing { updated.clone() } else { existing }),
                None => Some(updated.clone()),
            };
        }
        github.insert(
            "assignedIssues".to_string(),
            json!({
                "hit": status.hit,
                "ageSeconds": status.age_seconds,
                "ttlSeconds": status.ttl_seconds,
                "stale": status.stale,
                "lastUpdatedAt": status.last_updated_at
            }),
        );
    }
    if !github.is_empty() {
        sources.insert("github".to_string(), serde_json::Value::Object(github));
    }
    let has_sources = !sources.is_empty();
    if has_sources {
        cache["sources"] = serde_json::Value::Object(sources);
    }
    if let Some(age) = max_age_seconds {
        cache["ageSeconds"] = json!(age);
    }
    if let Some(ttl) = max_ttl_seconds {
        cache["ttlSeconds"] = json!(ttl);
    }
    if has_sources {
        cache["stale"] = json!(any_stale);
    }
    if let Some(updated) = oldest_last_updated {
        cache["lastUpdatedAt"] = json!(updated);
    }
    let (paged, page, page_warnings) = paginate_by_id(
        items,
        opts.limit,
        opts.cursor.clone(),
        "loops",
        loops_order_key(order),
        loop_item_id,
    )?;
    warnings.extend(page_warnings);

    let report = LoopReport {
        generated_at: generated_at.clone(),
        items: paged.clone(),
        counts: counts.clone(),
    };

    let meta = build_meta(
        "loops",
        false,
        &opts.output,
        &warnings,
        None,
        Some(cache),
        Some(page),
        started,
    );

    let fields = parse_fields(&opts.fields, &["source", "title", "url", "meta", "itemId", "item_id"])?;
    match mode {
        OutputMode::Text => {
            output_loops_text(&report);
            log_end(&meta);
        }
        OutputMode::Tsv => {
            output_loops_tsv(&report);
            log_end(&meta);
        }
        OutputMode::Json => {
            if let Some(fields) = fields.as_deref() {
                let projected: Vec<serde_json::Value> = paged
                    .iter()
                    .map(|item| project_loop_item(item, fields))
                    .collect();
                let output = json!({
                    "generated_at": generated_at,
                    "items": projected,
                    "counts": counts
                });
                output_json_or_text(&meta, &output, mode);
            } else {
                output_json_or_text(&meta, &report, mode);
            }
        }
        OutputMode::Jsonl => {
            output_jsonl_loop_items(&meta, &paged, fields.as_deref());
        }
        OutputMode::JsonStream => {
            output_json_stream_loops(&meta, &paged, fields.as_deref(), &generated_at, &counts);
        }
    }

    Ok(())
}

fn cmd_brief(opts: BriefOpts, started: Instant) -> AppResult<()> {
    let mode = resolve_output(&opts.output);
    trace_request(
        "brief",
        opts.output.trace_id.as_deref(),
        &json!({
            "calendar": opts.calendar,
            "calendarLookbackDays": opts.calendar_lookback_days,
            "noCache": opts.no_cache,
            "cacheTtl": opts.cache_ttl,
            "policy": opts.policy.clone(),
            "fields": opts.fields.clone()
        }),
    );
    if opts.no_cache || opts.cache_ttl.is_some() {
        set_cache_override(
            if opts.no_cache { Some(true) } else { None },
            opts.cache_ttl.map(std::time::Duration::from_secs),
        );
    }
    let policy = Policy::load(opts.policy)?;
    let things_brief = brief()?;
    let things_nudge = nudge()?;
    let (report, _cache_status, loop_warnings) = build_loops(
        &policy,
        LoopsOptions {
            include_gh: true,
            include_things: true,
            waiting_days: 7,
            include_calendar: opts.calendar,
            calendar_lookback_days: opts.calendar_lookback_days,
        },
    )?;

    let warnings: Vec<String> = loop_warnings;
    let meta = build_meta(
        "brief",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );

    if mode == OutputMode::Text {
        output_brief_text(&things_brief, &report, &things_nudge);
        log_end(&meta);
    } else if mode == OutputMode::Tsv {
        output_loops_tsv(&report);
        log_end(&meta);
    } else {
        let mut output = serde_json::json!({
            "thingsBrief": things_brief,
            "loops": report,
            "nudge": things_nudge
        });
        let fields = parse_fields(&opts.fields, &["thingsBrief", "loops", "nudge"])?;
        if let Some(fields) = fields.as_deref() {
            output = project_value_fields(&output, fields);
        }
        output_json_or_text(&meta, &output, mode);
    }
    Ok(())
}

fn cmd_review(opts: ReviewOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "review",
        opts.output.trace_id.as_deref(),
        &json!({
            "staleDays": opts.stale_days,
            "waitingDays": opts.waiting_days,
            "policy": opts.policy.clone(),
            "fields": opts.fields.clone(),
            "jsonStream": opts.output.json_stream
        }),
    );
    let mode = resolve_output(&opts.output);
    let policy = Policy::load(opts.policy)?;
    let report = build_review(
        &policy,
        ReviewOptions {
            stale_days: opts.stale_days,
            waiting_days: opts.waiting_days,
        },
    )?;

    let report_with_ids = report.clone();
    let mut stored = Vec::new();
    for proposal in &report.proposals {
        let path = save_proposal(proposal)?;
        stored.push(json!({"id": proposal.id, "path": path}));
    }

    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "review",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );

    if mode == OutputMode::JsonStream {
        output_json_stream_review(&meta, &report_with_ids, &stored);
        return Ok(());
    }
    if mode == OutputMode::Json || mode == OutputMode::Jsonl {
        let mut output = serde_json::json!({
            "report": report_with_ids,
            "storedProposals": stored
        });
        let fields = parse_fields(&opts.fields, &["report", "storedProposals"])?;
        if let Some(fields) = fields.as_deref() {
            output = project_value_fields(&output, fields);
        }
        output_json_or_text(&meta, &output, mode);
    } else {
        output_review_text(&report_with_ids, &stored);
        log_end(&meta);
    }

    Ok(())
}

fn cmd_calendar(opts: CalendarOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "calendar",
        opts.output.trace_id.as_deref(),
        &json!({
            "lookbackDays": opts.lookback_days,
            "dryRun": opts.dry_run,
            "fields": opts.fields.clone(),
            "jsonStream": opts.output.json_stream
        }),
    );
    let mode = resolve_output(&opts.output);
    let report = build_calendar_report(opts.lookback_days)?;
    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "calendar",
        opts.dry_run,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );
    if mode == OutputMode::JsonStream {
        output_json_stream_calendar(&meta, &report);
        return Ok(());
    }
    if mode == OutputMode::Text || mode == OutputMode::Tsv {
        output_calendar_text(&report, opts.dry_run);
        log_end(&meta);
    } else {
        let mut output = serde_json::json!({ "report": report });
        let fields = parse_fields(&opts.fields, &["report"])?;
        if let Some(fields) = fields.as_deref() {
            output = project_value_fields(&output, fields);
        }
        output_json_or_text(&meta, &output, mode);
    }
    Ok(())
}

fn cmd_proposals(opts: ProposalsOpts, started: Instant) -> AppResult<()> {
    match opts.command {
        ProposalsCommand::List(list_opts) => cmd_proposals_list(list_opts, started),
        ProposalsCommand::Show(show_opts) => cmd_proposals_show(show_opts, started),
        ProposalsCommand::Prune(prune_opts) => cmd_proposals_prune(prune_opts, started),
    }
}

fn cmd_proposals_list(opts: ProposalsListOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "proposals.list",
        opts.output.trace_id.as_deref(),
        &json!({
            "limit": opts.limit,
            "cursor": opts.cursor.clone(),
            "since": opts.since.clone(),
            "order": opts.order.map(|o| format!("{:?}", o)),
            "fields": opts.fields.clone(),
            "jsonStream": opts.output.json_stream
        }),
    );
    let mode = resolve_output(&opts.output);
    let mut summaries = list_proposal_summaries()?;
    let order = opts.order.unwrap_or(ProposalsOrder::CreatedAt);
    sort_proposals(&mut summaries, order);
    let mut warnings = Vec::new();
    if let Some(since) = parse_since(&opts.since)? {
        summaries = summaries
            .into_iter()
            .filter(|summary| match DateTime::parse_from_rfc3339(&summary.created_at) {
                Ok(value) => value >= since,
                Err(_) => {
                    warnings.push(format!(
                        "Proposal {} missing valid created_at; not filtered by --since.",
                        summary.id
                    ));
                    true
                }
            })
            .collect();
    }

    let (paged, page, page_warnings) = paginate_by_id(
        summaries,
        opts.limit,
        opts.cursor.clone(),
        "proposals.list",
        proposals_order_key(order),
        |item| item.id.clone(),
    )?;
    warnings.extend(page_warnings);
    let total = page.total;

    let meta = build_meta(
        "proposals.list",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        Some(page),
        started,
    );

    let fields = parse_fields(
        &opts.fields,
        &["id", "kind", "created_at", "summary", "path", "deep_link"],
    )?;
    match mode {
        OutputMode::Text => {
            output_proposals_list_text(&paged);
            log_end(&meta);
        }
        OutputMode::Tsv => {
            output_proposals_list_tsv(&paged);
            log_end(&meta);
        }
        OutputMode::Json => {
            if let Some(fields) = fields.as_deref() {
                let projected: Vec<serde_json::Value> = paged
                    .iter()
                    .map(|item| project_proposal_summary(item, fields))
                    .collect();
                output_json_or_text(&meta, &projected, mode);
            } else {
                output_json_or_text(&meta, &paged, mode);
            }
        }
        OutputMode::Jsonl => {
            output_jsonl_proposal_summaries(&meta, &paged, fields.as_deref());
        }
        OutputMode::JsonStream => {
            output_json_stream_proposals(&meta, &paged, fields.as_deref(), total);
        }
    }
    Ok(())
}

fn cmd_proposals_show(opts: ProposalsShowOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "proposals.show",
        opts.output.trace_id.as_deref(),
        &json!({
            "proposalId": opts.proposal_id.clone()
        }),
    );
    let proposal = load_proposal(&opts.proposal_id)?;
    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "proposals.show",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );
    output_json_or_text(&meta, &proposal, resolve_output(&opts.output));
    Ok(())
}

fn cmd_proposals_prune(opts: ProposalsPruneOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "proposals.prune",
        opts.output.trace_id.as_deref(),
        &json!({
            "keepDays": opts.keep_days,
            "keepLast": opts.keep_last,
            "dryRun": opts.dry_run
        }),
    );
    let result = prune_proposals(Some(opts.keep_days), Some(opts.keep_last), opts.dry_run)?;
    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "proposals.prune",
        opts.dry_run,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );
    if resolve_output(&opts.output) == OutputMode::Text || resolve_output(&opts.output) == OutputMode::Tsv {
        output_proposals_prune_text(&result);
        log_end(&meta);
    } else {
        output_json_or_text(&meta, &result, resolve_output(&opts.output));
    }
    Ok(())
}

fn cmd_schemas(opts: SchemasOpts, started: Instant) -> AppResult<()> {
    trace_request("schemas", opts.output.trace_id.as_deref(), &json!({}));
    let mut names = schema_names();
    if schema_for_name("external-source").is_none() {
        names.push("external-source".to_string());
    }
    names.sort();
    let output = json!({ "schemas": names });
    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "schemas",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );
    let mode = resolve_output(&opts.output);
    if mode == OutputMode::Text || mode == OutputMode::Tsv {
        if let Some(list) = output.get("schemas").and_then(|v| v.as_array()) {
            for item in list {
                if let Some(name) = item.as_str() {
                    println!("{}", name);
                }
            }
        }
        log_end(&meta);
    } else {
        output_json_or_text(&meta, &output, mode);
    }
    Ok(())
}

fn cmd_sources(opts: SourcesOpts, started: Instant) -> AppResult<()> {
    match opts.command {
        SourcesCommand::Validate(v) => cmd_sources_validate(v, started),
        SourcesCommand::List(v) => cmd_sources_list(v, started),
        SourcesCommand::Show(v) => cmd_sources_show(v, started),
    }
}

fn cmd_sources_validate(opts: SourcesValidateOpts, started: Instant) -> AppResult<()> {
    let mode = resolve_output(&opts.output);
    trace_request(
        "sources.validate",
        opts.output.trace_id.as_deref(),
        &json!({
            "path": opts.path.clone(),
            "only": opts.only.clone(),
            "strict": opts.strict,
            "jsonStream": opts.output.json_stream
        }),
    );
    let only = if opts.only.is_empty() { None } else { Some(opts.only.clone()) };
    let (root, results) = validate_sources(opts.path.clone(), only)?;
    let invalid = results.iter().filter(|item| !item.ok).count();
    let error_count: usize = results.iter().map(|item| item.errors.len()).sum();
    let warning_count: usize = results.iter().map(|item| item.warnings.len()).sum();
    let total = results.len();
    let valid = total.saturating_sub(invalid);
    let summary = json!({
        "ok": invalid == 0,
        "total": total,
        "valid": valid,
        "invalid": invalid,
        "errors": error_count,
        "warnings": warning_count
    });

    let mut warnings = Vec::new();
    for result in &results {
        for warning in &result.warnings {
            warnings.push(format!("{}: {}", result.path.display(), warning));
        }
    }
    let meta = build_meta(
        "sources.validate",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );

    match mode {
        OutputMode::Text => {
            println!("Sources root: {}", root.display());
            println!(
                "Summary: ok={} total={} valid={} invalid={} errors={} warnings={}",
                invalid == 0,
                total,
                valid,
                invalid,
                error_count,
                warning_count
            );
            if results.is_empty() {
                println!("No sources found.");
            } else {
                for result in &results {
                    let status = if result.ok { "ok" } else { "invalid" };
                    let name = result.name.as_deref().unwrap_or("-");
                    println!("- {} [{}] name={}", result.path.display(), status, name);
                    if !result.errors.is_empty() {
                        println!("  errors:");
                        for err in &result.errors {
                            println!("    - {}", err);
                        }
                    }
                    if !result.warnings.is_empty() {
                        println!("  warnings:");
                        for warning in &result.warnings {
                            println!("    - {}", warning);
                        }
                    }
                }
            }
            log_end(&meta);
        }
        OutputMode::Tsv => {
            println!("path\tname\tok\terrors\twarnings");
            for result in &results {
                let name = result.name.as_deref().unwrap_or("");
                let errors = result
                    .errors
                    .join(" | ")
                    .replace('\t', " ")
                    .replace('\n', " ")
                    .replace('\r', " ");
                let warnings = result
                    .warnings
                    .join(" | ")
                    .replace('\t', " ")
                    .replace('\n', " ")
                    .replace('\r', " ");
                let path = result
                    .path
                    .display()
                    .to_string()
                    .replace('\t', " ")
                    .replace('\n', " ")
                    .replace('\r', " ");
                let name = name.replace('\t', " ").replace('\n', " ").replace('\r', " ");
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    path,
                    name,
                    result.ok,
                    errors,
                    warnings
                );
            }
            log_end(&meta);
        }
        OutputMode::Json => {
            let output = json!({
                "root": root,
                "results": results,
                "summary": summary
            });
            output_json_or_text(&meta, &output, mode);
        }
        OutputMode::Jsonl => {
            output_jsonl_values(&meta, &results);
        }
        OutputMode::JsonStream => {
            output_json_stream_sources(
                &meta,
                &results,
                &summary,
                "source",
                |item| Some(item.path.to_string_lossy().to_string()),
            );
        }
    }

    if opts.strict && invalid > 0 {
        std::process::exit(2);
    }
    Ok(())
}

fn cmd_sources_list(opts: SourcesListOpts, started: Instant) -> AppResult<()> {
    let mode = resolve_output(&opts.output);
    trace_request(
        "sources.list",
        opts.output.trace_id.as_deref(),
        &json!({
            "path": opts.path.clone(),
            "only": opts.only.clone(),
            "fields": opts.fields.clone(),
            "jsonStream": opts.output.json_stream
        }),
    );
    let only = if opts.only.is_empty() { None } else { Some(opts.only.clone()) };
    let (root, results) = list_sources(opts.path.clone(), only)?;
    let invalid = results.iter().filter(|item| !item.ok).count();
    let error_count: usize = results.iter().map(|item| item.errors.len()).sum();
    let warning_count: usize = results.iter().map(|item| item.warnings.len()).sum();
    let enabled = results.iter().filter(|item| item.enabled).count();
    let disabled = results.len().saturating_sub(enabled);
    let summary = json!({
        "ok": invalid == 0,
        "total": results.len(),
        "enabled": enabled,
        "disabled": disabled,
        "invalid": invalid,
        "errors": error_count,
        "warnings": warning_count
    });

    let mut warnings = Vec::new();
    for result in &results {
        for warning in &result.warnings {
            warnings.push(format!("{}: {}", result.path.display(), warning));
        }
    }
    let meta = build_meta(
        "sources.list",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );

    let mut fields = if matches!(mode, OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream) {
        parse_fields(
            &opts.fields,
            &[
                "path",
                "name",
                "source",
                "enabled",
                "hasCommand",
                "hasItems",
                "itemsCount",
                "ok",
                "errors",
                "warnings",
                "has_command",
                "has_items",
                "items_count",
            ],
        )?
    } else {
        None
    };
    if let Some(fields) = fields.as_deref_mut() {
        normalize_source_list_fields(fields);
    }

    match mode {
        OutputMode::Text => {
            println!("Sources root: {}", root.display());
            println!(
                "Summary: ok={} total={} enabled={} disabled={} invalid={} errors={} warnings={}",
                invalid == 0,
                results.len(),
                enabled,
                disabled,
                invalid,
                error_count,
                warning_count
            );
            if results.is_empty() {
                println!("No sources found.");
            } else {
                for result in &results {
                    let status = if result.ok { "ok" } else { "invalid" };
                    let name = result.name.as_deref().unwrap_or("-");
                    let source = result.source.as_deref().unwrap_or("-");
                    println!(
                        "- {} [{}] enabled={} name={} source={}",
                        result.path.display(),
                        status,
                        result.enabled,
                        name,
                        source
                    );
                    if !result.errors.is_empty() {
                        println!("  errors:");
                        for err in &result.errors {
                            println!("    - {}", err);
                        }
                    }
                    if !result.warnings.is_empty() {
                        println!("  warnings:");
                        for warning in &result.warnings {
                            println!("    - {}", warning);
                        }
                    }
                }
            }
            log_end(&meta);
        }
        OutputMode::Tsv => {
            println!("path\tname\tsource\tenabled\tok\thas_command\thas_items\titems_count\terrors\twarnings");
            for result in &results {
                let name = result.name.as_deref().unwrap_or("");
                let source = result.source.as_deref().unwrap_or("");
                let errors = result.errors.join(" | ").replace('\t', " ").replace('\n', " ").replace('\r', " ");
                let warnings = result.warnings.join(" | ").replace('\t', " ").replace('\n', " ").replace('\r', " ");
                let path = result.path.display().to_string().replace('\t', " ").replace('\n', " ").replace('\r', " ");
                let name = name.replace('\t', " ").replace('\n', " ").replace('\r', " ");
                let source = source.replace('\t', " ").replace('\n', " ").replace('\r', " ");
                let items_count = result.items_count.map(|count| count.to_string()).unwrap_or_default();
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    path,
                    name,
                    source,
                    result.enabled,
                    result.ok,
                    result.has_command,
                    result.has_items,
                    items_count,
                    errors,
                    warnings
                );
            }
            log_end(&meta);
        }
        OutputMode::Json => {
            if let Some(fields) = fields.as_deref() {
                let projected: Vec<serde_json::Value> = results
                    .iter()
                    .map(|item| {
                        let value = serde_json::to_value(item).unwrap_or_else(|_| json!(null));
                        project_value_fields(&value, fields)
                    })
                    .collect();
                let output = json!({
                    "root": root,
                    "results": projected,
                    "summary": summary
                });
                output_json_or_text(&meta, &output, mode);
            } else {
                let output = json!({
                    "root": root,
                    "results": results,
                    "summary": summary
                });
                output_json_or_text(&meta, &output, mode);
            }
        }
        OutputMode::Jsonl => {
            if let Some(fields) = fields.as_deref() {
                let projected: Vec<serde_json::Value> = results
                    .iter()
                    .map(|item| {
                        let value = serde_json::to_value(item).unwrap_or_else(|_| json!(null));
                        project_value_fields(&value, fields)
                    })
                    .collect();
                output_jsonl_values(&meta, &projected);
            } else {
                output_jsonl_values(&meta, &results);
            }
        }
        OutputMode::JsonStream => {
            if let Some(fields) = fields.as_deref() {
                let projected: Vec<serde_json::Value> = results
                    .iter()
                    .map(|item| {
                        let value = serde_json::to_value(item).unwrap_or_else(|_| json!(null));
                        project_value_fields(&value, fields)
                    })
                    .collect();
                output_json_stream_sources(
                    &meta,
                    &projected,
                    &summary,
                    "source",
                    |item| item.get("path").and_then(|val| val.as_str()).map(|val| val.to_string()),
                );
            } else {
                output_json_stream_sources(
                    &meta,
                    &results,
                    &summary,
                    "source",
                    |item| Some(item.path.to_string_lossy().to_string()),
                );
            }
        }
    }
    Ok(())
}

fn cmd_sources_show(opts: SourcesShowOpts, started: Instant) -> AppResult<()> {
    let mode = resolve_output(&opts.output);
    trace_request(
        "sources.show",
        opts.output.trace_id.as_deref(),
        &json!({
            "target": opts.target.clone(),
            "path": opts.path.clone(),
            "raw": opts.raw,
            "jsonStream": opts.output.json_stream
        }),
    );
    let details = show_source(&opts.target, opts.path.clone(), opts.raw)?;
    let mut warnings = Vec::new();
    for warning in &details.warnings {
        warnings.push(warning.clone());
    }
    let meta = build_meta(
        "sources.show",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );

    match mode {
        OutputMode::Text => {
            if opts.raw {
                match &details.raw {
                    serde_json::Value::String(raw) => println!("{}", raw),
                    value => println!("{}", serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string())),
                }
                log_end(&meta);
                return Ok(());
            }
            println!("Source: {}", details.path.display());
            if let Some(name) = details.name.as_deref() {
                println!("Name: {}", name);
            }
            if let Some(source) = details.source.as_deref() {
                println!("Source ID: {}", source);
            }
            println!("Enabled: {}", details.enabled);
            if let Some(command) = details.command.as_deref() {
                println!("Command: {}", command);
            }
            if let Some(items) = details.items.as_ref() {
                println!("Items: {}", items.len());
            }
            if !details.errors.is_empty() {
                println!("Errors:");
                for err in &details.errors {
                    println!("- {}", err);
                }
            }
            if !details.warnings.is_empty() {
                println!("Warnings:");
                for warning in &details.warnings {
                    println!("- {}", warning);
                }
            }
            log_end(&meta);
        }
        OutputMode::Tsv => {
            println!("path\tname\tsource\tenabled\tok\terrors\twarnings");
            let name = details.name.as_deref().unwrap_or("");
            let source = details.source.as_deref().unwrap_or("");
            let errors = details.errors.join(" | ").replace('\t', " ").replace('\n', " ").replace('\r', " ");
            let warnings = details.warnings.join(" | ").replace('\t', " ").replace('\n', " ").replace('\r', " ");
            let path = details.path.display().to_string().replace('\t', " ").replace('\n', " ").replace('\r', " ");
            let name = name.replace('\t', " ").replace('\n', " ").replace('\r', " ");
            let source = source.replace('\t', " ").replace('\n', " ").replace('\r', " ");
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                path,
                name,
                source,
                details.enabled,
                details.ok,
                errors,
                warnings
            );
            log_end(&meta);
        }
        OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream => {
            output_json_or_text(&meta, &details, mode);
        }
    }
    Ok(())
}

fn cmd_tui(opts: TuiOpts) -> AppResult<()> {
    let policy = Policy::load(opts.policy)?;
    run_tui(
        &policy,
        TuiOptions {
            include_gh: !opts.no_gh,
            include_things: !opts.no_things,
            waiting_days: opts.waiting_days,
            include_calendar: opts.calendar,
            calendar_lookback_days: opts.calendar_lookback_days,
        },
    )
}

fn cmd_policy(opts: PolicyOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "policy",
        opts.output.trace_id.as_deref(),
        &json!({
            "show": opts.show,
            "lint": opts.lint,
            "explain": opts.explain.clone(),
            "policy": opts.policy.clone()
        }),
    );
    let policy = Policy::load(opts.policy)?;
    let path = policy.path.clone();
    let mode = resolve_output(&opts.output);

    if opts.lint {
        let warnings = lint_policy(&policy);
        let meta = build_meta(
            "policy",
            false,
            &opts.output,
            &warnings,
            None,
            None,
            None,
            started,
        );
        if mode == OutputMode::Json || mode == OutputMode::Jsonl || mode == OutputMode::JsonStream {
            let output = json!({
                "path": path,
                "ok": warnings.is_empty(),
                "warnings": warnings.clone()
            });
            output_json_or_text(&meta, &output, mode);
        } else {
            println!("policy: {}", path.display());
            if warnings.is_empty() {
                println!("lint: ok");
            } else {
                println!("lint warnings:");
                for warning in &warnings {
                    println!("- {}", warning);
                }
            }
            log_end(&meta);
        }
        return Ok(());
    }

    if let Some(raw_input) = opts.explain.clone() {
        let raw = if raw_input.trim() == "-" {
            read_stdin().map_err(|err| AppError::Other(err.into()))?
        } else {
            raw_input
        };
        let input = parse_policy_explain_input(&raw)?;
        let matches = policy.explain_capture_rules(&input.text, input.title.as_deref());
        let output = json!({
            "path": path,
            "input": {
                "text": input.text,
                "title": input.title
            },
            "matches": matches
        });
        let warnings: Vec<String> = Vec::new();
        let meta = build_meta(
            "policy",
            false,
            &opts.output,
            &warnings,
            None,
            None,
            None,
            started,
        );
        if mode == OutputMode::Json || mode == OutputMode::Jsonl || mode == OutputMode::JsonStream {
            output_json_or_text(&meta, &output, mode);
        } else {
            println!("policy: {}", path.display());
            println!("matches: {}", output.get("matches").and_then(|v| v.as_array()).map(|v| v.len()).unwrap_or(0));
            if let Some(list) = output.get("matches").and_then(|v| v.as_array()) {
                for item in list {
                    let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("rule");
                    let tags = item
                        .get("addTags")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    let matched_on = item
                        .get("matchedOn")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    println!("- {} ({}) [{}]", name, matched_on, tags);
                }
            }
            log_end(&meta);
        }
        return Ok(());
    }

    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "policy",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );
    if mode == OutputMode::Json || mode == OutputMode::Jsonl || mode == OutputMode::JsonStream {
        let mut output = serde_json::json!({"path": path});
        if opts.show {
            let contents = std::fs::read_to_string(&path)?;
            output["contents"] = serde_json::Value::String(contents);
        }
        output_json_or_text(&meta, &output, mode);
    } else {
        println!("policy: {}", path.display());
        if opts.show {
            let contents = std::fs::read_to_string(&path)?;
            println!("\n{}", contents);
        }
        log_end(&meta);
    }
    Ok(())
}

fn cmd_agent_help(opts: AgentHelpOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "agent-help",
        opts.output.trace_id.as_deref(),
        &json!({
            "schema": opts.schema,
            "write": opts.write,
            "out": opts.out.clone()
        }),
    );
    let payload = if opts.schema {
        agent_help_schema()
    } else {
        agent_help_payload()
    };
    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "agent-help",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );
    if opts.schema && opts.write {
        let path = if let Some(out) = opts.out {
            out
        } else {
            default_schema_path()?
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(&payload)?)?;
        let latest = write_schema_latest(&payload).ok();
        if resolve_output(&opts.output) == OutputMode::Text {
            println!("schema: {}", path.display());
            if let Some(latest) = latest.as_ref() {
                println!("latest: {}", latest.display());
            }
            log_end(&meta);
        } else {
            let output = json!({
                "path": path,
                "latestPath": latest,
                "schema": payload
            });
            output_json_or_text(&meta, &output, resolve_output(&opts.output));
        }
        return Ok(());
    }

    if resolve_output(&opts.output) == OutputMode::Text {
        println!("{}", serde_json::to_string_pretty(&payload)?);
        log_end(&meta);
    } else {
        output_json_or_text(&meta, &payload, resolve_output(&opts.output));
    }
    Ok(())
}

fn cmd_doctor(opts: DoctorOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "doctor",
        opts.output.trace_id.as_deref(),
        &json!({ "fields": opts.fields.clone(), "jsonStream": opts.output.json_stream }),
    );
    let policy = policy_path().ok();
    let proposals = list_proposal_summaries().unwrap_or_default();
    let things_cmd = std::env::var("LC_THINGS_CLI").unwrap_or_else(|_| "things-agent-cli".to_string());
    let gh = command_info("gh", &["--version"]);
    let things = command_info(&things_cmd, &["--version"]);
    let claude = command_info("claude", &["--version"]);
    let codex = command_info("codex", &["--version"]);

    let mut output = json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "dataDir": data_dir().ok(),
        "policyPath": policy,
        "proposalsCount": proposals.len(),
        "llmProvider": provider_hint(),
        "env": {
            "LC_THINGS_CLI": std::env::var("LC_THINGS_CLI").ok(),
            "LC_LLM_PROVIDER": std::env::var("LC_LLM_PROVIDER").ok(),
            "LC_LLM_CMD": std::env::var("LC_LLM_CMD").ok(),
            "LC_CALENDAR_CMD": std::env::var("LC_CALENDAR_CMD").ok(),
            "LC_GH_CACHE_TTL_SECONDS": std::env::var("LC_GH_CACHE_TTL_SECONDS").ok(),
            "LC_GH_NO_CACHE": std::env::var("LC_GH_NO_CACHE").ok(),
            "LC_LOG_FORMAT": std::env::var("LC_LOG_FORMAT").ok(),
            "LC_TRACE_DIR": std::env::var("LC_TRACE_DIR").ok()
        },
        "dependencies": {
            "gh": gh,
            "things": things,
            "claude": claude,
            "codex": codex
        }
    });

    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "doctor",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );

    let fields = parse_fields(
        &opts.fields,
        &[
            "ok",
            "version",
            "dataDir",
            "policyPath",
            "proposalsCount",
            "llmProvider",
            "env",
            "dependencies",
        ],
    )?;
    if let Some(fields) = fields.as_deref() {
        output = project_value_fields(&output, fields);
    }

    let mode = resolve_output(&opts.output);
    if mode == OutputMode::JsonStream {
        output_json_stream_doctor(&meta, &output);
        return Ok(());
    }
    if mode == OutputMode::Jsonl {
        let mut items = Vec::new();
        items.push(json!({
            "type": "summary",
            "version": output.get("version"),
            "dataDir": output.get("dataDir"),
            "policyPath": output.get("policyPath"),
            "proposalsCount": output.get("proposalsCount"),
            "llmProvider": output.get("llmProvider")
        }));
        if let Some(deps) = output.get("dependencies").and_then(|v| v.as_object()) {
            for (name, value) in deps {
                items.push(json!({
                    "type": "dependency",
                    "name": name,
                    "available": value.get("available"),
                    "version": value.get("version"),
                    "command": value.get("command")
                }));
            }
        }
        output_jsonl_values(&meta, &items);
        return Ok(());
    }
    if mode == OutputMode::Text || mode == OutputMode::Tsv {
        output_doctor_text(&output);
        log_end(&meta);
    } else {
        output_json_or_text(&meta, &output, resolve_output(&opts.output));
    }
    Ok(())
}

fn cmd_config(opts: ConfigOpts, started: Instant) -> AppResult<()> {
    trace_request(
        "config",
        opts.output.trace_id.as_deref(),
        &json!({ "fields": opts.fields.clone() }),
    );
    let things_cmd = std::env::var("LC_THINGS_CLI").unwrap_or_else(|_| "things-agent-cli".to_string());
    let output = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "apiVersion": API_VERSION,
        "schemaVersion": SCHEMA_VERSION,
        "dataDir": data_dir().ok(),
        "policyPath": policy_path().ok(),
        "llmProvider": provider_hint(),
        "thingsCli": things_cmd,
        "defaults": {
            "output": "json",
            "safeWrites": true,
            "ghCacheTtlSeconds": 300
        },
        "env": {
            "LC_THINGS_CLI": std::env::var("LC_THINGS_CLI").ok(),
            "LC_LLM_PROVIDER": std::env::var("LC_LLM_PROVIDER").ok(),
            "LC_LLM_CMD": std::env::var("LC_LLM_CMD").ok(),
            "LC_CALENDAR_CMD": std::env::var("LC_CALENDAR_CMD").ok(),
            "LC_GH_CACHE_TTL_SECONDS": std::env::var("LC_GH_CACHE_TTL_SECONDS").ok(),
            "LC_GH_NO_CACHE": std::env::var("LC_GH_NO_CACHE").ok(),
            "LC_LOG_FORMAT": std::env::var("LC_LOG_FORMAT").ok(),
            "LC_TRACE_DIR": std::env::var("LC_TRACE_DIR").ok()
        }
    });

    let warnings: Vec<String> = Vec::new();
    let meta = build_meta(
        "config",
        false,
        &opts.output,
        &warnings,
        None,
        None,
        None,
        started,
    );

    if resolve_output(&opts.output) == OutputMode::Text || resolve_output(&opts.output) == OutputMode::Tsv {
        println!("LoopCloser config");
        if let Some(dir) = output.get("dataDir") {
            println!("dataDir: {}", dir);
        }
        if let Some(policy) = output.get("policyPath") {
            println!("policyPath: {}", policy);
        }
        if let Some(provider) = output.get("llmProvider").and_then(|v| v.as_str()) {
            println!("llmProvider: {}", provider);
        }
        log_end(&meta);
    } else {
        let mut projected = output;
        let fields = parse_fields(
            &opts.fields,
            &[
                "version",
                "apiVersion",
                "schemaVersion",
                "dataDir",
                "policyPath",
                "llmProvider",
                "thingsCli",
                "defaults",
                "env",
            ],
        )?;
        if let Some(fields) = fields.as_deref() {
            projected = project_value_fields(&projected, fields);
        }
        output_json_or_text(&meta, &projected, resolve_output(&opts.output));
    }
    Ok(())
}

fn output_json_or_text<T: serde::Serialize>(meta: &OutputMeta, value: &T, mode: OutputMode) {
    let (envelope, duration_ms) = build_envelope(meta, value);
    match mode {
        OutputMode::Json => {
            println!("{}", serde_json::to_string_pretty(&envelope).unwrap_or_else(|_| "{}".to_string()))
        }
        OutputMode::Jsonl | OutputMode::JsonStream => {
            println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()))
        }
        OutputMode::Text | OutputMode::Tsv => {
            println!("{}", serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string()))
        }
    }
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if matches!(mode, OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream) {
        if let Some(path) = meta.output_last_message.as_deref() {
            let _ = write_output_last_message(path, &envelope);
        }
        trace_response(meta.command, meta.trace_id.as_deref(), &envelope);
    }
    maybe_exit_on_warnings(meta);
}

fn build_envelope<T: serde::Serialize>(meta: &OutputMeta, value: &T) -> (serde_json::Value, u64) {
    let generated_at = loopcloser::util::now_rfc3339();
    let timezone = loopcloser::util::timezone_offset();
    let duration_ms = meta.started.elapsed().as_millis() as u64;
    let result = serde_json::to_value(value).unwrap_or_else(|_| json!(null));
    let mut envelope = json!({
        "command": meta.command,
        "apiVersion": API_VERSION,
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": generated_at,
        "timezone": timezone,
        "durationMs": duration_ms,
        "traceId": meta.trace_id.as_deref(),
        "idempotencyKey": meta.idempotency_key.as_deref(),
        "dryRun": meta.dry_run,
        "warnings": meta.warnings,
        "result": result
    });
    if let Some(cache) = &meta.cache {
        envelope["cache"] = cache.clone();
    }
    if let Some(page) = &meta.page {
        if let Ok(value) = serde_json::to_value(page) {
            envelope["page"] = value;
        }
    }
    (envelope, duration_ms)
}

fn output_jsonl_values<T: serde::Serialize>(meta: &OutputMeta, items: &[T]) {
    let generated_at = loopcloser::util::now_rfc3339();
    let timezone = loopcloser::util::timezone_offset();
    let duration_ms = meta.started.elapsed().as_millis() as u64;
    let mut last_envelope: Option<serde_json::Value> = None;
    for item in items {
        let result = serde_json::to_value(item).unwrap_or_else(|_| json!(null));
        let mut envelope = json!({
            "command": meta.command,
            "apiVersion": API_VERSION,
            "schemaVersion": SCHEMA_VERSION,
            "generatedAt": generated_at,
            "timezone": timezone,
            "durationMs": duration_ms,
            "traceId": meta.trace_id.as_deref(),
            "idempotencyKey": meta.idempotency_key.as_deref(),
            "dryRun": meta.dry_run,
            "warnings": meta.warnings,
            "result": result
        });
        if let Some(cache) = &meta.cache {
            envelope["cache"] = cache.clone();
        }
        if let Some(page) = &meta.page {
            if let Ok(value) = serde_json::to_value(page) {
                envelope["page"] = value;
            }
        }
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
        last_envelope = Some(envelope);
    }
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(envelope) = last_envelope {
        if let Some(path) = meta.output_last_message.as_deref() {
            let _ = write_output_last_message(path, &envelope);
        }
        trace_response(meta.command, meta.trace_id.as_deref(), &envelope);
    }
    maybe_exit_on_warnings(meta);
}

fn log_end(meta: &OutputMeta) {
    let duration_ms = meta.started.elapsed().as_millis() as u64;
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    maybe_exit_on_warnings(meta);
}

fn warnings_from_value(value: &serde_json::Value) -> Vec<String> {
    value
        .get("warnings")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(|s| s.to_string()))
                .collect::<Vec<String>>()
        })
        .unwrap_or_default()
}

fn output_capture_from_value(value: &serde_json::Value, mode: OutputMode) {
    let proposal_val = value.get("proposal");
    let path_val = value.get("path").and_then(|v| v.as_str()).map(PathBuf::from);
    if let (Some(proposal_val), Some(path)) = (proposal_val, path_val) {
        if let Ok(proposal) = serde_json::from_value::<Proposal>(proposal_val.clone()) {
            if let Some(applied_val) = value.get("applied") {
                if let Ok(applied) = serde_json::from_value::<ApplyResult>(applied_val.clone()) {
                    if mode == OutputMode::Text || mode == OutputMode::Tsv {
                        println!(
                            "proposal: {}\nsummary: {}\npath: {}\napplied: {}",
                            proposal.id,
                            proposal.summary,
                            path.display(),
                            serde_json::to_string_pretty(&applied).unwrap_or_else(|_| "{}".to_string())
                        );
                        return;
                    }
                    return;
                }
            }
            if mode == OutputMode::Text || mode == OutputMode::Tsv {
                println!(
                    "proposal: {}\nsummary: {}\npath: {}",
                    proposal.id,
                    proposal.summary,
                    path.display()
                );
                return;
            }
            return;
        }
    }
    println!("{}", serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string()));
}

fn output_apply_from_value(value: &serde_json::Value) {
    if let Some(results) = value.get("results").and_then(|v| v.as_array()) {
        output_apply_text(results);
    } else {
        println!("{}", serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string()));
    }
}

#[derive(Debug, Clone)]
struct FieldSpec {
    alias: String,
    path: Vec<String>,
}

fn project_value_fields(value: &serde_json::Value, fields: &[FieldSpec]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for spec in fields {
        if let Some(val) = extract_path_value(value, &spec.path) {
            map.insert(spec.alias.clone(), val);
        }
    }
    serde_json::Value::Object(map)
}

fn extract_path_value(value: &serde_json::Value, path: &[String]) -> Option<serde_json::Value> {
    if path.is_empty() {
        return Some(value.clone());
    }
    match value {
        serde_json::Value::Object(map) => {
            let head = map.get(&path[0])?;
            extract_path_value(head, &path[1..])
        }
        serde_json::Value::Array(items) => {
            if path.is_empty() {
                return Some(serde_json::Value::Array(items.clone()));
            }
            let mut out = Vec::new();
            for item in items {
                if let Some(val) = extract_path_value(item, path) {
                    out.push(val);
                }
            }
            Some(serde_json::Value::Array(out))
        }
        _ => None,
    }
}

fn parse_fields(
    fields: &Option<String>,
    allowed: &[&str],
) -> AppResult<Option<Vec<FieldSpec>>> {
    let raw = match fields {
        Some(value) if !value.trim().is_empty() => value,
        _ => return Ok(None),
    };
    let allowed_set: HashSet<&str> = allowed.iter().copied().collect();
    let mut parsed = Vec::new();
    for part in raw.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        let (alias_opt, path_raw) = if let Some((left, right)) = token.split_once(':') {
            (Some(left.trim()), right.trim())
        } else if let Some((left, right)) = token.split_once('=') {
            (Some(left.trim()), right.trim())
        } else {
            (None, token)
        };
        if path_raw.is_empty() {
            return Err(AppError::validation_field(
                "invalid_field",
                "Field path cannot be empty.",
                "fields",
            ));
        }
        let path_parts: Vec<String> = path_raw
            .split('.')
            .filter(|part| !part.trim().is_empty())
            .map(|part| part.trim().to_string())
            .collect();
        if path_parts.is_empty() {
            continue;
        }
        let root = path_parts[0].as_str();
        if !allowed_set.contains(root) {
            return Err(AppError::validation_field(
                "invalid_field",
                &format!("Unsupported field: {}", root),
                "fields",
            ));
        }
        let alias = if let Some(alias) = alias_opt {
            if alias.is_empty() {
                return Err(AppError::validation_field(
                    "invalid_field",
                    "Alias cannot be empty.",
                    "fields",
                ));
            }
            alias.to_string()
        } else if path_parts.len() == 1 {
            path_parts[0].clone()
        } else {
            path_parts.join(".")
        };
        parsed.push(FieldSpec {
            alias,
            path: path_parts,
        });
    }
    if parsed.is_empty() {
        return Ok(None);
    }
    Ok(Some(parsed))
}

fn normalize_source_list_fields(fields: &mut [FieldSpec]) {
    for spec in fields {
        if let Some(root) = spec.path.get_mut(0) {
            let replacement = match root.as_str() {
                "has_command" => Some("hasCommand"),
                "has_items" => Some("hasItems"),
                "items_count" => Some("itemsCount"),
                _ => None,
            };
            if let Some(replacement) = replacement {
                *root = replacement.to_string();
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct PolicyExplainInput {
    text: Option<String>,
    title: Option<String>,
}

struct PolicyExplainInputNormalized {
    text: String,
    title: Option<String>,
}

fn parse_policy_explain_input(raw: &str) -> AppResult<PolicyExplainInputNormalized> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        let input: PolicyExplainInput = serde_json::from_str(trimmed).map_err(|err| {
            AppError::validation("policy_explain", &format!("Invalid JSON: {err}"))
        })?;
        let text = input.text.unwrap_or_default();
        return Ok(PolicyExplainInputNormalized {
            text,
            title: input.title,
        });
    }
    Ok(PolicyExplainInputNormalized {
        text: trimmed.to_string(),
        title: None,
    })
}

fn sort_loops(items: &mut Vec<LoopItem>, order: LoopsOrder) {
    match order {
        LoopsOrder::UpdatedAt => {
            items.sort_by(|a, b| {
                let a_ts = loop_item_timestamp(a);
                let b_ts = loop_item_timestamp(b);
                b_ts.cmp(&a_ts)
                    .then_with(|| a.source.cmp(&b.source))
                    .then_with(|| a.title.cmp(&b.title))
            });
        }
        LoopsOrder::Source => {
            items.sort_by(|a, b| {
                a.source
                    .cmp(&b.source)
                    .then_with(|| a.title.cmp(&b.title))
                    .then_with(|| a.url.cmp(&b.url))
            });
        }
        LoopsOrder::Title => {
            items.sort_by(|a, b| {
                a.title
                    .cmp(&b.title)
                    .then_with(|| a.source.cmp(&b.source))
                    .then_with(|| a.url.cmp(&b.url))
            });
        }
    }
}

fn loops_order_key(order: LoopsOrder) -> &'static str {
    match order {
        LoopsOrder::UpdatedAt => "updatedAt",
        LoopsOrder::Source => "source",
        LoopsOrder::Title => "title",
    }
}

fn sort_proposals(items: &mut Vec<ProposalSummary>, order: ProposalsOrder) {
    match order {
        ProposalsOrder::CreatedAt => {
            items.sort_by(|a, b| {
                let a_ts = DateTime::parse_from_rfc3339(&a.created_at).ok();
                let b_ts = DateTime::parse_from_rfc3339(&b.created_at).ok();
                b_ts.cmp(&a_ts).then_with(|| a.id.cmp(&b.id))
            });
        }
        ProposalsOrder::Summary => {
            items.sort_by(|a, b| {
                a.summary
                    .cmp(&b.summary)
                    .then_with(|| b.created_at.cmp(&a.created_at))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        ProposalsOrder::Id => {
            items.sort_by(|a, b| a.id.cmp(&b.id));
        }
    }
}

fn proposals_order_key(order: ProposalsOrder) -> &'static str {
    match order {
        ProposalsOrder::CreatedAt => "createdAt",
        ProposalsOrder::Summary => "summary",
        ProposalsOrder::Id => "id",
    }
}

fn project_loop_item(item: &LoopItem, fields: &[FieldSpec]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    let base = serde_json::to_value(item).unwrap_or_else(|_| json!(null));
    for spec in fields {
        if spec.path.len() == 1 && (spec.path[0] == "itemId" || spec.path[0] == "item_id") {
            map.insert(spec.alias.clone(), json!(loop_item_id(item)));
            continue;
        }
        if let Some(val) = extract_path_value(&base, &spec.path) {
            map.insert(spec.alias.clone(), val);
        }
    }
    serde_json::Value::Object(map)
}

fn project_proposal_summary(item: &ProposalSummary, fields: &[FieldSpec]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    let base = serde_json::to_value(item).unwrap_or_else(|_| json!(null));
    for spec in fields {
        if let Some(val) = extract_path_value(&base, &spec.path) {
            map.insert(spec.alias.clone(), val);
        }
    }
    serde_json::Value::Object(map)
}

fn loop_item_id(item: &LoopItem) -> String {
    let id = item
        .meta
        .get("id")
        .and_then(|value| value.as_str())
        .map(|value| format!("{}|{}", item.source, value));
    let url = item
        .url
        .as_ref()
        .map(|value| format!("{}|{}", item.source, value));
    let updated = item
        .meta
        .get("updatedAt")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let basis = id
        .or(url)
        .unwrap_or_else(|| format!("{}|{}|{}", item.source, item.title, updated));
    let hash = loopcloser::util::stable_hash_hex(&basis);
    format!("loop:{}:{}", item.source, hash)
}

fn loops_cache_key(items: &[LoopItem]) -> String {
    let joined = items
        .iter()
        .map(loop_item_id)
        .collect::<Vec<String>>()
        .join("|");
    format!("loops-{}", loopcloser::util::stable_hash_hex(&joined))
}

fn output_jsonl_loop_items(meta: &OutputMeta, items: &[LoopItem], fields: Option<&[FieldSpec]>) {
    let generated_at = loopcloser::util::now_rfc3339();
    let timezone = loopcloser::util::timezone_offset();
    let duration_ms = meta.started.elapsed().as_millis() as u64;
    let mut last_envelope: Option<serde_json::Value> = None;
    for item in items {
        let result = if let Some(fields) = fields {
            project_loop_item(item, fields)
        } else {
            serde_json::to_value(item).unwrap_or_else(|_| json!(null))
        };
        let mut envelope = json!({
            "command": meta.command,
            "apiVersion": API_VERSION,
            "schemaVersion": SCHEMA_VERSION,
            "generatedAt": generated_at,
            "timezone": timezone,
            "durationMs": duration_ms,
            "traceId": meta.trace_id.as_deref(),
            "idempotencyKey": meta.idempotency_key.as_deref(),
            "itemId": loop_item_id(item),
            "dryRun": meta.dry_run,
            "warnings": meta.warnings,
            "result": result
        });
        if let Some(cache) = &meta.cache {
            envelope["cache"] = cache.clone();
        }
        if let Some(page) = &meta.page {
            if let Ok(value) = serde_json::to_value(page) {
                envelope["page"] = value;
            }
        }
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
        last_envelope = Some(envelope);
    }
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(envelope) = last_envelope {
        if let Some(path) = meta.output_last_message.as_deref() {
            let _ = write_output_last_message(path, &envelope);
        }
        trace_response(meta.command, meta.trace_id.as_deref(), &envelope);
    }
    maybe_exit_on_warnings(meta);
}

fn output_jsonl_proposal_summaries(
    meta: &OutputMeta,
    items: &[ProposalSummary],
    fields: Option<&[FieldSpec]>,
) {
    let generated_at = loopcloser::util::now_rfc3339();
    let timezone = loopcloser::util::timezone_offset();
    let duration_ms = meta.started.elapsed().as_millis() as u64;
    let mut last_envelope: Option<serde_json::Value> = None;
    for item in items {
        let result = if let Some(fields) = fields {
            project_proposal_summary(item, fields)
        } else {
            serde_json::to_value(item).unwrap_or_else(|_| json!(null))
        };
        let mut envelope = json!({
            "command": meta.command,
            "apiVersion": API_VERSION,
            "schemaVersion": SCHEMA_VERSION,
            "generatedAt": generated_at,
            "timezone": timezone,
            "durationMs": duration_ms,
            "traceId": meta.trace_id.as_deref(),
            "idempotencyKey": meta.idempotency_key.as_deref(),
            "itemId": item.id.clone(),
            "dryRun": meta.dry_run,
            "warnings": meta.warnings,
            "result": result
        });
        if let Some(cache) = &meta.cache {
            envelope["cache"] = cache.clone();
        }
        if let Some(page) = &meta.page {
            if let Ok(value) = serde_json::to_value(page) {
                envelope["page"] = value;
            }
        }
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
        last_envelope = Some(envelope);
    }
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(envelope) = last_envelope {
        if let Some(path) = meta.output_last_message.as_deref() {
            let _ = write_output_last_message(path, &envelope);
        }
        trace_response(meta.command, meta.trace_id.as_deref(), &envelope);
    }
    maybe_exit_on_warnings(meta);
}

fn build_stream_envelope(
    meta: &OutputMeta,
    result: &serde_json::Value,
    item_id: Option<&str>,
    generated_at: &str,
) -> serde_json::Value {
    let timezone = loopcloser::util::timezone_offset();
    let duration_ms = meta.started.elapsed().as_millis() as u64;
    let mut envelope = json!({
        "command": meta.command,
        "apiVersion": API_VERSION,
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": generated_at,
        "timezone": timezone,
        "durationMs": duration_ms,
        "traceId": meta.trace_id.as_deref(),
        "idempotencyKey": meta.idempotency_key.as_deref(),
        "dryRun": meta.dry_run,
        "warnings": meta.warnings,
        "result": result
    });
    if let Some(item_id) = item_id {
        envelope["itemId"] = json!(item_id);
    }
    if let Some(cache) = &meta.cache {
        envelope["cache"] = cache.clone();
    }
    if let Some(page) = &meta.page {
        if let Ok(value) = serde_json::to_value(page) {
            envelope["page"] = value;
        }
    }
    envelope
}

fn output_json_stream_loops(
    meta: &OutputMeta,
    items: &[LoopItem],
    fields: Option<&[FieldSpec]>,
    generated_at: &str,
    counts: &serde_json::Value,
) {
    let envelope_generated_at = loopcloser::util::now_rfc3339();
    let start = json!({
        "type": "start",
        "expected": items.len()
    });
    let start_envelope = build_stream_envelope(meta, &start, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&start_envelope).unwrap_or_else(|_| "{}".to_string()));
    let last_envelope: Option<serde_json::Value>;

    for item in items {
        let projected = if let Some(fields) = fields {
            project_loop_item(item, fields)
        } else {
            serde_json::to_value(item).unwrap_or_else(|_| json!(null))
        };
        let result = json!({
            "type": "item",
            "item": projected
        });
        let envelope = build_stream_envelope(meta, &result, Some(&loop_item_id(item)), &envelope_generated_at);
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }

    let done = json!({
        "type": "done",
        "itemsEmitted": items.len(),
        "generated_at": generated_at,
        "counts": counts
    });
    let done_envelope = build_stream_envelope(meta, &done, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&done_envelope).unwrap_or_else(|_| "{}".to_string()));
    last_envelope = Some(done_envelope);

    let duration_ms = meta.started.elapsed().as_millis() as u64;
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(envelope) = last_envelope {
        if let Some(path) = meta.output_last_message.as_deref() {
            let _ = write_output_last_message(path, &envelope);
        }
        trace_response(meta.command, meta.trace_id.as_deref(), &envelope);
    }
    maybe_exit_on_warnings(meta);
}

fn output_json_stream_proposals(
    meta: &OutputMeta,
    items: &[ProposalSummary],
    fields: Option<&[FieldSpec]>,
    total: usize,
) {
    let envelope_generated_at = loopcloser::util::now_rfc3339();
    let start = json!({
        "type": "start",
        "expected": items.len()
    });
    let start_envelope = build_stream_envelope(meta, &start, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&start_envelope).unwrap_or_else(|_| "{}".to_string()));
    let last_envelope: Option<serde_json::Value>;

    for item in items {
        let projected = if let Some(fields) = fields {
            project_proposal_summary(item, fields)
        } else {
            serde_json::to_value(item).unwrap_or_else(|_| json!(null))
        };
        let result = json!({
            "type": "item",
            "item": projected
        });
        let envelope = build_stream_envelope(meta, &result, Some(&item.id), &envelope_generated_at);
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }

    let done = json!({
        "type": "done",
        "itemsEmitted": items.len(),
        "total": total
    });
    let done_envelope = build_stream_envelope(meta, &done, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&done_envelope).unwrap_or_else(|_| "{}".to_string()));
    last_envelope = Some(done_envelope);

    let duration_ms = meta.started.elapsed().as_millis() as u64;
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(envelope) = last_envelope {
        if let Some(path) = meta.output_last_message.as_deref() {
            let _ = write_output_last_message(path, &envelope);
        }
        trace_response(meta.command, meta.trace_id.as_deref(), &envelope);
    }
    maybe_exit_on_warnings(meta);
}

fn output_json_stream_review(
    meta: &OutputMeta,
    report: &loopcloser::types::ReviewReport,
    stored: &[serde_json::Value],
) {
    let total = report.stale.len()
        + report.waiting.len()
        + report.duplicates.len()
        + report.proposals.len()
        + stored.len();
    let envelope_generated_at = loopcloser::util::now_rfc3339();
    let start = json!({
        "type": "start",
        "expected": total
    });
    let start_envelope = build_stream_envelope(meta, &start, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&start_envelope).unwrap_or_else(|_| "{}".to_string()));

    for item in &report.stale {
        let result = json!({
            "type": "item",
            "itemType": "stale",
            "item": item
        });
        let item_id = value_id(item);
        let envelope = build_stream_envelope(meta, &result, item_id.as_deref(), &envelope_generated_at);
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }
    for item in &report.waiting {
        let result = json!({
            "type": "item",
            "itemType": "waiting",
            "item": item
        });
        let item_id = value_id(item);
        let envelope = build_stream_envelope(meta, &result, item_id.as_deref(), &envelope_generated_at);
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }
    for item in &report.duplicates {
        let result = json!({
            "type": "item",
            "itemType": "duplicate",
            "item": item
        });
        let envelope = build_stream_envelope(meta, &result, None, &envelope_generated_at);
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }
    for proposal in &report.proposals {
        let result = json!({
            "type": "item",
            "itemType": "proposal",
            "item": proposal
        });
        let envelope = build_stream_envelope(meta, &result, Some(&proposal.id), &envelope_generated_at);
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }
    for item in stored {
        let result = json!({
            "type": "item",
            "itemType": "storedProposal",
            "item": item
        });
        let item_id = value_id(item);
        let envelope = build_stream_envelope(meta, &result, item_id.as_deref(), &envelope_generated_at);
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }

    let done = json!({
        "type": "done",
        "itemsEmitted": total,
        "counts": {
            "stale": report.stale.len(),
            "waiting": report.waiting.len(),
            "duplicates": report.duplicates.len(),
            "proposals": report.proposals.len(),
            "storedProposals": stored.len()
        }
    });
    let done_envelope = build_stream_envelope(meta, &done, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&done_envelope).unwrap_or_else(|_| "{}".to_string()));

    let duration_ms = meta.started.elapsed().as_millis() as u64;
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(path) = meta.output_last_message.as_deref() {
        let _ = write_output_last_message(path, &done_envelope);
    }
    trace_response(meta.command, meta.trace_id.as_deref(), &done_envelope);
    maybe_exit_on_warnings(meta);
}

fn output_json_stream_calendar(meta: &OutputMeta, report: &CalendarReport) {
    let total = report.missing_followups.len();
    let envelope_generated_at = loopcloser::util::now_rfc3339();
    let start = json!({
        "type": "start",
        "expected": total
    });
    let start_envelope = build_stream_envelope(meta, &start, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&start_envelope).unwrap_or_else(|_| "{}".to_string()));

    for item in &report.missing_followups {
        let result = json!({
            "type": "item",
            "itemType": "missingFollowup",
            "item": item
        });
        let envelope = build_stream_envelope(
            meta,
            &result,
            Some(&loop_item_id(item)),
            &envelope_generated_at,
        );
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }

    let done = json!({
        "type": "done",
        "itemsEmitted": total,
        "eventsChecked": report.events_checked
    });
    let done_envelope = build_stream_envelope(meta, &done, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&done_envelope).unwrap_or_else(|_| "{}".to_string()));

    let duration_ms = meta.started.elapsed().as_millis() as u64;
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(path) = meta.output_last_message.as_deref() {
        let _ = write_output_last_message(path, &done_envelope);
    }
    trace_response(meta.command, meta.trace_id.as_deref(), &done_envelope);
    maybe_exit_on_warnings(meta);
}


fn output_json_stream_sources<T, F>(
    meta: &OutputMeta,
    items: &[T],
    summary: &serde_json::Value,
    item_type: &str,
    id_for_item: F,
) where
    T: serde::Serialize,
    F: Fn(&T) -> Option<String>,
{
    let total = items.len();
    let envelope_generated_at = loopcloser::util::now_rfc3339();
    let start = json!({
        "type": "start",
        "expected": total
    });
    let start_envelope = build_stream_envelope(meta, &start, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&start_envelope).unwrap_or_else(|_| "{}".to_string()));

    for (index, item) in items.iter().enumerate() {
        let item_value = serde_json::to_value(item).unwrap_or_else(|_| json!(null));
        let payload = json!({
            "type": "item",
            "itemType": item_type,
            "item": item_value
        });
        let item_id = id_for_item(item).unwrap_or_else(|| format!("item-{}", index + 1));
        let envelope = build_stream_envelope(meta, &payload, Some(&item_id), &envelope_generated_at);
        println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
    }

    let done = json!({
        "type": "done",
        "itemsEmitted": total,
        "summary": summary
    });
    let done_envelope = build_stream_envelope(meta, &done, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&done_envelope).unwrap_or_else(|_| "{}".to_string()));

    let duration_ms = meta.started.elapsed().as_millis() as u64;
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(path) = meta.output_last_message.as_deref() {
        let _ = write_output_last_message(path, &done_envelope);
    }
    trace_response(meta.command, meta.trace_id.as_deref(), &done_envelope);
    maybe_exit_on_warnings(meta);
}
fn output_json_stream_doctor(meta: &OutputMeta, output: &serde_json::Value) {
    let envelope_generated_at = loopcloser::util::now_rfc3339();
    let deps = output.get("dependencies").and_then(|v| v.as_object());
    let env = output.get("env").and_then(|v| v.as_object());
    let dep_count = deps.map(|d| d.len()).unwrap_or(0);
    let env_count = env.map(|e| e.len()).unwrap_or(0);
    let total = dep_count + env_count + 1;
    let start = json!({
        "type": "start",
        "expected": total
    });
    let start_envelope = build_stream_envelope(meta, &start, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&start_envelope).unwrap_or_else(|_| "{}".to_string()));

    let summary = json!({
        "type": "item",
        "itemType": "summary",
        "item": {
            "version": output.get("version"),
            "dataDir": output.get("dataDir"),
            "policyPath": output.get("policyPath"),
            "proposalsCount": output.get("proposalsCount"),
            "llmProvider": output.get("llmProvider")
        }
    });
    let summary_envelope = build_stream_envelope(meta, &summary, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&summary_envelope).unwrap_or_else(|_| "{}".to_string()));

    if let Some(deps) = deps {
        for (name, value) in deps {
            let result = json!({
                "type": "item",
                "itemType": "dependency",
                "item": {
                    "name": name,
                    "available": value.get("available"),
                    "version": value.get("version"),
                    "command": value.get("command")
                }
            });
            let envelope = build_stream_envelope(meta, &result, Some(name), &envelope_generated_at);
            println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
        }
    }

    if let Some(env) = env {
        for (name, value) in env {
            let result = json!({
                "type": "item",
                "itemType": "env",
                "item": {
                    "name": name,
                    "value": value
                }
            });
            let envelope = build_stream_envelope(meta, &result, Some(name), &envelope_generated_at);
            println!("{}", serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".to_string()));
        }
    }

    let done = json!({
        "type": "done",
        "itemsEmitted": total
    });
    let done_envelope = build_stream_envelope(meta, &done, None, &envelope_generated_at);
    println!("{}", serde_json::to_string(&done_envelope).unwrap_or_else(|_| "{}".to_string()));

    let duration_ms = meta.started.elapsed().as_millis() as u64;
    log_event(
        "info",
        "end",
        meta.command,
        meta.trace_id.as_deref(),
        json!({ "durationMs": duration_ms }),
    );
    if let Some(path) = meta.output_last_message.as_deref() {
        let _ = write_output_last_message(path, &done_envelope);
    }
    trace_response(meta.command, meta.trace_id.as_deref(), &done_envelope);
    maybe_exit_on_warnings(meta);
}

fn value_id(value: &serde_json::Value) -> Option<String> {
    value.get("id").and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn parse_since(value: &Option<String>) -> AppResult<Option<DateTime<FixedOffset>>> {
    let since = match value {
        Some(value) if !value.trim().is_empty() => value.trim(),
        _ => return Ok(None),
    };
    let parsed = DateTime::parse_from_rfc3339(since)
        .map_err(|_| AppError::validation_field("invalid_since", "since must be RFC3339", "since"))?;
    Ok(Some(parsed))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CursorToken {
    v: u8,
    kind: String,
    order: String,
    id: String,
}

#[derive(Debug, Clone)]
enum CursorInput {
    Offset(usize),
    ItemId(String),
    Token(CursorToken),
}

fn encode_cursor(kind: &str, order: &str, id: &str) -> String {
    let token = CursorToken {
        v: 1,
        kind: kind.to_string(),
        order: order.to_string(),
        id: id.to_string(),
    };
    let payload = serde_json::to_vec(&token).unwrap_or_default();
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload);
    format!("lc1:{encoded}")
}

fn decode_cursor(raw: &str) -> AppResult<Option<CursorToken>> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("lc1:") {
        return Ok(None);
    }
    let encoded = trimmed.trim_start_matches("lc1:");
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| AppError::validation_field("invalid_cursor", "cursor token invalid", "cursor"))?;
    let token: CursorToken = serde_json::from_slice(&decoded)
        .map_err(|_| AppError::validation_field("invalid_cursor", "cursor token invalid", "cursor"))?;
    Ok(Some(token))
}

fn parse_cursor_input(value: Option<String>) -> AppResult<Option<CursorInput>> {
    let raw = match value {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => return Ok(None),
    };
    if raw.chars().all(|ch| ch.is_ascii_digit()) {
        let offset = raw
            .parse::<usize>()
            .map_err(|_| AppError::validation_field("invalid_cursor", "cursor must be an integer offset", "cursor"))?;
        return Ok(Some(CursorInput::Offset(offset)));
    }
    if let Some(token) = decode_cursor(&raw)? {
        return Ok(Some(CursorInput::Token(token)));
    }
    Ok(Some(CursorInput::ItemId(raw)))
}

fn paginate_by_id<T: Clone>(
    items: Vec<T>,
    limit: Option<usize>,
    cursor: Option<String>,
    kind: &str,
    order: &str,
    id_fn: impl Fn(&T) -> String,
) -> AppResult<(Vec<T>, PageInfo, Vec<String>)> {
    let total = items.len();
    let mut warnings = Vec::new();
    let cursor_input = parse_cursor_input(cursor.clone())?;
    let mut cursor_type = None;
    let start = match cursor_input {
        None => 0usize,
        Some(CursorInput::Offset(offset)) => {
            cursor_type = Some("offset".to_string());
            offset
        }
        Some(CursorInput::ItemId(id)) => {
            cursor_type = Some("itemId".to_string());
            if let Some(pos) = items.iter().position(|item| id_fn(item) == id) {
                pos + 1
            } else {
                warnings.push("cursor itemId not found; starting from beginning.".to_string());
                0
            }
        }
        Some(CursorInput::Token(token)) => {
            cursor_type = Some("token".to_string());
            if token.kind != kind {
                warnings.push("cursor kind mismatch; using itemId only.".to_string());
            }
            if token.order != order {
                warnings.push("cursor order mismatch; results may be inconsistent.".to_string());
            }
            let id = token.id;
            if let Some(pos) = items.iter().position(|item| id_fn(item) == id) {
                pos + 1
            } else {
                warnings.push("cursor itemId not found; starting from beginning.".to_string());
                0
            }
        }
    };
    let limit = limit.unwrap_or_else(|| total.saturating_sub(start));
    let end = std::cmp::min(start + limit, total);
    let has_more = end < total;
    let next_cursor = if has_more && end > 0 {
        let last_id = id_fn(&items[end - 1]);
        Some(encode_cursor(kind, order, &last_id))
    } else {
        None
    };
    let next_cursor_type = next_cursor.as_ref().map(|_| "token".to_string());
    let page = PageInfo {
        total,
        limit,
        cursor,
        next_cursor: next_cursor.clone(),
        has_more,
        cursor_type,
        next_cursor_type,
    };
    if start >= total {
        return Ok((Vec::new(), page, warnings));
    }
    Ok((items[start..end].to_vec(), page, warnings))
}

fn loop_item_timestamp(item: &LoopItem) -> Option<DateTime<FixedOffset>> {
    item.meta
        .get("updatedAt")
        .and_then(|v| v.as_str())
        .or_else(|| item.meta.get("start").and_then(|v| v.as_str()))
        .or_else(|| item.meta.get("end").and_then(|v| v.as_str()))
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
}

fn filter_loops_since(
    items: Vec<LoopItem>,
    since: DateTime<FixedOffset>,
) -> (Vec<LoopItem>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut missing = 0usize;
    let mut filtered = Vec::new();
    for item in items {
        match loop_item_timestamp(&item) {
            Some(timestamp) => {
                if timestamp >= since {
                    filtered.push(item);
                }
            }
            None => {
                missing += 1;
                filtered.push(item);
            }
        }
    }
    if missing > 0 {
        warnings.push(format!(
            "{missing} loop items missing timestamps; --since filter ignored them."
        ));
    }
    (filtered, warnings)
}

fn filter_loops_max_age(items: Vec<LoopItem>, max_age_days: i64) -> (Vec<LoopItem>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut missing = 0usize;
    let mut filtered = Vec::new();
    let now: DateTime<Local> = Local::now();
    for item in items {
        match loop_item_timestamp(&item) {
            Some(timestamp) => {
                let age_days = now.signed_duration_since(timestamp.with_timezone(&Local)).num_days();
                if age_days <= max_age_days {
                    filtered.push(item);
                }
            }
            None => {
                missing += 1;
                filtered.push(item);
            }
        }
    }
    if missing > 0 {
        warnings.push(format!(
            "{missing} loop items missing timestamps; --max-age-days filter ignored them."
        ));
    }
    (filtered, warnings)
}

fn counts_from_items(items: &[LoopItem]) -> serde_json::Value {
    let mut github_prs = 0usize;
    let mut github_issues = 0usize;
    let mut things_waiting = 0usize;
    let mut calendar_followups = 0usize;
    let mut external_total = 0usize;
    let mut external_sources: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();
    for item in items {
        match item.source.as_str() {
            "github/pr" => github_prs += 1,
            "github/issue" => github_issues += 1,
            "things/waiting" => things_waiting += 1,
            "calendar/followup" => calendar_followups += 1,
            _ => {
                if let Some(rest) = item.source.strip_prefix("external/") {
                    external_total += 1;
                    let entry = external_sources
                        .entry(rest.to_string())
                        .or_insert_with(|| json!(0));
                    if let Some(count) = entry.as_u64() {
                        *entry = json!(count + 1);
                    } else {
                        *entry = json!(1);
                    }
                }
            }
        }
    }
    let mut counts = serde_json::Map::new();
    counts.insert("github_prs".to_string(), json!(github_prs));
    counts.insert("github_issues".to_string(), json!(github_issues));
    counts.insert("things_waiting".to_string(), json!(things_waiting));
    counts.insert(
        "calendar_missing_followups".to_string(),
        json!(calendar_followups),
    );
    if external_total > 0 {
        counts.insert("external_total".to_string(), json!(external_total));
    }
    if !external_sources.is_empty() {
        counts.insert(
            "external_sources".to_string(),
            serde_json::Value::Object(external_sources),
        );
    }
    serde_json::Value::Object(counts)
}

fn emit_error_output(
    output: &loopcloser::errors::ErrorEnvelope,
    mode: OutputMode,
    output_last_message: Option<&std::path::Path>,
) {
    let value = serde_json::to_value(output).unwrap_or_else(|_| json!({}));
    match mode {
        OutputMode::Jsonl => {
            println!("{}", serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string()))
        }
        _ => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string())
            )
        }
    }
    if let Some(path) = output_last_message {
        let _ = write_output_last_message(path, &value);
    }
    trace_response(output.command.as_str(), output.trace_id.as_deref(), &value);
}

fn log_event(level: &str, event: &str, command: &str, trace_id: Option<&str>, data: serde_json::Value) {
    let format = std::env::var("LC_LOG_FORMAT").unwrap_or_default();
    if format.is_empty() {
        return;
    }
    let timestamp = loopcloser::util::now_rfc3339();
    if format == "json" {
        let output = json!({
            "ts": timestamp,
            "level": level,
            "event": event,
            "command": command,
            "traceId": trace_id,
            "data": data
        });
        eprintln!("{}", serde_json::to_string(&output).unwrap_or_else(|_| "{}".to_string()));
    } else if format == "text" {
        let trace = trace_id.unwrap_or("-");
        eprintln!("[{}] {} {} {} {}", timestamp, level, event, command, trace);
    }
}

fn maybe_exit_on_warnings(meta: &OutputMeta) {
    if meta.fail_on_warnings && !meta.warnings.is_empty() {
        std::process::exit(6);
    }
}

fn trace_dir() -> Option<PathBuf> {
    std::env::var("LC_TRACE_DIR")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn trace_filename(command: &str, kind: &str, trace_id: Option<&str>) -> String {
    let timestamp = loopcloser::util::now_rfc3339().replace(':', "-");
    let safe_command = command.replace('.', "-");
    let trace = trace_id.unwrap_or("no-trace");
    let suffix = uuid::Uuid::new_v4().to_string();
    format!("{timestamp}-{safe_command}-{kind}-{trace}-{suffix}.json")
}

fn write_trace(kind: &str, command: &str, trace_id: Option<&str>, payload: &serde_json::Value) {
    let dir = match trace_dir() {
        Some(dir) => dir,
        None => return,
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut record = json!({
        "command": command,
        "traceId": trace_id,
        "kind": kind,
        "payload": payload
    });
    record["generatedAt"] = json!(loopcloser::util::now_rfc3339());
    let filename = trace_filename(command, kind, trace_id);
    let path = dir.join(filename);
    let _ = std::fs::write(&path, serde_json::to_string_pretty(&record).unwrap_or_else(|_| "{}".to_string()));
}

fn trace_request(command: &str, trace_id: Option<&str>, payload: &serde_json::Value) {
    write_trace("request", command, trace_id, payload);
}

fn trace_response(command: &str, trace_id: Option<&str>, payload: &serde_json::Value) {
    write_trace("response", command, trace_id, payload);
}

fn write_output_last_message(path: &std::path::Path, value: &serde_json::Value) -> AppResult<()> {
    ensure_path_dir(path)?;
    std::fs::write(path, serde_json::to_string_pretty(value)?)?;
    Ok(())
}

fn output_capture(meta: &OutputMeta, proposal: &Proposal, path: &std::path::Path, mode: OutputMode) {
    match mode {
        OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream => {
            let output = serde_json::json!({
                "proposal": proposal,
                "path": path
            });
            output_json_or_text(meta, &output, mode);
        }
        OutputMode::Text | OutputMode::Tsv => {
            println!(
                "proposal: {}\nsummary: {}\npath: {}",
                proposal.id,
                proposal.summary,
                path.display()
            );
        }
    }
}

fn output_capture_applied(
    meta: &OutputMeta,
    proposal: &Proposal,
    path: &std::path::Path,
    applied: &ApplyResult,
    mode: OutputMode,
) {
    match mode {
        OutputMode::Json | OutputMode::Jsonl | OutputMode::JsonStream => {
            let output = serde_json::json!({
                "proposal": proposal,
                "path": path,
                "applied": applied
            });
            output_json_or_text(meta, &output, mode);
        }
        OutputMode::Text | OutputMode::Tsv => {
            println!(
                "proposal: {}\nsummary: {}\npath: {}\napplied: {}",
                proposal.id,
                proposal.summary,
                path.display(),
                serde_json::to_string_pretty(applied).unwrap_or_else(|_| "{}".to_string())
            );
        }
    }
}

fn output_review_text(report: &loopcloser::types::ReviewReport, stored: &[serde_json::Value]) {
    println!("Review generated: {}", report.generated_at);
    println!("Stale tasks: {}", report.stale.len());
    println!("Waiting tasks: {}", report.waiting.len());
    println!("Duplicate groups: {}", report.duplicates.len());
    if !report.stale.is_empty() {
        println!("\nStale (top 5):");
        for item in report.stale.iter().take(5) {
            if let Some(title) = item.get("title").and_then(|v| v.as_str()) {
                println!("- {}", title);
            }
        }
    }
    if !report.waiting.is_empty() {
        println!("\nWaiting (top 5):");
        for item in report.waiting.iter().take(5) {
            if let Some(title) = item.get("title").and_then(|v| v.as_str()) {
                println!("- {}", title);
            }
        }
    }
    if !stored.is_empty() {
        println!("Stored proposals: {}", stored.len());
    }
}

fn output_doctor_text(report: &serde_json::Value) {
    println!("LoopCloser doctor");
    if let Some(version) = report.get("version").and_then(|v| v.as_str()) {
        println!("version: {}", version);
    }
    if let Some(dir) = report.get("dataDir") {
        println!("dataDir: {}", dir);
    }
    if let Some(policy) = report.get("policyPath") {
        println!("policyPath: {}", policy);
    }
    if let Some(count) = report.get("proposalsCount").and_then(|v| v.as_u64()) {
        println!("proposals: {}", count);
    }
    if let Some(provider) = report.get("llmProvider").and_then(|v| v.as_str()) {
        println!("llmProvider: {}", provider);
    }
}

fn output_apply_text(results: &[serde_json::Value]) {
    println!("Apply results: {}", results.len());
    for item in results {
        let id = item.get("proposalId").and_then(|v| v.as_str()).unwrap_or("");
        if item.get("error").is_some() {
            println!("- {} error", id);
        } else {
            println!("- {} ok", id);
        }
    }
}

fn output_calendar_text(report: &CalendarReport, dry_run: bool) {
    println!(
        "Calendar check (dry_run={}): {} events, {} missing follow-ups",
        dry_run,
        report.events_checked,
        report.missing_followups.len()
    );
    for item in &report.missing_followups {
        let url_suffix = item
            .url
            .as_ref()
            .map(|url| format!(" ({})", url))
            .unwrap_or_default();
        println!("- {}{}", item.title, url_suffix);
    }
}

fn output_proposals_list_text(items: &[ProposalSummary]) {
    println!("Proposals: {}", items.len());
    for item in items {
        println!(
            "- {} [{}] {} {}",
            item.id,
            item.kind.as_str(),
            item.created_at,
            item.summary
        );
    }
}

fn output_proposals_list_tsv(items: &[ProposalSummary]) {
    println!("id\tkind\tcreated_at\tsummary\tpath\tdeep_link");
    for item in items {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            item.id,
            item.kind.as_str(),
            item.created_at,
            item.summary.replace('\t', " "),
            item.path,
            item.deep_link
        );
    }
}

fn output_proposals_prune_text(result: &PruneResult) {
    println!(
        "Prune proposals: dry_run={} deleted={} kept={}",
        result.dry_run,
        result.deleted.len(),
        result.kept.len()
    );
}

fn output_loops_text(report: &LoopReport) {
    println!("Loops generated: {}", report.generated_at);
    println!("Total items: {}", report.items.len());
    for item in &report.items {
        let url_suffix = item
            .url
            .as_ref()
            .map(|url| format!(" ({})", url))
            .unwrap_or_default();
        println!("- [{}] {}{}", item.source, item.title, url_suffix);
    }
}

fn output_loops_tsv(report: &LoopReport) {
    println!("source\ttitle\turl");
    for item in &report.items {
        let url = item.url.clone().unwrap_or_default();
        println!("{}\t{}\t{}", item.source, item.title, url);
    }
}

fn output_brief_text(things_brief: &serde_json::Value, loops: &LoopReport, nudge: &serde_json::Value) {
    let today_count = things_brief
        .get("todayCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let inbox_count = things_brief
        .get("inboxCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    println!("Things: {} today, {} inbox", today_count, inbox_count);

    if let Some(top) = things_brief.get("todayTop").and_then(|v| v.as_array()) {
        if !top.is_empty() {
            println!("Top today:");
            for item in top.iter().take(3) {
                if let Some(title) = item.get("title").and_then(|v| v.as_str()) {
                    println!("- {}", title);
                }
            }
        }
    }

    println!("\nLoops: {} items", loops.items.len());
    for item in loops.items.iter().take(5) {
        println!("- [{}] {}", item.source, item.title);
    }

    let action = nudge.get("action").and_then(|v| v.as_str()).unwrap_or("none");
    let reason = nudge.get("reason").and_then(|v| v.as_str());
    let task_title = nudge
        .get("task")
        .and_then(|v| v.get("title"))
        .and_then(|v| v.as_str());
    println!("\nNudge: {}", action);
    if let Some(task) = task_title {
        println!("Task: {}", task);
    }
    if let Some(reason) = reason {
        println!("Reason: {}", reason);
    }
}

fn agent_help_payload() -> serde_json::Value {
    json!({
        "name": "loopcloser",
        "version": env!("CARGO_PKG_VERSION"),
        "apiVersion": API_VERSION,
        "schemaVersion": SCHEMA_VERSION,
        "description": "Local loop-closing assistant with JSON-first CLI/TUI.",
        "principles": [
            "json-default-output",
            "structured-errors",
            "typed-exit-codes",
            "jsonl-streaming",
            "brief-commands",
            "safe-guardrails",
            "bulk-operations",
            "self-contained-state",
            "health-introspection"
        ],
        "outputFormats": ["json", "jsonl", "json-stream", "text", "tsv"],
        "capabilities": {
            "supportsJsonl": true,
            "supportsTsv": true,
            "supportsCursor": true,
            "supportsTraceId": true,
            "supportsIdempotencyKey": true,
            "supportsDryRun": true,
            "supportsSchemaWrite": true,
            "supportsOutputSchema": true,
            "supportsJsonStream": true,
            "supportsSchemaList": true,
            "supportsSchemaVariant": true,
            "supportsLogging": true,
            "supportsConfig": true,
            "supportsOutputLastMessage": true,
            "supportsFailOnWarnings": true,
            "supportsFieldProjection": true,
            "supportsFieldAliases": true,
            "supportsOrder": true,
            "supportsTracing": true,
            "supportsCacheKeys": true,
            "supportsCacheSources": true
        },
        "exitCodes": [
            { "code": 0, "name": "ok", "meaning": "Success" },
            { "code": 1, "name": "error", "meaning": "Unknown error" },
            { "code": 2, "name": "validation", "meaning": "Validation error" },
            { "code": 3, "name": "external", "meaning": "External dependency error" },
            { "code": 4, "name": "io", "meaning": "I/O error" },
            { "code": 5, "name": "json", "meaning": "JSON parsing error" },
            { "code": 6, "name": "warnings", "meaning": "Warnings present with --fail-on-warnings" }
        ],
        "commands": [
            {"name": "capture", "summary": "Distill text into edits/tasks", "examples": ["lc capture \"<text>\" --llm --create"]},
            {"name": "apply", "summary": "Apply proposal(s)", "examples": ["lc apply <proposal-id> --confirm", "lc apply <id1> <id2> --continue-on-error"]},
            {"name": "loops", "summary": "Loop radar (GitHub/Things/Calendar)", "examples": ["lc loops --calendar"]},
            {"name": "brief", "summary": "Things brief + loops + nudge", "examples": ["lc brief --calendar"]},
            {"name": "review", "summary": "Weekly cleanup report", "examples": ["lc review --text"]},
            {"name": "calendar", "summary": "Calendar follow-up report", "examples": ["lc calendar --lookback-days 3"]},
            {"name": "proposals", "summary": "Proposal lifecycle", "examples": ["lc proposals list", "lc proposals prune --dry-run"]},
            {"name": "sources", "summary": "External sources utilities", "examples": ["lc sources list --fields path,name,enabled", "lc sources validate --only jira", "lc sources show jira --raw"]},
            {"name": "schemas", "summary": "List available schemas", "examples": ["lc schemas"]},
            {"name": "policy", "summary": "Policy file access + lint", "examples": ["lc policy --show", "lc policy --lint", "lc policy --explain \"<text>\""]},
            {"name": "doctor", "summary": "Diagnostics", "examples": ["lc doctor"]},
            {"name": "agent-help", "summary": "Machine-readable help", "examples": ["lc agent-help"]},
            {"name": "config", "summary": "Resolved config", "examples": ["lc config"]},
            {"name": "tui", "summary": "Minimal TUI", "examples": ["lc tui --calendar"]}
        ],
        "env": {
            "LC_THINGS_CLI": "Override things-agent-cli path",
            "LC_LLM_PROVIDER": "auto|custom|claude|codex",
            "LC_LLM_CMD": "Custom LLM command",
            "LC_CALENDAR_CMD": "Calendar JSON provider",
            "LC_GH_CACHE_TTL_SECONDS": "GitHub cache TTL seconds",
            "LC_GH_NO_CACHE": "Disable GitHub cache",
            "LC_LOG_FORMAT": "Structured logging (json|text)",
            "LC_TRACE_DIR": "Directory to write request/response traces"
        },
        "defaults": {
            "output": "json",
            "safeWrites": true
        },
        "schemaHint": "Run `lc agent-help --schema` for JSON schemas."
    })
}

fn agent_help_schema() -> serde_json::Value {
    let page_schema = json!({
        "type": "object",
        "properties": {
            "total": { "type": "integer" },
            "limit": { "type": "integer" },
            "cursor": { "type": ["string", "null"] },
            "nextCursor": { "type": ["string", "null"] },
            "hasMore": { "type": "boolean" },
            "cursorType": { "type": ["string", "null"] },
            "nextCursorType": { "type": ["string", "null"] }
        },
        "required": ["total", "limit", "hasMore"]
    });
    let cache_source_entry_schema = json!({
        "type": "object",
        "properties": {
            "hit": { "type": "boolean" },
            "ageSeconds": { "type": ["integer", "null"] },
            "ttlSeconds": { "type": ["integer", "null"] },
            "stale": { "type": ["boolean", "null"] },
            "lastUpdatedAt": { "type": ["string", "null"] }
        },
        "required": ["hit"]
    });
    let cache_sources_schema = json!({
        "type": "object",
        "properties": {
            "github": {
                "type": "object",
                "properties": {
                    "reviewRequests": cache_source_entry_schema.clone(),
                    "assignedIssues": cache_source_entry_schema.clone()
                },
                "additionalProperties": false
            }
        },
        "additionalProperties": true
    });
    let cache_schema = json!({
        "type": "object",
        "properties": {
            "key": { "type": "string" },
            "ageSeconds": { "type": "integer" },
            "ttlSeconds": { "type": "integer" },
            "stale": { "type": "boolean" },
            "lastUpdatedAt": { "type": "string" },
            "sources": cache_sources_schema
        },
        "required": ["key"]
    });
    let envelope = |result: serde_json::Value| {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "command": { "type": "string" },
                "apiVersion": { "type": "string" },
                "schemaVersion": { "type": "string" },
                "generatedAt": { "type": "string" },
                "timezone": { "type": "string" },
                "durationMs": { "type": "integer" },
                "traceId": { "type": ["string", "null"] },
                "idempotencyKey": { "type": ["string", "null"] },
                "itemId": { "type": ["string", "null"] },
                "dryRun": { "type": "boolean" },
                "warnings": { "type": "array", "items": { "type": "string" } },
                "cache": cache_schema.clone(),
                "page": page_schema.clone(),
                "result": result
            },
            "required": ["command", "apiVersion", "schemaVersion", "generatedAt", "timezone", "durationMs", "dryRun", "warnings", "result"]
        })
    };

    let proposal_schema = json!({
        "type": "object",
        "properties": {
            "id": { "type": "string" },
            "kind": { "type": "string" },
            "created_at": { "type": "string" },
            "summary": { "type": "string" },
            "edits": { "type": "array" },
            "proposed_tasks": { "type": "array" }
        },
        "required": ["id", "kind", "created_at", "summary"]
    });

    let proposal_summary_schema = json!({
        "type": "object",
        "properties": {
            "id": { "type": "string" },
            "kind": { "type": "string" },
            "created_at": { "type": "string" },
            "summary": { "type": "string" },
            "path": { "type": "string" },
            "deep_link": { "type": "string" }
        },
        "required": ["id", "kind", "created_at", "summary", "path", "deep_link"]
    });

    let loop_item_schema = json!({
        "type": "object",
        "properties": {
            "source": { "type": "string" },
            "title": { "type": "string" },
            "url": { "type": ["string", "null"] },
            "meta": { "type": "object" }
        },
        "required": ["source", "title", "meta"]
    });

    let loop_report_schema = json!({
        "type": "object",
        "properties": {
            "generated_at": { "type": "string" },
            "items": { "type": "array", "items": loop_item_schema.clone() },
            "counts": { "type": "object" }
        },
        "required": ["generated_at", "items", "counts"]
    });

    let stream_event_schema = json!({
        "type": "object",
        "properties": {
            "type": { "type": "string", "enum": ["start", "item", "done"] },
            "expected": { "type": "integer" },
            "itemType": { "type": "string" },
            "item": { "type": "object" },
            "itemsEmitted": { "type": "integer" },
            "generated_at": { "type": "string" },
            "counts": { "type": "object" },
            "total": { "type": "integer" }
        },
        "required": ["type"]
    });

    let schemas = json!({
        "capture": envelope(json!({
            "type": "object",
            "properties": {
                "proposal": proposal_schema,
                "path": { "type": "string" }
            },
            "required": ["proposal", "path"]
        })),
        "apply": envelope(json!({
            "type": "object",
            "properties": {
                "results": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "proposalId": { "type": "string" },
                            "result": { "type": "object" },
                            "error": { "type": "object" }
                        },
                        "required": ["proposalId"]
                    }
                }
            },
            "required": ["results"]
        })),
        "loops": envelope(json!({
            "oneOf": [
                loop_report_schema.clone(),
                loop_item_schema.clone(),
                stream_event_schema.clone()
            ]
        })),
        "loops.stream": envelope(stream_event_schema.clone()),
        "brief": envelope(json!({
            "type": "object",
            "properties": {
                "thingsBrief": { "type": "object" },
                "loops": loop_report_schema,
                "nudge": { "type": "object" }
            },
            "required": ["thingsBrief", "loops", "nudge"]
        })),
        "review": envelope(json!({
            "type": "object",
            "properties": {
                "report": { "type": "object" },
                "storedProposals": { "type": "array" }
            },
            "required": ["report", "storedProposals"]
        })),
        "review.stream": envelope(stream_event_schema.clone()),
        "calendar": envelope(json!({
            "type": "object",
            "properties": {
                "report": {
                    "type": "object",
                    "properties": {
                        "generated_at": { "type": "string" },
                        "events_checked": { "type": "integer" },
                        "missing_followups": { "type": "array", "items": loop_item_schema.clone() }
                    },
                    "required": ["generated_at", "events_checked", "missing_followups"]
                }
            },
            "required": ["report"]
        })),
        "proposals.list": envelope(json!({
            "oneOf": [
                { "type": "array", "items": proposal_summary_schema.clone() },
                proposal_summary_schema.clone(),
                stream_event_schema.clone()
            ]
        })),
        "proposals.list.stream": envelope(stream_event_schema.clone()),
        "proposals.show": envelope(proposal_schema),
        "proposals.prune": envelope(json!({
            "type": "object",
            "properties": {
                "dry_run": { "type": "boolean" },
                "deleted": { "type": "array", "items": proposal_summary_schema.clone() },
                "kept": { "type": "array", "items": proposal_summary_schema.clone() }
            },
            "required": ["dry_run", "deleted", "kept"]
        })),
        "policy": envelope(json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "contents": { "type": "string" },
                "ok": { "type": "boolean" },
                "warnings": { "type": "array", "items": { "type": "string" } },
                "input": { "type": "object" },
                "matches": { "type": "array" }
            },
            "required": ["path"]
        })),
        "agent-help": envelope(json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "version": { "type": "string" },
                "apiVersion": { "type": "string" },
                "schemaVersion": { "type": "string" },
                "description": { "type": "string" },
                "principles": { "type": "array", "items": { "type": "string" } },
                "outputFormats": { "type": "array", "items": { "type": "string" } },
                "capabilities": { "type": "object" },
                "exitCodes": { "type": "array" },
                "commands": { "type": "array" },
                "env": { "type": "object" },
                "schemaHint": { "type": "string" }
            },
            "required": ["name", "version", "apiVersion", "schemaVersion"]
        })),
        "sources.validate": envelope(json!({
            "type": "object",
            "properties": {
                "root": { "type": "string" },
                "results": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "name": { "type": ["string", "null"] },
                            "ok": { "type": "boolean" },
                            "errors": { "type": "array", "items": { "type": "string" } },
                            "warnings": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["path", "ok", "errors", "warnings"]
                    }
                },
                "summary": { "type": "object" }
            },
            "required": ["root", "results", "summary"]
        })),
        "sources.validate.stream": envelope(stream_event_schema.clone()),
        "sources.list": envelope(json!({
            "type": "object",
            "properties": {
                "root": { "type": "string" },
                "results": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "name": { "type": ["string", "null"] },
                            "source": { "type": ["string", "null"] },
                            "enabled": { "type": "boolean" },
                            "hasCommand": { "type": "boolean" },
                            "hasItems": { "type": "boolean" },
                            "itemsCount": { "type": ["integer", "null"] },
                            "ok": { "type": "boolean" },
                            "errors": { "type": "array", "items": { "type": "string" } },
                            "warnings": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["path", "enabled", "hasCommand", "hasItems", "ok", "errors", "warnings"]
                    }
                },
                "summary": { "type": "object" }
            },
            "required": ["root", "results", "summary"]
        })),
        "sources.list.stream": envelope(stream_event_schema.clone()),
        "sources.show": envelope(json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "name": { "type": ["string", "null"] },
                "source": { "type": ["string", "null"] },
                "enabled": { "type": "boolean" },
                "command": { "type": ["string", "null"] },
                "items": { "type": ["array", "null"] },
                "ok": { "type": "boolean" },
                "errors": { "type": "array", "items": { "type": "string" } },
                "warnings": { "type": "array", "items": { "type": "string" } },
                "raw": { "type": ["object", "array", "string", "number", "boolean", "null"] }
            },
            "required": ["path", "enabled", "ok", "errors", "warnings", "raw"]
        })),
        "schemas": envelope(json!({
            "type": "object",
            "properties": {
                "schemas": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["schemas"]
        })),
        "config": envelope(json!({
            "type": "object",
            "properties": {
                "version": { "type": "string" },
                "apiVersion": { "type": "string" },
                "schemaVersion": { "type": "string" },
                "dataDir": { "type": ["string", "null"] },
                "policyPath": { "type": ["string", "null"] },
                "llmProvider": { "type": "string" },
                "thingsCli": { "type": "string" },
                "defaults": { "type": "object" },
                "env": { "type": "object" }
            },
            "required": ["version", "apiVersion", "schemaVersion"]
        })),
        "doctor": envelope(json!({
            "type": "object",
            "properties": {
                "ok": { "type": "boolean" },
                "version": { "type": "string" },
                "dataDir": { "type": ["string", "null"] },
                "policyPath": { "type": ["string", "null"] },
                "proposalsCount": { "type": "integer" },
                "llmProvider": { "type": "string" },
                "dependencies": { "type": "object" }
            },
            "required": ["ok", "version"]
        })),
        "calendar.stream": envelope(stream_event_schema.clone()),
        "doctor.stream": envelope(stream_event_schema.clone()),
        "error": json!({
            "type": "object",
            "properties": {
                "command": { "type": "string" },
                "apiVersion": { "type": "string" },
                "schemaVersion": { "type": "string" },
                "generatedAt": { "type": "string" },
                "timezone": { "type": "string" },
                "durationMs": { "type": "integer" },
                "traceId": { "type": ["string", "null"] },
                "idempotencyKey": { "type": ["string", "null"] },
                "dryRun": { "type": "boolean" },
                "error": {
                    "type": "object",
                    "properties": {
                        "errorCode": { "type": "string" },
                        "errorType": { "type": "string" },
                        "message": { "type": "string" },
                        "field": { "type": ["string", "null"] },
                        "input": { "type": ["string", "null"] },
                        "expected": { "type": ["string", "null"] },
                        "retryable": { "type": "boolean" },
                        "userAction": { "type": ["string", "null"] },
                        "exitCode": { "type": "integer" }
                    },
                    "required": ["errorCode", "errorType", "message", "retryable", "exitCode"]
                }
            },
            "required": ["command", "apiVersion", "schemaVersion", "generatedAt", "timezone", "durationMs", "dryRun", "error"]
        })
    });

    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "version": env!("CARGO_PKG_VERSION"),
        "schemas": schemas
    })
}

fn command_info(cmd: &str, version_args: &[&str]) -> serde_json::Value {
    let available = command_available(cmd);
    let version = if available {
        command_version(cmd, version_args).ok()
    } else {
        None
    };
    json!({
        "available": available,
        "version": version,
        "command": cmd
    })
}

fn command_available(cmd: &str) -> bool {
    if cmd.contains('/') {
        return std::path::Path::new(cmd).exists();
    }
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {cmd} >/dev/null 2>&1"))
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn command_version(cmd: &str, args: &[&str]) -> AppResult<String> {
    let output = Command::new(cmd).args(args).output();
    let output = match output {
        Ok(output) => output,
        Err(_) => return Err(AppError::external("command_error", "Failed to execute command.")),
    };
    if !output.status.success() {
        return Err(AppError::external("command_error", "Command failed."));
    }
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let line = stdout.lines().next().unwrap_or("").trim();
    Ok(line.to_string())
}

fn default_schema_path() -> AppResult<PathBuf> {
    let dir = data_dir()?.join("schemas");
    let filename = format!("loopcloser-schemas-v{}.json", env!("CARGO_PKG_VERSION"));
    Ok(dir.join(filename))
}

fn write_schema_latest(payload: &serde_json::Value) -> AppResult<PathBuf> {
    let dir = data_dir()?.join("schemas");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("latest.json");
    std::fs::write(&path, serde_json::to_string_pretty(payload)?)?;
    Ok(path)
}

fn schema_for_name(name: &str) -> Option<serde_json::Value> {
    if name == "external-source" {
        return external_source_schema().ok();
    }
    let schemas = agent_help_schema();
    schemas.get("schemas")?.get(name).cloned()
}

fn schema_for_command(command: &Commands) -> Option<serde_json::Value> {
    schema_for_name(command_name(command))
}

fn schema_for_variant(command: &Commands, variant: SchemaVariant) -> Option<serde_json::Value> {
    match variant {
        SchemaVariant::Default => schema_for_command(command),
        SchemaVariant::Stream => {
            let name = format!("{}.stream", command_name(command));
            schema_for_name(&name)
        }
    }
}

fn schema_names() -> Vec<String> {
    let schemas = agent_help_schema();
    let mut names = schemas
        .get("schemas")
        .and_then(|value| value.as_object())
        .map(|map| map.keys().cloned().collect::<Vec<String>>())
        .unwrap_or_default();
    names.sort();
    names
}

fn output_mode_from_command(command: &Commands) -> OutputMode {
    match command {
        Commands::Capture(opts) => resolve_output(&opts.output),
        Commands::Apply(opts) => resolve_output(&opts.output),
        Commands::Loops(opts) => resolve_output(&opts.output),
        Commands::Brief(opts) => resolve_output(&opts.output),
        Commands::Review(opts) => resolve_output(&opts.output),
        Commands::Calendar(opts) => resolve_output(&opts.output),
        Commands::Proposals(ProposalsOpts { command }) => match command {
            ProposalsCommand::List(opts) => resolve_output(&opts.output),
            ProposalsCommand::Show(opts) => resolve_output(&opts.output),
            ProposalsCommand::Prune(opts) => resolve_output(&opts.output),
        },
        Commands::Sources(opts) => match &opts.command {
            SourcesCommand::Validate(v) => resolve_output(&v.output),
            SourcesCommand::List(v) => resolve_output(&v.output),
            SourcesCommand::Show(v) => resolve_output(&v.output),
        },
        Commands::Schemas(opts) => resolve_output(&opts.output),
        Commands::AgentHelp(opts) => resolve_output(&opts.output),
        Commands::Config(opts) => resolve_output(&opts.output),
        Commands::Doctor(opts) => resolve_output(&opts.output),
        Commands::Policy(opts) => resolve_output(&opts.output),
        Commands::Tui(_) => OutputMode::Text,
    }
}

fn trace_id_from_command(command: &Commands) -> Option<String> {
    match command {
        Commands::Capture(opts) => opts.output.trace_id.clone(),
        Commands::Apply(opts) => opts.output.trace_id.clone(),
        Commands::Loops(opts) => opts.output.trace_id.clone(),
        Commands::Brief(opts) => opts.output.trace_id.clone(),
        Commands::Review(opts) => opts.output.trace_id.clone(),
        Commands::Calendar(opts) => opts.output.trace_id.clone(),
        Commands::Proposals(ProposalsOpts { command }) => match command {
            ProposalsCommand::List(opts) => opts.output.trace_id.clone(),
            ProposalsCommand::Show(opts) => opts.output.trace_id.clone(),
            ProposalsCommand::Prune(opts) => opts.output.trace_id.clone(),
        },
        Commands::Sources(opts) => match &opts.command {
            SourcesCommand::Validate(v) => v.output.trace_id.clone(),
            SourcesCommand::List(v) => v.output.trace_id.clone(),
            SourcesCommand::Show(v) => v.output.trace_id.clone(),
        },
        Commands::Schemas(opts) => opts.output.trace_id.clone(),
        Commands::AgentHelp(opts) => opts.output.trace_id.clone(),
        Commands::Config(opts) => opts.output.trace_id.clone(),
        Commands::Doctor(opts) => opts.output.trace_id.clone(),
        Commands::Policy(opts) => opts.output.trace_id.clone(),
        Commands::Tui(_) => None,
    }
}

fn output_last_message_from_command(command: &Commands) -> Option<PathBuf> {
    match command {
        Commands::Capture(opts) => opts.output.output_last_message.clone(),
        Commands::Apply(opts) => opts.output.output_last_message.clone(),
        Commands::Loops(opts) => opts.output.output_last_message.clone(),
        Commands::Brief(opts) => opts.output.output_last_message.clone(),
        Commands::Review(opts) => opts.output.output_last_message.clone(),
        Commands::Calendar(opts) => opts.output.output_last_message.clone(),
        Commands::Proposals(ProposalsOpts { command }) => match command {
            ProposalsCommand::List(opts) => opts.output.output_last_message.clone(),
            ProposalsCommand::Show(opts) => opts.output.output_last_message.clone(),
            ProposalsCommand::Prune(opts) => opts.output.output_last_message.clone(),
        },
        Commands::Sources(opts) => match &opts.command {
            SourcesCommand::Validate(v) => v.output.output_last_message.clone(),
            SourcesCommand::List(v) => v.output.output_last_message.clone(),
            SourcesCommand::Show(v) => v.output.output_last_message.clone(),
        },
        Commands::Schemas(opts) => opts.output.output_last_message.clone(),
        Commands::AgentHelp(opts) => opts.output.output_last_message.clone(),
        Commands::Config(opts) => opts.output.output_last_message.clone(),
        Commands::Doctor(opts) => opts.output.output_last_message.clone(),
        Commands::Policy(opts) => opts.output.output_last_message.clone(),
        Commands::Tui(_) => None,
    }
}

fn output_schema_from_command(command: &Commands) -> Option<PathBuf> {
    match command {
        Commands::Capture(opts) => opts.output.output_schema.clone(),
        Commands::Apply(opts) => opts.output.output_schema.clone(),
        Commands::Loops(opts) => opts.output.output_schema.clone(),
        Commands::Brief(opts) => opts.output.output_schema.clone(),
        Commands::Review(opts) => opts.output.output_schema.clone(),
        Commands::Calendar(opts) => opts.output.output_schema.clone(),
        Commands::Proposals(ProposalsOpts { command }) => match command {
            ProposalsCommand::List(opts) => opts.output.output_schema.clone(),
            ProposalsCommand::Show(opts) => opts.output.output_schema.clone(),
            ProposalsCommand::Prune(opts) => opts.output.output_schema.clone(),
        },
        Commands::Sources(opts) => match &opts.command {
            SourcesCommand::Validate(v) => v.output.output_schema.clone(),
            SourcesCommand::List(v) => v.output.output_schema.clone(),
            SourcesCommand::Show(v) => v.output.output_schema.clone(),
        },
        Commands::Schemas(opts) => opts.output.output_schema.clone(),
        Commands::AgentHelp(opts) => opts.output.output_schema.clone(),
        Commands::Config(opts) => opts.output.output_schema.clone(),
        Commands::Doctor(opts) => opts.output.output_schema.clone(),
        Commands::Policy(opts) => opts.output.output_schema.clone(),
        Commands::Tui(_) => None,
    }
}

fn schema_name_from_command(command: &Commands) -> Option<String> {
    match command {
        Commands::Capture(opts) => opts.output.schema_name.clone(),
        Commands::Apply(opts) => opts.output.schema_name.clone(),
        Commands::Loops(opts) => opts.output.schema_name.clone(),
        Commands::Brief(opts) => opts.output.schema_name.clone(),
        Commands::Review(opts) => opts.output.schema_name.clone(),
        Commands::Calendar(opts) => opts.output.schema_name.clone(),
        Commands::Proposals(ProposalsOpts { command }) => match command {
            ProposalsCommand::List(opts) => opts.output.schema_name.clone(),
            ProposalsCommand::Show(opts) => opts.output.schema_name.clone(),
            ProposalsCommand::Prune(opts) => opts.output.schema_name.clone(),
        },
        Commands::Sources(opts) => match &opts.command {
            SourcesCommand::Validate(v) => v.output.schema_name.clone(),
            SourcesCommand::List(v) => v.output.schema_name.clone(),
            SourcesCommand::Show(v) => v.output.schema_name.clone(),
        },
        Commands::Schemas(opts) => opts.output.schema_name.clone(),
        Commands::AgentHelp(opts) => opts.output.schema_name.clone(),
        Commands::Config(opts) => opts.output.schema_name.clone(),
        Commands::Doctor(opts) => opts.output.schema_name.clone(),
        Commands::Policy(opts) => opts.output.schema_name.clone(),
        Commands::Tui(_) => None,
    }
}

fn schema_variant_from_command(command: &Commands) -> Option<SchemaVariant> {
    match command {
        Commands::Capture(opts) => opts.output.schema_variant,
        Commands::Apply(opts) => opts.output.schema_variant,
        Commands::Loops(opts) => opts.output.schema_variant,
        Commands::Brief(opts) => opts.output.schema_variant,
        Commands::Review(opts) => opts.output.schema_variant,
        Commands::Calendar(opts) => opts.output.schema_variant,
        Commands::Proposals(ProposalsOpts { command }) => match command {
            ProposalsCommand::List(opts) => opts.output.schema_variant,
            ProposalsCommand::Show(opts) => opts.output.schema_variant,
            ProposalsCommand::Prune(opts) => opts.output.schema_variant,
        },
        Commands::Sources(opts) => match &opts.command {
            SourcesCommand::Validate(v) => v.output.schema_variant,
            SourcesCommand::List(v) => v.output.schema_variant,
            SourcesCommand::Show(v) => v.output.schema_variant,
        },
        Commands::Schemas(opts) => opts.output.schema_variant,
        Commands::AgentHelp(opts) => opts.output.schema_variant,
        Commands::Config(opts) => opts.output.schema_variant,
        Commands::Doctor(opts) => opts.output.schema_variant,
        Commands::Policy(opts) => opts.output.schema_variant,
        Commands::Tui(_) => None,
    }
}

fn idempotency_from_command(command: &Commands) -> Option<String> {
    match command {
        Commands::Capture(opts) => opts.idempotency_key.clone(),
        Commands::Apply(opts) => opts.idempotency_key.clone(),
        _ => None,
    }
}

fn dry_run_from_command(command: &Commands) -> bool {
    match command {
        Commands::Apply(opts) => opts.dry_run,
        Commands::Calendar(opts) => opts.dry_run,
        Commands::Proposals(ProposalsOpts { command }) => match command {
            ProposalsCommand::Prune(opts) => opts.dry_run,
            _ => false,
        },
        _ => false,
    }
}

fn command_name(command: &Commands) -> &'static str {
    match command {
        Commands::Capture(_) => "capture",
        Commands::Apply(_) => "apply",
        Commands::Loops(_) => "loops",
        Commands::Brief(_) => "brief",
        Commands::Review(_) => "review",
        Commands::Calendar(_) => "calendar",
        Commands::Proposals(opts) => match opts.command {
            ProposalsCommand::List(_) => "proposals.list",
            ProposalsCommand::Show(_) => "proposals.show",
            ProposalsCommand::Prune(_) => "proposals.prune",
        },
        Commands::Sources(opts) => match opts.command {
            SourcesCommand::Validate(_) => "sources.validate",
            SourcesCommand::List(_) => "sources.list",
            SourcesCommand::Show(_) => "sources.show",
        },
        Commands::Schemas(_) => "schemas",
        Commands::AgentHelp(_) => "agent-help",
        Commands::Config(_) => "config",
        Commands::Doctor(_) => "doctor",
        Commands::Tui(_) => "tui",
        Commands::Policy(_) => "policy",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_projection_supports_alias_and_nested_paths() {
        let fields = parse_fields(
            &Some("summary:report.stale.title,report.waiting".to_string()),
            &["report"],
        )
        .unwrap()
        .unwrap();
        let value = json!({
            "report": {
                "stale": [
                    {"title": "A"},
                    {"title": "B"}
                ],
                "waiting": 2
            }
        });
        let projected = project_value_fields(&value, &fields);
        assert_eq!(projected.get("summary").unwrap(), &json!(["A", "B"]));
        assert_eq!(projected.get("report.waiting").unwrap(), &json!(2));
    }

    #[test]
    fn cursor_tokens_round_trip() {
        let token = encode_cursor("loops", "updatedAt", "loop:abc");
        let decoded = decode_cursor(&token).unwrap().unwrap();
        assert_eq!(decoded.kind, "loops");
        assert_eq!(decoded.order, "updatedAt");
        assert_eq!(decoded.id, "loop:abc");
    }

    #[test]
    fn paginate_by_id_uses_token() {
        let items = vec!["a".to_string(), "b".to_string(), "c".to_string(), "d".to_string()];
        let cursor = encode_cursor("test", "id", "b");
        let (paged, page, warnings) =
            paginate_by_id(items, Some(1), Some(cursor), "test", "id", |item| item.clone())
                .unwrap();
        assert!(warnings.is_empty());
        assert_eq!(paged, vec!["c".to_string()]);
        let next = page.next_cursor.unwrap();
        let decoded = decode_cursor(&next).unwrap().unwrap();
        assert_eq!(decoded.id, "c");
    }

    #[test]
    fn schemas_include_stream_variants() {
        let names = schema_names();
        assert!(names.contains(&"loops.stream".to_string()));
        assert!(names.contains(&"proposals.list.stream".to_string()));
    }

    #[test]
    fn schema_for_external_source_loads() {
        let schema = schema_for_name("external-source").expect("external source schema");
        assert_eq!(schema.get("title").and_then(|v| v.as_str()), Some("LoopCloser External Source"));
    }
}
