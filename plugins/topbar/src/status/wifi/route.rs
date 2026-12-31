//! Resolve the preferred IPv4 route without turning a VPN into a cable icon.

use crate::link::wired_route;
use windows_sys::Win32::NetworkManagement::{
    IpHelper::{FreeMibTable, GetBestInterface, GetIfEntry2, GetIfTable2, IF_TYPE_ETHERNET_CSMACD,
        IF_TYPE_IEEE80211, MIB_IF_ROW2, MIB_IF_TABLE2},
    Ndis::IfOperStatusUp,
};

fn hardware(row: &MIB_IF_ROW2) -> bool {
    row.InterfaceAndOperStatusFlags._bitfield & 1 != 0
}

// An external switch can take over the host's address. Check the driver description,
// never the user-editable alias. Without the Hyper-V brand or a shared MAC we keep the Wi-Fi reading.
fn hyper_v(row: &MIB_IF_ROW2) -> bool {
    !hardware(row) && row.Type == IF_TYPE_ETHERNET_CSMACD && row.OperStatus == IfOperStatusUp
        && row.PhysicalAddressLength == 6 && row.PhysicalAddress[0] & 1 == 0
        && row.PhysicalAddress[..6] != [0; 6]
        && row.Description.windows(7).any(|word| word.iter().copied().eq("Hyper-V".encode_utf16()))
}

fn route_is_wired(row: &MIB_IF_ROW2, interfaces: &[MIB_IF_ROW2]) -> bool {
    wired_route(row.Type == IF_TYPE_IEEE80211, hardware(row)) || (hyper_v(row) && interfaces.iter().any(|nic| {
        hardware(nic) && nic.Type == IF_TYPE_ETHERNET_CSMACD && nic.OperStatus == IfOperStatusUp
            && nic.PhysicalAddressLength == 6 && nic.PhysicalAddress[..6] == row.PhysicalAddress[..6]
    }))
}

pub(super) fn wired_in_use() -> bool {
    let mut row = MIB_IF_ROW2::default();
    unsafe {
        if GetBestInterface(0, &mut row.InterfaceIndex) != 0 || GetIfEntry2(&mut row) != 0 {
            return false;
        }
        if !hyper_v(&row) { return route_is_wired(&row, &[]); }
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table) != 0 || table.is_null() { return false; }
        // GetIfTable2 owns NumEntries contiguous rows until FreeMibTable.
        let rows = std::slice::from_raw_parts(std::ptr::addr_of!((*table).Table).cast(), (*table).NumEntries as usize);
        let wired = route_is_wired(&row, rows);
        FreeMibTable(table.cast());
        wired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyper_v_needs_a_matching_live_ethernet_uplink() {
        let mut route = MIB_IF_ROW2 {
            Type: IF_TYPE_ETHERNET_CSMACD, OperStatus: 1, PhysicalAddressLength: 6, ..Default::default()
        };
        for (dst, ch) in route.Description.iter_mut().zip("Hyper-V Virtual Ethernet Adapter #3".encode_utf16()) {
            *dst = ch;
        }
        route.PhysicalAddress[..6].copy_from_slice(&[2, 1, 2, 3, 4, 5]);
        let mut physical = route;
        physical.InterfaceAndOperStatusFlags._bitfield = 1;
        assert!(route_is_wired(&physical, &[]));
        assert!(!route_is_wired(&MIB_IF_ROW2 { Type: IF_TYPE_IEEE80211, ..physical }, &[]));
        assert!(!route_is_wired(&MIB_IF_ROW2 { OperStatus: 2, ..route }, &[physical]));
        assert!(!route_is_wired(&MIB_IF_ROW2 { PhysicalAddressLength: 0, ..route }, &[physical]));
        assert!(!route_is_wired(&route, &[]));
        assert!(route_is_wired(&route, &[physical]));
        assert!(!route_is_wired(&route, &[MIB_IF_ROW2 { OperStatus: 2, ..physical }]));
        assert!(!route_is_wired(&route, &[MIB_IF_ROW2 { Type: IF_TYPE_IEEE80211, ..physical }]));
        assert!(!route_is_wired(&route, &[route]));
        let mut localized = route;
        localized.Description.rotate_right(12);
        localized.Description[..12].fill(32);
        assert!(route_is_wired(&localized, &[physical]));
        let mut vpn = route;
        vpn.Description.fill(0);
        assert!(!route_is_wired(&vpn, &[physical]));
        let mut multicast = route;
        multicast.PhysicalAddress[0] = 1;
        let mut invalid = physical;
        invalid.PhysicalAddress[0] = 1;
        assert!(!route_is_wired(&multicast, &[invalid]));
        physical.PhysicalAddress[5] += 1;
        assert!(!route_is_wired(&route, &[physical]));
        route.PhysicalAddress.fill(0);
        physical.PhysicalAddress.fill(0);
        assert!(!route_is_wired(&route, &[physical]));
    }
}
