//! CLI entrypoint for `winrust-bench` (WinRust test, benchmark, profiling, telemetry, and gap harness).
#[macro_use]
extern crate winrust_common;

mod catalog;
mod compare;
mod pe;
mod prebuild;
mod profiler;
mod report;
mod resources;
mod runner;
mod stats;
mod telemetry;

use catalog::{Catalog, DEFAULT_CATALOG_JSON, Filter, Lane};
use profiler::ProfileMode;
use report::{Format, Template};
use resources::ReproContext;
use runner::{RunOptions, RunnerMode};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    thread,
    time::Duration,
};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
};

fn usage_text() -> &'static str {
    t!(
        "\
winrust-bench 0.3.0 — стенд тестов, бенчмарков, профилирования и телеметрии WinRust
Использование:
  winrust-bench doctor [--format json|jsonl|markdown]
  winrust-bench list [--catalog <path>] [--target <id>] [--lane <lane>] [--tier <tier>] [--format ...]
  winrust-bench plan [--catalog <path>] [--target <id>] [--lane <lane>] [--tier <tier>] [--max-jobs N] [--format ...]
  winrust-bench gaps [--catalog <path>] [--format ...]
  winrust-bench run [--catalog <path> --allow-custom-catalog] [--target <id>] [--lane <lane>] [--case <id>]
                    [--tier <tier>] [--iterations N] [--warmup W] [--cooldown-ms MS] [--max-jobs N]
                    [--affinity MASK] [--priority normal|above-normal|below-normal]
                    [--timeout-scale F] [--prebuild-timeout-secs N] [--fail-fast]
                    [--runner cargo-test|nextest] [--profile none|samply|llvm-lines|bloat|timings|llvm-cov|hyperfine|flamegraph|wpr-cpu]
                    [--profile-dir DIR] [--profile-keep-target] [--require-profile-tools] [--allow-live-vm] [--dry-run]
                    [--template standard|compact-llm|pr-summary|detailed-md] [--redact-paths]
                    [--out <file>] [--update-baseline <file>] [--format ...]
  winrust-bench compare <baseline.json> <candidate.json> [--max-latency-pct P] [--max-ram-pct P] [--format ...]
Коды выхода: 0 успех, 1 сбой/регрессия/пропущен кандидат, 2 ошибка аргументов/схемы/защиты, 3 нет успешных кейсов.
",
        "\
winrust-bench 0.3.0 — WinRust test, benchmark, profiling, telemetry, and gap harness
Usage:
  winrust-bench doctor [--format json|jsonl|markdown]
  winrust-bench list [--catalog <path>] [--target <id>] [--lane <lane>] [--tier <tier>] [--format ...]
  winrust-bench plan [--catalog <path>] [--target <id>] [--lane <lane>] [--tier <tier>] [--max-jobs N] [--format ...]
  winrust-bench gaps [--catalog <path>] [--format ...]
  winrust-bench run [--catalog <path> --allow-custom-catalog] [--target <id>] [--lane <lane>] [--case <id>]
                    [--tier <tier>] [--iterations N] [--warmup W] [--cooldown-ms MS] [--max-jobs N]
                    [--affinity MASK] [--priority normal|above-normal|below-normal]
                    [--timeout-scale F] [--prebuild-timeout-secs N] [--fail-fast]
                    [--runner cargo-test|nextest] [--profile none|samply|llvm-lines|bloat|timings|llvm-cov|hyperfine|flamegraph|wpr-cpu]
                    [--profile-dir DIR] [--profile-keep-target] [--require-profile-tools] [--allow-live-vm] [--dry-run]
                    [--template standard|compact-llm|pr-summary|detailed-md] [--redact-paths]
                    [--out <file>] [--update-baseline <file>] [--format ...]
  winrust-bench compare <baseline.json> <candidate.json> [--max-latency-pct P] [--max-ram-pct P] [--format ...]
Exit codes: 0 pass, 1 failure/regression/missing candidate, 2 bad args/schema/guard, 3 no passing/comparable cases.
"
    )
}

