//! Keep cleanup counters independent of the preview and of volume observations.
use super::{How, Item, Path, human};

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Counts {
    pub removed: u64,
    pub held: u64,
    pub left: u64,
}

/// The action reports whether a quarantine move succeeded. Wipe and remove are best effort.
pub(super) fn apply_paths(
    item: &Item, linked: impl Fn(&Path) -> bool, measure: impl Fn(&Path) -> u64,
    mut act: impl FnMut(&Path) -> bool,
) -> Counts {
    let mut counts = Counts::default();
    for path in &item.paths {
        // A selection or a recursive measurement can take time. Check again just before the action.
        if linked(path) { continue; }
        let before = measure(path);
        if linked(path) { continue; }
        let moved = act(path);
        if item.how == How::Quarantine {
            if moved { counts.held = counts.held.saturating_add(before); }
        } else if !linked(path) {
            let after = measure(path);
            counts.left = counts.left.saturating_add(after);
            counts.removed = counts.removed.saturating_add(before.saturating_sub(after));
        }
    }
    counts
}

/// A whole-volume observation includes concurrent writes and system tools. Never add it to path counts.
pub(super) fn volume_change(before: Option<u64>, after: Option<u64>) -> Option<String> {
    let (before, after) = (before?, after?);
    let sign = match after.cmp(&before) {
        std::cmp::Ordering::Less => "-",
        std::cmp::Ordering::Equal => "",
        std::cmp::Ordering::Greater => "+",
    };
    Some(format!("{sign}{}", human(after.abs_diff(before))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean::{Duration, Risk};
    use std::cell::Cell;

    fn item(how: How, bytes: u64) -> Item {
        Item {
            risk: Risk::Ask, how, label: String::new(), note: "", paths: vec!["fixture".into()],
            bytes, min_age: Duration::ZERO,
        }
    }

    fn simulate(how: How, preview: u64, before: u64, after: u64, moved: bool) -> Counts {
        let size = Cell::new(before);
        let counts = apply_paths(&item(how, preview), |_| false, |_| size.get(), |_| {
            size.set(after);
            moved
        });
        assert_eq!(size.get(), after);
        counts
    }

    // apply_paths: a cluster-rounded preview must not invent removal on an unchanged path.
    #[test]
    fn unchanged_logical_bytes_never_count_as_removed() {
        let result = simulate(How::Wipe, 4 << 20, 1024, 1024, false);
        assert_eq!(result, Counts { left: 1024, ..Counts::default() });
    }

    // apply_paths: compressed survivors can be logically larger than the entire allocated preview.
    #[test]
    fn partial_removal_uses_two_logical_samples() {
        let result = simulate(How::Remove, 4 << 20, 11 << 20, 8 << 20, false);
        assert_eq!(result, Counts { removed: 3 << 20, left: 8 << 20, held: 0 });
    }

    // apply_paths: full removal is a positive control, and concurrent growth cannot underflow.
    #[test]
    fn full_removal_and_growth() {
        assert_eq!(simulate(How::Wipe, 4096, 4096, 0, false).removed, 4096);
        assert_eq!(simulate(How::Remove, 4096, 4096, 8192, false).removed, 0);
    }

    // apply_paths: a rename transfers custody only on success, even if a source vanishes independently.
    #[test]
    fn only_successful_quarantine_counts_as_held() {
        assert_eq!(simulate(How::Quarantine, 4096, 1024, 0, false), Counts::default());
        assert_eq!(simulate(How::Quarantine, 4096, 1024, 0, true),
            Counts { held: 1024, ..Counts::default() });
    }

    // apply_paths: a mixed MFT/fallback preview cannot be used for either path. Growth on one
    // path must not hide a removal at the other. No file system access is involved.
    #[test]
    fn mixed_preview_counts_only_logical_decreases_per_path() {
        let mut mixed = item(How::Remove, (4 << 20) + 2048);
        mixed.paths.push("growing".into());
        let samples = Cell::new([11 << 20, 2048]);
        let index = |p: &Path| usize::from(p == Path::new("growing"));
        let result = apply_paths(&mixed, |_| false, |p| samples.get()[index(p)], |p| {
            let mut sizes = samples.get();
            sizes[index(p)] = if index(p) == 0 { 8 << 20 } else { 4096 };
            samples.set(sizes);
            false
        });
        assert_eq!(result, Counts { removed: 3 << 20, held: 0, left: (8 << 20) + 4096 });
    }

    // apply_paths: a link introduced during measurement must prevent the action.
    #[test]
    fn link_rechecked_after_baseline() {
        let linked = Cell::new(false);
        let counts = apply_paths(&item(How::Wipe, 4096), |_| linked.get(), |_| {
            linked.set(true);
            1024
        }, |_| panic!("followed a new link"));
        assert!(linked.get());
        assert_eq!(counts, Counts::default());
    }

    // volume_change: real drive observations can decrease or fail independently of removal.
    #[test]
    fn volume_observation_is_signed_and_requires_both_samples() {
        assert_eq!(volume_change(Some(4096), Some(5120)), Some(format!("+{}", human(1024))));
        assert_eq!(volume_change(Some(3072), Some(1024)), Some(format!("-{}", human(2048))));
        assert_eq!(volume_change(Some(1), Some(1)), Some(human(0)));
        assert_eq!(volume_change(None, Some(1)), None);
        assert_eq!(volume_change(Some(1), None), None);
    }
}
