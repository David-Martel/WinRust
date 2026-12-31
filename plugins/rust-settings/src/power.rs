//! Battery, power plan and drive space: documented Win32 calls (GetSystemPowerStatus, powrprof, GetDiskFreeSpaceExW) and
//! the battery driver (`winrust_common::battery`).
use std::{ptr::{null, null_mut}, sync::{Mutex, atomic::{AtomicBool, Ordering::{Acquire, Release}}}, time::{Duration, Instant}};
use winrust_common::battery::Reading;
use windows_sys::{
    Win32::{Foundation::*, Storage::FileSystem::*, System::Power::*},
    core::GUID,
};

const DRIVE_FIXED: u32 = 3; // GetDriveTypeW

fn same(a: &GUID, b: &GUID) -> bool {
    (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
}

pub fn size(bytes: u64) -> String {
    const MB: f64 = (1u64 << 20) as f64;
    const GB: f64 = 1024.0 * MB;
    let b = bytes as f64;
    if b >= 1024.0 * GB { format!("{:.2} TB", b / (1024.0 * GB)) }
    else if b >= GB { format!("{:.1} GB", b / GB) }
    else if b >= MB { format!("{:.1} MB", b / MB) }
    else { format!("{} KB", bytes.div_ceil(1024)) }
}

/// "73%, on battery" / "100%, plugged in" / "No battery".
pub fn battery(on_ac: u8, flag: u8, percent: u8) -> String {
    if flag == 128 || flag == 255 || percent > 100 {
        return t!("Нет батареи", "No battery", ar: "لا توجد بطارية", ja: "バッテリーなし", pt: "Sem bateria", zh: "无电池", es: "Sin batería", de: "Kein Akku", fr: "Aucune batterie", tr: "Pil yok", tw: "無電池", uk: "Немає батареї", pl: "Brak baterii").into();
    }
    let src = if on_ac == 1 { t!("от сети", "plugged in", ar: "موصّل بالكهرباء", ja: "電源接続中", pt: "conectado à tomada", zh: "已接通电源", es: "enchufado", de: "am Netz", fr: "branché sur secteur", tr: "prize takılı", tw: "已接上電源", uk: "від мережі", pl: "zasilanie sieciowe") } else { t!("от батареи", "on battery", ar: "على البطارية", ja: "バッテリー駆動", pt: "na bateria", zh: "使用电池", es: "con batería", de: "im Akkubetrieb", fr: "sur batterie", tr: "pilden çalışıyor", tw: "使用電池", uk: "від батареї", pl: "zasilanie z baterii") };
    format!("{percent}%, {src}")
}

pub fn battery_text() -> String {
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return "?".into();
    }
    if doubted() {
        return tf!("неизвестно (Windows: {}%)", "Unknown (Windows says {}%)", ar: "غير معروف (Windows: {}%)", ja: "不明 (Windows の報告: {}%)", pt: "Desconhecido (Windows: {}%)", zh: "未知（Windows 报告 {}%）", cs: "Neznámá (Windows: {} %)", es: "Desconocido (Windows: {}%)", de: "Unbekannt (Windows: {} %)", fr: "Inconnu (Windows : {} %)", tr: "Bilinmiyor (Windows: %{})", tw: "不明（Windows 回報 {}%）", ko: "알 수 없음(Windows: {}%)", uk: "Невідомо (Windows: {}%)", pl: "Nieznany (Windows: {}%)", s.BatteryLifePercent);
    }
    battery(s.ACLineStatus, s.BatteryFlag, s.BatteryLifePercent)
}

/// The last reading and when it was taken, and whether a thread is taking the next one.
struct Cache { last: Mutex<Option<(Instant, Option<Reading>)>>, busy: AtomicBool }

impl Cache {
    const fn new() -> Self { Self { last: Mutex::new(None), busy: AtomicBool::new(false) } }

    /// The last reading, at once. One older than 20 s is taken again on a thread of its own: the firmware answers, and the page
    /// is drawn on the window's thread. The page reads itself again every 4 s and then shows it.
    fn get(&'static self, read: fn() -> Option<Reading>) -> Option<Reading> {
        let last = *self.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(20)) && !self.busy.swap(true, Acquire) {
            let started = std::thread::Builder::new().spawn(move || {
                let r = read(); // no lock is held while the driver answers
                *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), r));
                self.busy.store(false, Release);
            });
            if started.is_err() { self.busy.store(false, Release); }
        }
        last.and_then(|(_, r)| r)
    }
}

