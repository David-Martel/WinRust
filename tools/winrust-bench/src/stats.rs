//! Consistent latency percentile and resource median aggregation.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LatencyStats {
    pub min: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

/// Linearly interpolated percentile on a non-empty sorted slice (`p` in `0.0..=1.0`).
fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = (sorted.len() - 1) as f64 * p.clamp(0.0, 1.0);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
    }
}

pub fn latency_stats(values: &[f64]) -> LatencyStats {
    if values.is_empty() {
        return LatencyStats::default();
    }
    let mut vals = values.to_vec();
    vals.sort_by(|a, b| a.total_cmp(b));
    LatencyStats {
        min: vals[0],
        p50: percentile_sorted(&vals, 0.50),
        p95: percentile_sorted(&vals, 0.95),
        p99: percentile_sorted(&vals, 0.99),
        max: vals[vals.len() - 1],
    }
}

pub fn median_f64(mut vals: Vec<f64>) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    percentile_sorted(&vals, 0.50)
}

pub fn median_u64(mut vals: Vec<u64>) -> u64 {
    if vals.is_empty() {
        return 0;
    }
    vals.sort_unstable();
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        vals[mid - 1].midpoint(vals[mid])
    }
}

pub fn median_u32(mut vals: Vec<u32>) -> u32 {
    if vals.is_empty() {
        return 0;
    }
    vals.sort_unstable();
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        vals[mid - 1].midpoint(vals[mid])
    }
}

pub fn median_opt_f64(vals: impl IntoIterator<Item = Option<f64>>) -> Option<f64> {
    let present: Vec<f64> = vals.into_iter().flatten().filter(|v| v.is_finite()).collect();
    (!present.is_empty()).then(|| median_f64(present))
}

pub fn median_opt_u64(vals: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    let present: Vec<u64> = vals.into_iter().flatten().collect();
    (!present.is_empty()).then(|| median_u64(present))
}

pub fn median_opt_u32(vals: impl IntoIterator<Item = Option<u32>>) -> Option<u32> {
    let present: Vec<u32> = vals.into_iter().flatten().collect();
    (!present.is_empty()).then(|| median_u32(present))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Protects identical odd/even median semantics across wall time and integer resources.
    // Detects skew where p50([10, 100]) disagrees with resource median([10, 100]).
    // Needs: none. Breadcrumb: tools/winrust-bench/src/stats.rs.
    #[test]
    fn even_and_odd_medians_match_across_types() {
        let even = latency_stats(&[100.0, 10.0]);
        assert_eq!((even.min, even.p50, even.max), (10.0, 55.0, 100.0));
        assert_eq!(median_f64(vec![100.0, 10.0]), 55.0);
        assert_eq!(median_u64(vec![100, 10]), 55);
        assert_eq!(median_u32(vec![100, 10]), 55);

        let odd = latency_stats(&[50.0, 10.0, 30.0, 20.0, 40.0]);
        assert_eq!((odd.min, odd.p50, odd.max), (10.0, 30.0, 50.0));
        assert!(odd.p95 >= odd.p50 && odd.p99 >= odd.p95 && odd.p99 <= odd.max);
        assert_eq!(median_u64(vec![50, 10, 30, 20, 40]), 30);
        assert_eq!(median_u32(vec![50, 10, 30, 20, 40]), 30);
    }

    // Protects unavailable telemetry values from turning into fake zeros during aggregation.
    // Detects empty/all-None slices producing Some(0) instead of None.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/stats.rs.
    #[test]
    fn optional_medians_preserve_none_and_filter_missing_samples() {
        assert_eq!(median_opt_f64([None, None]), None);
        assert_eq!(median_opt_u64([None]), None);
        assert_eq!(median_opt_u32([None]), None);
        assert_eq!(median_opt_f64([None, Some(10.0), Some(20.0)]), Some(15.0));
        assert_eq!(median_opt_u64([Some(10), None, Some(20)]), Some(15));
        assert_eq!(median_opt_u32([Some(10), None, Some(30)]), Some(20));
    }
}
