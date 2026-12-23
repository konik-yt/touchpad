//! Volume of the default playback device.

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::Result;

use crate::level::Level;

pub struct Volume {
    devices: IMMDeviceEnumerator,
    endpoint: IAudioEndpointVolume,
}

impl Volume {
    pub fn open() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let devices = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let endpoint = default_endpoint(&devices)?;
            Ok(Self { devices, endpoint })
        }
    }
}

fn default_endpoint(devices: &IMMDeviceEnumerator) -> Result<IAudioEndpointVolume> {
    unsafe {
        devices
            .GetDefaultAudioEndpoint(eRender, eConsole)?
            .Activate(CLSCTX_ALL, None)
    }
}

impl Level for Volume {
    fn get(&mut self) -> Result<f64> {
        // The user may have switched to another device since the last slide.
        self.endpoint = default_endpoint(&self.devices)?;
        Ok(unsafe { self.endpoint.GetMasterVolumeLevelScalar()? }.into())
    }

    fn set(&mut self, level: f64) -> Result<()> {
        unsafe {
            let raised = level as f32 > self.endpoint.GetMasterVolumeLevelScalar()?;
            self.endpoint
                .SetMasterVolumeLevelScalar(level as f32, std::ptr::null())?;
            if raised && self.endpoint.GetMute()?.as_bool() {
                self.endpoint.SetMute(false, std::ptr::null())?;
            }
        }
        Ok(())
    }

    fn toggle_mute(&mut self) -> Result<bool> {
        unsafe {
            let muted = !self.endpoint.GetMute()?.as_bool();
            self.endpoint.SetMute(muted, std::ptr::null())?;
            Ok(muted)
        }
    }
}
