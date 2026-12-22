//! Brightness of external monitors, through DDC/CI.

use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitor, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR, SetMonitorBrightness,
};
use windows::Win32::Foundation::{ERROR_NOT_FOUND, HANDLE, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::core::{BOOL, Error, Result};

use crate::level::Level;

/// Every external monitor that accepts brightness changes. They move together,
/// and each one keeps its own difference from the first.
pub struct External {
    monitors: Vec<Monitor>,
    level: f64,
}

impl External {
    pub fn open() -> Result<Self> {
        let mut displays: Vec<HMONITOR> = Vec::new();
        unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(collect),
                LPARAM(&raw mut displays as isize),
            )
            .ok()?
        };
        let monitors: Vec<_> = displays
            .into_iter()
            .flat_map(physical_monitors)
            .filter_map(Monitor::open)
            .collect();
        let first = monitors.first().ok_or(ERROR_NOT_FOUND)?;
        Ok(Self {
            level: first.level,
            monitors,
        })
    }
}

impl Level for External {
    fn get(&mut self) -> Result<f64> {
        for monitor in &mut self.monitors {
            monitor.read()?;
        }
        self.level = self.monitors[0].level;
        Ok(self.level)
    }

    fn set(&mut self, level: f64) -> Result<()> {
        let change = level - self.level;
        self.level = level;
        // One monitor that fails does not hold back the others.
        self.monitors
            .iter_mut()
            .map(|m| m.write(m.level + change))
            .fold(Ok(()), Result::and)
    }
}

unsafe extern "system" fn collect(
    display: HMONITOR,
    _: HDC,
    _: *mut RECT,
    displays: LPARAM,
) -> BOOL {
    unsafe { (*(displays.0 as *mut Vec<HMONITOR>)).push(display) };
    true.into()
}

fn physical_monitors(display: HMONITOR) -> Vec<PHYSICAL_MONITOR> {
    let mut count = 0;
    unsafe {
        if GetNumberOfPhysicalMonitorsFromHMONITOR(display, &mut count).is_err() {
            return Vec::new();
        }
        let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(display, &mut monitors).is_err() {
            return Vec::new();
        }
        monitors
    }
}

struct Monitor {
    handle: HANDLE,
    min: u32,
    max: u32,
    /// The last value sent or read, in the monitor's own units.
    value: u32,
    level: f64,
}

impl Monitor {
    /// Returns `None` for a screen without DDC/CI, such as the laptop's own.
    fn open(monitor: PHYSICAL_MONITOR) -> Option<Self> {
        let mut monitor = Self {
            handle: monitor.hPhysicalMonitor,
            min: 0,
            max: 0,
            value: 0,
            level: 0.0,
        };
        monitor.read().ok()?;
        Some(monitor)
    }

    fn read(&mut self) -> Result<()> {
        let ok = unsafe {
            GetMonitorBrightness(self.handle, &mut self.min, &mut self.value, &mut self.max)
        };
        if ok == 0 {
            return Err(Error::from_thread());
        }
        if self.max <= self.min {
            return Err(ERROR_NOT_FOUND.into());
        }
        self.level = f64::from(self.value.saturating_sub(self.min)) / self.range();
        Ok(())
    }

    fn write(&mut self, level: f64) -> Result<()> {
        self.level = level.clamp(0.0, 1.0);
        let value = self.min + (self.level * self.range()).round() as u32;
        if value == self.value {
            return Ok(());
        }
        if unsafe { SetMonitorBrightness(self.handle, value) } == 0 {
            return Err(Error::from_thread());
        }
        self.value = value;
        Ok(())
    }

    fn range(&self) -> f64 {
        f64::from(self.max - self.min)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = unsafe { DestroyPhysicalMonitor(self.handle) };
    }
}
