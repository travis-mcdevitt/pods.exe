//! Two facts Windows keeps about a Bluetooth device: its battery level, and when it last connected.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::{GUID, PCWSTR, w};

const CONTAINER: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c),
    pid: 2,
};
const BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};
const LAST_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x2bd67d8b_8beb_48d5_87e0_6cda3428040a),
    pid: 11,
};
const PRESENT_BLUETOOTH: u32 = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;

pub struct Facts {
    /// The battery percentage, if Windows knows it. It is the same number the Bluetooth
    /// settings page shows; not every device reports one, and none do while disconnected.
    pub battery: Option<u8>,
    /// When the device last connected, as a Windows timestamp. Bigger is more recent; 0 is never.
    pub last_connected: u64,
}

pub fn facts(device: &str) -> Facts {
    let mut facts = Facts { battery: None, last_connected: 0 };

    // A Bluetooth device appears to Windows as several parts, and each fact sits on one of them.
    for part in bluetooth_parts().split_inclusive(|&unit| unit == 0) {
        let mut node = 0;
        if unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(part.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
            continue;
        }
        if !read::<GUID>(node, &CONTAINER).is_some_and(|id| is(device, id)) {
            continue;
        }
        facts.battery = facts.battery.or(read(node, &BATTERY));
        facts.last_connected = facts.last_connected.max(read(node, &LAST_CONNECTED).unwrap_or(0));
    }
    facts
}

/// The ids of every Bluetooth part that is present, one after another, each ending in a zero.
fn bluetooth_parts() -> Vec<u16> {
    let mut length = 0;
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut length, w!("BTHENUM"), PRESENT_BLUETOOTH) != CR_SUCCESS {
            return Vec::new();
        }
        let mut ids = vec![0u16; length as usize];
        if CM_Get_Device_ID_ListW(w!("BTHENUM"), &mut ids, PRESENT_BLUETOOTH) != CR_SUCCESS {
            return Vec::new();
        }
        ids
    }
}

fn read<T: Default>(node: u32, key: &DEVPROPKEY) -> Option<T> {
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    let mut kind = Default::default();
    let result = unsafe {
        CM_Get_DevNode_PropertyW(node, key, &mut kind, Some((&raw mut value).cast()), &mut size, 0)
    };
    (result == CR_SUCCESS).then_some(value)
}

/// Whether a device id written as text, like "{2F78…}", names this id.
fn is(text: &str, id: GUID) -> bool {
    text.trim_matches(['{', '}']).eq_ignore_ascii_case(&format!("{id:?}"))
}
