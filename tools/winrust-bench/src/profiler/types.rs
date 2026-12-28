//! Shared types and JSON serialization for profiler reports.
use serde_json::json;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProfileMode {
    #[default]
    None,
    Samply,
    LlvmLines,
    Bloat,
    Timings,
    LlvmCov,
}

impl ProfileMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "samply" => Some(Self::Samply),
            "llvm-lines" => Some(Self::LlvmLines),
            "bloat" => Some(Self::Bloat),
            "timings" => Some(Self::Timings),
            "llvm-cov" => Some(Self::LlvmCov),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Samply => "samply",
            Self::LlvmLines => "llvm-lines",
            Self::Bloat => "bloat",
            Self::Timings => "timings",
            Self::LlvmCov => "llvm-cov",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProfileHotspot {
    pub name: String,
    pub value: u64,
    pub secondary: Option<u64>,
    pub unit: &'static str,
}

#[derive(Clone, Debug)]
pub struct ProfileReport {
    pub mode: &'static str,
    pub status: &'static str,
    pub message: Option<String>,
    pub artifact_path: Option<String>,
    pub syms_path: Option<String>,
    pub pdb_path: Option<String>,
    pub pdb_sha256: Option<String>,
    pub binary_sha256: Option<String>,
    pub wall_ms: Option<f64>,
    pub total_lines: Option<u64>,
    pub total_copies: Option<u64>,
    pub file_bytes: Option<u64>,
    pub text_bytes: Option<u64>,
    pub coverage_scope: Option<&'static str>,
    pub coverage_line_pct: Option<f64>,
    pub coverage_region_pct: Option<f64>,
    pub coverage_fn_pct: Option<f64>,
    pub hotspots: Vec<ProfileHotspot>,
}

impl ProfileReport {
    pub(super) fn unavailable(mode: ProfileMode, require_tools: bool, msg: String) -> Self {
        Self {
            mode: mode.as_str(),
            status: if require_tools { "FAIL" } else { "UNSUPPORTED" },
            message: Some(msg),
            artifact_path: None, syms_path: None, pdb_path: None, pdb_sha256: None, binary_sha256: None,
            wall_ms: None, total_lines: None, total_copies: None, file_bytes: None, text_bytes: None,
            coverage_scope: None, coverage_line_pct: None, coverage_region_pct: None, coverage_fn_pct: None,
            hotspots: Vec::new(),
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "mode": self.mode, "status": self.status, "message": self.message,
            "artifact_path": self.artifact_path, "syms_path": self.syms_path,
            "pdb_path": self.pdb_path, "pdb_sha256": self.pdb_sha256, "binary_sha256": self.binary_sha256,
            "wall_ms": self.wall_ms, "total_lines": self.total_lines, "total_copies": self.total_copies,
            "file_bytes": self.file_bytes, "text_bytes": self.text_bytes, "coverage_scope": self.coverage_scope,
            "coverage_line_pct": self.coverage_line_pct, "coverage_region_pct": self.coverage_region_pct,
            "coverage_fn_pct": self.coverage_fn_pct,
            "hotspots": self.hotspots.iter().map(|h| json!({
                "name": h.name, "value": h.value, "secondary": h.secondary, "unit": h.unit
            })).collect::<Vec<_>>(),
        })
    }
}
