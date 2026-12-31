use super::*;

/// Errors that waiting does not cure. Any other one may be a drive that is still on its way: not attached yet (a VHDX a logon
/// script mounts), or attached but locked. BitLocker unlocks a data drive only after the boot tasks have started, half a minute
/// later on a USB disk; opened before that, the volume has no journal and the service gave up for good.
fn permanent(e: u32) -> bool { matches!(e, ERROR_ACCESS_DENIED | ERROR_INVALID_PARAMETER) }

fn waiting(e: u32) -> String {
    winrust_common::tf!("ожидание тома (ошибка {:#x})", "waiting for the volume (error {:#x})", ar: "في انتظار وحدة التخزين (الخطأ {:#x})", zh: "正在等待卷（错误 {:#x}）", ja: "ボリュームを待機しています（エラー {:#x}）", pt: "Aguardando o volume (erro {:#x})", cs: "Čeká se na svazek (chyba {:#x})", de: "Warten auf das Volume (Fehler {:#x})", fr: "En attente du volume (erreur {:#x})", tr: "Birim bekleniyor (hata {:#x})", ko: "볼륨을 기다리는 중(오류 {:#x})", tw: "正在等待磁碟區（錯誤 {:#x}）", uk: "очікування тому (помилка {:#x})", es: "Esperando el volumen (error {:#x})", pl: "oczekiwanie na wolumin (błąd {:#x})", e)
}

pub(super) fn ready(mut probe: impl FnMut() -> Result<Option<VolumeFs>, u32>, mut sleep: impl FnMut(Duration)) -> Result<Option<VolumeFs>, u32> {
    // Wait in the existing per-volume task. A late mount can outlast Task Scheduler's retries, and a task that ran and
    // returned an error is not retried at all.
    let (mut seconds, mut said) = (1, None);
    loop {
        match probe() {
            Err(e) if !permanent(e) => {
                if said.replace(e) != Some(e) { eprintln!("{}", waiting(e)); }
                sleep(Duration::from_secs(seconds));
                seconds = (seconds * 2).min(30);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_late_mount_beyond_scheduler_retries() {
        for fs in [VolumeFs::Ntfs, VolumeFs::Refs] {
            let mut errors = [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_INVALID_DRIVE, ERROR_NOT_READY, ERROR_DEVICE_NOT_CONNECTED].into_iter().cycle().take(20);
            let mut delays = vec![];
            let result = ready(|| errors.next().map_or(Ok(Some(fs)), Err), |d| delays.push(d.as_secs()));
            assert_eq!(result, Ok(Some(fs)));
            assert_eq!(delays.len(), 20);
            assert_eq!(&delays[..5], &[1, 2, 4, 8, 16]);
            assert_eq!(delays[19], 30);
        }
    }

    // A BitLocker drive on USB: unlocked 32 s after the boot task had started, and never searched until the next restart.
    #[test]
    fn waits_for_a_locked_volume_and_for_one_not_recognized_yet() {
        for code in [FVE_E_LOCKED_VOLUME as u32, ERROR_UNRECOGNIZED_VOLUME] {
            let (mut left, mut waited) = (6, 0);
            let got = ready(|| if left == 0 { Ok(Some(VolumeFs::Ntfs)) } else { left -= 1; Err(code) }, |d| waited += d.as_secs());
            assert_eq!((got, waited), (Ok(Some(VolumeFs::Ntfs)), 1 + 2 + 4 + 8 + 16 + 30), "{code:#x}");
        }
    }

    #[test]
    fn the_log_names_the_error_a_volume_waits_for() {
        assert!(waiting(FVE_E_LOCKED_VOLUME as u32).ends_with("0x80310000)"), "{}", waiting(FVE_E_LOCKED_VOLUME as u32));
    }

    #[test]
    fn no_wait_for_ready_unsupported_or_permanent_error() {
        for result in [Ok(Some(VolumeFs::Ntfs)), Ok(None), Err(ERROR_ACCESS_DENIED), Err(ERROR_INVALID_PARAMETER)] {
            assert_eq!(ready(|| result, |_| panic!("unexpected delay")), result);
        }
    }
}
