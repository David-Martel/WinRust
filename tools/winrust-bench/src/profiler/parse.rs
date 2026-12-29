//! Parsers for `cargo llvm-lines`, `cargo bloat --message-format json`, `cargo llvm-cov --json`,
//! and `hyperfine --export-json`.
use super::ProfileHotspot;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct HyperfineStats {
    pub mean_ms: f64,
    pub stddev_ms: Option<f64>,
    pub median_ms: f64,
    pub min_ms: f64,
    pub max_ms: f64,
    pub user_ms: Option<f64>,
    pub system_ms: Option<f64>,
}

/// Parses `(total_lines, total_copies, top_hotspots)` from `cargo llvm-lines` stdout.
/// Safely skips any wrapper header lines emitted before the table.
pub fn parse_llvm_lines(stdout: &str, top_n: usize) -> (Option<u64>, Option<u64>, Vec<ProfileHotspot>) {
    let mut total_lines = None;
    let mut total_copies = None;
    let mut hotspots = Vec::new();
    for line in stdout.lines() {
        let t = line.trim();
        let cols: Vec<&str> = t.split_whitespace().collect();
        if cols.len() >= 3 && cols[2] == "(TOTAL)" {
            total_lines = cols[0].parse::<u64>().ok();
            total_copies = cols[1].parse::<u64>().ok();
            continue;
        }
        // Data row: <lines> (<pct>%, <cum>%) <copies> (<pct>%, <cum>%) <fn_name>
        if cols.len() >= 7 && cols[1].starts_with('(') && cols[4].starts_with('(') {
            if let (Ok(lines), Ok(copies)) = (cols[0].parse::<u64>(), cols[3].parse::<u64>()) {
                if hotspots.len() < top_n {
                    let name = cols[6..].join(" ");
                    hotspots.push(ProfileHotspot { name, value: lines, secondary: Some(copies), unit: "ir_lines" });
                }
            }
        }
    }
    (total_lines, total_copies, hotspots)
}

/// Parses `(file_bytes, text_bytes, top_hotspots)` from `cargo bloat --message-format json` stdout.
pub fn parse_bloat_json(stdout: &str, top_n: usize) -> (Option<u64>, Option<u64>, Vec<ProfileHotspot>) {
    for line in stdout.lines() {
        let t = line.trim();
        if !t.starts_with('{') { continue; }
        let Ok(v) = serde_json::from_str::<Value>(t) else { continue };
        let Some(file_bytes) = v.get("file-size").and_then(Value::as_u64) else { continue };
        let text_bytes = v.get("text-section-size").and_then(Value::as_u64);
        let mut hotspots = Vec::new();
        if let Some(arr) = v.get("functions").and_then(Value::as_array) {
            for f in arr.iter().take(top_n) {
                let Some(name) = f.get("name").and_then(Value::as_str) else { continue };
                let Some(size) = f.get("size").and_then(Value::as_u64) else { continue };
                hotspots.push(ProfileHotspot { name: name.to_owned(), value: size, secondary: None, unit: "bytes" });
            }
        }
        return (Some(file_bytes), text_bytes, hotspots);
    }
    (None, None, Vec::new())
}

/// Parses `(lines_pct, regions_pct, functions_pct)` from `cargo llvm-cov --json --summary-only`.
/// Guards against reversed brace positions and rejects non-finite or out-of-range percentages.
pub fn parse_llvm_cov_summary(stdout: &str) -> (Option<f64>, Option<f64>, Option<f64>) {
    let (Some(s), Some(e)) = (stdout.find('{'), stdout.rfind('}')) else { return (None, None, None) };
    if s > e { return (None, None, None); }
    let Some(slice) = stdout.get(s..=e) else { return (None, None, None) };
    let Ok(v) = serde_json::from_str::<Value>(slice) else { return (None, None, None) };
    let pct = |key: &str| {
        v.pointer(&format!("/data/0/totals/{key}/percent"))
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
    };
    (pct("lines"), pct("regions"), pct("functions"))
}

