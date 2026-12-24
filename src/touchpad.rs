//! Reads finger positions from Precision Touchpads through Raw Input.

use std::ffi::c_void;

use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidP_GetCaps, HidP_GetUsageValue,
    HidP_GetUsages, HidP_GetValueCaps, HidP_Input, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, GetRawInputDeviceList, HRAWINPUT, RAWINPUT,
    RAWINPUTDEVICE, RAWINPUTDEVICELIST, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK,
    RIDI_PREPARSEDDATA, RIM_TYPEHID, RegisterRawInputDevices,
};
use windows::core::Result;

use crate::gesture::Contact;

const PAGE_GENERIC: u16 = 0x01;
const X: u16 = 0x30;
const Y: u16 = 0x31;

const PAGE_DIGITIZER: u16 = 0x0D;
const TOUCHPAD: u16 = 0x05;
const TIP: u16 = 0x42;
const CONFIDENCE: u16 = 0x47;
const CONTACT_ID: u16 = 0x51;
const CONTACT_COUNT: u16 = 0x54;
const SCAN_TIME: u16 = 0x56;

const PAGE_BUTTON: u16 = 0x09;

/// Asks Windows to send touchpad reports to `window`, even in the background.
pub fn register(window: HWND) -> Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: PAGE_DIGITIZER,
        usUsage: TOUCHPAD,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: window,
    };
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
}

/// Every Precision Touchpad connected now.
pub fn connected() -> Vec<Touchpad> {
    let size = size_of::<RAWINPUTDEVICELIST>() as u32;
    let mut count = 0;
    unsafe { GetRawInputDeviceList(None, &mut count, size) };
    let mut devices = vec![RAWINPUTDEVICELIST::default(); count as usize];
    let found = unsafe { GetRawInputDeviceList(Some(devices.as_mut_ptr()), &mut count, size) };
    // Windows returns u32::MAX if a device was added between the two calls.
    devices.truncate(if found == u32::MAX { 0 } else { found as usize });
    devices
        .iter()
        .filter(|d| d.dwType == RIM_TYPEHID)
        .filter_map(|d| Touchpad::open(d.hDevice))
        .collect()
}

/// Converts one axis from device units to millimetres.
#[derive(Clone, Copy)]
struct Axis {
    min: f64,
    mm_per_unit: f64,
    length_mm: f64,
}

impl Axis {
    fn new(caps: &HIDP_VALUE_CAPS) -> Option<Self> {
        let mm = match caps.Units {
            0x11 => 10.0, // centimetres
            0x13 => 25.4, // inches
            _ => return None,
        };
        // The exponent is a signed 4-bit number.
        let exponent = match caps.UnitsExp & 0xF {
            e @ 0..=7 => e as i32,
            e => e as i32 - 16,
        };
        let physical = f64::from(caps.PhysicalMax - caps.PhysicalMin);
        let logical = f64::from(caps.LogicalMax - caps.LogicalMin);
        let length_mm = physical * 10f64.powi(exponent) * mm;
        (length_mm > 0.0 && logical > 0.0).then_some(Self {
            min: f64::from(caps.LogicalMin),
            mm_per_unit: length_mm / logical,
            length_mm,
        })
    }

    fn mm(&self, value: u32) -> f64 {
        (f64::from(value) - self.min) * self.mm_per_unit
    }
}

/// Everything on the pad at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Touches {
    /// Fingers only.
    pub fingers: Vec<Contact>,
    /// Whether a palm is on the pad.
    pub palm: bool,
    /// Whether the pad itself is pressed down.
    pub pressed: bool,
}

pub struct Touchpad {
    pub device: HANDLE,
    /// Windows' parsed description of the report format.
    format: Vec<u64>,
    x: Axis,
    y: Axis,
    /// The HID collections that each describe one finger.
    fingers: Vec<u16>,
    frame: Frame,
}

