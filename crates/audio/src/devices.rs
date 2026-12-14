//! Listing and opening sound devices.

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, DeviceId};

/// A sound device the user can pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable identifier, stored in the settings.
    pub id: String,
    /// Name shown to the user.
    pub name: String,
}

fn describe(device: &Device) -> Option<DeviceInfo> {
    let id = device.id().ok()?.to_string();
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| id.clone());
    Some(DeviceInfo { id, name })
}

/// Microphones currently available.
pub fn list_inputs() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|devices| devices.filter_map(|d| describe(&d)).collect())
        .unwrap_or_default()
}

/// Speakers and headphones currently available.
pub fn list_outputs() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|devices| devices.filter_map(|d| describe(&d)).collect())
        .unwrap_or_default()
}

/// Finds the device with this identifier, or the default one when `id` is `None`
/// or the device is gone.
pub(crate) fn open(id: Option<&str>, input: bool) -> Option<Device> {
    let host = cpal::default_host();
    if let Some(device) = id
        .and_then(|id| id.parse::<DeviceId>().ok())
        .and_then(|id| host.device_by_id(&id))
    {
        return Some(device);
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}
