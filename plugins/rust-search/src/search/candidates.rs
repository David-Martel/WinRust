//! Candidate selection before the path-based re-ranking in query_page.
use super::*;
use std::collections::BinaryHeap;

type Hit = (u8, u8, usize, u32);

struct Chunk {
    best: BinaryHeap<Hit>,
    total: usize,
}

impl FromIterator<Hit> for Chunk {
    fn from_iter<I: IntoIterator<Item = Hit>>(iter: I) -> Self {
        let mut best = BinaryHeap::new();
        let mut total = 0;
        for hit in iter {
            total += 1;
            if best.len() < CAND {
                best.push(hit);
            } else if let Some(mut worst) = best.peek_mut() {
                if hit < *worst { *worst = hit; }
            }
        }
        Self { best, total }
    }
}

// A discarded tuple already has CAND better tuples in its own chunk.
// The slot ID breaks ties. Count all matches even when we discard a tuple.
pub(super) fn first_block(idx: &Index, f: impl Fn(u32, &str) -> Option<Hit> + Sync) -> (Vec<Hit>, usize) {
    let chunks = idx.par_collect::<_, Chunk>(f);
    let total = chunks.iter().map(|chunk| chunk.total).sum();
    let mut hits = Vec::with_capacity(chunks.iter().map(|chunk| chunk.best.len()).sum());
    for chunk in chunks { hits.extend(chunk.best); }
    (hits, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Protects the first ten pages when the best matches arrive in reverse order.
    // Detects off-by-one heap replacement and counting only retained records.
    // Needs no files. Breadcrumb: plugins/rust-search/src/search/candidates.rs.
    #[test]
    fn chunk_matches_full_sort_across_the_first_block_boundary() {
        for len in [0, 1, CAND - 1, CAND, CAND + 1, 4 * CAND] {
            let mut all: Vec<Hit> = (0..len as u32).rev().map(|id| (0, 1, 6, id)).collect();
            let part: Chunk = all.iter().copied().collect();
            all.sort_unstable();
            assert_eq!(part.total, len);
            assert_eq!(part.best.into_sorted_vec(), all[..len.min(CAND)]);
        }
    }

    // Protects stable hard-link slot IDs and bounded thread creation.
    // Detects sizing the alias chunks only from a small primary table.
    // Needs an in-memory index. Breadcrumb: plugins/rust-search/src/index.rs.
    #[test]
    fn aliases_have_bounded_workers_and_round_trip_in_slot_order() {
        let mut idx = Index::new();
        idx.insert(1, 0, "primary");
        for i in 0..2049 { idx.add_link(1, 0, &format!("alias-{i}")); }
        let chunks: Vec<Vec<_>> = idx.par_collect(|slot, _| Some(slot));
        assert!(chunks.len() <= 10);
        let slots: Vec<_> = chunks.into_iter().flatten().collect();
        assert_eq!(slots.len(), 2050);
        assert_eq!(slots[0], 1);
        for (i, &slot) in slots[1..].iter().enumerate() {
            assert_eq!(idx.get(slot).unwrap().1, format!("alias-{i}"));
        }
    }

    // Protects exact counts and rank ties across worker boundaries and aliases.
    // Detects collecting every hit or dropping late winners before the global partition.
    // Needs only an in-memory index. Breadcrumb: plugins/rust-search/src/search/candidates.rs.
    #[test]
    fn broad_scan_bounds_candidates_and_keeps_late_winners() {
        let mut idx = Index::new();
        for id in 1..=40_000 { idx.insert(id, 0, "same.dat"); }
        idx.insert(40_001, 0, "same.exe");
        idx.add_link(1, 0, "same.lnk");
        let score = |id, name: &str| {
            let (launch, rank, stem) = hit_key(name, "same");
            Some((launch, rank, stem, id))
        };
        let mut expected = idx.par_filter_map(score);
        assert_eq!(expected.len(), 40_002);
        expected.sort_unstable();
        let (mut got, total) = first_block(&idx, score);
        assert_eq!(total, expected.len());
        assert!(got.len() <= 16 * CAND, "retained {} of {total} hits", got.len());
        got.sort_unstable();
        assert_eq!(got[..CAND], expected[..CAND]);
    }
}
