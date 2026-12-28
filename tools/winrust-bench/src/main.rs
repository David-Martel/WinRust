//! CLI entrypoint for `winrust-bench` (WinRust test, benchmark, telemetry, and gap harness).
mod catalog;
mod compare;
mod prebuild;
mod report;
mod resources;
mod runner;
mod stats;
mod telemetry;

use catalog::{Catalog, DEFAULT_CATALOG_JSON, Filter, Lane};
use report::Format;
use runner::RunOptions;
use std::{env, fs, path::{Path, PathBuf}, process::ExitCode, thread, time::Duration};

const USAGE: &str = "\
winrust-bench 0.1.0 — WinRust test, benchmark, telemetry, and gap harness
Usage:
  winrust-bench doctor [--format json|jsonl|markdown]
  winrust-bench list [--catalog <path>] [--target <id>] [--lane <lane>] [--tier <tier>] [--format ...]
  winrust-bench plan [--catalog <path>] [--target <id>] [--lane <lane>] [--tier <tier>] [--max-jobs N] [--format ...]
  winrust-bench gaps [--catalog <path>] [--format ...]
  winrust-bench run [--catalog <path> --allow-custom-catalog] [--target <id>] [--lane <lane>] [--case <id>]
                    [--tier <tier>] [--iterations N] [--warmup W] [--max-jobs N] [--allow-live-vm] [--dry-run]
                    [--out <file>] [--format ...]
  winrust-bench compare <baseline.json> <candidate.json> [--max-latency-pct P] [--max-ram-pct P] [--format ...]
Exit codes: 0 pass, 1 failure/regression/missing candidate, 2 bad args/schema/guard, 3 no passing/comparable cases.
";

struct Flags {
    catalog: Option<PathBuf>,
    allow_custom_catalog: bool,
    filter: Filter,
    fmt: Format,
    iterations: usize,
    warmup: usize,
    max_jobs: Option<usize>,
    allow_live_vm: bool,
    dry_run: bool,
    out: Option<PathBuf>,
    max_latency_pct: f64,
    max_ram_pct: f64,
    positionals: Vec<String>,
}

fn next_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i).cloned().ok_or_else(|| format!("missing value for {flag}"))
}

fn parse_flags(args: &[String]) -> Result<Flags, String> {
    let mut f = Flags {
        catalog: None,
        allow_custom_catalog: false,
        filter: Filter::default(),
        fmt: Format::Markdown,
        iterations: 1,
        warmup: 0,
        max_jobs: None,
        allow_live_vm: false,
        dry_run: false,
        out: None,
        max_latency_pct: 10.0,
        max_ram_pct: 10.0,
        positionals: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--catalog" => f.catalog = Some(PathBuf::from(next_val(args, &mut i, a)?)),
            "--allow-custom-catalog" => f.allow_custom_catalog = true,
            "--target" => f.filter.target = Some(next_val(args, &mut i, a)?),
            "--case" => f.filter.case_id = Some(next_val(args, &mut i, a)?),
            "--tier" => f.filter.tier = Some(next_val(args, &mut i, a)?),
            "--lane" => {
                let s = next_val(args, &mut i, a)?;
                f.filter.lane = Some(Lane::parse(&s).ok_or_else(|| format!("unknown lane '{s}'"))?);
            }
            "--format" => {
                let s = next_val(args, &mut i, a)?;
                f.fmt = Format::parse(&s).ok_or_else(|| format!("unknown format '{s}'"))?;
            }
            "--iterations" => {
                let v = next_val(args, &mut i, a)?;
                f.iterations = v.parse::<usize>().ok().filter(|&n| n >= 1).ok_or_else(|| format!("invalid --iterations '{v}'"))?;
            }
            "--warmup" => {
                let v = next_val(args, &mut i, a)?;
                f.warmup = v.parse::<usize>().map_err(|_| format!("invalid --warmup '{v}'"))?;
            }
            "--max-jobs" => {
                let v = next_val(args, &mut i, a)?;
                f.max_jobs = Some(v.parse::<usize>().ok().filter(|&n| n >= 1).ok_or_else(|| format!("invalid --max-jobs '{v}'"))?);
            }
            "--max-latency-pct" => {
                let v = next_val(args, &mut i, a)?;
                f.max_latency_pct = v.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).ok_or_else(|| format!("invalid --max-latency-pct '{v}'"))?;
            }
            "--max-ram-pct" => {
                let v = next_val(args, &mut i, a)?;
                f.max_ram_pct = v.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).ok_or_else(|| format!("invalid --max-ram-pct '{v}'"))?;
            }
            "--out" => f.out = Some(PathBuf::from(next_val(args, &mut i, a)?)),
            "--allow-live-vm" => f.allow_live_vm = true,
            "--dry-run" => f.dry_run = true,
            s if s.starts_with('-') => return Err(format!("unknown flag '{s}'")),
            s => f.positionals.push(s.to_owned()),
        }
        i += 1;
    }
    Ok(f)
}

fn load_catalog(path: Option<&Path>) -> Result<Catalog, String> {
    match path {
        Some(p) => {
            let raw = fs::read_to_string(p).map_err(|e| format!("failed to read catalog {}: {e}", p.display()))?;
            Catalog::parse(&raw)
        }
        None => Catalog::parse(DEFAULT_CATALOG_JSON),
    }
}

