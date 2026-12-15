//! Windows PnP identity, ancestry, container correlation, adapter presence, and device facts.

use std::ffi::c_void;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_ENUMERATOR, CM_Get_DevNode_PropertyW,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_Get_Device_IDW, CM_Get_Parent,
    CM_LOCATE_DEVNODE_NORMAL, CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW, CM_NOTIFY_ACTION,
    CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0, CM_NOTIFY_FILTER_0_0,
    CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification, CM_Unregister_Notification,
    CR_BUFFER_SMALL, CR_SUCCESS, HCMNOTIFICATION,
};
use windows::Win32::Devices::Properties::{
    DEVPROP_TYPE_BYTE, DEVPROP_TYPE_FILETIME, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
    DEVPROP_TYPE_UINT64, DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::{GUID, HSTRING, PCWSTR, w};

const CONTAINER: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c),
    pid: 2,
};
const ENUMERATOR_NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 24,
};
const BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};
const LAST_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x2bd67d8b_8beb_48d5_87e0_6cda3428040a),
    pid: 11,
};

/// Windows base container ID for internal/built-in system devices (`{00000000-0000-0000-FFFF-FFFFFFFFFFFF}`).
const SYSTEM_CONTAINER: GUID = GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff);
/// Windows Bluetooth setup class GUID (`GUID_DEVCLASS_BLUETOOTH`).
const BLUETOOTH_CLASS_GUID: PCWSTR = w!("{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}");
/// Windows Bluetooth radio device interface GUID (`GUID_BTHPORT_DEVICE_INTERFACE`).
const BLUETOOTH_PORT_INTERFACE: GUID = GUID::from_u128(0x0850302a_b344_4fda_9be9_90576b8d46f0);

const MAX_ANCESTOR_DEPTH: usize = 16;

/// Classic and LE Bluetooth peripheral enumerators in Windows PnP.
const BLUETOOTH_DEVICE_ENUMERATORS: [&str; 4] = ["BTHENUM", "BTHHFENUM", "BTHLE", "BTHLEDEVICE"];

pub struct Facts {
    /// The battery percentage, if Windows knows it. It is the same number the Bluetooth
    /// settings page shows; not every device reports one, and none do while disconnected.
    pub battery: Option<u8>,
    /// When the device last connected, as a Windows timestamp. Bigger is more recent; 0 is never.
    pub last_connected: u64,
}

/// Independent PnP observation of whether Bluetooth adapter hardware exists on this PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterPresence {
    Present,
    Absent,
    Unknown,
}

/// RAII handle for a PnP Bluetooth device-interface notification subscription.
pub struct PnpWatch {
    handle: HCMNOTIFICATION,
    callback: *mut Box<dyn Fn() + Send + Sync>,
}

unsafe impl Send for PnpWatch {}

impl Drop for PnpWatch {
    fn drop(&mut self) {
        unsafe {
            _ = CM_Unregister_Notification(self.handle);
            drop(Box::from_raw(self.callback));
        }
    }
}

/// Subscribes to Bluetooth radio interface arrivals and removals.
pub fn watch_bluetooth_interfaces(changed: impl Fn() + Send + Sync + 'static) -> Option<PnpWatch> {
    let boxed: Box<Box<dyn Fn() + Send + Sync>> = Box::new(Box::new(changed));
    let context = Box::into_raw(boxed);

    let filter = CM_NOTIFY_FILTER {
        cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
        Flags: 0,
        FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        Reserved: 0,
        u: CM_NOTIFY_FILTER_0 {
            DeviceInterface: CM_NOTIFY_FILTER_0_0 { ClassGuid: BLUETOOTH_PORT_INTERFACE },
        },
    };

    let mut handle = HCMNOTIFICATION::default();
    let result = unsafe {
        CM_Register_Notification(&filter, Some(context.cast::<c_void>()), Some(on_pnp_event), &mut handle)
    };
    if result != CR_SUCCESS {
        unsafe { drop(Box::from_raw(context)) };
        return None;
    }

    Some(PnpWatch { handle, callback: context })
}

unsafe extern "system" fn on_pnp_event(
    _: HCMNOTIFICATION,
    context: *const c_void,
    _: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    if !context.is_null() {
        let callback = unsafe { &*(context.cast::<Box<dyn Fn() + Send + Sync>>()) };
        callback();
    }
    0
}

/// True when `guid` identifies an external/paired device container rather than the null or
/// built-in system container.
pub fn is_valid_device_container(guid: GUID) -> bool {
    guid != GUID::zeroed() && guid != SYSTEM_CONTAINER
}

