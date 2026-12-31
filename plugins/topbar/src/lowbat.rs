//! The low battery notice (#1583). Windows' own comes from Explorer's battery meter, so the bar shows one, as its usual
//! pop-up by the clock, only while Explorer is not there. The rule is pure, so it can be tested.
use super::*;
use std::sync::atomic::AtomicI32;

const LEVELS: [i32; 2] = [15, 10]; // the first is where the battery on the bar turns red
const NONE_YET: i32 = 101;
static SAID: AtomicI32 = AtomicI32::new(NONE_YET); // the lowest level announced in this discharge
static BUSY: AtomicBool = AtomicBool::new(false);

/// At this charge there is no reserve: unplugged, the PC goes off at once. Red, though the charger is connected.
pub(crate) const EMPTY: i32 = 5;
const LOSS: i32 = 10; // points lost on the charger that are no accident: a full battery rests a few points below 100
const GAIN: i32 = 5; // points back up that end it
static ON_AC: AtomicI32 = AtomicI32::new(NOT_ON_AC); // highest and lowest charge since the charger was connected, `high << 8 | low`
const NOT_ON_AC: i32 = -1;
static LOSING: AtomicBool = AtomicBool::new(false);
static LOSS_SAID: AtomicBool = AtomicBool::new(false);

/// The battery runs down although the charger is connected: it, or the dock, gives less than the PC takes.
pub(crate) fn losing() -> bool { LOSING.load(Relaxed) }

/// The next (highest, lowest) charge on the charger after a reading of `pct`, and whether the battery is losing.
fn on_charger(seen: Option<(i32, i32)>, pct: i32) -> ((i32, i32), bool) {
    let (high, low) = seen.unwrap_or((pct, pct));
    let (high, low) = if pct >= low + GAIN { (pct, pct) } else { (high.max(pct), low.min(pct)) };
    ((high, low), high - low >= LOSS) // from the lowest: it stays so while the reading wavers, until a real gain
}

/// Follows the charge while the charger is connected.
fn watch_charger(pct: i32, ac: bool) {
    if pct < 0 { return; } // one failed reading says nothing
    if !ac {
        ON_AC.store(NOT_ON_AC, Relaxed);
        LOSING.store(false, Relaxed);
    } else {
        let seen = ON_AC.load(Relaxed);
        let ((high, low), losing) = on_charger((seen >= 0).then_some((seen >> 8, seen & 0xFF)), pct);
        ON_AC.store(high << 8 | low, Relaxed);
        LOSING.store(losing, Relaxed);
    }
    if !losing() { LOSS_SAID.store(false, Relaxed); }
}

/// A new discharge: on the charger, or clearly above the first level (it was charged while the PC slept).
fn rearms(pct: i32, ac: bool) -> bool {
    pct >= 0 && (ac || pct > LEVELS[0] + 5)
}

/// The level to announce on battery at `pct`, when `said` is the lowest one already announced: each level once, and one
/// notice when several were passed at once.
fn due(said: i32, pct: i32) -> Option<i32> {
    LEVELS.into_iter().filter(|&l| (0..=l).contains(&pct)).min().filter(|&l| l < said)
}

