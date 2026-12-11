use anyhow::{Context, Result, ensure};
use brightness::blocking::{Brightness, BrightnessDevice};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{HANDLE, POINT};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFOEXW,
    MonitorFromPoint,
};
use windows::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;
use windows::core::{BOOL, PCWSTR};

use crate::profiles::DesktopMode;

#[derive(Debug)]
pub(crate) struct BrightnessControl(Backend);

#[derive(Debug)]
enum Backend {
    External {
        monitor: PhysicalMonitor,
        min: u32,
        max: u32,
    },
    Compatible(BrightnessDevice),
}

#[derive(Debug)]
struct PhysicalMonitor(HANDLE);

// Windows monitor handles are process-wide. The app serializes I/O for each monitor.
unsafe impl Send for PhysicalMonitor {}
unsafe impl Sync for PhysicalMonitor {}

impl Drop for PhysicalMonitor {
    fn drop(&mut self) {
        // SAFETY: This is the uniquely owned handle returned by the enumeration call.
        let _ = unsafe { DestroyPhysicalMonitor(self.0) };
    }
}

impl PhysicalMonitor {
    fn read(&self) -> Result<(u32, u32, u32)> {
        let (mut min, mut current, mut max) = (0, 0, 0);
        // SAFETY: The monitor handle is live and the output pointers are writable.
        BOOL(unsafe { GetMonitorBrightness(self.0, &mut min, &mut current, &mut max) })
            .ok()
            .context("Could not read monitor brightness")?;
        ensure!(
            min < max && (min..=max).contains(&current),
            "Invalid monitor brightness range."
        );
        Ok((min, current, max))
    }
}

impl BrightnessControl {
    pub(super) fn compatible(device: BrightnessDevice) -> Result<(Self, u32)> {
        let control = Self(Backend::Compatible(device));
        let level = control.read()?;
        Ok((control, level))
    }

    pub(super) fn external(
        path: &DISPLAYCONFIG_PATH_INFO,
        mode: DesktopMode,
        id: &str,
    ) -> Option<(Self, u32)> {
        if path.targetInfo.outputTechnology == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL {
            return None;
        }
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        // SAFETY: The header is first in the writable device-name packet.
        super::check(unsafe { DisplayConfigGetDeviceInfo(std::ptr::from_mut(&mut name).cast()) })
            .ok()?;
        // SAFETY: The origin comes from the source's current desktop mode.
        let monitor = unsafe {
            MonitorFromPoint(
                POINT {
                    x: mode.x,
                    y: mode.y,
                },
                MONITOR_DEFAULTTONULL,
            )
        };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: cbSize tells Windows that the writable buffer is a MONITORINFOEXW.
        if !unsafe { GetMonitorInfoW(monitor, std::ptr::from_mut(&mut info).cast()) }.as_bool()
            || info.szDevice != name.viewGdiDeviceName
        {
            return None;
        }
        let mut device = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: Windows supplied the NUL-terminated source name and the output buffer is writable.
        if !unsafe {
            EnumDisplayDevicesW(
                PCWSTR(info.szDevice.as_ptr()),
                0,
                &mut device,
                EDD_GET_DEVICE_INTERFACE_NAME,
            )
        }
        .as_bool()
            || !super::utf16(&device.DeviceID).eq_ignore_ascii_case(id)
        {
            return None;
        }
        let mut count = 0;
        let mut physical = [PHYSICAL_MONITOR::default()];
        // SAFETY: There must be exactly one physical monitor for this verified source.
        unsafe {
            GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count).ok()?;
            if count != 1 {
                return None;
            }
            GetPhysicalMonitorsFromHMONITOR(monitor, &mut physical).ok()?;
        }
        let monitor = PhysicalMonitor(physical[0].hPhysicalMonitor);
        let (min, current, max) = monitor.read().ok()?;
        Some((
            Self(Backend::External { monitor, min, max }),
            percentage(min, current, max),
        ))
    }

    pub(crate) fn write(&self, level: u32) -> Result<u32> {
        debug_assert!(level <= 100);
        match &self.0 {
            Backend::External { monitor, min, max } => {
                // The range is cached from enumeration, so this sends only the write.
                let raw = min + ((u64::from(max - min) * u64::from(level) + 50) / 100) as u32;
                // SAFETY: The monitor handle is live and the value is in the reported range.
                BOOL(unsafe { SetMonitorBrightness(monitor.0, raw) })
                    .ok()
                    .context("Could not set monitor brightness")?;
                Ok(percentage(*min, raw, *max))
            }
            Backend::Compatible(device) => {
                device.set(level).context("Could not set brightness")?;
                Ok(level)
            }
        }
    }

    pub(crate) fn read(&self) -> Result<u32> {
        let level = match &self.0 {
            Backend::External { monitor, .. } => {
                let (min, current, max) = monitor.read()?;
                percentage(min, current, max)
            }
            Backend::Compatible(device) => device.get().context("Could not read brightness")?,
        };
        ensure!(level <= 100, "Invalid brightness value.");
        Ok(level)
    }
}

fn percentage(min: u32, raw: u32, max: u32) -> u32 {
    let range = u64::from(max - min);
    ((u64::from(raw - min) * 100 + range / 2) / range) as u32
}