/// Parses a Windows GUID string such as `{2F783D94-EDE3-5A9F-B1D3-63BD94A0E916}`.
pub fn parse_guid(text: &str) -> Option<GUID> {
    let clean = text.trim().trim_matches(['{', '}']);
    let mut parts = clean.split('-');
    let d1 = u32::from_str_radix(parts.next()?, 16).ok()?;
    let d2 = u16::from_str_radix(parts.next()?, 16).ok()?;
    let d3 = u16::from_str_radix(parts.next()?, 16).ok()?;
    let d4_hi = parts.next()?;
    let d4_lo = parts.next()?;
    if parts.next().is_some() || d4_hi.len() != 4 || d4_lo.len() != 12 {
        return None;
    }
    let mut d4 = [0u8; 8];
    for i in 0..2 {
        d4[i] = u8::from_str_radix(&d4_hi[i * 2..i * 2 + 2], 16).ok()?;
    }
    for i in 0..6 {
        d4[2 + i] = u8::from_str_radix(&d4_lo[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(GUID::from_values(d1, d2, d3, d4))
}

/// True when a Windows PnP enumerator name belongs to classic or LE Bluetooth.
pub fn is_bluetooth_enumerator(enumerator: &str) -> bool {
    enumerator.eq_ignore_ascii_case("BTH")
        || BLUETOOTH_DEVICE_ENUMERATORS
            .iter()
            .any(|bt| enumerator.eq_ignore_ascii_case(bt))
}

/// Extracts the PnP enumerator prefix from a device instance ID (`ENUM\...`).
pub fn enumerator_from_instance_id(instance_id: &str) -> Option<&str> {
    let (prefix, _) = instance_id.split_once('\\')?;
    (!prefix.is_empty()).then_some(prefix)
}

/// Pure identity decision for whether an audio endpoint belongs to a Bluetooth device.
///
/// Requires a valid device container GUID (excluding built-in system devices) and either a
/// Bluetooth PnP ancestor or correlation with a Bluetooth peripheral container.
pub fn is_bluetooth_audio_identity(
    has_bluetooth_ancestor: bool,
    container: Option<GUID>,
    bluetooth_containers: &[GUID],
) -> bool {
    let Some(container) = container else { return false };
    if !is_valid_device_container(container) {
        return false;
    }
    has_bluetooth_ancestor || bluetooth_containers.contains(&container)
}

/// Walks the PnP parent chain of `instance_id` (bounded, cycle-safe, including non-present
/// phantom nodes) to determine whether it descends from a Bluetooth enumerator.
pub fn has_bluetooth_pnp_ancestor(instance_id: &str) -> bool {
    let id = HSTRING::from(instance_id);
    let mut node = 0u32;
    let located = unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_PHANTOM) };
    if located != CR_SUCCESS {
        return enumerator_from_instance_id(instance_id).is_some_and(is_bluetooth_enumerator);
    }

    let mut visited = [0u32; MAX_ANCESTOR_DEPTH];
    for depth in 0..MAX_ANCESTOR_DEPTH {
        if visited[..depth].contains(&node) {
            break;
        }
        visited[depth] = node;

        if read_string(node, &ENUMERATOR_NAME).is_some_and(|name| is_bluetooth_enumerator(&name)) {
            return true;
        }
        if read_device_id(node)
            .as_deref()
            .and_then(enumerator_from_instance_id)
            .is_some_and(is_bluetooth_enumerator)
        {
            return true;
        }

        let mut parent = 0u32;
        if unsafe { CM_Get_Parent(&mut parent, node, 0) } != CR_SUCCESS || parent == 0 {
            break;
        }
        node = parent;
    }
    false
}

/// Returns the valid device container GUIDs of all paired Bluetooth peripheral devnodes
/// (both classic and LE, including currently disconnected nodes).
pub fn bluetooth_device_containers() -> Vec<GUID> {
    let mut containers = Vec::new();
    for enumerator in BLUETOOTH_DEVICE_ENUMERATORS {
        let Some(list) = device_id_list(enumerator, CM_GETIDLIST_FILTER_ENUMERATOR) else {
            continue;
        };
        for part in split_multi_sz(&list) {
            let mut node = 0;
            let located = unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(part.as_ptr()), CM_LOCATE_DEVNODE_PHANTOM) };
            if located != CR_SUCCESS {
                continue;
            }
            if let Some(guid) = read_guid(node, &CONTAINER)
                && is_valid_device_container(guid)
            {
                containers.push(guid);
            }
        }
    }
    containers.sort_by_key(|guid| guid.to_u128());
    containers.dedup();
    containers
}