/// Parses the first result entry from `hyperfine --export-json`, converting seconds to ms.
pub fn parse_hyperfine_json(raw: &str) -> Option<HyperfineStats> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let r = v.get("results")?.as_array()?.first()?;
    let ms = |obj: &Value, key: &str| {
        let value = obj.get(key)?.as_f64()? * 1000.0;
        (value.is_finite() && value >= 0.0).then_some(value)
    };
    // Hyperfine 1.x stores seconds directly. In 2.x each metric declares its unit.
    let (wall, user_ms, system_ms) = if let Some(summary) = r.get("summary") {
        let seconds = |key: &str| {
            let metric = summary.get(key)?;
            (metric.get("unit")?.as_str()? == "second").then_some(metric)
        };
        let cpu = |key: &str| ms(seconds(key)?, "mean");
        (seconds("time_wall_clock")?, cpu("time_user"), cpu("time_system"))
    } else {
        (r, ms(r, "user"), ms(r, "system"))
    };
    Some(HyperfineStats {
        mean_ms: ms(wall, "mean")?,
        stddev_ms: ms(wall, "stddev"),
        median_ms: ms(wall, "median")?,
        min_ms: ms(wall, "min")?,
        max_ms: ms(wall, "max")?,
        user_ms,
        system_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Protects llvm-lines parsing against wrapper banner noise and malformed column shifts.
    // Detects losing TOTAL counts or misreading copies/name columns.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/profiler/parse.rs.
    #[test]
    fn parses_real_llvm_lines_table_output() {
        let sample = "\
  === Environment ===
  Lines                 Copies              Function name
  -----                 ------              -------------
  104806                2731                (TOTAL)
    1609 (1.5%,  1.5%)     1 (0.0%,  0.0%)  winrust_bench::catalog::parse::parse_catalog
    1233 (1.2%,  2.7%)     3 (0.1%,  0.1%)  winrust_bench::execute
";
        let (lines, copies, hot) = parse_llvm_lines(sample, 5);
        assert_eq!(lines, Some(104806));
        assert_eq!(copies, Some(2731));
        assert_eq!(hot.len(), 2);
        assert_eq!(hot[0].value, 1609);
        assert_eq!(hot[0].secondary, Some(1));
        assert_eq!(hot[0].name, "winrust_bench::catalog::parse::parse_catalog");
    }

    // Protects cargo-bloat JSON and cargo-llvm-cov JSON summary parsing against panics and bad %.
    // Detects reversed `} noise {` slice panics, malformed JSON, or out-of-range percentages.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/profiler/parse.rs.
    #[test]
    fn parses_bloat_json_and_llvm_cov_summary_safely() {
        let bloat = "=== Build ===\n{\"file-size\":1821184,\"text-section-size\":1326080,\"functions\":[{\"crate\":\"winrust_bench\",\"name\":\"parse_catalog\",\"size\":18132}]}\n";
        let (fb, tb, hot) = parse_bloat_json(bloat, 5);
        assert_eq!(fb, Some(1821184));
        assert_eq!(tb, Some(1326080));
        assert_eq!(hot.len(), 1);
        assert_eq!(hot[0].value, 18132);

        let cov = "prefix\n{\"data\":[{\"totals\":{\"lines\":{\"percent\":72.5},\"regions\":{\"percent\":68.0},\"functions\":{\"percent\":80.25}}}]}";
        assert_eq!(parse_llvm_cov_summary(cov), (Some(72.5), Some(68.0), Some(80.25)));
        assert_eq!(parse_llvm_cov_summary("} noise {"), (None, None, None));
        assert_eq!(parse_llvm_cov_summary("not json"), (None, None, None));
        let bad_pct = "{\"data\":[{\"totals\":{\"lines\":{\"percent\":150.0},\"regions\":{\"percent\":-5.0},\"functions\":{\"percent\":99.5}}}]}";
        assert_eq!(parse_llvm_cov_summary(bad_pct), (None, None, Some(99.5)));
    }

    // Protects: Hyperfine 2 wall time and independent CPU means.
    // Detects: mixing CPU and wall time, accepting unknown units, or losing wall data.
    // Needs: a reduced export with distinct user, system and wall samples.
    // Breadcrumb: tools/winrust-bench/src/profiler/parse.rs.
    #[test]
    fn hyperfine_summary_uses_wall_seconds_and_optional_cpu_means() -> Result<(), &'static str> {
        let raw = r#"{"results":[{"summary":{
            "time_wall_clock":{"unit":"second","count":3,"mean":0.0236061,"stddev":0.0004,
                "median":0.0237872,"min":0.0231441,"max":0.023887},
            "time_user":{"unit":"second","mean":0.015625},
            "time_system":{"unit":"second","mean":0.005}
        }}]}"#;
        let s = parse_hyperfine_json(raw).ok_or("missing summary")?;
        assert!((s.mean_ms - 23.6061).abs() < 1e-6);
        assert!((s.median_ms - 23.7872).abs() < 1e-6);
        assert!((s.min_ms - 23.1441).abs() < 1e-6);
        assert!((s.max_ms - 23.887).abs() < 1e-6);
        assert_eq!((s.user_ms, s.system_ms, s.stddev_ms), (Some(15.625), Some(5.0), Some(0.4)));
        assert!(parse_hyperfine_json(&raw.replacen("second", "minute", 1)).is_none());
        assert!(parse_hyperfine_json(&raw.replace("0.0236061", "1e307")).is_none());
        let partial = raw.replace("time_user", "unavailable").replace("0.005", "-1");
        let s = parse_hyperfine_json(&partial).ok_or("lost wall time")?;
        assert_eq!((s.user_ms, s.system_ms), (None, None));
        Ok(())
    }

    // Protects hyperfine JSON export parsing and seconds-to-milliseconds conversion.
    // Detects unit mismatch (reporting seconds as ms) or accepting negative/missing fields.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/profiler/parse.rs.
    #[test]
    fn parses_hyperfine_json_in_milliseconds() {
        let hf = r#"{"results":[{"command":"probe","mean":0.132,"stddev":0.004,"median":0.131,"user":0.01,"system":0.02,"min":0.128,"max":0.140}]}"#;
        let s = parse_hyperfine_json(hf).expect("valid hyperfine json");
        assert!((s.mean_ms - 132.0).abs() < 1e-6);
        assert!((s.median_ms - 131.0).abs() < 1e-6);
        assert!((s.min_ms - 128.0).abs() < 1e-6);
        assert!((s.max_ms - 140.0).abs() < 1e-6);
        assert!((s.stddev_ms.unwrap() - 4.0).abs() < 1e-6);
        assert!((s.user_ms.unwrap() - 10.0).abs() < 1e-6);
        assert!((s.system_ms.unwrap() - 20.0).abs() < 1e-6);
        assert!(parse_hyperfine_json("{}").is_none());
        assert!(parse_hyperfine_json(r#"{"results":[{"mean":-1.0,"median":1.0,"min":1.0,"max":1.0}]}"#).is_none());
    }
}