struct Flags {
    catalog: Option<PathBuf>, allow_custom_catalog: bool, filter: Filter, fmt: Format, template: Template,
    iterations: usize, warmup: usize, cooldown_ms: u64, max_jobs: Option<usize>,
    affinity_mask: Option<usize>, priority_name: String, priority_class: Option<u32>,
    timeout_scale: f64, prebuild_timeout_secs: u64, fail_fast: bool, runner_mode: RunnerMode,
    profile_mode: ProfileMode, profile_dir: PathBuf, profile_keep_target: bool, require_profile_tools: bool,
    allow_live_vm: bool, dry_run: bool, redact_paths: bool, out: Option<PathBuf>, update_baseline: Option<PathBuf>,
    max_latency_pct: f64, max_ram_pct: f64, positionals: Vec<String>,
}

fn next_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i).cloned().ok_or_else(|| tf!("не указано значение для {}", "missing value for {}", flag))
}

fn parse_affinity(raw: &str) -> Result<usize, String> {
    let val = if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16)
    } else {
        raw.parse::<usize>()
    }.ok().filter(|&n| n > 0);
    val.ok_or_else(|| tf!("неверная маска --affinity '{}'", "invalid --affinity '{}'", raw))
}

fn parse_priority(raw: &str) -> Result<u32, String> {
    match raw {
        "normal" => Ok(NORMAL_PRIORITY_CLASS),
        "above-normal" => Ok(ABOVE_NORMAL_PRIORITY_CLASS),
        "below-normal" => Ok(BELOW_NORMAL_PRIORITY_CLASS),
        _ => Err(tf!("неизвестный приоритет '{}'", "unknown --priority '{}'", raw)),
    }
}

fn parse_flags(args: &[String]) -> Result<Flags, String> {
    let mut f = Flags {
        catalog: None, allow_custom_catalog: false, filter: Filter::default(), fmt: Format::Markdown, template: Template::Standard,
        iterations: 1, warmup: 0, cooldown_ms: 0, max_jobs: None, affinity_mask: None, priority_name: "default".into(),
        priority_class: None, timeout_scale: 1.0, prebuild_timeout_secs: 300, fail_fast: false,
        runner_mode: RunnerMode::CargoTest, profile_mode: ProfileMode::None,
        profile_dir: PathBuf::from("target/winrust-bench-profiles"), profile_keep_target: false, require_profile_tools: false,
        allow_live_vm: false, dry_run: false, redact_paths: false, out: None, update_baseline: None,
        max_latency_pct: 10.0, max_ram_pct: 10.0, positionals: Vec::new(),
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
            "--lane" => { let s = next_val(args, &mut i, a)?; f.filter.lane = Some(Lane::parse(&s).ok_or_else(|| tf!("неизвестный поток '{}'", "unknown lane '{}'", s))?); }
            "--format" => { let s = next_val(args, &mut i, a)?; f.fmt = Format::parse(&s).ok_or_else(|| tf!("неизвестный формат '{}'", "unknown format '{}'", s))?; }
            "--template" => { let s = next_val(args, &mut i, a)?; f.template = Template::parse(&s).ok_or_else(|| tf!("неизвестный шаблон '{}'", "unknown template '{}'", s))?; }
            "--runner" => { let s = next_val(args, &mut i, a)?; f.runner_mode = RunnerMode::parse(&s).ok_or_else(|| tf!("неизвестный раннер '{}'", "unknown runner '{}'", s))?; }
            "--profile" => { let s = next_val(args, &mut i, a)?; f.profile_mode = ProfileMode::parse(&s).ok_or_else(|| tf!("неизвестный профиль '{}'", "unknown profile '{}'", s))?; }
            "--profile-dir" => f.profile_dir = PathBuf::from(next_val(args, &mut i, a)?),
            "--profile-keep-target" => f.profile_keep_target = true,
            "--require-profile-tools" => f.require_profile_tools = true,
            "--iterations" => { let v = next_val(args, &mut i, a)?; f.iterations = v.parse::<usize>().ok().filter(|&n| n >= 1).ok_or_else(|| tf!("неверное --iterations '{}'", "invalid --iterations '{}'", v))?; }
            "--warmup" => { let v = next_val(args, &mut i, a)?; f.warmup = v.parse::<usize>().map_err(|_| tf!("неверное --warmup '{}'", "invalid --warmup '{}'", v))?; }
            "--cooldown-ms" => { let v = next_val(args, &mut i, a)?; f.cooldown_ms = v.parse::<u64>().ok().filter(|&n| n <= 30_000).ok_or_else(|| tf!("неверное --cooldown-ms '{}'", "invalid --cooldown-ms '{}'", v))?; }
            "--max-jobs" => { let v = next_val(args, &mut i, a)?; f.max_jobs = Some(v.parse::<usize>().ok().filter(|&n| n >= 1).ok_or_else(|| tf!("неверное --max-jobs '{}'", "invalid --max-jobs '{}'", v))?); }
            "--affinity" => { let v = next_val(args, &mut i, a)?; f.affinity_mask = Some(parse_affinity(&v)?); }
            "--priority" => { let v = next_val(args, &mut i, a)?; f.priority_class = Some(parse_priority(&v)?); f.priority_name = v; }
            "--timeout-scale" => { let v = next_val(args, &mut i, a)?; f.timeout_scale = v.parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0).ok_or_else(|| tf!("неверное --timeout-scale '{}'", "invalid --timeout-scale '{}'", v))?; }
            "--prebuild-timeout-secs" => { let v = next_val(args, &mut i, a)?; f.prebuild_timeout_secs = v.parse::<u64>().ok().filter(|&n| n >= 10).ok_or_else(|| tf!("неверное --prebuild-timeout-secs '{}'", "invalid --prebuild-timeout-secs '{}'", v))?; }
            "--fail-fast" => f.fail_fast = true,
            "--redact-paths" => f.redact_paths = true,
            "--max-latency-pct" => { let v = next_val(args, &mut i, a)?; f.max_latency_pct = v.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).ok_or_else(|| tf!("неверное --max-latency-pct '{}'", "invalid --max-latency-pct '{}'", v))?; }
            "--max-ram-pct" => { let v = next_val(args, &mut i, a)?; f.max_ram_pct = v.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).ok_or_else(|| tf!("неверное --max-ram-pct '{}'", "invalid --max-ram-pct '{}'", v))?; }
            "--out" => f.out = Some(PathBuf::from(next_val(args, &mut i, a)?)),
            "--update-baseline" => f.update_baseline = Some(PathBuf::from(next_val(args, &mut i, a)?)),
            "--allow-live-vm" => f.allow_live_vm = true,
            "--dry-run" => f.dry_run = true,
            s if s.starts_with('-') => return Err(tf!("неизвестный флаг '{}'", "unknown flag '{}'", s)),
            s => f.positionals.push(s.to_owned()),
        }
        i += 1;
    }
    Ok(f)
}