impl Touchpad {
    /// Returns `None` if the device is not a Precision Touchpad.
    pub fn open(device: HANDLE) -> Option<Self> {
        let mut size = 0;
        unsafe { GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, None, &mut size) };
        if size == 0 {
            return None;
        }
        let mut format = vec![0u64; (size as usize).div_ceil(8)];
        let data = Some(format.as_mut_ptr().cast::<c_void>());
        let read =
            unsafe { GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, data, &mut size) };
        if read == u32::MAX {
            return None;
        }
        let parsed = PHIDP_PREPARSED_DATA(format.as_ptr() as isize);

        let mut caps = HIDP_CAPS::default();
        if unsafe { HidP_GetCaps(parsed, &mut caps) } != HIDP_STATUS_SUCCESS
            || (caps.UsagePage, caps.Usage) != (PAGE_DIGITIZER, TOUCHPAD)
        {
            return None;
        }
        let mut count = caps.NumberInputValueCaps;
        let mut values = vec![HIDP_VALUE_CAPS::default(); count as usize];
        let status =
            unsafe { HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut count, parsed) };
        if status != HIDP_STATUS_SUCCESS {
            return None;
        }
        values.truncate(count as usize);

        let is = |v: &HIDP_VALUE_CAPS, page, usage| {
            v.UsagePage == page && unsafe { v.Anonymous.NotRange.Usage } == usage
        };
        let axis = |usage| {
            let caps = values.iter().find(|v| is(v, PAGE_GENERIC, usage))?;
            Axis::new(caps)
        };
        let fingers = values
            .iter()
            .filter(|v| is(v, PAGE_DIGITIZER, CONTACT_ID))
            .map(|v| v.LinkCollection)
            .collect();
        Some(Self {
            device,
            x: axis(X)?,
            y: axis(Y)?,
            fingers,
            format,
            frame: Frame::default(),
        })
    }

    pub fn width(&self) -> f64 {
        self.x.length_mm
    }

    pub fn height(&self) -> f64 {
        self.y.length_mm
    }

    /// Returns what is on the pad once a full set of contacts has arrived. Some
    /// touchpads split one set over several reports.
    pub fn read(&mut self, report: &mut [u8]) -> Option<Touches> {
        let count = self.value(PAGE_DIGITIZER, 0, CONTACT_COUNT, report)?;
        self.frame.begin(count as usize);
        let pressed = self.is_pressed(report);
        self.frame.touches.pressed |= pressed;
        for i in 0..self.fingers.len() {
            if self.frame.missing == 0 {
                break;
            }
            let touch = self.touch(self.fingers[i], report);
            self.frame.add(touch);
        }
        self.frame.take()
    }

    /// Everything that touches the pad in one report, and whether the touchpad
    /// takes it for a finger instead of a palm.
    pub fn touches(&self, report: &mut [u8]) -> Vec<(Contact, bool)> {
        self.fingers
            .iter()
            .filter_map(|&link| self.touch(link, report))
            .collect()
    }

    /// Whether the pad itself is pressed down.
    pub fn is_pressed(&self, report: &mut [u8]) -> bool {
        self.usages(PAGE_BUTTON, None, report)
            .is_some_and(|pressed| !pressed.is_empty())
    }

    /// The touchpad's own clock, in units of 0.1 ms. It starts over at 65536.
    pub fn scan_time(&self, report: &[u8]) -> Option<u32> {
        self.value(PAGE_DIGITIZER, 0, SCAN_TIME, report)
    }

    /// Windows' parsed description of the report format.
    pub fn format(&self) -> &[u64] {
        &self.format
    }

    fn touch(&self, link: u16, report: &mut [u8]) -> Option<(Contact, bool)> {
        let pressed = self.usages(PAGE_DIGITIZER, Some(link), report)?;
        if !pressed.contains(&TIP) {
            return None;
        }
        let contact = Contact {
            id: self.value(PAGE_DIGITIZER, link, CONTACT_ID, report)?,
            x: self.x.mm(self.value(PAGE_GENERIC, link, X, report)?),
            y: self.y.mm(self.value(PAGE_GENERIC, link, Y, report)?),
        };
        Some((contact, pressed.contains(&CONFIDENCE)))
    }

    /// The switches of one page that are on.
    fn usages(&self, page: u16, link: Option<u16>, report: &mut [u8]) -> Option<Vec<u16>> {
        let mut pressed = [0u16; 8];
        let mut count = pressed.len() as u32;
        let status = unsafe {
            HidP_GetUsages(
                HidP_Input,
                page,
                link,
                pressed.as_mut_ptr(),
                &mut count,
                self.parsed(),
                report,
            )
        };
        (status == HIDP_STATUS_SUCCESS).then(|| pressed[..count as usize].to_vec())
    }

    fn value(&self, page: u16, link: u16, usage: u16, report: &[u8]) -> Option<u32> {
        let mut value = 0;
        let status = unsafe {
            HidP_GetUsageValue(
                HidP_Input,
                page,
                Some(link),
                usage,
                &mut value,
                self.parsed(),
                report,
            )
        };
        (status == HIDP_STATUS_SUCCESS).then_some(value)
    }

    fn parsed(&self) -> PHIDP_PREPARSED_DATA {
        PHIDP_PREPARSED_DATA(self.format.as_ptr() as isize)
    }
}