/// What the battery driver said last; `None` until it has answered once.
fn driver() -> Option<Reading> {
    static CACHE: Cache = Cache::new();
    CACHE.get(winrust_common::battery::read)
}

/// The battery's voltage shows that Windows' percentage is wrong.
fn doubted() -> bool { driver().is_some_and(|r| r.doubtful()) }

/// "60 of 89090 mWh, 14.75 V, 2 cycles, not charging": what the driver says, below the row of Windows' percentage.
fn detail(r: &Reading) -> Option<String> {
    let mut words = vec![tf!("{} из {} мВт·ч", "{} of {} mWh", ar: "{} من {} mWh", ja: "{} / {} mWh", pt: "{} de {} mWh", zh: "{} / {} mWh", cs: "{} z {} mWh", es: "{} de {} mWh", de: "{} von {} mWh", fr: "{} sur {} mWh", tr: "{} / {} mWh", tw: "{} / {} mWh", ko: "{} / {} mWh", uk: "{} з {} мВт·год", pl: "{} z {} mWh", r.now_mwh?, r.full_mwh)];
    if let Some(mv) = r.millivolts { words.push(format!("{}.{:02} V", mv / 1000, mv % 1000 / 10)); }
    match r.milliwatts {
        Some(w) if w != 0 => words.push(format!("{}{}.{} W", if w < 0 { "−" } else { "+" }, w.unsigned_abs() / 1000, w.unsigned_abs() % 1000 / 100)),
        _ if r.not_charging() => words.push(t!("не заряжается", "not charging", ar: "لا تُشحن", ja: "充電していません", pt: "não está carregando", zh: "未充电", cs: "nenabíjí se", es: "no se está cargando", de: "lädt nicht", fr: "ne se charge pas", tr: "şarj olmuyor", tw: "未充電", ko: "충전 안 됨", uk: "не заряджається", pl: "nie ładuje się").into()),
        _ => {}
    }
    if r.cycles > 0 { words.push(tf!("циклов: {}", "cycles: {}", ar: "الدورات: {}", ja: "サイクル数: {}", pt: "ciclos: {}", zh: "循环次数：{}", cs: "cykly: {}", es: "ciclos: {}", de: "Zyklen: {}", fr: "cycles : {}", tr: "döngü: {}", tw: "循環次數：{}", ko: "사이클: {}", uk: "циклів: {}", pl: "cykle: {}", r.cycles)); }
    Some(words.join(" · "))
}

/// The battery's row with the driver's reading as its hint.
pub(crate) fn with_detail(row: crate::Row) -> crate::Row {
    match driver().as_ref().and_then(detail) {
        Some(d) => crate::rows::hinted(row, &d),
        None => row,
    }
}

/// The charge for the overview.
pub fn percent_text() -> Option<String> {
    percent().map(|p| if doubted() { "?".into() } else { format!("{p}%") })
}

/// The battery's charge; None without a battery.
pub fn percent() -> Option<u8> {
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    (unsafe { GetSystemPowerStatus(&mut s) } != 0 && s.BatteryFlag & 128 == 0 && s.BatteryLifePercent <= 100).then_some(s.BatteryLifePercent)
}

/// Fixed drives as (letter, free, total).
pub fn drives() -> Vec<(char, u64, u64)> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask >> i & 1 == 1)
        .filter_map(|i| {
            let root: Vec<u16> = format!("{}:\\", (b'A' + i) as char).encode_utf16().chain([0]).collect();
            if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
                return None;
            }
            let (mut free, mut total, mut _all) = (0u64, 0u64, 0u64);
            (unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, &mut _all) } != 0).then_some(((b'A' + i) as char, free, total))
        })
        .collect()
}

fn schemes() -> Vec<GUID> {
    let mut out = vec![];
    for i in 0.. {
        let mut g: GUID = unsafe { std::mem::zeroed() };
        let mut n = size_of::<GUID>() as u32;
        if unsafe { PowerEnumerate(null_mut(), null(), null(), ACCESS_SCHEME, i, &mut g as *mut GUID as *mut u8, &mut n) } != ERROR_SUCCESS {
            break;
        }
        out.push(g);
    }
    out
}

