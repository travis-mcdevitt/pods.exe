//! Windows Radio observation: separates actual Bluetooth radio power from audio endpoint state.
//!
//! Never requests radio-control access or modifies radio power. Conservative aggregation ensures
//! missing, failed, or architecture-limited observations report `Unknown` rather than `Off` or
//! `NoAdapter`.

use crate::device::{self, AdapterPresence};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Foundation::TypedEventHandler;
#[cfg(target_arch = "x86_64")]
use windows::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_AMD64;
#[cfg(target_arch = "aarch64")]
use windows::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_ARM64;
use windows::Win32::System::SystemInformation::{IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_UNKNOWN};
use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};
use windows::core::IInspectable;

/// Observed Bluetooth radio state across the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioStatus {
    /// At least one Bluetooth radio is explicitly on.
    On,
    /// One or more Bluetooth radios were observed; none are on or unknown, and at least one is off.
    Off,
    /// One or more Bluetooth radios were observed and all are disabled.
    Disabled,
    /// Independently established that no Bluetooth adapter is present.
    NoAdapter,
    /// Radio power could not be established (API failure, architecture mismatch, or unknown radio).
    Unknown,
}

/// Single Bluetooth radio state reported by Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedRadio {
    On,
    Off,
    Disabled,
    Unknown,
}

/// Result of one read-only radio observation pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub status: RadioStatus,
    pub subscribed: bool,
}

/// Conservative multi-radio aggregation.
///
/// Any known-on radio prevents an off/disabled claim. Failed queries, emulated architecture with
/// empty enumeration, or any unknown radio (without a known-on radio) report `Unknown`.
/// `NoAdapter` is reported only when the radio query succeeded with zero radios on a native
/// architecture and PnP independently confirmed no Bluetooth adapter exists.
pub fn aggregate(
    query_succeeded: bool,
    emulated: bool,
    observed: &[ObservedRadio],
    adapters: AdapterPresence,
) -> RadioStatus {
    if !query_succeeded {
        return RadioStatus::Unknown;
    }
    if observed.contains(&ObservedRadio::On) {
        return RadioStatus::On;
    }
    if observed.is_empty() {
        return if !emulated && adapters == AdapterPresence::Absent {
            RadioStatus::NoAdapter
        } else {
            RadioStatus::Unknown
        };
    }
    if observed.contains(&ObservedRadio::Unknown) {
        return RadioStatus::Unknown;
    }
    if observed.iter().all(|&state| state == ObservedRadio::Disabled) {
        RadioStatus::Disabled
    } else {
        RadioStatus::Off
    }
}

/// Manages read-only Bluetooth radio observations and `Radio.StateChanged` subscriptions.
pub struct RadioWatcher {
    subscribed: Vec<(Radio, i64)>,
}

impl RadioWatcher {
    pub fn new() -> Self {
        Self { subscribed: Vec::new() }
    }

    /// Queries Windows for current Bluetooth radio states and refreshes event subscriptions.
    pub fn observe(&mut self, on_change: impl Fn() + Send + Sync + Clone + 'static) -> Observation {
        self.clear_subscriptions();

        let emulated = is_emulated_architecture();
        let adapters = device::bluetooth_adapter_presence();

        let Ok(operation) = Radio::GetRadiosAsync() else {
            return Observation { status: RadioStatus::Unknown, subscribed: false };
        };
        let Ok(radios) = operation.join() else {
            return Observation { status: RadioStatus::Unknown, subscribed: false };
        };

        let mut observed = Vec::new();
        let mut subscribed_any = false;

        for radio in radios {
            let Ok(kind) = radio.Kind() else { continue };
            if kind != RadioKind::Bluetooth {
                continue;
            }

            let state = match radio.State() {
                Ok(RadioState::On) => ObservedRadio::On,
                Ok(RadioState::Off) => ObservedRadio::Off,
                Ok(RadioState::Disabled) => ObservedRadio::Disabled,
                Ok(_) | Err(_) => ObservedRadio::Unknown,
            };
            observed.push(state);

            let notify = on_change.clone();
            let handler = TypedEventHandler::<Radio, IInspectable>::new(move |_, _| {
                notify();
                Ok(())
            });
            if let Ok(token) = radio.StateChanged(&handler) {
                self.subscribed.push((radio, token));
                subscribed_any = true;
            }
        }

        let status = aggregate(true, emulated, &observed, adapters);
        Observation { status, subscribed: subscribed_any }
    }

