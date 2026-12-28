//! Declarative catalog types for Windows replacement targets and runnable test/bench cases.
mod parse;

use std::collections::BTreeMap;

pub const DEFAULT_CATALOG_JSON: &str = include_str!("../../targets.json");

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

impl Catalog {
    pub fn parse(raw: &str) -> Result<Self, String> {
        parse::parse_catalog(raw)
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
    // Needs: none. Breadcrumb: tools/winrust-bench/src/catalog/parse.rs.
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