fn execute(args: &[String]) -> Result<ExitCode, (ExitCode, String)> {
    let Some(cmd) = args.first().map(String::as_str) else {
        print!("{USAGE}");
        return Ok(ExitCode::from(2));
    };
    if matches!(cmd, "--help" | "-h" | "help") {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    if matches!(cmd, "--version" | "-V") {
        println!("winrust-bench {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    let bad = |e: String| (ExitCode::from(2), e);
    if cmd == "--probe-hold-ms" {
        let raw = args.get(1).ok_or_else(|| bad("missing duration for --probe-hold-ms".into()))?;
        let ms = raw.parse::<u64>().ok().filter(|&n| n <= 5000).ok_or_else(|| bad(format!("invalid --probe-hold-ms '{raw}' (0..=5000)")))?;
        thread::sleep(Duration::from_millis(ms));
        println!("winrust-bench probe ok ({ms} ms)");
        return Ok(ExitCode::SUCCESS);
    }
    let flags = parse_flags(&args[1..]).map_err(bad)?;
    let cwd = env::current_dir().map_err(|e| bad(format!("cwd error: {e}")))?;

    match cmd {
        "doctor" => {
            let host = resources::probe_host(&cwd);
            let meta = resources::probe_metadata(&cwd, telemetry::harness_cpu_ms());
            println!("{}", report::render_doctor(&host, &meta, flags.fmt));
            Ok(ExitCode::SUCCESS)
        }
        "list" => {
            let cat = load_catalog(flags.catalog.as_deref()).map_err(bad)?;
            let cases = cat.filter_cases(&flags.filter);
            println!("{}", report::render_list(&cat, &cases, flags.fmt));
            Ok(ExitCode::SUCCESS)
        }
        "plan" => {
            let cat = load_catalog(flags.catalog.as_deref()).map_err(bad)?;
            let host = resources::probe_host(&cwd);
            let cases = cat.filter_cases(&flags.filter);
            println!("{}", report::render_plan(&host, &cases, flags.max_jobs, flags.fmt));
            Ok(ExitCode::SUCCESS)
        }
        "gaps" => {
            let cat = load_catalog(flags.catalog.as_deref()).map_err(bad)?;
            println!("{}", report::render_gaps(&cat, flags.fmt));
            Ok(ExitCode::SUCCESS)
        }
        "run" => {
            if flags.catalog.is_some() && !flags.allow_custom_catalog {
                return Err(bad("refusing to execute commands from custom --catalog without --allow-custom-catalog".into()));
            }
            let cat = load_catalog(flags.catalog.as_deref()).map_err(bad)?;
            let host = resources::probe_host(&cwd);
            let cases = cat.filter_cases(&flags.filter);
            if cases.is_empty() { return Err(bad("no cases matched the provided filters".into())); }
            let opts = RunOptions {
                iterations: flags.iterations,
                warmup: flags.warmup,
                allow_live_vm: flags.allow_live_vm,
                dry_run: flags.dry_run,
                max_jobs: flags.max_jobs,
            };
            let results = runner::run_cases(&cases, &cat, &host, &cwd, &opts);
            let meta = resources::probe_metadata(&cwd, telemetry::harness_cpu_ms());
            let rendered = report::render_run(&host, &meta, &results, opts.allow_live_vm, flags.fmt);
            if let Some(out) = flags.out.as_deref() {
                let json = report::render_run(&host, &meta, &results, opts.allow_live_vm, Format::Json);
                fs::write(out, json).map_err(|e| bad(format!("failed to write {}: {e}", out.display())))?;
            }
            println!("{rendered}");
            let any_fail = results.iter().any(|r| matches!(r.status, "FAIL" | "REGRESSION"));
            let any_pass = results.iter().any(|r| r.status == "PASS");
            if any_fail { Ok(ExitCode::from(1)) } else if !opts.dry_run && !any_pass { Ok(ExitCode::from(3)) } else { Ok(ExitCode::SUCCESS) }
        }
        "compare" => {
            if flags.positionals.len() != 2 {
                return Err(bad("compare requires <baseline.json> <candidate.json>".into()));
            }
            let base = fs::read_to_string(&flags.positionals[0]).map_err(|e| bad(format!("read baseline: {e}")))?;
            let cand = fs::read_to_string(&flags.positionals[1]).map_err(|e| bad(format!("read candidate: {e}")))?;
            let rows = compare::compare_reports(&base, &cand, flags.max_latency_pct, flags.max_ram_pct).map_err(bad)?;
            println!("{}", report::render_compare(&rows, flags.fmt));
            let any_fail = rows.iter().any(|r| matches!(r.status, "FAIL" | "REGRESSION" | "MISSING_CANDIDATE"));
            let any_pass = rows.iter().any(|r| r.status == "PASS");
            if any_fail { Ok(ExitCode::from(1)) } else if !any_pass { Ok(ExitCode::from(3)) } else { Ok(ExitCode::SUCCESS) }
        }
        other => Err(bad(format!("unknown command '{other}'"))),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match execute(&args) {
        Ok(code) => code,
        Err((code, msg)) => {
            eprintln!("winrust-bench: {msg}");
            code
        }
    }
}