fn active() -> Option<GUID> {
    let mut p: *mut GUID = null_mut();
    if unsafe { PowerGetActiveScheme(null_mut(), &mut p) } != ERROR_SUCCESS || p.is_null() {
        return None;
    }
    let g = unsafe { *p };
    unsafe { LocalFree(p as _) };
    Some(g)
}

fn name_of(g: &GUID) -> String {
    let mut n = 0u32;
    unsafe { PowerReadFriendlyName(null_mut(), g, null(), null(), null_mut(), &mut n) };
    if n < 2 {
        return "?".into();
    }
    let mut buf = vec![0u8; n as usize];
    if unsafe { PowerReadFriendlyName(null_mut(), g, null(), null(), buf.as_mut_ptr(), &mut n) } != ERROR_SUCCESS {
        return "?".into();
    }
    let w: Vec<u16> = buf.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    String::from_utf16_lossy(&w)
}

pub fn plan_text() -> String {
    active().map_or("?".into(), |g| name_of(&g))
}

/// The power plans' names and the index of the active one.
pub fn plans() -> (Vec<String>, Option<usize>) {
    let all = schemes();
    let cur = active().and_then(|c| all.iter().position(|g| same(g, &c)));
    (all.iter().map(name_of).collect(), cur)
}

pub fn set_plan(i: usize) {
    if let Some(g) = schemes().get(i) {
        unsafe { PowerSetActiveScheme(null_mut(), g) };
    }
}

/// The kind of plan the active one is or was made from: 0 power saver, 1 high performance, 2 balanced.
pub fn plan_personality() -> Option<u32> {
    const NO_SUBGROUP: GUID = GUID::from_u128(0xfea3413e_7e05_4911_9a71_700331f1c294);
    const PERSONALITY: GUID = GUID::from_u128(0x245d8541_3943_4422_b025_13a784f679b7);
    read_value((&NO_SUBGROUP, &PERSONALITY), on_battery())
}

pub fn has_battery() -> bool {
    let mut c: SYSTEM_POWER_CAPABILITIES = unsafe { std::mem::zeroed() };
    unsafe { GetPwrCapabilities(&mut c) && c.SystemBatteriesPresent }
}

/// Screen-off and sleep timeouts of the active plan (seconds; 0 = never).
#[derive(Clone, Copy)]
pub enum Timeout {
    Screen,
    Sleep,
}

const VIDEO: GUID = GUID { data1: 0x7516b95f, data2: 0xf776, data3: 0x4464, data4: [0x8c, 0x53, 0x06, 0x16, 0x7f, 0x40, 0xcc, 0x99] };
const VIDEO_IDLE: GUID = GUID { data1: 0x3c0bc021, data2: 0xc8a8, data3: 0x4e07, data4: [0xa9, 0x73, 0x6b, 0x14, 0xcb, 0xcb, 0x2b, 0x7e] };
const SLEEP: GUID = GUID { data1: 0x238c9fa8, data2: 0x0aad, data3: 0x41ed, data4: [0x83, 0xf4, 0x97, 0xbe, 0x24, 0x2c, 0x8f, 0x20] };
const SLEEP_IDLE: GUID = GUID { data1: 0x29f6c1db, data2: 0x86da, data3: 0x48c5, data4: [0x9f, 0xdb, 0xf2, 0xb6, 0x7b, 0x1f, 0x44, 0xda] };
const STEPS: [u32; 10] = [60, 120, 180, 300, 600, 900, 1200, 1800, 3600, 0];

fn ids(t: Timeout) -> (&'static GUID, &'static GUID) {
    match t {
        Timeout::Screen => (&VIDEO, &VIDEO_IDLE),
        Timeout::Sleep => (&SLEEP, &SLEEP_IDLE),
    }
}

/// The timeouts shown and set are those of the current power source: the other one keeps its own value.
fn on_battery() -> bool {
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    unsafe { GetSystemPowerStatus(&mut s) != 0 && s.ACLineStatus == 0 }
}

pub fn timeout(t: Timeout) -> Option<u32> {
    read_value(ids(t), on_battery())
}

