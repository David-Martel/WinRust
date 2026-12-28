//! Declarative catalog of Windows replacement targets and runnable test/bench cases.
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

pub const DEFAULT_CATALOG_JSON: &str = include_str!("../targets.json");
const EXPECTED_SCHEMA: &str = "winrust.catalog.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane { Unit, Functional, Bench, Differential, E2eIsolated, E2eVm }

impl Lane {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "unit" => Some(Self::Unit),
            "functional" => Some(Self::Functional),
            "bench" => Some(Self::Bench),
            "differential" => Some(Self::Differential),
            "e2e-isolated" => Some(Self::E2eIsolated),
            "e2e-vm" => Some(Self::E2eVm),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Functional => "functional",
            Self::Bench => "bench",
            Self::Differential => "differential",
            Self::E2eIsolated => "e2e-isolated",
            Self::E2eVm => "e2e-vm",
        }
    }

    pub fn is_exclusive(self) -> bool {
        matches!(self, Self::Bench | Self::Differential | Self::E2eIsolated | Self::E2eVm)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parity { Implemented, Partial, Planned, FutureUnscoped }

impl Parity {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "implemented" => Some(Self::Implemented),
            "partial" => Some(Self::Partial),
            "planned" => Some(Self::Planned),
            "future-unscoped" => Some(Self::FutureUnscoped),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Implemented => "implemented",
            Self::Partial => "partial",
            Self::Planned => "planned",
            Self::FutureUnscoped => "future-unscoped",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Budgets {
    pub max_p50_ms: Option<f64>,
    pub max_peak_ws_mib: Option<f64>,
    pub max_handles: Option<u32>,
    pub max_binary_kib: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct ExpectSpec {
    pub exact_tests_passed: Option<u64>,
    pub min_tests_passed: Option<u64>,
    pub output_contains: Vec<String>,
    pub expected_search_hits: BTreeMap<String, (u64, u64)>,
}

#[derive(Clone, Debug, Default)]
pub struct FixtureInfo {
    pub seed: Option<String>,
    pub count: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct PrebuildSpec {
    pub manifest_path: Option<String>,
    pub package: Option<String>,
    pub profile: Option<String>,
    pub target_kind: String,
    pub target_name: String,
    pub extra_args: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct TargetEntry {
    pub id: String,
    pub component: String,
    pub windows_target: String,
    pub parity: Parity,
    pub implemented_capabilities: Vec<String>,
    pub missing_capabilities: Vec<String>,
    pub budgets: Budgets,
}

#[derive(Clone, Debug)]
pub struct CaseEntry {
    pub id: String,
    pub target_id: String,
    pub lane: Lane,
    pub tier: String,
    pub description: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub timeout_secs: u64,
    pub requires_admin: bool,
    pub requires_live_vm: bool,
    pub artifact: Option<String>,
    pub prebuild: Option<PrebuildSpec>,
    pub expect: ExpectSpec,
    pub fixture: Option<FixtureInfo>,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    pub schema: String,
    pub targets: Vec<TargetEntry>,
    pub cases: Vec<CaseEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub target: Option<String>,
    pub lane: Option<Lane>,
    pub case_id: Option<String>,
    pub tier: Option<String>,
}

fn check_keys(obj: &Value, allowed: &[&str], ctx: &str) -> Result<(), String> {
    let map = obj.as_object().ok_or_else(|| format!("{ctx}: expected JSON object"))?;
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{ctx}: unknown key '{key}'"));
        }
    }
    Ok(())
}

fn req_str(obj: &Value, key: &str, ctx: &str) -> Result<String, String> {
    obj.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned)
        .ok_or_else(|| format!("{ctx}: missing or empty string '{key}'"))
}

fn req_bool(obj: &Value, key: &str, ctx: &str) -> Result<bool, String> {
    obj.get(key).and_then(Value::as_bool).ok_or_else(|| format!("{ctx}: missing or non-boolean '{key}'"))
}

fn req_str_vec(obj: &Value, key: &str, ctx: &str) -> Result<Vec<String>, String> {
    let Some(v) = obj.get(key) else { return Ok(Vec::new()) };
    let arr = v.as_array().ok_or_else(|| format!("{ctx}: '{key}' must be an array of strings"))?;
    arr.iter().map(|it| it.as_str().map(str::to_owned).ok_or_else(|| format!("{ctx}: '{key}' elements must be strings"))).collect()
}

fn opt_pos_f64(obj: &Value, key: &str, ctx: &str) -> Result<Option<f64>, String> {
    let Some(v) = obj.get(key) else { return Ok(None) };
    let n = v.as_f64().ok_or_else(|| format!("{ctx}: '{key}' must be a number"))?;
    if !n.is_finite() || n <= 0.0 { return Err(format!("{ctx}: '{key}' must be positive")); }
    Ok(Some(n))
}

fn opt_pos_u64(obj: &Value, key: &str, ctx: &str) -> Result<Option<u64>, String> {
    let Some(v) = obj.get(key) else { return Ok(None) };
    let n = v.as_u64().ok_or_else(|| format!("{ctx}: '{key}' must be an unsigned integer"))?;
    if n == 0 { return Err(format!("{ctx}: '{key}' must be positive")); }
    Ok(Some(n))
}

fn parse_prebuild(v: &Value, ctx: &str) -> Result<PrebuildSpec, String> {
    check_keys(v, &["manifest_path", "package", "profile", "target_kind", "target_name", "extra_args"], ctx)?;
    let target_kind = req_str(v, "target_kind", ctx)?;
    if !matches!(target_kind.as_str(), "bin" | "lib" | "test") {
        return Err(format!("{ctx}: unsupported target_kind '{target_kind}'"));
    }
    Ok(PrebuildSpec {
        manifest_path: v.get("manifest_path").and_then(Value::as_str).map(str::to_owned),
        package: v.get("package").and_then(Value::as_str).map(str::to_owned),
        profile: v.get("profile").and_then(Value::as_str).map(str::to_owned),
        target_kind,
        target_name: req_str(v, "target_name", ctx)?,
        extra_args: req_str_vec(v, "extra_args", ctx)?,
    })
}

fn parse_expect(v: &Value, ctx: &str) -> Result<ExpectSpec, String> {
    check_keys(v, &["exact_tests_passed", "min_tests_passed", "output_contains", "expected_search_hits"], ctx)?;
    let mut expected_search_hits = BTreeMap::new();
    if let Some(m) = v.get("expected_search_hits") {
        let obj = m.as_object().ok_or_else(|| format!("{ctx}: 'expected_search_hits' must be an object"))?;
        for (term, pair) in obj {
            let arr = pair.as_array().filter(|a| a.len() == 2)
                .ok_or_else(|| format!("{ctx}: expected_search_hits['{term}'] must be [plain, excl]"))?;
            let plain = arr[0].as_u64().ok_or_else(|| format!("{ctx}: expected_search_hits['{term}'][0] must be integer"))?;
            let excl = arr[1].as_u64().ok_or_else(|| format!("{ctx}: expected_search_hits['{term}'][1] must be integer"))?;
            expected_search_hits.insert(term.clone(), (plain, excl));
        }
    }
    Ok(ExpectSpec {
        exact_tests_passed: v.get("exact_tests_passed").map(|x| x.as_u64().ok_or_else(|| format!("{ctx}: 'exact_tests_passed' must be integer"))).transpose()?,
        min_tests_passed: v.get("min_tests_passed").map(|x| x.as_u64().ok_or_else(|| format!("{ctx}: 'min_tests_passed' must be integer"))).transpose()?,
        output_contains: req_str_vec(v, "output_contains", ctx)?,
        expected_search_hits,
    })
}

fn parse_fixture(v: &Value, ctx: &str) -> Result<FixtureInfo, String> {
    check_keys(v, &["seed", "count"], ctx)?;
    Ok(FixtureInfo {
        seed: v.get("seed").and_then(Value::as_str).map(str::to_owned),
        count: opt_pos_u64(v, "count", ctx)?,
    })
}

impl Catalog {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let root: Value = serde_json::from_str(raw).map_err(|e| format!("invalid catalog JSON: {e}"))?;
        check_keys(&root, &["schema", "targets", "cases"], "catalog")?;
        let schema = req_str(&root, "schema", "catalog")?;
        if schema != EXPECTED_SCHEMA {
            return Err(format!("unsupported catalog schema '{schema}' (expected '{EXPECTED_SCHEMA}')"));
        }
        let target_arr = root.get("targets").and_then(Value::as_array).ok_or("catalog: missing 'targets' array")?;
        let mut target_ids = HashSet::new();
        let mut targets = Vec::with_capacity(target_arr.len());
        for (i, item) in target_arr.iter().enumerate() {
            let ctx = format!("targets[{i}]");
            check_keys(item, &["id", "component", "windows_target", "parity", "implemented_capabilities", "missing_capabilities", "budgets"], &ctx)?;
            let id = req_str(item, "id", &ctx)?;
            if !target_ids.insert(id.clone()) { return Err(format!("{ctx}: duplicate target id '{id}'")); }
            let parity_s = req_str(item, "parity", &ctx)?;
            let parity = Parity::parse(&parity_s).ok_or_else(|| format!("{ctx}: unknown parity '{parity_s}'"))?;
            let budgets = match item.get("budgets") {
                Some(b) => {
                    check_keys(b, &["max_p50_ms", "max_peak_ws_mib", "max_handles", "max_binary_kib"], &format!("{ctx}.budgets"))?;
                    Budgets {
                        max_p50_ms: opt_pos_f64(b, "max_p50_ms", &ctx)?,
                        max_peak_ws_mib: opt_pos_f64(b, "max_peak_ws_mib", &ctx)?,
                        max_handles: opt_pos_u64(b, "max_handles", &ctx)?.map(|n| n.min(u32::MAX as u64) as u32),
                        max_binary_kib: opt_pos_u64(b, "max_binary_kib", &ctx)?,
                    }
                }
                None => Budgets::default(),
            };
            targets.push(TargetEntry {
                id,
                component: req_str(item, "component", &ctx)?,
                windows_target: req_str(item, "windows_target", &ctx)?,
                parity,
                implemented_capabilities: req_str_vec(item, "implemented_capabilities", &ctx)?,
                missing_capabilities: req_str_vec(item, "missing_capabilities", &ctx)?,
                budgets,
            });
        }
        let case_arr = root.get("cases").and_then(Value::as_array).ok_or("catalog: missing 'cases' array")?;
        let mut case_ids = HashSet::new();
        let mut cases = Vec::with_capacity(case_arr.len());
        for (i, item) in case_arr.iter().enumerate() {
            let ctx = format!("cases[{i}]");
            check_keys(item, &["id", "target_id", "lane", "tier", "description", "program", "args", "cwd", "timeout_secs", "requires_admin", "requires_live_vm", "artifact", "prebuild", "expect", "fixture"], &ctx)?;
            let id = req_str(item, "id", &ctx)?;
            if !case_ids.insert(id.clone()) { return Err(format!("{ctx}: duplicate case id '{id}'")); }
            let target_id = req_str(item, "target_id", &ctx)?;
            if !target_ids.contains(&target_id) { return Err(format!("{ctx}: unknown target_id '{target_id}'")); }
            let lane_s = req_str(item, "lane", &ctx)?;
            let lane = Lane::parse(&lane_s).ok_or_else(|| format!("{ctx}: unknown lane '{lane_s}'"))?;
            let timeout_secs = opt_pos_u64(item, "timeout_secs", &ctx)?.ok_or_else(|| format!("{ctx}: missing 'timeout_secs'"))?;
            let requires_admin = req_bool(item, "requires_admin", &ctx)?;
            let requires_live_vm = req_bool(item, "requires_live_vm", &ctx)?;
            if lane == Lane::E2eVm && !requires_live_vm {
                return Err(format!("{ctx}: lane 'e2e-vm' requires requires_live_vm=true"));
            }
            let prebuild = item.get("prebuild").map(|p| parse_prebuild(p, &format!("{ctx}.prebuild"))).transpose()?;
            let program = if prebuild.is_some() {
                item.get("program").and_then(Value::as_str).unwrap_or("PREBUILT").to_owned()
            } else {
                req_str(item, "program", &ctx)?
            };
            cases.push(CaseEntry {
                id,
                target_id,
                lane,
                tier: req_str(item, "tier", &ctx)?,
                description: req_str(item, "description", &ctx)?,
                program,
                args: req_str_vec(item, "args", &ctx)?,
                cwd: req_str(item, "cwd", &ctx)?,
                timeout_secs,
                requires_admin,
                requires_live_vm,
                artifact: item.get("artifact").and_then(Value::as_str).map(str::to_owned),
                prebuild,
                expect: item.get("expect").map(|e| parse_expect(e, &format!("{ctx}.expect"))).transpose()?.unwrap_or_default(),
                fixture: item.get("fixture").map(|f| parse_fixture(f, &format!("{ctx}.fixture"))).transpose()?,
            });
        }
        Ok(Self { schema, targets, cases })
    }

    pub fn target(&self, id: &str) -> Option<&TargetEntry> {
        self.targets.iter().find(|t| t.id == id)
    }

    pub fn filter_cases(&self, f: &Filter) -> Vec<&CaseEntry> {
        self.cases.iter()
            .filter(|c| f.target.as_deref().is_none_or(|t| c.target_id == t))
            .filter(|c| f.lane.is_none_or(|l| c.lane == l))
            .filter(|c| f.case_id.as_deref().is_none_or(|id| c.id == id))
            .filter(|c| f.tier.as_deref().is_none_or(|tier| tier == "all" || c.tier == tier))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Protects the embedded WinRust target and case catalog against schema regressions.
    // Detects broken JSON, duplicate IDs, unknown keys, or missing VM gates.
    // Needs: none. Breadcrumb: tools/winrust-bench/targets.json.
    #[test]
    fn embedded_catalog_is_valid_and_covers_future_targets() {
        let cat = Catalog::parse(DEFAULT_CATALOG_JSON).expect("embedded catalog must parse");
        assert!(cat.targets.iter().any(|t| t.parity == Parity::Implemented));
        assert!(cat.targets.iter().any(|t| t.parity == Parity::Partial));
        assert!(cat.targets.iter().any(|t| t.parity == Parity::FutureUnscoped));
        assert!(cat.cases.iter().any(|c| c.id == "vm-install-rollback" && c.requires_live_vm));
    }

    // Protects fail-closed validation against missing safety gates, bad types, and unknown keys.
    // Detects e2e-vm cases omitting requires_live_vm=true or non-string args passing silently.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/catalog.rs.
    #[test]
    fn parse_fails_closed_on_missing_gates_bad_args_and_unknown_keys() {
        let t = r#"[{"id":"t","component":"c","windows_target":"w","parity":"partial"}]"#;
        let vm_false = format!(r#"{{"schema":"winrust.catalog.v1","targets":{t},"cases":[{{"id":"v","target_id":"t","lane":"e2e-vm","tier":"e2e-vm","description":"d","program":"p","cwd":".","timeout_secs":10,"requires_admin":false,"requires_live_vm":false}}]}}"#);
        assert!(Catalog::parse(&vm_false).is_err());
        let bad_args = format!(r#"{{"schema":"winrust.catalog.v1","targets":{t},"cases":[{{"id":"v","target_id":"t","lane":"unit","tier":"fast","description":"d","program":"p","args":[123],"cwd":".","timeout_secs":10,"requires_admin":false,"requires_live_vm":false}}]}}"#);
        assert!(Catalog::parse(&bad_args).is_err());
        let extra_key = format!(r#"{{"schema":"winrust.catalog.v1","targets":{t},"cases":[{{"id":"v","target_id":"t","lane":"unit","tier":"fast","description":"d","program":"p","cwd":".","timeout_secs":10,"requires_admin":false,"requires_live_vm":false,"typo":1}}]}}"#);
        assert!(Catalog::parse(&extra_key).is_err());
        let missing_gate = format!(r#"{{"schema":"winrust.catalog.v1","targets":{t},"cases":[{{"id":"v","target_id":"t","lane":"unit","tier":"fast","description":"d","program":"p","cwd":".","timeout_secs":10}}]}}"#);
        assert!(Catalog::parse(&missing_gate).is_err());
    }
}