/// Collects one set of contacts from one or more reports.
#[derive(Default)]
struct Frame {
    missing: usize,
    touches: Touches,
}

impl Frame {
    /// Only the first report of a set has a count above zero.
    fn begin(&mut self, count: usize) {
        if count > 0 {
            self.missing = count;
            self.touches = Touches::default();
        }
    }

    /// Takes one contact, and whether the touchpad takes it for a finger. A
    /// finger that just lifted is `None`.
    fn add(&mut self, touch: Option<(Contact, bool)>) {
        self.missing -= 1;
        match touch {
            Some((contact, true)) => self.touches.fingers.push(contact),
            Some((_, false)) => self.touches.palm = true,
            None => {}
        }
    }

    fn take(&mut self) -> Option<Touches> {
        (self.missing == 0).then(|| std::mem::take(&mut self.touches))
    }
}

/// The device and reports carried by one `WM_INPUT` message.
pub struct Input {
    pub device: HANDLE,
    report_size: usize,
    reports: Vec<u8>,
}

impl Input {
    pub fn read(handle: HRAWINPUT) -> Option<Self> {
        let header = size_of::<RAWINPUTHEADER>() as u32;
        let mut size = 0;
        unsafe { GetRawInputData(handle, RID_INPUT, None, &mut size, header) };
        // RAWINPUT needs 8-byte alignment.
        let mut buffer = vec![0u64; (size as usize).max(size_of::<RAWINPUT>()).div_ceil(8)];
        let data = Some(buffer.as_mut_ptr().cast::<c_void>());
        let read = unsafe { GetRawInputData(handle, RID_INPUT, data, &mut size, header) };
        if read == 0 || read == u32::MAX {
            return None;
        }
        unsafe {
            let raw = buffer.as_ptr().cast::<RAWINPUT>();
            if (*raw).header.dwType != RIM_TYPEHID.0 {
                return None;
            }
            let hid = &raw const (*raw).data.hid;
            let report_size = (*hid).dwSizeHid as usize;
            let length = report_size * (*hid).dwCount as usize;
            let bytes = (&raw const (*hid).bRawData).cast::<u8>();
            let available = buffer
                .as_ptr()
                .cast::<u8>()
                .add(size as usize)
                .offset_from(bytes);
            if report_size == 0 || length as isize > available {
                return None;
            }
            Some(Self {
                device: (*raw).header.hDevice,
                report_size,
                reports: std::slice::from_raw_parts(bytes, length).to_vec(),
            })
        }
    }

    pub fn reports(&mut self) -> impl Iterator<Item = &mut [u8]> {
        self.reports.chunks_exact_mut(self.report_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_converts_to_millimetres() {
        // The values this laptop's touchpad reports: 11.7 cm over 3735 units.
        let caps = HIDP_VALUE_CAPS {
            Units: 0x11,
            UnitsExp: 13,
            LogicalMax: 3735,
            PhysicalMax: 11700,
            ..Default::default()
        };
        let axis = Axis::new(&caps).unwrap();
        assert!((axis.length_mm - 117.0).abs() < 1e-9);
        assert!((axis.mm(3735) - 117.0).abs() < 1e-9);
    }

    #[test]
    fn a_set_split_over_two_reports_arrives_whole() {
        let contact = |id, finger| Some((Contact { id, x: 0.0, y: 0.0 }, finger));
        let mut frame = Frame::default();
        frame.begin(2);
        frame.add(contact(1, true));
        assert_eq!(frame.take(), None);
        frame.begin(0);
        frame.add(contact(2, true));
        assert_eq!(frame.take().unwrap().fingers.len(), 2);

        // A palm or a press in either report stays with the set.
        for palm_first in [true, false] {
            frame.begin(2);
            frame.touches.pressed |= palm_first;
            frame.add(contact(1, !palm_first));
            frame.begin(0);
            frame.touches.pressed |= !palm_first;
            frame.add(contact(2, palm_first));
            let touches = frame.take().unwrap();
            assert_eq!((touches.fingers.len(), touches.palm), (1, true));
            assert!(touches.pressed);
        }

        // The next set starts clean.
        frame.begin(1);
        frame.add(None);
        assert_eq!(frame.take(), Some(Touches::default()));
    }
}