    fn clear_subscriptions(&mut self) {
        for (radio, token) in self.subscribed.drain(..) {
            _ = radio.RemoveStateChanged(token);
        }
    }
}

impl Drop for RadioWatcher {
    fn drop(&mut self) {
        self.clear_subscriptions();
    }
}

/// True when this process architecture does not match the native OS architecture
/// (for example, x64 running under emulation on Windows ARM64).
pub fn is_emulated_architecture() -> bool {
    #[cfg(target_arch = "x86_64")]
    const TARGET_MACHINE: IMAGE_FILE_MACHINE = IMAGE_FILE_MACHINE_AMD64;
    #[cfg(target_arch = "aarch64")]
    const TARGET_MACHINE: IMAGE_FILE_MACHINE = IMAGE_FILE_MACHINE_ARM64;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    const TARGET_MACHINE: IMAGE_FILE_MACHINE = IMAGE_FILE_MACHINE_UNKNOWN;

    let mut process_machine = IMAGE_FILE_MACHINE_UNKNOWN;
    let mut native_machine = IMAGE_FILE_MACHINE_UNKNOWN;
    let ok = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process_machine, Some(&mut native_machine)) }.is_ok();
    if !ok {
        return false;
    }
    if process_machine != IMAGE_FILE_MACHINE_UNKNOWN {
        return true;
    }
    TARGET_MACHINE != IMAGE_FILE_MACHINE_UNKNOWN
        && native_machine != IMAGE_FILE_MACHINE_UNKNOWN
        && native_machine != TARGET_MACHINE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_query_is_always_unknown() {
        assert_eq!(
            aggregate(false, false, &[ObservedRadio::Off], AdapterPresence::Absent),
            RadioStatus::Unknown
        );
    }

    #[test]
    fn any_on_radio_overrides_other_states() {
        assert_eq!(
            aggregate(
                true,
                false,
                &[ObservedRadio::Off, ObservedRadio::Disabled, ObservedRadio::Unknown, ObservedRadio::On],
                AdapterPresence::Present,
            ),
            RadioStatus::On
        );
    }

    #[test]
    fn unknown_radio_prevents_off_claim() {
        assert_eq!(
            aggregate(
                true,
                false,
                &[ObservedRadio::Off, ObservedRadio::Unknown],
                AdapterPresence::Present,
            ),
            RadioStatus::Unknown
        );
    }

    #[test]
    fn all_disabled_reports_disabled_while_mixed_off_and_disabled_reports_off() {
        assert_eq!(
            aggregate(
                true,
                false,
                &[ObservedRadio::Disabled, ObservedRadio::Disabled],
                AdapterPresence::Present,
            ),
            RadioStatus::Disabled
        );
        assert_eq!(
            aggregate(
                true,
                false,
                &[ObservedRadio::Disabled, ObservedRadio::Off],
                AdapterPresence::Present,
            ),
            RadioStatus::Off
        );
    }

    #[test]
    fn empty_enumeration_never_claims_off_or_unverified_no_adapter() {
        // x64 running on ARM64 often yields empty GetRadiosAsync results.
        assert_eq!(
            aggregate(true, true, &[], AdapterPresence::Absent),
            RadioStatus::Unknown
        );
        assert_eq!(
            aggregate(true, true, &[], AdapterPresence::Present),
            RadioStatus::Unknown
        );
        // Empty radios when hardware is present or uncertain remains unknown.
        assert_eq!(
            aggregate(true, false, &[], AdapterPresence::Present),
            RadioStatus::Unknown
        );
        assert_eq!(
            aggregate(true, false, &[], AdapterPresence::Unknown),
            RadioStatus::Unknown
        );
        // Only independently confirmed absence on native architecture reports NoAdapter.
        assert_eq!(
            aggregate(true, false, &[], AdapterPresence::Absent),
            RadioStatus::NoAdapter
        );
    }
}
