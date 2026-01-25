use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use std::process::Command;

use loopcloser::apply::{apply_proposal, ApplyOptions};
use loopcloser::llm::provider_hint;
use loopcloser::calendar::build_calendar_report;
use loopcloser::capture::{capture_text, CaptureOptions};
use loopcloser::errors::{AppError, AppResult};
use loopcloser::loops::{build_loops, LoopsOptions};
use loopcloser::policy::{ensure_policy_file, policy_path, Policy};
use loopcloser::review::{build_review, ReviewOptions};
use loopcloser::storage::{data_dir, list_proposal_summaries, load_proposal, prune_proposals, save_proposal};
use loopcloser::things::{brief, nudge};
use loopcloser::tui::{run_tui, TuiOptions};
use loopcloser::types::{ApplyResult, CalendarReport, LoopReport, Proposal, ProposalSummary, PruneResult};
use loopcloser::util::read_stdin;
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
    /// Agent-friendly metadata and capabilities
    AgentHelp(AgentHelpOpts),
    /// System diagnostics
    Doctor(DoctorOpts),
    /// Minimal TUI
    Tui(TuiOpts),
    /// Show policy path or contents
    Policy(PolicyOpts),
}

#[derive(Args, Clone)]
struct OutputOpts {
    /// Output format (json|text)
    #[arg(long, value_enum)]
    format: Option<OutputFormat>,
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
    /// Continue when one proposal fails
    #[arg(long)]
    continue_on_error: bool,
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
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
    /// Override policy file path
    #[arg(long)]
    policy: Option<PathBuf>,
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
struct DoctorOpts {
    #[command(flatten)]
    output: OutputOpts,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum OutputMode {
    Json,
    Text,
    Tsv,
}

fn main() {
    let cli = Cli::parse();
    let cmd_name = command_name(&cli.command);
    let result = match cli.command {
        Commands::Capture(opts) => cmd_capture(opts),
        Commands::Apply(opts) => cmd_apply(opts),
        Commands::Loops(opts) => cmd_loops(opts),
        Commands::Brief(opts) => cmd_brief(opts),
        Commands::Review(opts) => cmd_review(opts),
        Commands::Calendar(opts) => cmd_calendar(opts),
        Commands::Proposals(opts) => cmd_proposals(opts),
        Commands::AgentHelp(opts) => cmd_agent_help(opts),
        Commands::Doctor(opts) => cmd_doctor(opts),
        Commands::Tui(opts) => cmd_tui(opts),
        Commands::Policy(opts) => cmd_policy(opts),
    };

    if let Err(err) = result {
        let output = err.to_output(cmd_name);
        println!("{}", serde_json::to_string_pretty(&output).unwrap_or_else(|_| "{}".to_string()));
        std::process::exit(err.exit_code());
    }
}

fn resolve_output(opts: &OutputOpts) -> OutputMode {
    if let Some(format) = opts.format {
        return match format {
            OutputFormat::Json => OutputMode::Json,
            OutputFormat::Text => OutputMode::Text,
            OutputFormat::Tsv => OutputMode::Tsv,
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

fn cmd_capture(opts: CaptureOpts) -> AppResult<()> {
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

    if opts.apply {
        let applied = apply_proposal(
            &proposal,
            ApplyOptions {
                confirm: false,
                dry_run: false,
            },
            &policy,
        )?;
        output_capture_applied(&proposal, &saved, &applied, resolve_output(&opts.output));
    } else {
        output_capture(&proposal, &saved, resolve_output(&opts.output));
    }

    Ok(())
}

fn cmd_apply(opts: ApplyOpts) -> AppResult<()> {
    let policy = Policy::load(opts.policy)?;
    let mut results = Vec::new();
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
            Ok(result) => results.push(serde_json::json!({ "proposalId": proposal_id, "result": result })),
            Err(err) => {
                if opts.continue_on_error {
                    let error = err.to_output("apply");
                    results.push(serde_json::json!({ "proposalId": proposal_id, "error": error }));
                } else {
                    return Err(err);
                }
            }
        }
    }
    if resolve_output(&opts.output) == OutputMode::Text {
        output_apply_text(&results);
    } else {
        let output = serde_json::json!({ "results": results });
        output_json_or_text("apply", &output, resolve_output(&opts.output), opts.dry_run, &[]);
    }
    Ok(())
}

fn cmd_loops(opts: LoopsOpts) -> AppResult<()> {
    let policy = Policy::load(opts.policy)?;
    let report = build_loops(
        &policy,
        LoopsOptions {
            include_gh: !opts.no_gh,
            include_things: !opts.no_things,
            waiting_days: opts.waiting_days,
            include_calendar: opts.calendar,
            calendar_lookback_days: opts.calendar_lookback_days,
        },
    )?;
    match resolve_output(&opts.output) {
        OutputMode::Text => output_loops_text(&report),
        OutputMode::Tsv => output_loops_tsv(&report),
        OutputMode::Json => output_json_or_text("loops", &report, resolve_output(&opts.output), false, &[]),
    }
    Ok(())
}

fn cmd_brief(opts: BriefOpts) -> AppResult<()> {
    let policy = Policy::load(opts.policy)?;
    let things_brief = brief()?;
    let things_nudge = nudge()?;
    let report = build_loops(
        &policy,
        LoopsOptions {
            include_gh: true,
            include_things: true,
            waiting_days: 7,
            include_calendar: opts.calendar,
            calendar_lookback_days: opts.calendar_lookback_days,
        },
    )?;

    if resolve_output(&opts.output) == OutputMode::Text {
        output_brief_text(&things_brief, &report, &things_nudge);
    } else if resolve_output(&opts.output) == OutputMode::Tsv {
        output_loops_tsv(&report);
    } else {
        let output = serde_json::json!({
            "thingsBrief": things_brief,
            "loops": report,
            "nudge": things_nudge
        });
        output_json_or_text("brief", &output, resolve_output(&opts.output), false, &[]);
    }
    Ok(())
}

fn cmd_review(opts: ReviewOpts) -> AppResult<()> {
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

    if resolve_output(&opts.output) == OutputMode::Json {
        let output = serde_json::json!({
            "report": report_with_ids,
            "storedProposals": stored
        });
        output_json_or_text("review", &output, resolve_output(&opts.output), false, &[]);
    } else {
        output_review_text(&report_with_ids, &stored);
    }

    Ok(())
}

fn cmd_calendar(opts: CalendarOpts) -> AppResult<()> {
    let report = build_calendar_report(opts.lookback_days)?;
    if resolve_output(&opts.output) == OutputMode::Text {
        output_calendar_text(&report, opts.dry_run);
    } else {
        let output = serde_json::json!({ "report": report });
        output_json_or_text("calendar", &output, resolve_output(&opts.output), opts.dry_run, &[]);
    }
    Ok(())
}

fn cmd_proposals(opts: ProposalsOpts) -> AppResult<()> {
    match opts.command {
        ProposalsCommand::List(list_opts) => cmd_proposals_list(list_opts),
        ProposalsCommand::Show(show_opts) => cmd_proposals_show(show_opts),
        ProposalsCommand::Prune(prune_opts) => cmd_proposals_prune(prune_opts),
    }
}

fn cmd_proposals_list(opts: ProposalsListOpts) -> AppResult<()> {
    let mut summaries = list_proposal_summaries()?;
    summaries.sort_by_key(|s| s.created_at.clone());
    summaries.reverse();
    if let Some(limit) = opts.limit {
        summaries.truncate(limit);
    }

    match resolve_output(&opts.output) {
        OutputMode::Text => output_proposals_list_text(&summaries),
        OutputMode::Tsv => output_proposals_list_tsv(&summaries),
        OutputMode::Json => output_json_or_text("proposals.list", &summaries, resolve_output(&opts.output), false, &[]),
    }
    Ok(())
}

fn cmd_proposals_show(opts: ProposalsShowOpts) -> AppResult<()> {
    let proposal = load_proposal(&opts.proposal_id)?;
    output_json_or_text("proposals.show", &proposal, resolve_output(&opts.output), false, &[]);
    Ok(())
}

fn cmd_proposals_prune(opts: ProposalsPruneOpts) -> AppResult<()> {
    let result = prune_proposals(Some(opts.keep_days), Some(opts.keep_last), opts.dry_run)?;
    if resolve_output(&opts.output) == OutputMode::Text {
        output_proposals_prune_text(&result);
    } else {
        output_json_or_text("proposals.prune", &result, resolve_output(&opts.output), opts.dry_run, &[]);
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

fn cmd_policy(opts: PolicyOpts) -> AppResult<()> {
    let path = ensure_policy_file(opts.policy)?;
    if resolve_output(&opts.output) == OutputMode::Json {
        let mut output = serde_json::json!({"path": path});
        if opts.show {
            let contents = std::fs::read_to_string(&path)?;
            output["contents"] = serde_json::Value::String(contents);
        }
        output_json_or_text("policy", &output, resolve_output(&opts.output), false, &[]);
    } else {
        println!("policy: {}", path.display());
        if opts.show {
            let contents = std::fs::read_to_string(&path)?;
            println!("\n{}", contents);
        }
    }
    Ok(())
}

fn cmd_agent_help(opts: AgentHelpOpts) -> AppResult<()> {
    let payload = if opts.schema {
        agent_help_schema()
    } else {
        agent_help_payload()
    };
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
        if resolve_output(&opts.output) == OutputMode::Text {
            println!("schema: {}", path.display());
        } else {
            let output = json!({
                "path": path,
                "schema": payload
            });
            output_json_or_text("agent-help", &output, resolve_output(&opts.output), false, &[]);
        }
        return Ok(());
    }

    output_json_or_text("agent-help", &payload, resolve_output(&opts.output), false, &[]);
    Ok(())
}

fn cmd_doctor(opts: DoctorOpts) -> AppResult<()> {
    let policy = policy_path().ok();
    let proposals = list_proposal_summaries().unwrap_or_default();
    let things_cmd = std::env::var("LC_THINGS_CLI").unwrap_or_else(|_| "things-agent-cli".to_string());
    let gh = command_info("gh", &["--version"]);
    let things = command_info(&things_cmd, &["--version"]);
    let claude = command_info("claude", &["--version"]);
    let codex = command_info("codex", &["--version"]);

    let output = json!({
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
            "LC_GH_NO_CACHE": std::env::var("LC_GH_NO_CACHE").ok()
        },
        "dependencies": {
            "gh": gh,
            "things": things,
            "claude": claude,
            "codex": codex
        }
    });

    if resolve_output(&opts.output) == OutputMode::Text {
        output_doctor_text(&output);
    } else {
        output_json_or_text("doctor", &output, resolve_output(&opts.output), false, &[]);
    }
    Ok(())
}

fn output_json_or_text<T: serde::Serialize>(
    command: &str,
    value: &T,
    mode: OutputMode,
    dry_run: bool,
    warnings: &[String],
) {
    match mode {
        OutputMode::Json => {
            let output = json!({
                "command": command,
                "dryRun": dry_run,
                "warnings": warnings,
                "result": value
            });
            println!("{}", serde_json::to_string_pretty(&output).unwrap_or_else(|_| "{}".to_string()))
        }
        OutputMode::Text | OutputMode::Tsv => {
            println!("{}", serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string()))
        }
    }
}

fn output_capture(proposal: &Proposal, path: &std::path::Path, mode: OutputMode) {
    match mode {
        OutputMode::Json => {
            let output = serde_json::json!({
                "proposal": proposal,
                "path": path
            });
            output_json_or_text("capture", &output, mode, false, &proposal.warnings);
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
    proposal: &Proposal,
    path: &std::path::Path,
    applied: &ApplyResult,
    mode: OutputMode,
) {
    match mode {
        OutputMode::Json => {
            let output = serde_json::json!({
                "proposal": proposal,
                "path": path,
                "applied": applied
            });
            output_json_or_text("capture", &output, mode, false, &proposal.warnings);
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
        "description": "Local loop-closing assistant with JSON-first CLI/TUI.",
        "principles": [
            "json-default-output",
            "structured-errors",
            "typed-exit-codes",
            "brief-commands",
            "safe-guardrails",
            "bulk-operations",
            "self-contained-state",
            "health-introspection"
        ],
        "commands": [
            {"name": "capture", "summary": "Distill text into edits/tasks", "examples": ["lc capture \"<text>\" --llm --create"]},
            {"name": "apply", "summary": "Apply proposal(s)", "examples": ["lc apply <proposal-id> --confirm", "lc apply <id1> <id2> --continue-on-error"]},
            {"name": "loops", "summary": "Loop radar (GitHub/Things/Calendar)", "examples": ["lc loops --calendar"]},
            {"name": "brief", "summary": "Things brief + loops + nudge", "examples": ["lc brief --calendar"]},
            {"name": "review", "summary": "Weekly cleanup report", "examples": ["lc review --text"]},
            {"name": "calendar", "summary": "Calendar follow-up report", "examples": ["lc calendar --lookback-days 3"]},
            {"name": "proposals", "summary": "Proposal lifecycle", "examples": ["lc proposals list", "lc proposals prune --dry-run"]},
            {"name": "doctor", "summary": "Diagnostics", "examples": ["lc doctor"]},
            {"name": "agent-help", "summary": "Machine-readable help", "examples": ["lc agent-help"]},
            {"name": "tui", "summary": "Minimal TUI", "examples": ["lc tui --calendar"]}
        ],
        "env": {
            "LC_THINGS_CLI": "Override things-agent-cli path",
            "LC_LLM_PROVIDER": "auto|custom|claude|codex",
            "LC_LLM_CMD": "Custom LLM command",
            "LC_CALENDAR_CMD": "Calendar JSON provider",
            "LC_GH_CACHE_TTL_SECONDS": "GitHub cache TTL seconds",
            "LC_GH_NO_CACHE": "Disable GitHub cache"
        },
        "defaults": {
            "output": "json",
            "safeWrites": true
        },
        "schemaHint": "Run `lc agent-help --schema` for JSON schemas."
    })
}

fn agent_help_schema() -> serde_json::Value {
    let envelope = |result: serde_json::Value| {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "command": { "type": "string" },
                "dryRun": { "type": "boolean" },
                "result": result
            },
            "required": ["command", "dryRun", "result"]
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
        "loops": envelope(loop_report_schema.clone()),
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
            "type": "array",
            "items": proposal_summary_schema.clone()
        })),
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
                "contents": { "type": "string" }
            },
            "required": ["path"]
        })),
        "agent-help": envelope(json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "version": { "type": "string" },
                "description": { "type": "string" },
                "principles": { "type": "array", "items": { "type": "string" } },
                "commands": { "type": "array" },
                "env": { "type": "object" }
            },
            "required": ["name", "version"]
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
        }))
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

fn command_name(command: &Commands) -> &'static str {
    match command {
        Commands::Capture(_) => "capture",
        Commands::Apply(_) => "apply",
        Commands::Loops(_) => "loops",
        Commands::Brief(_) => "brief",
        Commands::Review(_) => "review",
        Commands::Calendar(_) => "calendar",
        Commands::Proposals(_) => "proposals",
        Commands::AgentHelp(_) => "agent-help",
        Commands::Doctor(_) => "doctor",
        Commands::Tui(_) => "tui",
        Commands::Policy(_) => "policy",
    }
}