fn read_value((sub, set): (&GUID, &GUID), battery: bool) -> Option<u32> {
    let g = active()?;
    let mut v = 0u32;
    let rc = unsafe {
        if battery {
            PowerReadDCValueIndex(null_mut(), &g, sub, set, &mut v)
        } else {
            PowerReadACValueIndex(null_mut(), &g, sub, set, &mut v)
        }
    };
    (rc == ERROR_SUCCESS).then_some(v)
}

pub fn timeout_text(t: Timeout) -> String {
    timeout(t).map_or("?".into(), secs_text)
}

/// "5 min", "1 h 30 min", "30 s": every part of a value set elsewhere (powercfg) shows.
fn secs_text(s: u32) -> String {
    if s == 0 {
        return t!("Никогда", "Never", ar: "أبدًا", ja: "なし", pt: "Nunca", zh: "从不", es: "Nunca", de: "Nie", fr: "Jamais", tr: "Asla", tw: "永不", uk: "Ніколи", pl: "Nigdy").into();
    }
    let (h, m, s) = (s / 3600, s % 3600 / 60, s % 60);
    let mut parts = vec![];
    if h > 0 { parts.push(tf!("{} ч", "{} h", ja: "{} 時間", de: "{} Std.", tr: "{} sa", tw: "{} 小時", uk: "{} год", pl: "{} godz.", h)); }
    if m > 0 { parts.push(tf!("{} мин", "{} min", ja: "{} 分", de: "{} Min.", tr: "{} dk", tw: "{} 分鐘", uk: "{} хв", pl: "{} min", m)); }
    if s > 0 { parts.push(tf!("{} с", "{} s", ja: "{} 秒", de: "{} Sek.", tr: "{} sn", tw: "{} 秒", uk: "{} с", pl: "{} s", s)); }
    parts.join(" ")
}

/// The timeouts to pick from and the index of the current one (None: an unusual value set elsewhere).
pub fn timeouts(t: Timeout) -> (Vec<String>, Option<usize>) {
    let cur = timeout(t);
    (STEPS.iter().map(|&s| secs_text(s)).collect(), STEPS.iter().position(|&s| Some(s) == cur))
}

/// Sets the timeout to entry `i` of `timeouts()`, for the current power source.
pub fn set_timeout(t: Timeout, i: usize) {
    if let Some(&v) = STEPS.get(i) {
        write_value(ids(t), on_battery(), v);
    }
}

fn write_value((sub, set): (&GUID, &GUID), battery: bool, value: u32) -> bool {
    let Some(g) = active() else { return false };
    unsafe {
        let rc = if battery { PowerWriteDCValueIndex(null_mut(), &g, sub, set, value) } else { PowerWriteACValueIndex(null_mut(), &g, sub, set, value) };
        rc == ERROR_SUCCESS && PowerSetActiveScheme(null_mut(), &g) == ERROR_SUCCESS
    }
}

const BUTTONS: GUID = GUID::from_u128(0x4f971e89_eebd_4455_a8de_9e59040e7347);
const LID_CLOSE: GUID = GUID::from_u128(0x5ca83367_6e45_459f_a27b_476b1d01c936);

#[derive(Clone, Copy)]
pub struct LidActions { sleep: bool, hibernate: bool }

pub fn lid_actions() -> Option<LidActions> {
    let mut c: SYSTEM_POWER_CAPABILITIES = unsafe { std::mem::zeroed() };
    (unsafe { GetPwrCapabilities(&mut c) } && c.LidPresent).then_some(LidActions {
        sleep: c.SystemS1 || c.SystemS2 || c.SystemS3 || c.AoAc,
        hibernate: c.SystemS4 && c.HiberFilePresent && c.HiberFileType == 2, // HIBERFILE_TYPE_FULL; reduced is Fast Startup only
    })
}

