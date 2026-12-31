//! The icons of fence items, looked up while a fence is painted: kept by path, a failed look-up too, and never read from
//! a share or slow drive.
use std::{sync::Mutex, time::{Duration, Instant}};
use winrust_common::location::Volume;

/// (path, system image-list index or -1 when the shell had none, when it said so).
pub(super) type Cache = Mutex<Vec<(String, i32, Instant)>>;
/// "No icon" is believed this long: the file or its drive may come back.
const ASK_AGAIN: Duration = Duration::from_secs(30);

/// The icon of the item at `key`. `by_path` asks the disk (None: no icon), `by_name` only looks at the name.
pub(super) fn icon(cache: &Cache, key: &str, now: Instant, volume: Volume, by_path: impl FnOnce() -> Option<i32>, by_name: impl FnOnce() -> i32) -> i32 {
    if volume.slow() { return by_name(); }
    let lock = || cache.lock().unwrap_or_else(|e| e.into_inner());
    let kept = lock().iter().find(|e| e.0 == key).filter(|e| e.1 >= 0 || now.duration_since(e.2) < ASK_AGAIN).map(|e| e.1);
    if let Some(icon) = kept { return icon; }
    let icon = by_path().unwrap_or(-1); // not under the lock: the shell pumps messages
    let mut m = lock();
    m.retain(|e| e.0 != key);
    if m.len() > 1024 { m.clear(); }
    m.push((key.to_string(), icon, now));
    icon
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_look_up_is_not_asked_again_at_each_paint() {
        let (cache, start) = (Cache::default(), Instant::now());
        let asked = std::cell::Cell::new(0);
        let paint = |now, found: Option<i32>| icon(&cache, r"C:\\a\\gone.exe", now, Volume::Local, || { asked.set(asked.get() + 1); found }, || panic!("by name"));
        for _ in 0..3 { assert_eq!(paint(start, None), -1); }
        assert_eq!(asked.get(), 1);
        assert_eq!(paint(start + ASK_AGAIN, Some(7)), 7, "asked again after a while");
        assert_eq!(paint(start + ASK_AGAIN * 9, None), 7, "an icon that was found is kept");
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn an_item_on_a_share_or_cloud_drive_is_drawn_by_its_name() {
        for volume in [Volume::Network, Volume::Program] {
            assert_eq!(icon(&Cache::default(), r"G:\\a.txt", Instant::now(), volume, || panic!("asked while painting"), || 3), 3);
        }
    }
}