fn load_catalog(path: Option<&Path>) -> Result<(Catalog, String), String> {
    match path {
        Some(p) => {
            let raw = fs::read_to_string(p).map_err(|e| tf!("не удалось прочитать каталог {}: {}", "failed to read catalog {}: {}", p.display(), e))?;
            let sha = pe::sha256_bytes(raw.as_bytes());
            Ok((Catalog::parse(&raw)?, sha))
        }
        None => Ok((Catalog::parse(DEFAULT_CATALOG_JSON)?, pe::sha256_bytes(DEFAULT_CATALOG_JSON.as_bytes()))),
    }
}

fn write_atomic(dest: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() { let _ = fs::create_dir_all(parent); }
    }
    let tmp = dest.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, content).map_err(|e| format!("write temp {}: {e}", tmp.display()))?;
    fs::rename(&tmp, dest).map_err(|e| { let _ = fs::remove_file(&tmp); format!("rename {} -> {}: {e}", tmp.display(), dest.display()) })
}

fn execute(args: &[String]) -> Result<ExitCode, (ExitCode, String)> {
    let Some(cmd) = args.first().map(String::as_str) else { print!("{}", usage_text()); return Ok(ExitCode::from(2)); };
    if matches!(cmd, "--help" | "-h" | "help") { print!("{}", usage_text()); return Ok(ExitCode::SUCCESS); }
    if matches!(cmd, "--version" | "-V") { println!("winrust-bench {}", env!("CARGO_PKG_VERSION")); return Ok(ExitCode::SUCCESS); }
    let bad = |e: String| (ExitCode::from(2), e);
    if cmd == "--probe-hold-ms" {
        let raw = args.get(1).ok_or_else(|| bad(t!("не указана длительность для --probe-hold-ms", "missing duration for --probe-hold-ms").into()))?;
        let ms = raw.parse::<u64>().ok().filter(|&n| n <= 5000).ok_or_else(|| bad(tf!("неверное --probe-hold-ms '{}'", "invalid --probe-hold-ms '{}'", raw)))?;
        thread::sleep(Duration::from_millis(ms));
        println!("winrust-bench probe ok ({ms} ms)");
        return Ok(ExitCode::SUCCESS);
    }
    if cmd == "--probe-spawn-sleeper" {
        let raw = args.get(1).ok_or_else(|| bad(t!("не указана длительность для --probe-spawn-sleeper", "missing duration for --probe-spawn-sleeper").into()))?;
        let ms = raw.parse::<u64>().ok().filter(|&n| n <= 15000).ok_or_else(|| bad(tf!("неверное --probe-spawn-sleeper '{}'", "invalid --probe-spawn-sleeper '{}'", raw)))?;
        let me = env::current_exe().map_err(|e| bad(e.to_string()))?;
        Command::new(me).args(["--probe-hold-ms", &ms.to_string()]).stdin(Stdio::null()).stdout(Stdio::inherit()).stderr(Stdio::inherit()).spawn().map_err(|e| bad(e.to_string()))?;
        println!("winrust-bench parent done");
        return Ok(ExitCode::SUCCESS);
    }
    let flags = parse_flags(&args[1..]).map_err(bad)?;
    let cwd = env::current_dir().map_err(|e| bad(tf!("ошибка текущего каталога: {}", "cwd error: {}", e)))?;

    match cmd {
        "doctor" => {
            let host = resources::probe_host(&cwd);
            let meta = resources::probe_metadata(&cwd, telemetry::harness_cpu_ms(), ReproContext::default());
            let redact_root = flags.redact_paths.then_some(cwd.as_path());
            println!("{}", report::render_doctor(&host, &meta, flags.fmt, redact_root));
            Ok(ExitCode::SUCCESS)
        }
        "list" => {
            let (cat, _) = load_catalog(flags.catalog.as_deref()).map_err(bad)?;
            let cases = cat.filter_cases(&flags.filter);
            println!("{}", report::render_list(&cat, &cases, flags.fmt));
            Ok(ExitCode::SUCCESS)
        }
        "plan" => {
            let (cat, _) = load_catalog(flags.catalog.as_deref()).map_err(bad)?;
            let host = resources::probe_host(&cwd);
            let cases = cat.filter_cases(&flags.filter);
            println!("{}", report::render_plan(&host, &cases, flags.max_jobs, flags.fmt));
            Ok(ExitCode::SUCCESS)
        }
        "gaps" => {
            let (cat, _) = load_catalog(flags.catalog.as_deref()).map_err(bad)?;
            println!("{}", report::render_gaps(&cat, flags.fmt));
            Ok(ExitCode::SUCCESS)
        }
        "run" => {
            if flags.catalog.is_some() && !flags.allow_custom_catalog {
                return Err(bad(t!("отказ от запуска команд из внешнего --catalog без --allow-custom-catalog", "refusing to execute commands from custom --catalog without --allow-custom-catalog").into()));
            }
            let (cat, cat_sha) = load_catalog(flags.catalog.as_deref()).map_err(bad)?;
            let host = resources::probe_host(&cwd);
            let cases = cat.filter_cases(&flags.filter);
            if cases.is_empty() { return Err(bad(t!("ни один кейс не подошёл под заданные фильтры", "no cases matched the provided filters").into())); }
            let opts = RunOptions {
                iterations: flags.iterations, warmup: flags.warmup, allow_live_vm: flags.allow_live_vm,
                dry_run: flags.dry_run, max_jobs: flags.max_jobs, cooldown_ms: flags.cooldown_ms,
                affinity_mask: flags.affinity_mask, priority_class: flags.priority_class,
                timeout_scale: flags.timeout_scale, prebuild_timeout_secs: flags.prebuild_timeout_secs,
                fail_fast: flags.fail_fast, runner_mode: flags.runner_mode, profile_mode: flags.profile_mode,
                profile_dir: flags.profile_dir.clone(), profile_keep_target: flags.profile_keep_target,
                require_profile_tools: flags.require_profile_tools,
            };
            let results = runner::run_cases(&cases, &cat, &host, &cwd, &opts);
            let repro = ReproContext {
                catalog_sha256: Some(cat_sha), cargo_build_jobs: flags.max_jobs,
                affinity_mask: flags.affinity_mask, priority: flags.priority_name.clone(),
                cooldown_ms: flags.cooldown_ms, profile_mode: flags.profile_mode.as_str().into(),
                runner_mode: flags.runner_mode.as_str().into(), iterations: flags.iterations,
                warmup: flags.warmup, redact_paths: flags.redact_paths,
            };
            let meta = resources::probe_metadata(&cwd, telemetry::harness_cpu_ms(), repro);
            let redact_root = flags.redact_paths.then_some(cwd.as_path());
            let all_pass = !opts.dry_run && !results.is_empty() && results.iter().all(|r| r.status == "PASS");
            // Refuse --update-baseline BEFORE writing --out so aliased paths cannot overwrite a good baseline.
            if flags.update_baseline.is_some() && !all_pass {
                return Err((ExitCode::from(1), t!("отказ от --update-baseline: не все кейсы завершились PASS", "refusing --update-baseline: not all selected cases passed").into()));
            }
            let rendered = report::render_run(&host, &meta, &results, opts.allow_live_vm, flags.fmt, flags.template, redact_root);
            let json = report::render_run(&host, &meta, &results, opts.allow_live_vm, Format::Json, flags.template, redact_root);
            let same_dest = match (flags.out.as_deref(), flags.update_baseline.as_deref()) {
                (Some(o), Some(b)) => fs::canonicalize(o).ok().zip(fs::canonicalize(b).ok()).is_some_and(|(a, c)| a == c) || o == b,
                _ => false,
            };
            if let Some(out) = flags.out.as_deref() {
                write_atomic(out, &json).map_err(|e| bad(tf!("не удалось записать {}: {}", "failed to write {}: {}", out.display(), e)))?;
            }
            if let Some(base_path) = flags.update_baseline.as_deref() {
                if !same_dest {
                    write_atomic(base_path, &json).map_err(bad)?;
                }
            }
            println!("{rendered}");
            let any_fail = results.iter().any(|r| matches!(r.status, "FAIL" | "REGRESSION"));
            let any_pass = results.iter().any(|r| r.status == "PASS");
            if any_fail { Ok(ExitCode::from(1)) } else if !opts.dry_run && !any_pass { Ok(ExitCode::from(3)) } else { Ok(ExitCode::SUCCESS) }
        }
        "compare" => {
            if flags.positionals.len() != 2 { return Err(bad(t!("compare требует <baseline.json> <candidate.json>", "compare requires <baseline.json> <candidate.json>").into())); }
            let base = fs::read_to_string(&flags.positionals[0]).map_err(|e| bad(tf!("чтение базового отчёта: {}", "read baseline: {}", e)))?;
            let cand = fs::read_to_string(&flags.positionals[1]).map_err(|e| bad(tf!("чтение отчёта кандидата: {}", "read candidate: {}", e)))?;
            let rows = compare::compare_reports(&base, &cand, flags.max_latency_pct, flags.max_ram_pct).map_err(bad)?;
            println!("{}", report::render_compare(&rows, flags.fmt));
            let any_fail = rows.iter().any(|r| matches!(r.status, "FAIL" | "REGRESSION" | "MISSING_CANDIDATE"));
            let any_pass = rows.iter().any(|r| r.status == "PASS");
            if any_fail { Ok(ExitCode::from(1)) } else if !any_pass { Ok(ExitCode::from(3)) } else { Ok(ExitCode::SUCCESS) }
        }
        other => Err(bad(tf!("неизвестная команда '{}'", "unknown command '{}'", other))),
    }
}

fn maybe_run_hyperfine_stub(args: &[String]) -> Option<ExitCode> {
    env::var_os("WINRUST_BENCH_HYPERFINE_STUB")?;
    let out = args.windows(2).find(|w| w[0] == "--export-json").map(|w| &w[1])?;
    let cmd = args.last().cloned().unwrap_or_default();
    let body = serde_json::json!({"results":[{"command":cmd,"mean":0.042,"stddev":0.002,"median":0.041,"min":0.040,"max":0.045,"user":0.020,"system":0.005}]}).to_string();
    Some(if fs::write(out, body).is_ok() { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

fn main() -> ExitCode {
    winrust_common::utf8_console();
    let args: Vec<String> = env::args().skip(1).collect();
    if let Some(code) = maybe_run_hyperfine_stub(&args) { return code; }
    match execute(&args) {
        Ok(code) => code,
        Err((code, msg)) => { eprintln!("winrust-bench: {msg}"); code }
    }
}
