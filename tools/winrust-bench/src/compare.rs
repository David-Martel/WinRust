//! Compare a candidate `winrust.harness.v1` JSON report against a baseline across the union of IDs.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct CompareRow {
    pub id: String,
    pub status: &'static str,
    pub baseline_p50_ms: Option<f64>,
    pub candidate_p50_ms: Option<f64>,
    pub latency_delta_pct: Option<f64>,
    pub baseline_ws_kib: Option<u64>,
    pub candidate_ws_kib: Option<u64>,
    pub ram_delta_pct: Option<f64>,
    pub baseline_cycles: Option<u64>,
    pub candidate_cycles: Option<u64>,
    pub cycles_delta_pct: Option<f64>,
    pub binary_delta_pct: Option<f64>,
    pub notes: Vec<String>,
}

fn delta_pct(base: f64, cand: f64) -> Option<f64> {
    if base <= 0.0 || !base.is_finite() || !cand.is_finite() {
        return None;
    }
    Some((cand - base) / base * 100.0)
}

fn index_results(raw: &str, label: &str) -> Result<BTreeMap<String, Value>, String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| format!("invalid {label} JSON: {e}"))?;
    let schema = root.get("schema").and_then(Value::as_str).unwrap_or("");
    if schema != "winrust.harness.v1" {
        return Err(format!("{label}: unsupported schema '{schema}' (expected 'winrust.harness.v1')"));
    }
    let arr = root.get("results").and_then(Value::as_array).ok_or_else(|| format!("{label}: missing 'results' array"))?;
    let mut map = BTreeMap::new();
    for (i, item) in arr.iter().enumerate() {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("{label}: results[{i}] missing or empty 'id'"))?;
        if map.insert(id.to_owned(), item.clone()).is_some() {
            return Err(format!("{label}: duplicate case id '{id}'"));
        }
    }
    Ok(map)
}

fn row_empty(id: &str, status: &'static str, b_p50: Option<f64>, c_p50: Option<f64>, b_ws: Option<u64>, c_ws: Option<u64>, note: String) -> CompareRow {
    CompareRow {
        id: id.to_owned(),
        status,
        baseline_p50_ms: b_p50,
        candidate_p50_ms: c_p50,
        latency_delta_pct: None,
        baseline_ws_kib: b_ws,
        candidate_ws_kib: c_ws,
        ram_delta_pct: None,
        baseline_cycles: None,
        candidate_cycles: None,
        cycles_delta_pct: None,
        binary_delta_pct: None,
        notes: vec![note],
    }
}

