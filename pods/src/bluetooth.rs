//! Finds paired Bluetooth headphones and connects or disconnects them.
//!
//! Windows has no simple API for this. Paired headphones show up as audio endpoints, each wired
//! to a Bluetooth audio driver, and that driver accepts a "connect" or "disconnect" request.
//! It is the same thing the Connect button in the Windows sound settings does.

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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Link {
    Unavailable,
    Disconnected,
    Connected,
}

/// One pair of headphones, as Windows sees them right now.
#[derive(Clone)]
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
    device: String,
    name: String,
    id: String,
    state: DEVICE_STATE,
    is_speaker: bool,
    driver: String,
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

/// Every pair of Bluetooth headphones Windows knows about, starting with the ones you most
/// likely mean: connected ones first, then whichever connected most recently.
pub fn scan() -> Vec<Headphones> {
    let endpoints = endpoints().unwrap_or_default();

    let mut ids: Vec<&str> = endpoints.iter().map(|endpoint| endpoint.device.as_str()).collect();
    ids.sort();
    ids.dedup();

    let mut all: Vec<Headphones> = ids.into_iter().map(|id| describe(id, &endpoints)).collect();
    all.sort_by_key(|headphones| Reverse((headphones.link, headphones.last_connected)));
    all
}

/// Asks the headphones to connect. Returns false if they never showed up.
pub fn connect(id: &str) -> bool {
    send(id, CONNECT);

    for _ in 0..20 {
        if scan().iter().any(|headphones| headphones.id == id && headphones.link == Link::Connected) {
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
pub fn watch(changed: impl Fn() + Send + Sync + 'static) -> Result<()> {
    let audio = audio()?;
    let watcher: IMMNotificationClient = Watcher(Box::new(changed)).into();
    unsafe { audio.RegisterEndpointNotificationCallback(&watcher)? };

    // Windows keeps calling the watcher but does not keep it alive, so it must never be freed.
    std::mem::forget((audio, watcher));
    Ok(())
}

/// Sums up one pair of headphones from the endpoints that belong to it.
fn describe(id: &str, endpoints: &[Endpoint]) -> Headphones {
    let mine: Vec<&Endpoint> = endpoints.iter().filter(|endpoint| endpoint.device == id).collect();

    let link = if mine.iter().any(|e| e.state == DEVICE_STATE_ACTIVE) {
        Link::Connected
    } else if mine.iter().any(|e| e.state == DEVICE_STATE_UNPLUGGED) {
        Link::Disconnected
    } else {
        Link::Unavailable
    };

    // The music endpoint and the hands-free endpoint are named differently; the shortest name
    // is the plain one, like "Sam's AirPods" rather than "Sam's AirPods Hands-Free".
    // AirPods that are away tack " - Find My" onto their name; nobody calls them that.
    let name = mine.iter().map(|e| e.name.trim_end_matches(" - Find My")).min_by_key(|name| name.len());
    let speaker = mine.iter().find(|e| e.is_speaker && e.state == DEVICE_STATE_ACTIVE);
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
    let mut found = Vec::new();

    for flow in [eRender, eCapture] {
        unsafe {
            let all = audio.EnumAudioEndpoints(flow, ANY_STATE)?;

            for index in 0..all.GetCount()? {
                let endpoint = all.Item(index)?;
                let Some(driver) = bluetooth_driver_of(&endpoint) else { continue };
                let properties = endpoint.OpenPropertyStore(STGM_READ)?;

                // No name means a leftover from a Bluetooth adapter that is no longer plugged in.
                let Some(name) = text(&properties, &NAME) else { continue };
                let Some(device) = text(&properties, &CONTAINER) else { continue };

                found.push(Endpoint {
                    device,
                    name,
                    id: take(endpoint.GetId()?),
                    state: endpoint.GetState()?,
                    is_speaker: flow == eRender,
                    driver,
                });
            }
        }
    }
    Ok(found)
}

/// The id of the Bluetooth driver behind an endpoint, or None if it isn't Bluetooth.
fn bluetooth_driver_of(endpoint: &IMMDevice) -> Option<String> {
    unsafe {
        let topology: IDeviceTopology = endpoint.Activate(CLSCTX_ALL, None).ok()?;

        (0..topology.GetConnectorCount().ok()?)
            .filter_map(|index| topology.GetConnector(index).ok()?.GetDeviceIdConnectedTo().ok())
            .map(take)
            .find(|driver| driver.to_ascii_lowercase().contains(r"\\?\bth"))
    }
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
        .filter(|endpoint| endpoint.device == id)
        .map(|endpoint| endpoint.driver)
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
