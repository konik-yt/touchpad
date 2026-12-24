//! Brightness of the laptop screen: directly via `\\.\LCD` ioctls (avoiding
//! ~8 MB of WMI DLLs and COM proxies), with WMI kept as a fallback.

use std::ffi::c_void;
use std::ptr::null_mut;

use windows::Win32::Foundation::{ERROR_NOT_FOUND, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_RETURN_WBEM_COMPLETE, WBEM_INFINITE, WbemLocator,
};
use windows::core::{BSTR, Error, Owned, PCWSTR, Result, w};

use crate::level::Level;

const IOCTL_VIDEO_QUERY_SUPPORTED_BRIGHTNESS: u32 = 0x0023_0494;
const IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS: u32 = 0x0023_0498;
const IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS: u32 = 0x0023_049C;
const DISPLAYPOLICY_DC: u8 = 1;
const DISPLAYPOLICY_BOTH: u8 = 3;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DisplayBrightness {
    policy: u8,
    ac_brightness: u8,
    dc_brightness: u8,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn DeviceIoControl(
        device: HANDLE,
        control_code: u32,
        in_buffer: *const c_void,
        in_size: u32,
        out_buffer: *mut c_void,
        out_size: u32,
        bytes_returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
}

pub enum Brightness {
    Lcd(Lcd),
    Wmi(Wmi),
}

impl Brightness {
    pub fn open() -> Result<Self> {
        if let Ok(lcd) = Lcd::open() {
            return Ok(Self::Lcd(lcd));
        }
        Ok(Self::Wmi(Wmi::open()?))
    }
}

impl Level for Brightness {
    fn get(&mut self) -> Result<f64> {
        match self {
            Self::Lcd(lcd) => lcd.get(),
            Self::Wmi(wmi) => wmi.get(),
        }
    }

    fn set(&mut self, level: f64) -> Result<()> {
        match self {
            Self::Lcd(lcd) => lcd.set(level),
            Self::Wmi(wmi) => wmi.set(level),
        }
    }
}

pub struct Lcd {
    device: Owned<HANDLE>,
    levels: Vec<u8>,
    percent: Option<u8>,
}

impl Lcd {
    fn open() -> Result<Self> {
        let handle = unsafe {
            CreateFileW(
                w!("\\\\.\\LCD"),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )?
        };
        let device = unsafe { Owned::new(handle) };
        let mut supported = [0u8; 256];
        let mut count = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                *device,
                IOCTL_VIDEO_QUERY_SUPPORTED_BRIGHTNESS,
                null_mut(),
                0,
                supported.as_mut_ptr().cast(),
                supported.len() as u32,
                &mut count,
                null_mut(),
            )
        };
        if ok == 0 || count == 0 {
            return Err(Error::from_thread());
        }
        let levels = supported[..count as usize].to_vec();
        let mut lcd = Self {
            device,
            levels,
            percent: None,
        };
        // Verify querying current brightness succeeds.
        let _ = lcd.get()?;
        Ok(lcd)
    }

    fn nearest(&self, percent: u8) -> u8 {
        self.levels
            .iter()
            .copied()
            .min_by_key(|&l| l.abs_diff(percent))
            .unwrap_or(percent)
    }

    fn get(&mut self) -> Result<f64> {
        let mut current = DisplayBrightness::default();
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                *self.device,
                IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS,
                null_mut(),
                0,
                (&raw mut current).cast(),
                size_of::<DisplayBrightness>() as u32,
                &mut returned,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::from_thread());
        }
        let value = if current.policy == DISPLAYPOLICY_DC {
            current.dc_brightness
        } else {
            current.ac_brightness
        };
        self.percent = None;
        Ok(f64::from(value) / 100.0)
    }

    fn set(&mut self, level: f64) -> Result<()> {
        let requested = (level.clamp(0.0, 1.0) * 100.0).round() as u8;
        let percent = self.nearest(requested);
        if self.percent == Some(percent) {
            return Ok(());
        }
        let request = DisplayBrightness {
            policy: DISPLAYPOLICY_BOTH,
            ac_brightness: percent,
            dc_brightness: percent,
        };
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                *self.device,
                IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
                (&raw const request).cast(),
                size_of::<DisplayBrightness>() as u32,
                null_mut(),
                0,
                &mut returned,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(Error::from_thread());
        }
        self.percent = Some(percent);
        Ok(())
    }
}

pub struct Wmi {
    services: IWbemServices,
    methods_path: BSTR,
    set_params: IWbemClassObject,
    /// The last percentage sent, so that tiny movements do not repeat a slow call.
    percent: Option<u8>,
}

impl Wmi {
    fn open() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let none = BSTR::new();
            let services = locator.ConnectServer(
                &BSTR::from("root\\WMI"),
                &none,
                &none,
                &none,
                0,
                &none,
                None,
            )?;
            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;

            let methods = first(&services, "WmiMonitorBrightnessMethods")?;
            let methods_path = BSTR::try_from(&property(&methods, w!("__PATH"))?)?;

            let mut class = None;
            services.GetObject(
                &BSTR::from("WmiMonitorBrightnessMethods"),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                Some(&mut class),
                None,
            )?;
            let mut signature = None;
            class.ok_or(ERROR_NOT_FOUND)?.GetMethod(
                w!("WmiSetBrightness"),
                0,
                &mut signature,
                &mut None,
            )?;
            let set_params = signature.ok_or(ERROR_NOT_FOUND)?.SpawnInstance(0)?;
            // The driver applies the level without a fade.
            set_params.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)?;

            Ok(Self {
                services,
                methods_path,
                set_params,
                percent: None,
            })
        }
    }

    fn get(&mut self) -> Result<f64> {
        let screen = first(&self.services, "WmiMonitorBrightness")?;
        let percent = i32::try_from(&property(&screen, w!("CurrentBrightness"))?)?;
        self.percent = None;
        Ok(f64::from(percent) / 100.0)
    }

    fn set(&mut self, level: f64) -> Result<()> {
        let percent = (level * 100.0).round() as u8;
        if self.percent == Some(percent) {
            return Ok(());
        }
        unsafe {
            self.set_params
                .Put(w!("Brightness"), 0, &VARIANT::from(percent), 0)?;
            self.services.ExecMethod(
                &self.methods_path,
                &BSTR::from("WmiSetBrightness"),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                &self.set_params,
                None,
                None,
            )?;
        }
        self.percent = Some(percent);
        Ok(())
    }
}

/// The active laptop screen's object of the given class.
fn first(services: &IWbemServices, class: &str) -> Result<IWbemClassObject> {
    unsafe {
        let rows = services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(format!("SELECT * FROM {class} WHERE Active = TRUE")),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        let mut row = [None];
        let mut count = 0;
        rows.Next(WBEM_INFINITE, &mut row, &mut count).ok()?;
        let [row] = row;
        Ok(row.ok_or(ERROR_NOT_FOUND)?)
    }
}

fn property(object: &IWbemClassObject, name: PCWSTR) -> Result<VARIANT> {
    let mut value = VARIANT::default();
    unsafe { object.Get(name, 0, &mut value, None, None)? };
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_picks_closest_supported_level() {
        let lcd = Lcd {
            device: unsafe { Owned::new(HANDLE::default()) },
            levels: vec![0, 10, 25, 50, 75, 100],
            percent: None,
        };
        assert_eq!(lcd.nearest(0), 0);
        assert_eq!(lcd.nearest(12), 10);
        assert_eq!(lcd.nearest(20), 25);
        assert_eq!(lcd.nearest(88), 100);
        // Prevent closing null handle in unit test.
        std::mem::forget(lcd);
    }
}
