//! The battery's percentage, unless its own voltage says that it is wrong. Windows hands on what the gauge in the pack claims;
//! a stuck gauge gave "0 %, charging" for hours on a battery that was not empty. The bar then shows "?" and says so once.
use super::*;
use std::time::{Duration, Instant};

static DOUBTED: AtomicBool = AtomicBool::new(false);
static SAID: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
const EVERY: Duration = Duration::from_secs(30); // between questions to the driver, and only while the level is suspicious

pub(crate) fn doubted() -> bool { DOUBTED.load(Relaxed) }

/// The charge as the bar writes it.
pub(crate) fn pct_text(pct: i32) -> String { text_of(pct, doubted()) }

fn text_of(pct: i32, doubted: bool) -> String {
    if doubted { "?".into() } else { format!("{pct}%") }
}

/// Whether to ask the driver: an empty battery on the charger is the only claim that is checked.
fn suspicious(pct: i32, ac: bool) -> bool { ac && (0..=lowbat::EMPTY).contains(&pct) }

/// Once a second, after the battery was read. The driver is asked on a thread of its own: its answer comes from the firmware.
pub(crate) fn check() {
    thread_local!(static ASKED: Cell<Option<Instant>> = const { Cell::new(None) });
    let (pct, ac) = BAT.get();
    if !suspicious(pct, ac) {
        ASKED.set(None);
        DOUBTED.store(false, Relaxed);
        SAID.store(false, Relaxed);
        return;
    }
    if ASKED.get().is_none_or(|t| t.elapsed() >= EVERY) {
        ASKED.set(Some(Instant::now()));
        shared::spawn_one(&BUSY, || DOUBTED.store(winrust_common::battery::read().is_some_and(|r| r.doubtful()), Relaxed));
    }
    if doubted() && !SAID.load(Relaxed) && lowbat::may_show() {
        let title = t!("Уровень заряда неизвестен", "Battery level unknown", ar: "مستوى البطارية غير معروف", ja: "バッテリー残量が不明です", pt: "Nível da bateria desconhecido", zh: "电池电量未知", cs: "Úroveň baterie není známa", es: "Nivel de batería desconocido", de: "Akkustand unbekannt", fr: "Niveau de batterie inconnu", tr: "Pil düzeyi bilinmiyor", tw: "電池電量不明", ko: "배터리 잔량을 알 수 없음", uk: "Рівень заряду невідомий", pl: "Nieznany poziom baterii").to_string();
        let body = tf!("Windows сообщает {}%, но напряжение батареи этому не соответствует. Батарея не заряжается: не отключайте питание, пока не проверите её.", "Windows reports {}%, but the battery's voltage does not fit that. It is not charging: stay plugged in until you have checked it.", ar: "يُظهر Windows ‏{}%، لكن جهد البطارية لا يطابق ذلك. البطارية لا تُشحن: أبقِ الشاحن موصولاً حتى تفحصها.", ja: "Windows は {}% と報告していますが、バッテリーの電圧と一致しません。充電されていないため、確認するまで電源を接続しておいてください。", pt: "O Windows informa {}%, mas a tensão da bateria não corresponde. Ela não está carregando: mantenha na tomada até verificá-la.", zh: "Windows 报告电量为 {}%，但与电池电压不符。电池未在充电：检查之前请保持接通电源。", cs: "Windows hlásí {} %, ale napětí baterie tomu neodpovídá. Baterie se nenabíjí: nechte napájení připojené, dokud ji nezkontrolujete.", es: "Windows indica {}%, pero el voltaje de la batería no coincide. No se está cargando: no desconectes la corriente hasta revisarla.", de: "Windows meldet {} %, aber die Spannung des Akkus passt nicht dazu. Er lädt nicht: Netzteil angeschlossen lassen, bis er geprüft ist.", fr: "Windows indique {} %, mais la tension de la batterie ne correspond pas. Elle ne se charge pas : restez branché jusqu’à sa vérification.", tr: "Windows %{} bildiriyor, ancak pilin voltajı buna uymuyor. Pil şarj olmuyor: kontrol edene kadar fişi çekmeyin.", tw: "Windows 回報電量為 {}%，但與電池電壓不符。電池未在充電：檢查之前請保持接上電源。", ko: "Windows는 {}%로 보고하지만 배터리 전압과 맞지 않습니다. 충전되지 않고 있으니 확인할 때까지 전원을 연결해 두세요.", uk: "Windows повідомляє {}%, але напруга батареї цьому не відповідає. Батарея не заряджається: не вимикайте живлення, доки не перевірите її.", pl: "Windows zgłasza {}%, ale napięcie baterii temu nie odpowiada. Bateria się nie ładuje: nie odłączaj zasilania, dopóki jej nie sprawdzisz.", pct);
        lowbat::show(pct, title, body, || SAID.store(true, Relaxed));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_empty_battery_on_the_charger_is_checked() {
        assert!(suspicious(0, true) && suspicious(lowbat::EMPTY, true));
        assert!(!suspicious(lowbat::EMPTY + 1, true), "charging as usual");
        assert!(!suspicious(0, false), "on battery the low battery notice speaks");
        assert!(!suspicious(-1, true), "no battery");
    }

    #[test]
    fn a_doubted_charge_is_not_written_as_a_number() {
        assert_eq!((text_of(0, true), text_of(0, false)), ("?".to_string(), "0%".to_string()));
    }
}