/// Independently checks PnP for Bluetooth adapter/class hardware without using the Radio API.
pub fn bluetooth_adapter_presence() -> AdapterPresence {
    let class_nodes = device_id_list_pcwstr(BLUETOOTH_CLASS_GUID, CM_GETIDLIST_FILTER_CLASS);
    let bus_nodes = device_id_list("BTH", CM_GETIDLIST_FILTER_ENUMERATOR);

    match (class_nodes, bus_nodes) {
        (Some(class), Some(bus)) => {
            if split_multi_sz(&class).next().is_some() || split_multi_sz(&bus).next().is_some() {
                AdapterPresence::Present
            } else {
                AdapterPresence::Absent
            }
        }
        (Some(class), None) if split_multi_sz(&class).next().is_some() => AdapterPresence::Present,
        (None, Some(bus)) if split_multi_sz(&bus).next().is_some() => AdapterPresence::Present,
        _ => AdapterPresence::Unknown,
    }
}

/// Reads battery (from present nodes only) and last-connected timestamp (including disconnected
/// phantom nodes) across classic and LE Bluetooth devnodes sharing `device`'s container GUID.
pub fn facts(device: &str) -> Facts {
    let mut facts = Facts { battery: None, last_connected: 0 };
    let Some(target) = parse_guid(device) else { return facts };
    if !is_valid_device_container(target) {
        return facts;
    }

    for enumerator in BLUETOOTH_DEVICE_ENUMERATORS {
        let Some(list) = device_id_list(enumerator, CM_GETIDLIST_FILTER_ENUMERATOR) else {
            continue;
        };
        for part in split_multi_sz(&list) {
            let mut node = 0;
            let is_present = unsafe {
                CM_Locate_DevNodeW(&mut node, PCWSTR(part.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS
            };
            if !is_present
                && unsafe {
                    CM_Locate_DevNodeW(&mut node, PCWSTR(part.as_ptr()), CM_LOCATE_DEVNODE_PHANTOM) != CR_SUCCESS
                }
            {
                continue;
            }
            if read_guid(node, &CONTAINER) != Some(target) {
                continue;
            }
            if is_present {
                facts.battery = facts.battery.or_else(|| read_battery(node));
            }
            facts.last_connected = facts.last_connected.max(read_timestamp(node).unwrap_or(0));
        }
    }
    facts
}

fn device_id_list(filter: &str, flags: u32) -> Option<Vec<u16>> {
    let filter = HSTRING::from(filter);
    device_id_list_pcwstr(PCWSTR(filter.as_ptr()), flags)
}

fn device_id_list_pcwstr(filter: PCWSTR, flags: u32) -> Option<Vec<u16>> {
    let mut length = 0;
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut length, filter, flags) != CR_SUCCESS {
            return None;
        }
        if length == 0 {
            return Some(Vec::new());
        }
        let mut ids = vec![0u16; length as usize];
        if CM_Get_Device_ID_ListW(filter, &mut ids, flags) != CR_SUCCESS {
            return None;
        }
        Some(ids)
    }
}

fn split_multi_sz(list: &[u16]) -> impl Iterator<Item = &[u16]> {
    list.split_inclusive(|&unit| unit == 0)
        .take_while(|entry| entry.len() > 1)
}

