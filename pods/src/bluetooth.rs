//! Finds paired Bluetooth headphones and connects or disconnects them.
//!
//! Endpoints are matched to Bluetooth devices using Windows PnP ancestry and device container
//! identity rather than audio topology driver strings. Optional legacy `\\?\bth` topology
//! control targets remain isolated so undocumented driver requests are never broadened to
//! newly discovered connectors.

use crate::device;
use std::cmp::Reverse;
use std::ffi::c_void;
use std::time::Duration;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_UNPLUGGED, EDataFlow, ERole, IDeviceTopology,
    IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
    MMDeviceEnumerator, eCapture, eRender,
};
use windows::Win32::Media::KernelStreaming::{IKsControl, KSIDENTIFIER};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, PCWSTR, PWSTR, Result, implement, interface};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Link {
    Unavailable,
    Disconnected,
    /// Capture (microphone) endpoint is active, but no playback (render) endpoint is active.
    CaptureOnly,
    /// At least one playback (render) endpoint is active.
    Connected,
}

/// One pair of headphones, as Windows sees them right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Headphones {
    pub id: String,
    pub name: String,
    pub link: Link,
    pub speaker: Option<String>,
    pub battery: Option<u8>,
    pub last_connected: u64,
}

/// An audio endpoint that belongs to a Bluetooth device.
struct Endpoint {
    /// Normalized lowercase container key used to group endpoints without duplicates.
    group_key: String,
    /// Original container ID string persisted in settings for compatibility.
    device: String,
    name: String,
    id: String,
    state: DEVICE_STATE,
    is_speaker: bool,
    /// Optional legacy `\\?\bth` topology driver target for existing KS connect/disconnect.
    control_driver: Option<String>,
}

/// RAII handle for Core Audio endpoint notifications.
pub struct AudioWatch {
    audio: IMMDeviceEnumerator,
    watcher: IMMNotificationClient,
}

unsafe impl Send for AudioWatch {}

impl Drop for AudioWatch {
    fn drop(&mut self) {
        unsafe { _ = self.audio.UnregisterEndpointNotificationCallback(&self.watcher) };
    }
}

const ANY_STATE: DEVICE_STATE = DEVICE_STATE(15);
const NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x026e516e_b814_414b_83cd_856d6fef4822),
    pid: 2,
};
const CONTAINER: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c),
    pid: 2,
};
const INSTANCE_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x78c34fc8_104a_4aca_9ea4_524d52996e57),
    pid: 256,
};

/// Every pair of Bluetooth headphones Windows knows about, starting with the ones you most
/// likely mean: connected ones first, then whichever connected most recently.
///
/// Returns `Err` if Windows Core Audio enumeration fails, rather than silently returning empty.
pub fn scan() -> Result<Vec<Headphones>> {
    let endpoints = endpoints()?;

    let mut groups: Vec<&str> = endpoints.iter().map(|endpoint| endpoint.group_key.as_str()).collect();
    groups.sort();
    groups.dedup();

    let mut all: Vec<Headphones> = groups.into_iter().map(|key| describe(key, &endpoints)).collect();
    all.sort_by_key(|headphones| Reverse((headphones.link, headphones.last_connected)));
    Ok(all)
}

/// Asks the headphones to connect. Returns false if they never showed up.
pub fn connect(id: &str) -> bool {
    send(id, CONNECT);

    for _ in 0..20 {
        if scan()
            .unwrap_or_default()
            .iter()
            .any(|headphones| same_device_id(&headphones.id, id) && headphones.link == Link::Connected)
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

pub fn disconnect(id: &str) {
    send(id, DISCONNECT);
}

/// Sends all sound to this speaker from now on.
pub fn make_default(speaker: &str) -> Result<()> {
    let policy: IPolicyConfig = unsafe { CoCreateInstance(&POLICY_CONFIG, None, CLSCTX_ALL)? };
    let speaker = HSTRING::from(speaker);

    // In turn: games and system sounds, music and video, calls.
    for role in [0, 1, 2] {
        unsafe { policy.set_default_endpoint(PCWSTR(speaker.as_ptr()), ERole(role)).ok()? };
    }
    Ok(())
}

/// Calls `changed` whenever an audio device comes or goes.
pub fn watch(changed: impl Fn() + Send + Sync + 'static) -> Result<AudioWatch> {
    let audio = audio()?;
    let watcher: IMMNotificationClient = Watcher(Box::new(changed)).into();
    unsafe { audio.RegisterEndpointNotificationCallback(&watcher)? };
    Ok(AudioWatch { audio, watcher })
}

/// Case- and brace-insensitive match for persisted device container IDs.
pub fn same_device_id(a: &str, b: &str) -> bool {
    normalize_container_key(a) == normalize_container_key(b)
}

fn normalize_container_key(id: &str) -> String {
    id.trim().trim_matches(['{', '}']).to_ascii_lowercase()
}

/// Pure link classification keeping playback availability separate from capture-only activity.
fn classify_link(endpoints: &[(bool, DEVICE_STATE)]) -> Link {
    if endpoints.iter().any(|&(is_speaker, state)| is_speaker && state == DEVICE_STATE_ACTIVE) {
        Link::Connected
    } else if endpoints.iter().any(|&(is_speaker, state)| !is_speaker && state == DEVICE_STATE_ACTIVE) {
        Link::CaptureOnly
    } else if endpoints.iter().any(|&(_, state)| state == DEVICE_STATE_UNPLUGGED) {
        Link::Disconnected
    } else {
        Link::Unavailable
    }
}

fn clean_name(raw: &str) -> &str {
    raw.trim_end_matches(" - Find My")
}

/// Picks the best active playback endpoint, preferring stereo over Hands-Free when both are active.
fn select_active_speaker<'a>(endpoints: &[&'a Endpoint]) -> Option<&'a Endpoint> {
    endpoints
        .iter()
        .copied()
        .filter(|e| e.is_speaker && e.state == DEVICE_STATE_ACTIVE)
        .min_by_key(|e| (e.name.to_ascii_lowercase().contains("hands-free"), clean_name(&e.name).len()))
}

