//! What the battery driver says, straight from the device (`IOCTL_BATTERY_*`), below `GetSystemPowerStatus`: charge, voltage,
//! rate and cycles. Windows' percentage is only as good as the pack's own gauge, and the voltage can show that it is wrong.
use std::{fs::{File, OpenOptions}, os::windows::{fs::OpenOptionsExt, io::AsRawHandle}, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CR_SUCCESS},
    Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE},
    System::{IO::DeviceIoControl, Power::*},
};

/// One reading of the PC's battery. `None`: the driver does not know.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    pub design_mwh: u32,
    pub full_mwh: u32,
    pub now_mwh: Option<u32>,
    pub millivolts: Option<u32>,
    /// Above zero while it charges, below while it is used.
    pub milliwatts: Option<i32>,
    pub cycles: u32,
    pub on_line: bool,
    pub charging: bool,
}

/// A lithium cell above this, at rest, still holds a fair part of its charge: an empty one is near 3.3 V.
const NOT_EMPTY_MV: u32 = 3600;

/// The voltage of one cell, if only one number of cells in a row (1 to 4, as in laptops) can give `mv`. A lithium cell lies
/// between 2.5 and 4.5 V. 14.75 V is four cells; 12 V may be three full or four empty ones, which says nothing.
fn cell_mv(mv: u32) -> Option<u32> {
    let mut fits = (1..=4).map(|n| mv / n).filter(|c| (2500..=4500).contains(c));
    let one = fits.next()?;
    fits.next().is_none().then_some(one)
}

impl Reading {
    /// The gauge calls the battery empty, but its cells are not: the percentage is wrong. Only said of a battery at rest,
    /// because a current moves the voltage. It does not tell how much is left.
    pub fn doubtful(&self) -> bool {
        let empty = self.now_mwh.is_some_and(|now| self.full_mwh > 0 && u64::from(now) * 20 <= u64::from(self.full_mwh));
        empty && self.milliwatts == Some(0) && self.millivolts.and_then(cell_mv).is_some_and(|mv| mv >= NOT_EMPTY_MV)
    }

    /// Plugged in, not full, and nothing flows into it.
    pub fn not_charging(&self) -> bool {
        self.on_line && self.milliwatts == Some(0) && self.now_mwh.is_some_and(|now| u64::from(now) * 100 < u64::from(self.full_mwh) * 90)
    }
}

/// The reading in the driver's own structures. Capacities may be in a unit of the maker's choice: those are left out.
fn reading(info: &BATTERY_INFORMATION, status: &BATTERY_STATUS) -> Reading {
    let relative = info.Capabilities & BATTERY_CAPACITY_RELATIVE != 0;
    let known = |v: u32, unknown: u32| (v != unknown).then_some(v);
    Reading {
        design_mwh: if relative { 0 } else { info.DesignedCapacity },
        full_mwh: if relative { 0 } else { info.FullChargedCapacity },
        now_mwh: known(status.Capacity, BATTERY_UNKNOWN_CAPACITY).filter(|_| !relative),
        millivolts: known(status.Voltage, BATTERY_UNKNOWN_VOLTAGE),
        milliwatts: known(status.Rate as u32, BATTERY_UNKNOWN_RATE).filter(|_| !relative).map(|r| r as i32),
        cycles: info.CycleCount,
        on_line: status.PowerState & BATTERY_POWER_ON_LINE != 0,
        charging: status.PowerState & BATTERY_CHARGING != 0,
    }
}

