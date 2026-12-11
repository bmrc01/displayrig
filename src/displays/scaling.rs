use std::mem::size_of;

use anyhow::{Result, ensure};
use windows::Win32::Devices::Display::*;

use super::check;

pub(crate) const SCALE_PERCENTAGES: [u32; 12] =
    [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

// Windows exposes per-source DPI scaling via undocumented CCD device-info
// packets. The values are indexes relative to the recommended scale.
// https://github.com/lihas/windows-DPI-scaling-sample
const GET_DPI_SCALE: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(-3);
const SET_DPI_SCALE: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(-4);

#[repr(C)]
struct GetScale {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min: i32,
    current: i32,
    max: i32,
}

#[repr(C)]
struct SetScale {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    relative: i32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Scaling {
    recommended: usize,
    current_relative: i32,
    max: usize,
}

impl Scaling {
    pub(super) fn read(source: DISPLAYCONFIG_PATH_SOURCE_INFO) -> Result<Self> {
        let mut packet = GetScale {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: GET_DPI_SCALE,
                size: size_of::<GetScale>() as u32,
                adapterId: source.adapterId,
                id: source.id,
            },
            min: 0,
            current: 0,
            max: 0,
        };
        // SAFETY: The header is the first field of a writable GetScale packet.
        check(unsafe { DisplayConfigGetDeviceInfo(std::ptr::from_mut(&mut packet).cast()) })?;
        Self::from_relative(packet.min, packet.current, packet.max)
    }

    fn from_relative(min: i32, current: i32, max: i32) -> Result<Self> {
        ensure!(
            min <= 0
                && max >= 0
                && i64::from(max) - i64::from(min) < SCALE_PERCENTAGES.len() as i64,
            "Windows reported an unrecognized display scaling range."
        );
        Ok(Self {
            recommended: (-min) as usize,
            current_relative: current,
            max: (max - min) as usize,
        })
    }

    pub(super) fn current(self) -> u32 {
        let index = i64::from(self.current_relative) + self.recommended as i64;
        SCALE_PERCENTAGES[index.clamp(0, self.max as i64) as usize]
    }

    pub(super) fn current_relative(self) -> i32 {
        self.current_relative
    }

    pub(super) fn options(self) -> &'static [u32] {
        &SCALE_PERCENTAGES[..=self.max]
    }

    pub(super) fn relative(self, percent: u32) -> Option<i32> {
        let index = self.options().iter().position(|&scale| scale == percent)?;
        Some(index as i32 - self.recommended as i32)
    }
}

pub(super) fn set(source: DISPLAYCONFIG_PATH_SOURCE_INFO, relative: i32) -> Result<()> {
    let packet = SetScale {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: SET_DPI_SCALE,
            size: size_of::<SetScale>() as u32,
            adapterId: source.adapterId,
            id: source.id,
        },
        relative,
    };
    // SAFETY: The header is the first field of an initialized SetScale packet.
    check(unsafe { DisplayConfigSetDeviceInfo(std::ptr::from_ref(&packet).cast()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_relative_steps_to_supported_percentages() -> Result<()> {
        let scaling = Scaling::from_relative(-2, -1, 3)?;
        assert_eq!(scaling.current(), 125);
        assert_eq!(scaling.options(), &[100, 125, 150, 175, 200, 225]);
        assert_eq!(scaling.relative(100), Some(-2));
        assert_eq!(scaling.relative(150), Some(0));
        assert_eq!(scaling.relative(225), Some(3));
        assert_eq!(scaling.relative(250), None);
        let below_minimum = Scaling::from_relative(0, -1, 3)?;
        assert_eq!(below_minimum.current(), 100);
        assert_eq!(below_minimum.current_relative(), -1);
        assert!(Scaling::from_relative(i32::MIN, 0, 0).is_err());
        Ok(())
    }
}
