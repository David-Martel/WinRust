//! The index as a file, so that a start does not have to scan the drive.
use super::*;

pub(super) const MAGIC: &[u8; 8] = b"RSIDX002"; // 002: every name of a file with several
pub(super) const HEADER: usize = 8 + 7 * 8;

impl Index {
    pub(crate) fn snapshot_len(&self) -> usize {
        HEADER + 12 * self.ents.len() + 16 * self.links.len() + 8 * self.doubt.len() + self.arena.len()
    }

    /// Snapshot file: header, then the slots, the further names, the files in doubt, then the name arena. `jid`/`usn` = the
    /// journal position the snapshot is consistent with, so a later run can replay only what changed since.
    pub(crate) fn write_to(&self, w: &mut impl Write, jid: u64, usn: i64) -> io::Result<()> {
        w.write_all(MAGIC)?;
        for v in [jid, usn as u64, self.ents.len() as u64, self.arena.len() as u64, self.live as u64, self.links.len() as u64, self.doubt.len() as u64] {
            w.write_all(&v.to_le_bytes())?;
        }
        fn slot(w: &mut impl Write, e: &Ent) -> io::Result<()> {
            w.write_all(&e.parent.to_le_bytes())?;
            w.write_all(&e.off.to_le_bytes())?;
            w.write_all(&e.len.to_le_bytes())?;
            w.write_all(&[0, 0])
        }
        for e in &self.ents {
            slot(w, e)?;
        }
        for l in &self.links {
            w.write_all(&l.rec.to_le_bytes())?;
            slot(w, &{ l.name })?;
        }
        for frn in &self.doubt {
            w.write_all(&frn.to_le_bytes())?;
        }
        w.write_all(&self.arena)
    }

    #[cfg(test)]
    pub(crate) fn read_from(bytes: &[u8]) -> Option<(Index, u64, i64)> {
        Self::read_owned(bytes.to_vec())
    }

    /// Inverse of write_to. None for anything that is not a fully consistent snapshot: the arena is read
    /// back through `from_utf8_unchecked`, so every live name is re-validated here.
    pub(crate) fn read_owned(mut b: Vec<u8>) -> Option<(Index, u64, i64)> {
        let header = b.get(..HEADER)?.strip_prefix(MAGIC)?;
        let mut fields = header.as_chunks::<8>().0.iter().copied().map(u64::from_le_bytes);
        let (jid, usn) = (fields.next()?, fields.next()? as i64);
        let n_ents = usize::try_from(fields.next()?).ok()?;
        let arena_len = usize::try_from(fields.next()?).ok()?;
        let live = usize::try_from(fields.next()?).ok()?;
        let n_links = usize::try_from(fields.next()?).ok()?;
        let n_doubt = usize::try_from(fields.next()?).ok()?;
        if n_ents > MAX_REC || arena_len > MAX_ARENA || n_links > (u32::MAX - LINKS) as usize {
            return None;
        }
        let ents_end = HEADER.checked_add(n_ents.checked_mul(12)?)?;
        let links_end = ents_end.checked_add(n_links.checked_mul(16)?)?;
        let table_end = links_end.checked_add(n_doubt.checked_mul(8)?)?;
        if table_end.checked_add(arena_len) != Some(b.len()) {
            return None;
        }
        let arena = b.get(table_end..)?;
        let (mut ents, mut links, mut doubt) = (Vec::new(), Vec::new(), Vec::new());
        ents.try_reserve_exact(n_ents).ok()?;
        links.try_reserve_exact(n_links).ok()?;
        doubt.try_reserve_exact(n_doubt).ok()?;
        let mut used = 0usize;
        let mut slot = |c: &[u8]| {
            let (parent, tail) = c.split_first_chunk()?;
            let (off, tail) = tail.split_first_chunk()?;
            let e = Ent {
                parent: u32::from_le_bytes(*parent),
                off: u32::from_le_bytes(*off),
                len: u16::from_le_bytes(*tail.first_chunk()?),
            };
            if e.len > 0 {
                let start = e.off as usize;
                let name = arena.get(start..start.checked_add(e.len as usize)?)?;
                std::str::from_utf8(name).ok()?;
            }
            used = used.checked_add(e.len as usize)?;
            Some(e)
        };
        let mut counted = 0;
        for c in b[HEADER..ents_end].as_chunks::<12>().0 {
            let entry = slot(c)?;
            counted += usize::from(entry.len > 0);
            ents.push(entry);
        }
        if counted != live { return None; }
        for c in b[ents_end..links_end].as_chunks::<16>().0 {
            let (rec, name) = c.split_first_chunk::<4>()?;
            let name = slot(name)?;
            if name.len == 0 { return None; }
            links.push(Link { rec: u32::from_le_bytes(*rec), name });
        }
        doubt.extend(b[links_end..table_end].as_chunks::<8>().0.iter().copied().map(u64::from_le_bytes));
        let garbage = arena_len.checked_sub(used)?;
        if !links.is_sorted_by_key(|l| l.rec) { return None; }
        // All offsets are relative to the arena. Reuse the file buffer once
        // the tables have been decoded, then release their space.
        b.copy_within(table_end.., 0);
        b.truncate(arena_len);
        b.shrink_to_fit();
        Some((Index { ents, arena: b, live, garbage, settled: true, links, doubt, ..Self::default() }, jid, usn))
    }
}