/// Once a second, after the battery was read. A notice that may not show now (a full-screen program, quiet hours, an open
/// panel) stays due and comes afterwards.
pub(crate) fn check(explorer: bool) {
    let (pct, ac) = BAT.get();
    watch_charger(pct, ac);
    if rearms(pct, ac) {
        SAID.store(NONE_YET, Relaxed);
    }
    if ac {
        // Windows has no such notice, so it is shown with Explorer too
        if losing() && !LOSS_SAID.load(Relaxed) && may_show() {
            let title = t!("Батарея разряжается от сети", "Battery losing charge", ar: "البطارية تفقد شحنها", ja: "バッテリーが減り続けています", pt: "A bateria está perdendo carga", zh: "电池电量正在下降", cs: "Baterie se vybíjí", es: "La batería pierde carga", de: "Akku verliert Ladung", fr: "La batterie se décharge", tr: "Pil şarj kaybediyor", tw: "電池電量正在下降", ko: "배터리가 계속 줄어듭니다", uk: "Батарея втрачає заряд", pl: "Bateria traci ładunek").to_string();
            let body = tf!("Осталось {}%, хотя питание подключено. Мощности зарядного устройства или док-станции может не хватать", "{}% left although it is plugged in. The charger or dock may be too weak", ar: "تبقّى {}% رغم توصيل الشاحن. قد لا تكفي قدرة الشاحن أو قاعدة الإرساء", ja: "電源に接続中ですが残り {}% です。充電器またはドックの出力が足りない可能性があります", pt: "Restam {}%, mesmo conectado à tomada. O carregador ou a dock pode ser fraco demais", zh: "已接通电源，但仅剩 {}%。充电器或扩展坞的功率可能不足", cs: "Zbývá {} %, i když je připojeno napájení. Nabíječka nebo dok může být příliš slabý", es: "Queda un {} % aunque está enchufado. El cargador o la base puede ser poco potente", de: "Noch {} %, obwohl das Netzteil angeschlossen ist. Ladegerät oder Dock ist möglicherweise zu schwach", fr: "{} % restants alors que le secteur est branché. Le chargeur ou la station d’accueil est peut-être trop faible", tr: "Prize takılı olmasına rağmen %{} kaldı. Şarj cihazı veya yuva yetersiz olabilir", tw: "已接上電源，但僅剩 {}%。充電器或擴充基座的功率可能不足", ko: "전원이 연결되어 있지만 {}% 남았습니다. 충전기나 도크의 출력이 부족할 수 있습니다", uk: "Залишилося {}%, хоча живлення під’єднано. Зарядному пристрою або док-станції може бракувати потужності", pl: "Pozostało {}%, mimo podłączonego zasilania. Ładowarka lub stacja dokująca może być za słaba", pct);
            show(pct, title, body, || LOSS_SAID.store(true, Relaxed));
        }
        return;
    }
    let Some(level) = due(SAID.load(Relaxed), pct) else { return };
    if explorer {
        SAID.store(level, Relaxed); // Windows' own notice is Explorer's to show: not a second one when Explorer goes
        return;
    }
    if !may_show() { return; }
    let title = t!("Низкий заряд батареи", "Low battery", ar: "بطارية منخفضة", ja: "バッテリー残量低下", pt: "Bateria fraca", zh: "电池电量不足", cs: "Slabá baterie", es: "Batería baja", de: "Akkustand niedrig", fr: "Batterie faible", tr: "Pil düşük", tw: "電池電量不足", ko: "배터리 부족", uk: "Низький заряд батареї", pl: "Niski poziom baterii").to_string();
    let body = tf!("Осталось {}%, подключите зарядное устройство", "{}% left, plug in the charger", ar: "تبقّى {}%، وصّل الشاحن", ja: "残り {}% です。充電器を接続してください", pt: "Restam {}%, conecte o carregador", zh: "剩余 {}%，请连接充电器", cs: "Zbývá {} %, připojte nabíječku", es: "Queda un {} %, conecta el carregador", de: "Noch {} %, bitte Ladegerät anschließen", fr: "{} % restants, branchez le chargeur", tr: "%{} kaldı, şarj cihazını takın", tw: "剩餘 {}%，請接上充電器", ko: "{}% 남음, 충전기를 연결하세요", uk: "Залишилося {}%, під’єднайте зарядний пристрій", pl: "Pozostało {}%, podłącz ładowarkę", level);
    show(level, title, body, move || SAID.store(level, Relaxed));
}

pub(crate) fn may_show() -> bool {
    crate::toast_enabled(opt(Opt::NoToasts)) && opt(Opt::NoLowBattery) == 0 && !FULLSCREEN.load(Relaxed) && !fly::any_open()
}