fn paths() -> Vec<Vec<u16>> {
    let (mut len, class) = (0u32, GUID_DEVICE_BATTERY);
    let mut buf = vec![];
    unsafe {
        if CM_Get_Device_Interface_List_SizeW(&mut len, &class, null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) == CR_SUCCESS {
            buf.resize(len as usize, 0);
            if CM_Get_Device_Interface_ListW(&class, null(), buf.as_mut_ptr(), len, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS { buf.clear(); }
        }
    }
    buf.split(|&c| c == 0).filter(|p| !p.is_empty()).map(<[u16]>::to_vec).collect()
}

/// One question to the driver; `None` on any error or a short answer.
fn ask<I, O: Default>(device: &File, code: u32, question: &I) -> Option<O> {
    let (mut out, mut n) = (O::default(), 0u32);
    let ok = unsafe {
        DeviceIoControl(device.as_raw_handle(), code, (question as *const I).cast(), size_of::<I>() as u32, (&raw mut out).cast(), size_of::<O>() as u32, &mut n, null_mut())
    };
    (ok != 0 && n as usize == size_of::<O>()).then_some(out)
}

fn read_device(path: &[u16]) -> Option<Reading> {
    use std::os::windows::ffi::OsStringExt;
    let device = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(std::ffi::OsString::from_wide(path)).ok()?;
    let tag: u32 = ask(&device, IOCTL_BATTERY_QUERY_TAG, &0u32)?; // the wait: none
    if tag == BATTERY_TAG_INVALID { return None; }
    let info: BATTERY_INFORMATION = ask(&device, IOCTL_BATTERY_QUERY_INFORMATION, &BATTERY_QUERY_INFORMATION { BatteryTag: tag, InformationLevel: BatteryInformation, AtRate: 0 })?;
    // a UPS on USB is a battery to Windows too
    if info.Capabilities & BATTERY_SYSTEM_BATTERY == 0 || info.Capabilities & BATTERY_IS_SHORT_TERM != 0 { return None; }
    let status: BATTERY_STATUS = ask(&device, IOCTL_BATTERY_QUERY_STATUS, &BATTERY_WAIT_STATUS { BatteryTag: tag, ..Default::default() })?;
    Some(reading(&info, &status))
}

/// The PC's battery as its driver sees it. `None` without one, and with two: which of them Windows' percentage is about is not
/// known. It asks the firmware and can take milliseconds: not for a window's thread, nor every second.
pub fn read() -> Option<Reading> {
    let mut packs = paths().into_iter().filter_map(|p| read_device(&p));
    let one = packs.next()?;
    packs.next().is_none().then_some(one)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The laptop of 31 December 2026: "0 %, charging", four cells at 3.69 V, nothing flowing for hours.
    fn stuck() -> Reading {
        let info = BATTERY_INFORMATION { Capabilities: BATTERY_SYSTEM_BATTERY, DesignedCapacity: 90_000, FullChargedCapacity: 89_090, CycleCount: 2, ..Default::default() };
        reading(&info, &BATTERY_STATUS { PowerState: BATTERY_POWER_ON_LINE | BATTERY_CHARGING | BATTERY_CRITICAL, Capacity: 60, Voltage: 14_749, Rate: 0 })
    }

    #[test]
    fn an_empty_gauge_on_cells_that_are_not_empty_is_doubted() {
        let r = stuck();
        assert!(r.doubtful() && r.not_charging() && r.on_line && r.charging, "{r:?}");
        for (what, other) in [
            ("empty cells", Reading { millivolts: Some(13_000), ..r }),
            ("three full cells or four empty ones", Reading { millivolts: Some(12_000), ..r }),
            ("charging lifts the voltage", Reading { milliwatts: Some(45_000), ..r }),
            ("no voltage", Reading { millivolts: None, ..r }),
            ("no rate", Reading { milliwatts: None, ..r }),
            ("half full", Reading { now_mwh: Some(44_000), ..r }),
            ("no capacity", Reading { now_mwh: None, ..r }),
        ] {
            assert!(!other.doubtful(), "{what}: {other:?}");
        }
    }

    #[test]
    fn the_number_of_cells_is_only_taken_when_one_fits() {
        assert_eq!((cell_mv(14_749), cell_mv(16_800), cell_mv(3_900)), (Some(3687), Some(4200), Some(3900)));
        assert_eq!((cell_mv(12_000), cell_mv(8_000), cell_mv(0), cell_mv(48_000)), (None, None, None, None));
    }

    #[test]
    fn unknown_values_and_units_of_the_maker_are_left_out() {
        let status = BATTERY_STATUS { PowerState: 0, Capacity: BATTERY_UNKNOWN_CAPACITY, Voltage: BATTERY_UNKNOWN_VOLTAGE, Rate: BATTERY_UNKNOWN_RATE as i32 };
        assert_eq!(reading(&BATTERY_INFORMATION::default(), &status), Reading::default());
        let relative = BATTERY_INFORMATION { Capabilities: BATTERY_CAPACITY_RELATIVE, FullChargedCapacity: 100, ..Default::default() };
        let r = reading(&relative, &BATTERY_STATUS { PowerState: BATTERY_DISCHARGING, Capacity: 1, Voltage: 14_749, Rate: -5 });
        assert_eq!((r.full_mwh, r.now_mwh, r.milliwatts, r.millivolts), (0, None, None, Some(14_749)));
    }

    #[test]
    fn a_full_battery_that_rests_is_not_a_fault() {
        assert!(!Reading { now_mwh: Some(83_990), ..stuck() }.not_charging());
        assert!(!Reading { milliwatts: Some(30_000), ..stuck() }.not_charging());
        assert!(!Reading { on_line: false, ..stuck() }.not_charging());
    }

    /// On a PC with one battery the driver and Windows agree on the charge. Run by hand: `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_driver_answers_on_this_pc() {
        let r = read().expect("one battery");
        println!("{r:?} doubtful={} not_charging={}", r.doubtful(), r.not_charging());
        let mut s = SYSTEM_POWER_STATUS::default();
        assert_ne!(unsafe { GetSystemPowerStatus(&mut s) }, 0);
        let pct = u64::from(r.now_mwh.unwrap()) * 100 / u64::from(r.full_mwh);
        assert!(pct.abs_diff(u64::from(s.BatteryLifePercent)) <= 2, "{pct} % against {} %", s.BatteryLifePercent);
    }
}
