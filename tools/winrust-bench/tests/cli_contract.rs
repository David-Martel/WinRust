//! Black-box CLI contract tests and positive controls for `winrust-bench`.
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_winrust-bench")
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("winrust-bench-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("create temp dir");
        Self(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(bin()).args(args).output().expect("execute winrust-bench");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

// Protects catalog consumers against measuring an unintended Cargo profile.
// Detects invalid options reaching discovery or execution, or error text on stdout.
// Needs only a temporary catalog. Breadcrumb: src/catalog/parse.rs and src/main.rs.
#[test]
fn catalog_commands_reject_invalid_profiles_and_agree_on_valid_inputs() {
    let tmp = TempDir::new("profile-contract");
    let file = tmp.0.join("catalog.json");
    let path = file.to_string_lossy();
    let mut catalog = serde_json::json!({
        "schema":"winrust.catalog.v1",
        "targets":[{"id":"probe-target","component":"c","windows_target":"w","parity":"partial"}],
        "cases":[{"id":"probe-case","target_id":"probe-target","lane":"bench","tier":"fast",
            "description":"d","cwd":".","timeout_secs":10,"requires_admin":false,"requires_live_vm":false,
            "prebuild":{"target_kind":"bin","target_name":"rs","profile":false}}]
    });
    fs::write(&file, catalog.to_string()).unwrap();
    for command in ["list", "plan", "gaps", "run"] {
        let mut args = vec![command, "--catalog", &path, "--format", "json"];
        if command == "run" { args.extend(["--allow-custom-catalog", "--dry-run"]); }
        let (code, out, err) = run_cli(&args);
        assert_eq!(code, 2, "{command}: {err}");
        assert!(out.is_empty(), "{command}: {out}");
        assert!(err.contains("cases[0].prebuild") && err.contains("profile"), "{command}: {err}");
    }
    catalog["cases"][0]["prebuild"]["profile"] = "bench".into();
    fs::write(&file, catalog.to_string()).unwrap();
    for (command, items, id) in [
        ("list", "cases", "probe-case"), ("plan", "plan", "probe-case"), ("gaps", "targets", "probe-target")
    ] {
        let (code, out, err) = run_cli(&[command, "--catalog", &path, "--format", "jsonl"]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(out.lines().count(), 1);
        let doc: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(doc["schema"], "winrust.harness.v1");
        assert_eq!(doc["command"], command);
        assert_eq!(doc[items][0]["id"], id);
        let (code, out, err) = run_cli(&[command, "--catalog", &path, "--format", "markdown"]);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains(id), "{command}: {out}");
    }
}

// Protects host probing and metadata JSON output for LLM and CI consumers.
// Detects missing resource/metadata fields or zero CPU/RAM values on Windows.
// Needs: none. Breadcrumb: tools/winrust-bench/src/resources.rs.
#[test]
fn doctor_outputs_valid_schema_metadata_and_live_host_metrics() {
    let (code, stdout, stderr) = run_cli(&["doctor", "--format", "json"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let v: Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(v["schema"], "winrust.harness.v1");
    assert!(v["host"]["cpus"].as_u64().unwrap_or(0) >= 1);
    assert!(v["host"]["total_ram_mib"].as_u64().unwrap_or(0) > 0);
    assert!(v["metadata"]["git_rev"].as_str().is_some());
    assert!(v["metadata"]["rustc_version"].as_str().is_some());
}

// Protects catalog discovery, gap reporting, and exclusive lane planning.
// Detects dropped parity categories, malformed JSON, or parallel benchmark plans.
// Needs: none. Breadcrumb: tools/winrust-bench/targets.json.
#[test]
fn list_plan_and_gaps_emit_valid_json_and_exclusive_bench_lane() {
    let (c1, out1, _) = run_cli(&["list", "--format", "json"]);
    assert_eq!(c1, 0);
    let list: Value = serde_json::from_str(&out1).unwrap();
    assert!(list["targets"].as_array().unwrap().iter().any(|t| t["parity"] == "future-unscoped"));

    let (c2, out2, _) = run_cli(&["gaps", "--format", "json"]);
    assert_eq!(c2, 0);
    let gaps: Value = serde_json::from_str(&out2).unwrap();
    assert!(gaps["targets"].as_array().unwrap().len() >= 10);

    let (c3, out3, _) = run_cli(&["plan", "--tier", "all", "--format", "json"]);
    assert_eq!(c3, 0);
    let plan: Value = serde_json::from_str(&out3).unwrap();
    for item in plan["plan"].as_array().unwrap() {
        let workers = item["workers"].as_u64().unwrap();
        if item["exclusive"].as_bool().unwrap() {
            assert_eq!(workers, 1, "exclusive case must use 1 worker: {item}");
        } else {
            assert!(workers >= 1);
        }
    }
}

// Protects the live-VM safety gate and distinct exit code 3 for zero-pass runs.
// Detects vacuous PASS or exit 0 when all selected cases are SKIP or NOT_IMPLEMENTED.
// Needs: none. Breadcrumb: tools/winrust-bench/src/main.rs.
#[test]
fn vm_case_returns_exit_3_for_skip_and_not_implemented() {
    let (code, stdout, stderr) = run_cli(&["run", "--case", "vm-install-rollback", "--format", "json"]);
    assert_eq!(code, 3, "stderr: {stderr}");
    let v: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["results"][0]["status"], "SKIP");

    let (code2, stdout2, stderr2) = run_cli(&["run", "--case", "vm-install-rollback", "--allow-live-vm", "--format", "json"]);
    assert_eq!(code2, 3, "stderr: {stderr2}");
    let v2: Value = serde_json::from_str(&stdout2).unwrap();
    assert_eq!(v2["results"][0]["status"], "NOT_IMPLEMENTED");
}

// Protects live telemetry sampling on a known child held alive for 120 ms.
// Detects missing handle/RAM peaks, lost low-N percentile flag, or fake zero metrics.
// Needs: none. Breadcrumb: tools/winrust-bench/src/telemetry.rs.
#[test]
fn self_probe_captures_live_handles_memory_and_low_n_flag() {
    let (code, stdout, stderr) = run_cli(&["run", "--case", "self-probe", "--iterations", "2", "--warmup", "0", "--format", "json"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let v: Value = serde_json::from_str(&stdout).unwrap();
    let r = &v["results"][0];
    assert_eq!(r["status"], "PASS");
    assert_eq!(r["percentiles_descriptive_only"], true);
    assert!(r["wall_ms"]["p50"].as_f64().unwrap() >= 100.0);
    assert!(r["handles"].as_u64().unwrap_or(0) > 0, "expected live handle count > 0: {r}");
    assert!(r["peak_working_set_kib"].as_u64().unwrap_or(0) > 0);
}

// Protects custom-catalog safety guard, zero-test rejection, failure exit 1, and compare rules.
// Detects executing untrusted catalogs, passing 0-test selectors, or hiding regressions/duplicates.
// Needs: temp dir. Breadcrumb: tools/winrust-bench/src/compare.rs.
#[test]
fn custom_catalog_guard_zero_test_fail_and_compare_positive_controls() {
    let tmp = TempDir::new("contract");
    let zero_cat = tmp.0.join("zero.json");
    fs::write(
        &zero_cat,
        r#"{"schema":"winrust.catalog.v1","targets":[{"id":"t","component":"c","windows_target":"w","parity":"partial"}],"cases":[{"id":"zero","target_id":"t","lane":"bench","tier":"fast","description":"zero test control","program":"pwsh","args":["-NoProfile","-Command","Write-Output 'test result: ok. 0 passed; 0 failed'"],"cwd":".","timeout_secs":15,"requires_admin":false,"requires_live_vm":false,"expect":{"exact_tests_passed":1}}]}"#,
    ).unwrap();
    // Refused without --allow-custom-catalog.
    let (guard_code, guard_out, _) = run_cli(&["run", "--catalog", &zero_cat.to_string_lossy()]);
    assert_eq!(guard_code, 2);
    assert!(guard_out.is_empty());
    // Allowed with --allow-custom-catalog, must FAIL because 0 != 1 passed.
    let (z_code, z_out, _) = run_cli(&["run", "--catalog", &zero_cat.to_string_lossy(), "--allow-custom-catalog", "--format", "json"]);
    assert_eq!(z_code, 1);
    let zv: Value = serde_json::from_str(&z_out).unwrap();
    assert_eq!(zv["results"][0]["status"], "FAIL");

    // Duplicate IDs rejected with exit 2.
    let dup = tmp.0.join("dup.json");
    fs::write(&dup, r#"{"schema":"winrust.harness.v1","results":[{"id":"a","status":"PASS"},{"id":"a","status":"PASS"}]}"#).unwrap();
    let (dup_code, _, _) = run_cli(&["compare", &dup.to_string_lossy(), &dup.to_string_lossy()]);
    assert_eq!(dup_code, 2);

    // Omitted candidate case -> MISSING_CANDIDATE (exit 1); new FAIL without baseline -> FAIL (exit 1).
    let base = tmp.0.join("base.json");
    let cand = tmp.0.join("cand.json");
    fs::write(&base, r#"{"schema":"winrust.harness.v1","results":[{"id":"old","status":"PASS","wall_ms":{"p50":5.0}}]}"#).unwrap();
    fs::write(&cand, r#"{"schema":"winrust.harness.v1","results":[{"id":"new-fail","status":"FAIL","wall_ms":{"p50":1.0}}]}"#).unwrap();
    let (cmp_code, cmp_out, _) = run_cli(&["compare", &base.to_string_lossy(), &cand.to_string_lossy(), "--format", "json"]);
    assert_eq!(cmp_code, 1);
    let cv: Value = serde_json::from_str(&cmp_out).unwrap();
    let arr = cv["results"].as_array().unwrap();
    assert!(arr.iter().any(|r| r["id"] == "old" && r["status"] == "MISSING_CANDIDATE"));
    assert!(arr.iter().any(|r| r["id"] == "new-fail" && r["status"] == "FAIL"));
}

// Protects deterministic exit code 2 for bad CLI invocations.
// Detects silent ignoring of unknown flags or emitting partial stdout on error.
// Needs: none. Breadcrumb: tools/winrust-bench/src/main.rs.
#[test]
fn invalid_flag_returns_exit_code_2_with_empty_stdout() {
    let (code, stdout, stderr) = run_cli(&["doctor", "--no-such-flag"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.contains("--no-such-flag"));
}

// Protects localized Markdown/CLI output while keeping JSON keys and status codes language-independent.
// Detects hardcoded English in human output or translated JSON schema fields.
// Needs: temp dir (`WINRUST_TEST_ROOT`, debug build only). Breadcrumb: tools/winrust-bench/src/report.rs.
#[test]
fn human_output_follows_lang_file_while_json_stays_language_independent() {
    let tmp = TempDir::new("i18n");
    let dir = tmp.0.join("WinRust");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("lang.txt"), "ru").unwrap();

    let run_with_lang = |args: &[&str]| {
        let out = Command::new(bin())
            .env("WINRUST_TEST_ROOT", &tmp.0)
            .args(args)
            .output()
            .expect("execute winrust-bench with WINRUST_TEST_ROOT");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    let (c_md, md_out, _) = run_with_lang(&["doctor", "--format", "markdown"]);
    assert_eq!(c_md, 0);
    assert!(md_out.contains("Профиль хоста"), "expected Russian heading, got: {md_out}");

    let (c_json, json_out, _) = run_with_lang(&["run", "--case", "vm-install-rollback", "--format", "json"]);
    assert_eq!(c_json, 3);
    let v: Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(v["schema"], "winrust.harness.v1");
    assert_eq!(v["results"][0]["status"], "SKIP");

    let (c_help, help_out, _) = run_with_lang(&["--help"]);
    assert_eq!(c_help, 0);
    assert!(help_out.contains("Использование:"), "expected Russian usage, got: {help_out}");
}

// Protects CLI subprocess runs from hanging when a grandchild inherits stdout and outlives its parent.
// Detects closing/joining readers before terminating the Job Object.
// Needs: none. Breadcrumb: tools/winrust-bench/src/telemetry.rs.
#[test]
fn probe_spawn_sleeper_helper_exits_promptly_under_runner() {
    let tmp = TempDir::new("descendant");
    let cat = tmp.0.join("desc.json");
    fs::write(
        &cat,
        r#"{"schema":"winrust.catalog.v1","targets":[{"id":"t","component":"c","windows_target":"w","parity":"partial"}],"cases":[{"id":"spawner","target_id":"t","lane":"bench","tier":"fast","description":"spawn sleeper","program":"SELF","args":["--probe-spawn-sleeper","4000"],"cwd":".","timeout_secs":10,"requires_admin":false,"requires_live_vm":false,"expect":{"output_contains":["winrust-bench parent done"]}}]}"#,
    ).unwrap();
    let start = std::time::Instant::now();
    let (code, stdout, stderr) = run_cli(&["run", "--catalog", &cat.to_string_lossy(), "--allow-custom-catalog", "--format", "json"]);
    let elapsed = start.elapsed();
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(elapsed < std::time::Duration::from_secs(3), "harness waited on grandchild pipe: {elapsed:?}");
    let v: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["results"][0]["status"], "PASS");
}

// Protects Phase 2 CLI controls, templates, atomic pass-only baseline writes, path redaction,
// and backward compatibility between Phase 1 and Phase 2 JSON reports.
// Detects overwriting baselines on SKIP/FAIL, leaking repo paths, or rejecting Phase 1 reports.
// Needs: temp dir. Breadcrumb: tools/winrust-bench/src/main.rs.
#[test]
fn phase2_controls_templates_baseline_guard_redaction_and_compat() {
    let tmp = TempDir::new("phase2");
    let baseline = tmp.0.join("baseline.json");
    let out_json = tmp.0.join("cand.json");

    // Negative control: --update-baseline must refuse on non-PASS (SKIP) even when --out aliases it.
    let sentinel = r#"{"sentinel":true}"#;
    let alias_base = tmp.0.join("sentinel.json");
    fs::write(&alias_base, sentinel).unwrap();
    let alias_dot = tmp.0.join(".").join("sentinel.json");
    let (skip_code, _, _) = run_cli(&[
        "run", "--case", "vm-install-rollback",
        "--out", &alias_dot.to_string_lossy(),
        "--update-baseline", &alias_base.to_string_lossy(),
    ]);
    assert_eq!(skip_code, 1);
    assert_eq!(fs::read_to_string(&alias_base).unwrap(), sentinel, "--out alias overwrote sentinel baseline");
    assert!(!baseline.exists(), "baseline must not be written when case is SKIP");

    // Positive control: --update-baseline writes atomically when all selected cases PASS, with controls & compact-llm template.
    let (ok_code, llm_out, stderr) = run_cli(&[
        "run", "--case", "self-probe", "--iterations", "2", "--warmup", "0",
        "--cooldown-ms", "15", "--affinity", "0x0F", "--priority", "above-normal",
        "--timeout-scale", "1.5", "--prebuild-timeout-secs", "60", "--fail-fast",
        "--runner", "cargo-test", "--template", "compact-llm", "--redact-paths",
        "--update-baseline", &baseline.to_string_lossy(),
        "--out", &out_json.to_string_lossy(),
    ]);
    assert_eq!(ok_code, 0, "stderr: {stderr}");
    assert!(baseline.is_file());
    assert!(llm_out.contains("PROVENANCE:"));
    assert!(llm_out.contains("VERDICT: pass=1 fail=0 skip=0"));
    assert!(llm_out.contains("SCOPE_LIMITS:"));

    // Verify pr-summary (atomically overwriting aliased --out/--update-baseline on PASS) and detailed-md render cleanly.
    let baseline_dot = tmp.0.join(".").join("baseline.json");
    let (pr_code, pr_out, pr_err) = run_cli(&[
        "run", "--case", "self-probe", "--iterations", "1", "--template", "pr-summary",
        "--out", &baseline_dot.to_string_lossy(),
        "--update-baseline", &baseline.to_string_lossy(),
    ]);
    assert_eq!(pr_code, 0, "stderr: {pr_err}");
    assert!(pr_out.contains("<details>"));
    assert!(baseline.is_file());
    let (det_code, det_out, _) = run_cli(&["run", "--case", "self-probe", "--iterations", "1", "--template", "detailed-md"]);
    assert_eq!(det_code, 0);
    assert!(det_out.contains("cycles="));

    // Verify Phase 2 JSON contains reproducibility block, dispersion stats, and cpu_cycles.
    let cand_raw = fs::read_to_string(&out_json).unwrap();
    let cand_v: Value = serde_json::from_str(&cand_raw).unwrap();
    assert!(cand_v["metadata"]["reproducibility"]["catalog_sha256"].as_str().is_some_and(|s| s.len() == 64));
    assert_eq!(cand_v["metadata"]["reproducibility"]["requested_affinity_mask"], "0xf");
    assert_eq!(cand_v["results"][0]["effective_jobs"], 1);
    assert!(cand_v["results"][0]["wall_ms"]["iqr"].as_f64().is_some());
    assert!(cand_v["results"][0]["cpu_cycles"].as_u64().is_some_and(|c| c > 0));

    // Backward compatibility: Phase 1 baseline (no cpu_cycles/reproducibility) compares cleanly vs Phase 2 candidate.
    // Reuse the candidate's own p50 and peak WS so host load cannot cause false latency/RAM regressions;
    // also include a negative control where a >10% slower candidate triggers REGRESSION (exit 1).
    let cand_p50 = cand_v["results"][0]["wall_ms"]["p50"].as_f64().unwrap();
    let cand_ws = cand_v["results"][0]["peak_working_set_kib"].as_u64().unwrap();
    let p1 = tmp.0.join("phase1.json");
    let p1_doc = serde_json::json!({
        "schema": "winrust.harness.v1",
        "results": [{
            "id": "self-probe", "status": "PASS",
            "wall_ms": { "p50": cand_p50 },
            "peak_working_set_kib": cand_ws,
        }],
    });
    fs::write(&p1, p1_doc.to_string()).unwrap();
    let (cmp_code, cmp_out, cmp_err) = run_cli(&["compare", &p1.to_string_lossy(), &out_json.to_string_lossy(), "--format", "json"]);
    assert_eq!(cmp_code, 0, "stderr: {cmp_err}");
    let cmp_v: Value = serde_json::from_str(&cmp_out).unwrap();
    assert_eq!(cmp_v["results"][0]["status"], "PASS");

    let p1_fast = tmp.0.join("phase1_fast.json");
    let p1_fast_doc = serde_json::json!({
        "schema": "winrust.harness.v1",
        "results": [{
            "id": "self-probe", "status": "PASS",
            "wall_ms": { "p50": (cand_p50 / 2.0).max(0.1) },
            "peak_working_set_kib": cand_ws,
        }],
    });
    fs::write(&p1_fast, p1_fast_doc.to_string()).unwrap();
    let (reg_code, reg_out, _) = run_cli(&["compare", &p1_fast.to_string_lossy(), &out_json.to_string_lossy(), "--format", "json"]);
    assert_eq!(reg_code, 1, "expected REGRESSION for >10% slower candidate vs v1 baseline");
    let reg_v: Value = serde_json::from_str(&reg_out).unwrap();
    assert_eq!(reg_v["results"][0]["status"], "REGRESSION");

    // Invalid Phase 2 flag values fail with exit code 2.
    for bad in [
        &["run", "--case", "self-probe", "--affinity", "0"][..],
        &["run", "--case", "self-probe", "--priority", "bogus"][..],
        &["run", "--case", "self-probe", "--profile", "bogus"][..],
        &["run", "--case", "self-probe", "--template", "bogus"][..],
        &["run", "--case", "self-probe", "--runner", "bogus"][..],
        &["run", "--case", "self-probe", "--timeout-scale", "0"][..],
    ] {
        let (c, out, _) = run_cli(bad);
        assert_eq!(c, 2, "expected exit 2 for {bad:?}");
        assert!(out.is_empty());
    }
}

// Protects Phase 3 hyperfine quoting/stubbed integration, missing-tool fallback, and doctor probes.
// Detects lossy backslash/apostrophe escaping or failing when hyperfine is absent from PATH.
// Needs: temp dir. Breadcrumb: tools/winrust-bench/src/profiler/extra.rs.
#[test]
fn phase3_hyperfine_and_doctor_tool_probes_work() {
    let tmp = TempDir::new("phase3");
    let (vc, vout, verr) = run_cli(&["--version"]);
    assert_eq!(vc, 0, "stderr: {verr}");
    assert_eq!(vout.trim(), "winrust-bench 0.3.0");
    let (dc, dout, derr) = run_cli(&["doctor", "--format", "json"]);
    assert_eq!(dc, 0, "stderr: {derr}");
    let dv: Value = serde_json::from_str(&dout).unwrap();
    assert!(dv["host"]["tools"]["cargo-flamegraph"].is_boolean());
    assert!(dv["host"]["tools"]["cargo-audit"].is_boolean());
    assert!(dv["host"]["tools"]["cargo-deny"].is_boolean());
    assert!(dv["host"]["tools"]["cargo-asm"].is_boolean());

    let stub_dir = tmp.0.join("stub-bin");
    fs::create_dir_all(&stub_dir).unwrap();
    let stub_src = stub_dir.join("hyperfine_stub.rs");
    let stub_exe = stub_dir.join("hyperfine.exe");
    fs::write(
        &stub_src,
        r#"use std::{env, fs};
fn json_str(s: &str) -> String { format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")) }
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    assert!(args.iter().any(|a| a == "--output=pipe"), "expected --output=pipe in hyperfine args: {args:?}");
    let out = args.windows(2).find(|w| w[0] == "--export-json").map(|w| &w[1]).expect("--export-json");
    let cmd = args.last().cloned().unwrap_or_default();
    let body = format!("{{\"results\":[{{\"command\":{},\"mean\":0.042,\"stddev\":0.002,\"median\":0.041,\"min\":0.040,\"max\":0.045,\"user\":0.020,\"system\":0.005}}]}}", json_str(&cmd));
    fs::write(out, body).unwrap();
}"#,
    ).unwrap();
    let mut rc = Command::new("rustc");
    rc.args(["--edition=2021", "-O", &stub_src.to_string_lossy(), "-o", &stub_exe.to_string_lossy()]);
    if let Some(vc) = std::env::var_os("VCToolsInstallDir") {
        let host = if cfg!(target_arch = "aarch64") { r"bin\Hostarm64\arm64\link.exe" } else { r"bin\HostX64\x64\link.exe" };
        let linker = std::path::PathBuf::from(vc).join(host);
        if linker.is_file() { rc.arg("-C").arg(format!("linker={}", linker.display())); }
    }
    let rustc = rc.output().expect("compile test-only hyperfine stub");
    assert!(rustc.status.success(), "stub rustc failed: {}", String::from_utf8_lossy(&rustc.stderr));
    let cat = tmp.0.join("hf.json");
    fs::write(
        &cat,
        r#"{"schema":"winrust.catalog.v1","targets":[{"id":"t","component":"c","windows_target":"w","parity":"partial"}],"cases":[{"id":"hf-quote","target_id":"t","lane":"bench","tier":"fast","description":"quote test","program":"SELF","args":["--version","foo\\bar","don't"],"cwd":".","timeout_secs":15,"requires_admin":false,"requires_live_vm":false}]}"#,
    ).unwrap();
    let out = Command::new(bin())
        .env("PATH", &stub_dir)
        .args([
            "run", "--catalog", &cat.to_string_lossy(), "--allow-custom-catalog",
            "--iterations", "2", "--warmup", "1",
            "--profile", "hyperfine", "--profile-dir", &tmp.0.to_string_lossy(), "--format", "json",
        ]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let hv: Value = serde_json::from_slice(&out.stdout).unwrap();
    let prof = &hv["results"][0]["profile"];
    assert_eq!(prof["mode"], "hyperfine");
    assert_eq!(prof["status"], "PASS");
    assert!(prof["median_ms"].as_f64().is_some_and(|m| m > 40.0));
    let art = fs::read_to_string(prof["artifact_path"].as_str().unwrap()).unwrap();
    let art_v: Value = serde_json::from_str(&art).unwrap();
    let cmd = art_v["results"][0]["command"].as_str().unwrap();
    assert!(cmd.contains(r"'foo\bar'"), "backslash lost: {cmd}");
    assert!(cmd.contains("'don'\\''t'"), "apostrophe escaping lost: {cmd}");

    // Empty PATH must degrade hyperfine cleanly to UNSUPPORTED.
    let empty_dir = tmp.0.join("empty-bin");
    fs::create_dir_all(&empty_dir).unwrap();
    let miss = Command::new(bin())
        .env("PATH", &empty_dir)
        .args([
            "run", "--case", "self-probe", "--iterations", "1",
            "--profile", "hyperfine", "--profile-dir", &tmp.0.to_string_lossy(), "--format", "json",
        ]).output().unwrap();
    assert_eq!(miss.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&miss.stderr));
    let mv: Value = serde_json::from_slice(&miss.stdout).unwrap();
    assert_eq!(mv["results"][0]["profile"]["status"], "UNSUPPORTED");
}