/// Sums up one pair of headphones from the endpoints that belong to it.
fn describe(group_key: &str, endpoints: &[Endpoint]) -> Headphones {
    let mine: Vec<&Endpoint> = endpoints
        .iter()
        .filter(|endpoint| endpoint.group_key == group_key)
        .collect();

    let id = mine.first().map(|e| e.device.as_str()).unwrap_or_default();
    let states: Vec<(bool, DEVICE_STATE)> = mine.iter().map(|e| (e.is_speaker, e.state)).collect();
    let link = classify_link(&states);

    // The music endpoint and the hands-free endpoint are named differently; the shortest name
    // is the plain one, like "Sam's AirPods" rather than "Sam's AirPods Hands-Free".
    // AirPods that are away tack " - Find My" onto their name; nobody calls them that.
    let name = mine.iter().map(|e| clean_name(&e.name)).min_by_key(|name| name.len());
    let speaker = select_active_speaker(&mine);
    let facts = device::facts(id);

    Headphones {
        id: id.to_string(),
        name: name.unwrap_or_default().to_string(),
        link,
        speaker: speaker.map(|e| e.id.clone()),
        battery: facts.battery,
        last_connected: facts.last_connected,
    }
}

fn audio() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn endpoints() -> Result<Vec<Endpoint>> {
    let audio = audio()?;
    let bt_containers = device::bluetooth_device_containers();
    let mut found = Vec::new();

    for flow in [eRender, eCapture] {
        unsafe {
            let all = audio.EnumAudioEndpoints(flow, ANY_STATE)?;

            for index in 0..all.GetCount()? {
                let Ok(endpoint) = all.Item(index) else { continue };
                let Ok(properties) = endpoint.OpenPropertyStore(STGM_READ) else { continue };

                // No name means a leftover from a Bluetooth adapter that is no longer plugged in.
                let Some(name) = text(&properties, &NAME) else { continue };
                let Some(device) = text(&properties, &CONTAINER) else { continue };
                let container_guid = device::parse_guid(&device);

                let Ok(raw_id) = endpoint.GetId() else { continue };
                let id = take(raw_id);
                let instance_id = text(&properties, &INSTANCE_ID)
                    .unwrap_or_else(|| format!("SWD\\MMDEVAPI\\{id}"));

                let has_bt_ancestor = device::has_bluetooth_pnp_ancestor(&instance_id);
                if !device::is_bluetooth_audio_identity(has_bt_ancestor, container_guid, &bt_containers) {
                    continue;
                }

                let Ok(state) = endpoint.GetState() else { continue };
                found.push(Endpoint {
                    group_key: normalize_container_key(&device),
                    device,
                    name,
                    id,
                    state,
                    is_speaker: flow == eRender,
                    control_driver: bluetooth_driver_of(&endpoint),
                });
            }
        }
    }
    Ok(found)
}

/// Optional legacy `\\?\bth` driver connector for existing KS connect/disconnect requests.
/// Kept separate from discovery so undocumented requests are not sent to other connectors.
fn bluetooth_driver_of(endpoint: &IMMDevice) -> Option<String> {
    unsafe {
        let topology: IDeviceTopology = endpoint.Activate(CLSCTX_ALL, None).ok()?;

        (0..topology.GetConnectorCount().ok()?)
            .filter_map(|index| topology.GetConnector(index).ok()?.GetDeviceIdConnectedTo().ok())
            .map(take)
            .find(|driver| is_legacy_bth_control_target(driver))
    }
}

fn is_legacy_bth_control_target(driver: &str) -> bool {
    driver.to_ascii_lowercase().contains(r"\\?\bth")
}