pub fn compare_reports(base_raw: &str, cand_raw: &str, max_latency_pct: f64, max_ram_pct: f64) -> Result<Vec<CompareRow>, String> {
    let base = index_results(base_raw, "baseline")?;
    let cand = index_results(cand_raw, "candidate")?;
    let ids: BTreeSet<&String> = base.keys().chain(cand.keys()).collect();
    let mut rows = Vec::with_capacity(ids.len());

    for id in ids {
        let b_opt = base.get(id);
        let c_opt = cand.get(id);
        let b_status = b_opt.and_then(|v| v.get("status")).and_then(Value::as_str);
        let b_p50 = b_opt.and_then(|v| v.pointer("/wall_ms/p50")).and_then(Value::as_f64);
        let b_ws = b_opt.and_then(|v| v.get("peak_working_set_kib")).and_then(Value::as_u64);
        let Some(c) = c_opt else {
            rows.push(row_empty(id, "MISSING_CANDIDATE", b_p50, None, b_ws, None, "present in baseline but omitted from candidate".into()));
            continue;
        };
        let c_status = c.get("status").and_then(Value::as_str).unwrap_or("UNKNOWN");
        let c_p50 = c.pointer("/wall_ms/p50").and_then(Value::as_f64);
        let c_ws = c.get("peak_working_set_kib").and_then(Value::as_u64);
        // Propagate candidate failures immediately, even if no baseline exists.
        if matches!(c_status, "FAIL" | "REGRESSION") {
            rows.push(row_empty(id, if c_status == "FAIL" { "FAIL" } else { "REGRESSION" }, b_p50, c_p50, b_ws, c_ws, format!("candidate status is {c_status}")));
            continue;
        }
        if matches!(c_status, "SKIP" | "UNSUPPORTED" | "NOT_IMPLEMENTED") {
            let status = if b_status == Some("PASS") { "REGRESSION" } else { "UNCOMPARABLE" };
            rows.push(row_empty(id, status, b_p50, c_p50, b_ws, c_ws, format!("candidate status is {c_status}")));
            continue;
        }
        if c_status != "PASS" {
            rows.push(row_empty(id, "UNCOMPARABLE", b_p50, c_p50, b_ws, c_ws, format!("unknown candidate status '{c_status}'")));
            continue;
        }
        let Some(b) = b_opt else {
            rows.push(row_empty(id, "MISSING_BASELINE", None, c_p50, None, c_ws, "no matching case in baseline report".into()));
            continue;
        };
        if b_status != Some("PASS") || b_p50.is_none_or(|v| v <= 0.0) || c_p50.is_none_or(|v| v <= 0.0) {
            rows.push(row_empty(id, "UNCOMPARABLE", b_p50, c_p50, b_ws, c_ws, format!("non-comparable baseline status {:?} or non-positive p50", b_status)));
            continue;
        }

        let lat_d = b_p50.zip(c_p50).and_then(|(bv, cv)| delta_pct(bv, cv));
        let ram_d = b_ws.zip(c_ws).and_then(|(bv, cv)| delta_pct(bv as f64, cv as f64));
        let mut notes = Vec::new();
        let mut regressed = false;
        if let Some(d) = lat_d {
            if d > max_latency_pct { regressed = true; notes.push(format!("p50 latency +{d:.1}% > {max_latency_pct:.1}%")); }
        }
        if let Some(d) = ram_d {
            if d > max_ram_pct { regressed = true; notes.push(format!("peak WS +{d:.1}% > {max_ram_pct:.1}%")); }
        }
        if let (Some(bh), Some(ch)) = (b.get("handles").and_then(Value::as_u64), c.get("handles").and_then(Value::as_u64)) {
            if bh > 0 && ch > bh + 10 { regressed = true; notes.push(format!("handles {bh} -> {ch}")); }
        }
        let b_cyc = b.get("cpu_cycles").and_then(Value::as_u64);
        let c_cyc = c.get("cpu_cycles").and_then(Value::as_u64);
        let cyc_d = b_cyc.zip(c_cyc).and_then(|(bv, cv)| delta_pct(bv as f64, cv as f64));
        let mut bin_d = None;
        if let (Some(bb), Some(cb)) = (b.get("binary_bytes").and_then(Value::as_u64), c.get("binary_bytes").and_then(Value::as_u64)) {
            bin_d = delta_pct(bb as f64, cb as f64);
            if let Some(d) = bin_d {
                if d > 15.0 { notes.push(format!("binary size +{d:.1}%")); }
            }
        }
        rows.push(CompareRow {
            id: id.clone(),
            status: if regressed { "REGRESSION" } else { "PASS" },
            baseline_p50_ms: b_p50,
            candidate_p50_ms: c_p50,
            latency_delta_pct: lat_d,
            baseline_ws_kib: b_ws,
            candidate_ws_kib: c_ws,
            ram_delta_pct: ram_d,
            baseline_cycles: b_cyc,
            candidate_cycles: c_cyc,
            cycles_delta_pct: cyc_d,
            binary_delta_pct: bin_d,
            notes,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rep(items: &str) -> String {
        format!(r#"{{"schema":"winrust.harness.v1","results":[{items}]}}"#)
    }

    // Protects comparison against duplicate/missing IDs, dropped cases, and hidden failures.
    // Detects overwriting duplicates, omitting baseline-only IDs, or hiding new FAIL as MISSING_BASELINE.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/compare.rs.
    #[test]
    fn compare_validates_ids_unions_reports_and_propagates_failures_first() {
        let dup = rep(r#"{"id":"a","status":"PASS"},{"id":"a","status":"PASS"}"#);
        assert!(compare_reports(&dup, &dup, 10.0, 10.0).is_err());
        let no_id = rep(r#"{"status":"PASS"}"#);
        assert!(compare_reports(&no_id, &no_id, 10.0, 10.0).is_err());

        let base = rep(r#"{"id":"kept","status":"PASS","wall_ms":{"p50":10.0},"peak_working_set_kib":1000},{"id":"dropped","status":"PASS","wall_ms":{"p50":5.0}}"#);
        let cand = rep(r#"{"id":"kept","status":"PASS","wall_ms":{"p50":15.0},"peak_working_set_kib":1000},{"id":"new-fail","status":"FAIL","wall_ms":{"p50":1.0}}"#);
        let rows = compare_reports(&base, &cand, 10.0, 10.0).unwrap();
        let by_id: BTreeMap<_, _> = rows.iter().map(|r| (r.id.as_str(), r.status)).collect();
        assert_eq!(by_id["dropped"], "MISSING_CANDIDATE");
        assert_eq!(by_id["kept"], "REGRESSION");
        assert_eq!(by_id["new-fail"], "FAIL");

        let cand_ni = rep(r#"{"id":"kept","status":"NOT_IMPLEMENTED"}"#);
        let ni_rows = compare_reports(&base, &cand_ni, 10.0, 10.0).unwrap();
        assert_eq!(ni_rows.iter().find(|r| r.id == "kept").unwrap().status, "REGRESSION");
    }
}