fn lid_name(value: u32) -> &'static str {
    match value {
        0 => t!("Ничего не делать", "Do nothing", ar: "لا تفعل شيئًا", ja: "何もしない", pt: "Não fazer nada", cs: "Nedělat nic", es: "No hacer nada", de: "Nichts unternehmen", tr: "Hiçbir şey yapma", tw: "不執行動作", ko: "아무 작업 안 함", zh: "不采取任何操作", fr: "Ne rien faire", uk: "Нічого не робити", pl: "Nic nie rób"),
        1 => t!("Сон", "Sleep", ar: "السكون", ja: "スリープ", pt: "Suspender", cs: "Režim spánku", es: "Suspender", de: "Energie sparen", tr: "Uyku", tw: "睡眠", ko: "절전", zh: "睡眠", fr: "Veille", uk: "Сон", pl: "Uśpij"),
        2 => t!("Гибернация", "Hibernate", ar: "الإسبات", ja: "休止状態", pt: "Hibernar", cs: "Hibernovat", es: "Hibernar", de: "Ruhezustand", tr: "Hazırda beklet", tw: "休眠", ko: "최대 절전 모드", zh: "休眠", fr: "Veille prolongée", uk: "Гібернація", pl: "Hibernuj"),
        3 => t!("Завершение работы", "Shut down", ar: "إيقاف التشغيل", ja: "シャットダウン", pt: "Desligar", cs: "Vypnout", es: "Apagar", de: "Herunterfahren", tr: "Kapat", tw: "關機", ko: "종료", zh: "关机", fr: "Arrêter", uk: "Завершити роботу", pl: "Zamknij system"),
        _ => "?",
    }
}

pub fn lid_text(battery: bool) -> String {
    read_value((&BUTTONS, &LID_CLOSE), battery).map_or("?", lid_name).into()
}

impl LidActions {
    fn values(self) -> impl Iterator<Item = u32> {
        (0..=3).filter(move |&v| (v != 1 || self.sleep) && (v != 2 || self.hibernate))
    }

    pub fn choices(self, battery: bool) -> (Vec<String>, Option<usize>) {
        let Some(current) = read_value((&BUTTONS, &LID_CLOSE), battery) else { return (vec![], None) };
        (self.values().map(|v| lid_name(v).into()).collect(), self.values().position(|v| v == current))
    }

    pub fn apply(self, battery: bool, i: usize) -> bool {
        let Some(v) = self.values().nth(i) else { return false };
        // Keep the displayed index stable, but refuse a capability withdrawn since the menu opened.
        let policy = if battery { ACCESS_DC_POWER_SETTING_INDEX } else { ACCESS_AC_POWER_SETTING_INDEX };
        lid_actions().is_some_and(|now| now.values().any(|x| x == v))
            && unsafe { PowerSettingAccessCheck(policy, &LID_CLOSE) == ERROR_SUCCESS }
            && write_value((&BUTTONS, &LID_CLOSE), battery, v)
    }
}

const ENERGY_SAVER: GUID = GUID::from_u128(0xde830923_a562_41af_a086_e3a2c6bad2da);
const SAVER_THRESHOLD: GUID = GUID::from_u128(0xe69653ca_cf7f_4f05_aa73_cb833fa90ad4);
const SAVER_LEVELS: [u32; 7] = [0, 10, 20, 30, 40, 50, 100]; // the ones Windows Settings offers

/// The battery level at which Windows itself turns energy saver on (0 = never), in the active plan. It is a value of the
/// power plan, not of Explorer, and only the one for running on battery. None: no battery or no such setting.
pub fn saver_at() -> Option<u32> {
    let mut c: SYSTEM_POWER_CAPABILITIES = unsafe { std::mem::zeroed() };
    (unsafe { GetPwrCapabilities(&mut c) } && c.SystemBatteriesPresent).then(|| read_value((&ENERGY_SAVER, &SAVER_THRESHOLD), true)).flatten()
}

fn saver_name(level: u32) -> String {
    match level {
        0 => secs_text(0), // Never
        100.. => t!("Всегда", "Always", ar: "دائمًا", ja: "常に", pt: "Sempre", zh: "始终", cs: "Vždy", es: "Siempre", de: "Immer", fr: "Toujours", tr: "Her zaman", tw: "一律", ko: "항상", uk: "Завжди", pl: "Zawsze").into(),
        n => format!("{n}%"),
    }
}

pub fn saver_text() -> String {
    saver_at().map_or("?".into(), saver_name)
}