const CONNECT: u32 = 0;
const DISCONNECT: u32 = 1;

/// A request to a Bluetooth audio driver, laid out the way the driver expects.
#[repr(C)]
struct Request {
    set: GUID,
    id: u32,
    flags: u32,
}

fn send(id: &str, request: u32) {
    let Ok(audio) = audio() else { return };
    let request = Request {
        set: GUID::from_u128(0x7fa06c40_b8f6_4c7e_8556_e8c33a12e54d),
        id: request,
        flags: 1,
    };

    let mut drivers: Vec<String> = endpoints()
        .unwrap_or_default()
        .into_iter()
        .filter(|endpoint| same_device_id(&endpoint.device, id))
        .filter_map(|endpoint| endpoint.control_driver)
        .collect();
    drivers.sort();
    drivers.dedup();

    for driver in drivers {
        unsafe {
            let Ok(device) = audio.GetDevice(&HSTRING::from(driver)) else { continue };
            let Ok(control) = device.Activate::<IKsControl>(CLSCTX_ALL, None) else { continue };

            let mut returned = 0;
            _ = control.KsProperty(
                (&raw const request).cast::<KSIDENTIFIER>(),
                size_of::<Request>() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
            );
        }
    }
}

/// Reads a property as text. Empty counts as missing.
fn text(properties: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    let value = unsafe { properties.GetValue(key).ok()? };
    Some(value.to_string()).filter(|text| !text.is_empty())
}

/// Copies a string Windows allocated for us, then frees it.
fn take(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    unsafe {
        let copy = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.as_ptr() as *const c_void));
        copy
    }
}

#[implement(IMMNotificationClient)]
struct Watcher(Box<dyn Fn() + Send + Sync>);

impl IMMNotificationClient_Impl for Watcher_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        Ok((self.0)())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok((self.0)())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok((self.0)())
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

// Undocumented, but it is what the Windows sound settings use to change the default device.
// Only the last method matters; the ten before it hold its place in the interface.
const POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn unused0(&self) -> HRESULT;
    fn unused1(&self) -> HRESULT;
    fn unused2(&self) -> HRESULT;
    fn unused3(&self) -> HRESULT;
    fn unused4(&self) -> HRESULT;
    fn unused5(&self) -> HRESULT;
    fn unused6(&self) -> HRESULT;
    fn unused7(&self) -> HRESULT;
    fn unused8(&self) -> HRESULT;
    fn unused9(&self) -> HRESULT;
    fn set_default_endpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::DEVICE_STATE_NOTPRESENT;

    #[test]
    fn active_capture_alone_does_not_report_connected_playback() {
        let states = [
            (false, DEVICE_STATE_ACTIVE),
            (true, DEVICE_STATE_UNPLUGGED),
        ];
        assert_eq!(classify_link(&states), Link::CaptureOnly);
    }

    #[test]
    fn active_render_reports_connected_playback() {
        let states = [
            (false, DEVICE_STATE_UNPLUGGED),
            (true, DEVICE_STATE_ACTIVE),
        ];
        assert_eq!(classify_link(&states), Link::Connected);
    }

    #[test]
    fn unplugged_without_active_reports_disconnected_and_notpresent_reports_unavailable() {
        assert_eq!(classify_link(&[(true, DEVICE_STATE_UNPLUGGED)]), Link::Disconnected);
        assert_eq!(classify_link(&[(true, DEVICE_STATE_NOTPRESENT)]), Link::Unavailable);
    }

    #[test]
    fn legacy_control_target_excludes_qcasd_connectors() {
        assert!(is_legacy_bth_control_target(r"{2}.\\?\bthenum#..."));
        assert!(!is_legacy_bth_control_target(r"{2}.\\?\qcasd#..."));
    }

    #[test]
    fn container_id_matching_is_case_and_brace_insensitive() {
        assert!(same_device_id(
            "{2F783D94-EDE3-5A9F-B1D3-63BD94A0E916}",
            "2f783d94-ede3-5a9f-b1d3-63bd94a0e916"
        ));
    }

    #[test]
    fn stereo_active_render_is_preferred_over_hands_free() {
        let stereo = Endpoint {
            group_key: "a".into(),
            device: "{A}".into(),
            name: "Travis's headphones - Find My".into(),
            id: "stereo-id".into(),
            state: DEVICE_STATE_ACTIVE,
            is_speaker: true,
            control_driver: None,
        };
        let hands_free = Endpoint {
            group_key: "a".into(),
            device: "{A}".into(),
            name: "Travis's headphones - Find My Hands-Free".into(),
            id: "hf-id".into(),
            state: DEVICE_STATE_ACTIVE,
            is_speaker: true,
            control_driver: None,
        };
        let endpoints = [&hands_free, &stereo];
        assert_eq!(select_active_speaker(&endpoints).map(|e| e.id.as_str()), Some("stereo-id"));
    }
}