/// Shows the notice, unless notifications are unwelcome now; `said` is called when it was shown.
pub(crate) fn show(level: i32, title: String, body: String, said: impl FnOnce() + Send + 'static) {
    shared::spawn_one(&BUSY, move || {
        if !notif::welcome() {
            return;
        }
        said();
        let app = t!("Батарея", "Battery", ar: "البطارية", ja: "バッテリー", pt: "Bateria", zh: "电池", es: "Batería", de: "Akku", fr: "Batterie", tr: "Pil", tw: "電池", ko: "배터리", uk: "Батарея", pl: "Bateria").to_string();
        let time = clock::short_time_now();
        notify_ui::enqueue(notify_ui::ToastCard::new(notify_ui::ToastSource::LowBattery { pct: level }, app, title, body, time, notify_ui::model::DEFAULT_TIMEOUT_MS));
        unsafe { PostMessageW(BAR.load(Relaxed) as HWND, TOAST, 0, 0) };
        // the "Low Battery Alarm" of the user's sound scheme; silent when the scheme has none
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_NODEFAULT, SND_SYSTEM};
        let _ = unsafe { PlaySoundW(windows::core::w!("LowBatteryAlarm"), None, SND_ALIAS | SND_NODEFAULT | SND_SYSTEM) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The notices of a day of (percent, on the charger) readings.
    fn notices(day: &[(i32, bool)]) -> Vec<(i32, i32)> {
        let mut said = NONE_YET;
        let mut out = vec![];
        for &(pct, ac) in day {
            if rearms(pct, ac) {
                said = NONE_YET;
            }
            if let Some(l) = due(said, pct).filter(|_| !ac) {
                said = l;
                out.push((pct, l));
            }
        }
        out
    }

    #[test]
    fn each_level_is_announced_once_in_a_discharge() {
        let down: Vec<_> = (1..=40).rev().map(|p| (p, false)).collect();
        assert_eq!(notices(&down), [(15, 15), (10, 10)]);
        assert_eq!(notices(&[(15, false), (16, false), (15, false), (14, false)]), [(15, 15)]); // the reading wavers
    }

    #[test]
    fn several_levels_at_once_make_one_notice() {
        assert_eq!(notices(&[(8, false), (7, false)]), [(8, 10)]); // the bar started, or the PC woke, this low
    }

    #[test]
    fn charging_arms_it_again() {
        assert_eq!(notices(&[(12, false), (12, true), (13, true), (13, false)]), [(12, 15), (13, 15)]);
        assert_eq!(notices(&[(9, false), (90, false), (15, false)]), [(9, 10), (15, 15)]); // charged while asleep
    }

    /// The readings on the charger at which the loss begins to be told.
    fn losses(day: &[i32]) -> Vec<i32> {
        let (mut seen, mut was, mut out) = (None, false, vec![]);
        for &pct in day {
            let (next, losing) = on_charger(seen, pct);
            if losing && !was { out.push(pct); }
            (seen, was) = (Some(next), losing);
        }
        out
    }

    // On a docked laptop Windows' reading fell from 94 % to 0 within 26 hours, green all the way and without a word. Whether
    // the charge or only the gauge was gone, the user has to hear of it.
    #[test]
    fn a_battery_that_runs_down_on_the_charger_is_told_once() {
        assert_eq!(losses(&(0..=94).rev().collect::<Vec<_>>()), [84]);
        assert_eq!(losses(&[94, 84, 85, 84, 83, 86, 84]), [84], "the reading wavers");
    }

    #[test]
    fn resting_charging_and_starting_empty_are_no_loss() {
        assert!(losses(&(91..=100).rev().collect::<Vec<_>>()).is_empty(), "a full battery is left alone for a while");
        assert!(losses(&(0..=100).collect::<Vec<_>>()).is_empty());
        assert!(losses(&[0, 0, 1, 0, 0]).is_empty(), "connected, or the bar started, when it was empty already");
        assert_eq!(losses(&[90, 80, 85, 95, 84]), [80, 84], "charged again in between");
    }

    #[test]
    fn nothing_on_the_charger_or_without_a_battery() {
        assert!(notices(&[(5, true), (-1, false), (-1, true)]).is_empty());
        assert_eq!(notices(&[(12, false), (-1, false), (12, false)]), [(12, 15)]); // one failed reading arms nothing
    }
}