/// The levels to pick from and the index of the current one (None: an unusual value set elsewhere).
pub fn saver_levels() -> (Vec<String>, Option<usize>) {
    let cur = saver_at();
    (SAVER_LEVELS.iter().map(|&l| saver_name(l)).collect(), SAVER_LEVELS.iter().position(|&l| Some(l) == cur))
}

/// Sets entry `i` of `saver_levels()`; false when a group policy holds the setting or Windows refused it.
pub fn set_saver_at(i: usize) -> bool {
    SAVER_LEVELS.get(i).is_some_and(|&v| {
        let allowed = unsafe { PowerSettingAccessCheck(ACCESS_DC_POWER_SETTING_INDEX, &SAVER_THRESHOLD) } == ERROR_SUCCESS;
        allowed && write_value((&ENERGY_SAVER, &SAVER_THRESHOLD), true, v)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_in_kb_to_tb() {
        assert_eq!(size(500 << 30), "500.0 GB");
        assert_eq!(size(2 << 40), "2.00 TB");
        assert_eq!((size(1 << 30), size(12 << 20)), ("1.0 GB".into(), "12.0 MB".into()));
        assert_eq!((size(1500), size(1), size(0)), ("2 KB".into(), "1 KB".into(), "0 KB".into()));
    }

    /// A slow driver must not hold up the window: the caller gets what is known, and one thread asks.
    #[test]
    fn a_slow_driver_is_asked_beside_the_window() {
        static CACHE: Cache = Cache::new();
        static ASKED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        fn slow() -> Option<Reading> {
            ASKED.fetch_add(1, Release);
            std::thread::sleep(Duration::from_millis(400));
            Some(Reading { cycles: 7, ..Default::default() })
        }
        let start = Instant::now();
        for _ in 0..50 { assert_eq!(CACHE.get(slow), None); }
        assert!(start.elapsed() < Duration::from_millis(300), "{:?}", start.elapsed());
        while CACHE.busy.load(Acquire) && start.elapsed() < Duration::from_secs(20) { std::thread::sleep(Duration::from_millis(10)); }
        assert_eq!((CACHE.get(slow).map(|r| r.cycles), ASKED.load(Acquire)), (Some(7), 1));
    }

    #[test]
    fn the_drivers_reading_is_told_in_one_line() {
        let r = Reading { full_mwh: 89_090, now_mwh: Some(60), millivolts: Some(14_749), milliwatts: Some(0), cycles: 2, on_line: true, charging: true, design_mwh: 90_000 };
        assert_eq!(detail(&r).unwrap(), "60 из 89090 мВт·ч · 14.74 V · не заряжается · циклов: 2");
        assert!(detail(&Reading { milliwatts: Some(-12_340), ..r }).unwrap().contains("−12.3 W"));
        assert_eq!(detail(&Reading { now_mwh: None, ..r }), None);
    }

    #[test]
    fn battery_text_covers_no_battery_and_both_sources() {
        assert_eq!(battery(1, 128, 255), "Нет батареи");
        assert_eq!(battery(0, 0, 73), "73%, от батареи");
        assert_eq!(battery(1, 8, 100), "100%, от сети");
    }

    #[test]
    fn lid_picker_uses_windows_indices_even_when_standby_is_unavailable() {
        let actions = LidActions { sleep: false, hibernate: true };
        assert_eq!(actions.values().collect::<Vec<_>>(), [0, 2, 3]);
        assert_eq!(LidActions { sleep: true, hibernate: false }.values().collect::<Vec<_>>(), [0, 1, 3]);
        assert_eq!(lid_name(2), "Гибернация");
    }

    #[test]
    fn energy_saver_levels_read_as_in_windows_settings() {
        assert_eq!(SAVER_LEVELS.map(saver_name), ["Никогда", "10%", "20%", "30%", "40%", "50%", "Всегда"]);
        assert_eq!(saver_name(25), "25%"); // set elsewhere (powercfg, a vendor's tool)
    }

    #[test]
    fn timeout_names() {
        assert_eq!(secs_text(0), "Никогда");
        assert_eq!(secs_text(300), "5 мин");
        assert_eq!(secs_text(3600), "1 ч");
        assert_eq!((secs_text(5400), secs_text(30), secs_text(90)), ("1 ч 30 мин".into(), "30 с".into(), "1 мин 30 с".into()));
        assert_eq!(STEPS.len(), 10);
    }
}