fn read_device_id(node: u32) -> Option<String> {
    let mut buf = [0u16; 260];
    let result = unsafe { CM_Get_Device_IDW(node, &mut buf, 0) };
    if result != CR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn read_guid(node: u32, key: &DEVPROPKEY) -> Option<GUID> {
    let mut value = GUID::zeroed();
    let mut size = size_of::<GUID>() as u32;
    let mut kind = DEVPROPTYPE::default();
    let result = unsafe {
        CM_Get_DevNode_PropertyW(node, key, &mut kind, Some((&raw mut value).cast()), &mut size, 0)
    };
    (result == CR_SUCCESS && kind == DEVPROP_TYPE_GUID && size == size_of::<GUID>() as u32).then_some(value)
}

fn read_battery(node: u32) -> Option<u8> {
    let mut value = 0u8;
    let mut size = size_of::<u8>() as u32;
    let mut kind = DEVPROPTYPE::default();
    let result = unsafe {
        CM_Get_DevNode_PropertyW(node, &BATTERY, &mut kind, Some(&raw mut value), &mut size, 0)
    };
    (result == CR_SUCCESS && kind == DEVPROP_TYPE_BYTE && size == 1 && value <= 100).then_some(value)
}

fn read_timestamp(node: u32) -> Option<u64> {
    let mut value = 0u64;
    let mut size = size_of::<u64>() as u32;
    let mut kind = DEVPROPTYPE::default();
    let result = unsafe {
        CM_Get_DevNode_PropertyW(node, &LAST_CONNECTED, &mut kind, Some((&raw mut value).cast()), &mut size, 0)
    };
    let valid_type = kind == DEVPROP_TYPE_FILETIME || kind == DEVPROP_TYPE_UINT64;
    (result == CR_SUCCESS && valid_type && size == size_of::<u64>() as u32).then_some(value)
}

fn read_string(node: u32, key: &DEVPROPKEY) -> Option<String> {
    let mut size = 0u32;
    let mut kind = DEVPROPTYPE::default();
    let probe = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, None, &mut size, 0) };
    if probe != CR_BUFFER_SMALL || kind != DEVPROP_TYPE_STRING || size < 2 || size > 4096 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let mut bytes = (buf.len() * 2) as u32;
    let read = unsafe {
        CM_Get_DevNode_PropertyW(node, key, &mut kind, Some(buf.as_mut_ptr().cast()), &mut bytes, 0)
    };
    if read != CR_SUCCESS || kind != DEVPROP_TYPE_STRING {
        return None;
    }
    let units = (bytes as usize / 2).min(buf.len());
    let len = buf[..units].iter().position(|&unit| unit == 0).unwrap_or(units);
    Some(String::from_utf16_lossy(&buf[..len]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_braced_and_unbraced_guids() {
        let expected = GUID::from_u128(0x2f783d94_ede3_5a9f_b1d3_63bd94a0e916);
        assert_eq!(parse_guid("{2F783D94-EDE3-5A9F-B1D3-63BD94A0E916}"), Some(expected));
        assert_eq!(parse_guid("2f783d94-ede3-5a9f-b1d3-63bd94a0e916"), Some(expected));
        assert_eq!(parse_guid("not-a-guid"), None);
    }

    #[test]
    fn excludes_null_and_system_containers() {
        assert!(!is_valid_device_container(GUID::zeroed()));
        assert!(!is_valid_device_container(SYSTEM_CONTAINER));
        assert!(is_valid_device_container(GUID::from_u128(
            0x2f783d94_ede3_5a9f_b1d3_63bd94a0e916
        )));
    }

    #[test]
    fn classifies_classic_and_le_bluetooth_enumerators_only() {
        for enumerator in ["BTHENUM", "bthenum", "BTHHFENUM", "BTHLE", "BTHLEDEVICE", "BTH"] {
            assert!(is_bluetooth_enumerator(enumerator), "{enumerator}");
        }
        for non_bt in ["QCASD", "AUCD", "USB", "HDAUDIO", "SWD", "ACPI", "PCI", ""] {
            assert!(!is_bluetooth_enumerator(non_bt), "{non_bt}");
        }
    }

    #[test]
    fn identity_admits_bluetooth_and_rejects_unrelated_qualcomm_or_usb_audio() {
        let headset = GUID::from_u128(0x2f783d94_ede3_5a9f_b1d3_63bd94a0e916);
        let le_headset = GUID::from_u128(0x11111111_2222_3333_4444_555555555555);
        let display_audio = GUID::from_u128(0x36ab64a8_8c4b_523d_a98b_0a50c090b33c);
        let bt_containers = [headset, le_headset];

        // Qualcomm connector with BTHENUM PnP ancestor is admitted.
        assert!(is_bluetooth_audio_identity(true, Some(headset), &[]));
        // LE Audio offload endpoint correlated by Bluetooth container is admitted.
        assert!(is_bluetooth_audio_identity(false, Some(le_headset), &bt_containers));
        // Built-in Qualcomm speakers (system container, no BT ancestor) are excluded.
        assert!(!is_bluetooth_audio_identity(false, Some(SYSTEM_CONTAINER), &bt_containers));
        assert!(!is_bluetooth_audio_identity(true, Some(SYSTEM_CONTAINER), &bt_containers));
        // External display Qualcomm audio (own non-BT container) is excluded.
        assert!(!is_bluetooth_audio_identity(false, Some(display_audio), &bt_containers));
        // Missing container is excluded.
        assert!(!is_bluetooth_audio_identity(true, None, &bt_containers));
    }

    #[test]
    fn extracts_enumerator_prefix_from_instance_id() {
        assert_eq!(
            enumerator_from_instance_id(r"BTHENUM\{0000110b-0000-1000-8000-00805f9b34fb}\5&1a58"),
            Some("BTHENUM")
        );
        assert_eq!(
            enumerator_from_instance_id(r"QCASD\StaticEndpointsDevice0\6&71bfe3b&0&0"),
            Some("QCASD")
        );
        assert_eq!(enumerator_from_instance_id("NO_BACKSLASH"), None);
    }
}

