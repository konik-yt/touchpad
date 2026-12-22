//! Brightness of the laptop screen, through WMI.

use windows::Win32::Foundation::ERROR_NOT_FOUND;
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
use windows::core::{BSTR, PCWSTR, Result, w};

use crate::level::Level;

pub struct Brightness {
    services: IWbemServices,
    methods_path: BSTR,
    set_params: IWbemClassObject,
    /// The last percentage sent, so that tiny movements do not repeat a slow call.
    percent: Option<u8>,
}

impl Brightness {
    pub fn open() -> Result<Self> {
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

impl Level for Brightness {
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
