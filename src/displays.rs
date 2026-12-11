use std::collections::{BTreeMap, BTreeSet};
use std::mem::size_of;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail, ensure};
use brightness::blocking::{brightness_devices, windows::BrightnessExt};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID, POINTL};
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsW};
use windows::core::PCWSTR;

use crate::profiles::{
    DesktopMode, DisplaySettings, Layout, Orientation, RefreshRate, layout_matches,
    topology_matches,
};

mod brightness_control;
mod scaling;
pub(crate) use brightness_control::BrightnessControl;
pub(crate) use scaling::SCALE_PERCENTAGES;
use scaling::Scaling;

// winuser.h masks/sentinels omitted by the Windows metadata.
const PATH_ACTIVE: u32 = 1;
const PATH_MODE_IDX_INVALID: u32 = u32::MAX;

#[derive(Debug)]
pub(crate) struct Display {
    pub id: String,
    pub name: String,
    pub active: bool,
    pub settings: DisplaySettings,
    scaling: Option<Scaling>,
    pub brightness: Option<u32>,
    pub brightness_control: Option<Arc<BrightnessControl>>,
}

impl Display {
    pub fn scale_options(&self) -> &'static [u32] {
        if self.active {
            self.scaling.map(Scaling::options).unwrap_or_default()
        } else {
            &SCALE_PERCENTAGES
        }
    }
}

pub(crate) struct Snapshot {
    pub displays: Vec<Display>,
    pub active: Option<Layout>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VideoMode {
    pub width: u32,
    pub height: u32,
    pub rate: RefreshRate,
    pub nominal: bool,
}

type Endpoint = (i32, u32, u32);

#[derive(Default)]
struct DisplayPaths {
    displays: BTreeMap<String, (Display, Vec<DISPLAYCONFIG_PATH_INFO>)>,
    active_paths: Vec<(Endpoint, Endpoint)>,
    unidentified_active: bool,
}

impl DisplayPaths {
    fn active_layout(&self) -> Result<Layout> {
        ensure!(
            !self.unidentified_active,
            "Windows could not identify every active display."
        );
        Ok(self
            .displays
            .values()
            .filter(|(display, _)| display.active)
            .map(|(display, _)| (display.id.clone(), display.settings))
            .collect())
    }
}

pub(crate) fn current_layout() -> Result<Layout> {
    let layout = enumerate(QDC_ONLY_ACTIVE_PATHS)?.active_layout()?;
    ensure!(!layout.is_empty(), "Windows reported no active displays.");
    Ok(layout)
}

pub(crate) fn editor_modes() -> Result<BTreeMap<String, Vec<VideoMode>>> {
    let topology = enumerate(QDC_ALL_PATHS)?;
    Ok(topology
        .displays
        .into_iter()
        .map(|(id, (_, paths))| (id, video_modes(&paths)))
        .collect())
}

fn video_modes(paths: &[DISPLAYCONFIG_PATH_INFO]) -> Vec<VideoMode> {
    let mut modes = Vec::new();
    let target = &paths[0].targetInfo;
    let mut preferred = DISPLAYCONFIG_TARGET_PREFERRED_MODE {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
            size: size_of::<DISPLAYCONFIG_TARGET_PREFERRED_MODE>() as u32,
            adapterId: target.adapterId,
            id: target.id,
        },
        ..Default::default()
    };
    // SAFETY: The header is the first field of the writable preferred-mode packet.
    let packet = std::ptr::from_mut(&mut preferred).cast();
    if check(unsafe { DisplayConfigGetDeviceInfo(packet) }).is_ok() {
        let sync = preferred.targetMode.targetVideoSignalInfo.vSyncFreq;
        if preferred.width > 0 && preferred.height > 0 && sync.Numerator > 0 && sync.Denominator > 0
        {
            modes.push(VideoMode {
                width: preferred.width,
                height: preferred.height,
                rate: RefreshRate {
                    numerator: sync.Numerator,
                    denominator: sync.Denominator,
                },
                nominal: false,
            });
        }
    }
    // GDI enumerates modes for a source. Only use an active path so a
    // candidate source shared with another monitor cannot supply its modes.
    if let Some(path) = paths.iter().find(|path| path.flags & PATH_ACTIVE != 0) {
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        // SAFETY: The header is the first field of the writable source-name packet.
        if check(unsafe { DisplayConfigGetDeviceInfo(std::ptr::from_mut(&mut name).cast()) })
            .is_ok()
        {
            for index in 0.. {
                let mut mode = DEVMODEW {
                    dmSize: size_of::<DEVMODEW>() as u16,
                    ..Default::default()
                };
                // SAFETY: Windows supplied the NUL-terminated GDI name and mode is writable.
                if !unsafe {
                    EnumDisplaySettingsW(
                        PCWSTR(name.viewGdiDeviceName.as_ptr()),
                        ENUM_DISPLAY_SETTINGS_MODE(index),
                        &mut mode,
                    )
                }
                .as_bool()
                {
                    break;
                }
                // SAFETY: EnumDisplaySettingsW returns these fields in the display union.
                let rotation = unsafe { mode.Anonymous1.Anonymous2.dmDisplayOrientation };
                let (mut width, mut height) = (mode.dmPelsWidth, mode.dmPelsHeight);
                if matches!(rotation.0, 1 | 3) {
                    std::mem::swap(&mut width, &mut height);
                }
                if mode.dmBitsPerPel >= 24 && width > 0 && height > 0 && mode.dmDisplayFrequency > 1
                {
                    modes.push(VideoMode {
                        width,
                        height,
                        rate: RefreshRate {
                            numerator: mode.dmDisplayFrequency,
                            denominator: 1,
                        },
                        nominal: true,
                    });
                }
            }
        }
    }
    modes
}

pub(crate) fn scan() -> Result<Snapshot> {
    let topology = enumerate(QDC_ALL_PATHS)?;
    let active = topology.active_layout().ok();
    let mut displays = topology.displays;
    for device in brightness_devices().flatten() {
        let Ok(id) = device.device_path() else {
            continue;
        };
        if let Some((display, paths)) = displays.get_mut(&id.to_ascii_lowercase())
            && display.active
        {
            let direct = paths
                .iter()
                .find(|path| path.flags & PATH_ACTIVE != 0)
                .and_then(|path| {
                    // In a cloned desktop the source name does not identify a unique target.
                    (topology
                        .active_paths
                        .iter()
                        .filter(|(endpoint, _)| *endpoint == source(path))
                        .count()
                        == 1)
                        .then(|| BrightnessControl::external(path, display.settings.mode?, &id))
                        .flatten()
                });
            let (control, level) = match direct {
                Some(result) => result,
                None => match BrightnessControl::compatible(device) {
                    Ok(result) => result,
                    Err(_) => continue,
                },
            };
            display.brightness = Some(level);
            display.brightness_control = Some(Arc::new(control));
        }
    }
    Ok(Snapshot {
        displays: displays.into_values().map(|(display, _)| display).collect(),
        active,
    })
}

struct Configuration {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

impl Configuration {
    fn capture() -> Result<Self> {
        let (paths, modes) = query_paths(QDC_ONLY_ACTIVE_PATHS)?;
        ensure!(!paths.is_empty(), "Windows reported no active displays.");
        Ok(Self { paths, modes })
    }

    fn apply(&self, persist: bool) -> Result<()> {
        let flags = if persist {
            SDC_APPLY | SDC_SAVE_TO_DATABASE
        } else {
            SDC_APPLY
        };
        set_config(&self.paths, &self.modes, flags)
    }
}

pub(crate) struct Preview {
    previous: Option<Configuration>,
    current: Option<Configuration>,
    scaling_changes: Vec<ScaleChange>,
    pub layout: Layout,
}

impl Preview {
    pub fn commit(&self) -> Result<()> {
        // Windows saves DPI changes when set. Only the previewed topology needs committing.
        if let Some(current) = &self.current
            && let Err(error) = current.apply(true)
        {
            self.restore().with_context(|| {
                format!("Could not keep changes. {error:#}. Could not restore the previous display settings")
            })?;
            return Err(error
                .context("Could not keep changes. The previous display settings were restored."));
        }
        Ok(())
    }

    pub fn restore(&self) -> Result<()> {
        restore(self.previous.as_ref(), &self.scaling_changes)
    }
}

pub(crate) fn preview(enabled: &Layout) -> Result<Option<Preview>> {
    ensure!(!enabled.is_empty(), "Keep at least one display enabled.");
    let topology = enumerate(QDC_ALL_PATHS)?;
    let active = topology.active_layout()?;
    if layout_matches(enabled, &active) {
        return Ok(None);
    }

    let mut previous = None;
    let mut scaling_changes = Vec::new();
    let result = (|| {
        let topology_changed = !topology_matches(enabled, &active);
        let updated;
        let topology = if topology_changed {
            let (paths, modes) = build_paths(enabled, &topology)?;
            set_config(&paths, &modes, SDC_VALIDATE)
                .context("Windows rejected this display configuration")?;
            previous = Some(Configuration::capture()?);
            set_config(&paths, &modes, SDC_APPLY)
                .context("Windows could not apply the display configuration")?;
            updated = enumerate(QDC_ONLY_ACTIVE_PATHS)?;
            &updated
        } else {
            &topology
        };
        let mut layout = topology.active_layout()?;
        ensure!(
            topology_matches(enabled, &layout),
            "Windows applied a different display layout."
        );
        for change in plan_scaling(enabled, topology)? {
            scaling::set(change.source, change.requested)
                .context("Windows could not apply the display scale")?;
            scaling_changes.push(change);
        }
        if !scaling_changes.is_empty() {
            layout = current_layout()?;
        }
        ensure!(
            layout_matches(enabled, &layout),
            "Windows applied different display settings."
        );
        let current = topology_changed.then(Configuration::capture).transpose()?;
        Ok((current, layout))
    })();
    match result {
        Ok((current, layout)) => Ok(Some(Preview {
            previous,
            current,
            scaling_changes,
            layout,
        })),
        Err(error) => {
            if previous.is_none() && scaling_changes.is_empty() {
                return Err(error);
            }
            restore(previous.as_ref(), &scaling_changes).with_context(|| {
                format!("{error:#} Windows could not restore the previous display settings")
            })?;
            Err(error.context("The display change was reverted"))
        }
    }
}

struct ScaleChange {
    source: DISPLAYCONFIG_PATH_SOURCE_INFO,
    previous: i32,
    requested: i32,
    already_applied: bool,
}

fn plan_scaling(enabled: &Layout, topology: &DisplayPaths) -> Result<Vec<ScaleChange>> {
    let mut by_source: BTreeMap<Endpoint, ScaleChange> = BTreeMap::new();
    for (id, settings) in enabled {
        let Some(percent) = settings.scale_percent else {
            continue;
        };
        let (display, paths) = &topology.displays[id];
        let path = paths
            .iter()
            .find(|path| path.flags & PATH_ACTIVE != 0)
            .context("The display has no active path for scaling.")?;
        let scaling = display.scaling.with_context(|| {
            format!(
                "Windows did not report scaling options for {}.",
                display.name
            )
        })?;
        let requested = scaling.relative(percent).with_context(|| {
            format!(
                "{percent}% scaling is unavailable for {} in this display mode.",
                display.name
            )
        })?;
        let change = by_source.entry(source(path)).or_insert(ScaleChange {
            source: path.sourceInfo,
            previous: scaling.current_relative(),
            requested,
            already_applied: scaling.current() == percent,
        });
        ensure!(
            change.requested == requested,
            "Mirrored displays must use the same scale."
        );
    }
    Ok(by_source
        .into_values()
        .filter(|change| !change.already_applied)
        .collect())
}

fn restore(previous: Option<&Configuration>, scaling_changes: &[ScaleChange]) -> Result<()> {
    let mut errors = Vec::new();
    // Undo DPI changes while their sources still refer to the previewed displays.
    for change in scaling_changes.iter().rev() {
        if let Err(error) = scaling::set(change.source, change.previous) {
            errors.push(format!("Could not restore display scaling. {error:#}"));
        }
    }
    if let Some(previous) = previous
        && let Err(error) = previous.apply(false)
    {
        errors.push(format!("Could not restore the previous layout. {error:#}"));
    }
    ensure!(errors.is_empty(), "{}", errors.join(" "));
    Ok(())
}

fn build_paths(
    enabled: &Layout,
    topology: &DisplayPaths,
) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    let mut selected: Vec<_> = enabled
        .iter()
        .map(|(id, settings)| {
            let (display, candidates) = topology
                .displays
                .get(id)
                .context("A selected display is disconnected. Reconnect it and try again.")?;
            Ok((
                candidates,
                DisplaySettings {
                    orientation: settings.orientation.or(display.settings.orientation),
                    ..*settings
                },
            ))
        })
        .collect::<Result<_>>()?;

    // Keep active paths in Windows' priority order, then append new paths. The
    // active path order determines which display Windows prefers as primary.
    let priority = |path: &DISPLAYCONFIG_PATH_INFO| {
        topology
            .active_paths
            .iter()
            .position(|&active| active == (source(path), target(path)))
            .unwrap_or(usize::MAX)
    };
    selected.sort_by_key(|(candidates, settings)| {
        (
            !settings.mode.is_some_and(DesktopMode::is_primary),
            priority(&candidates[0]),
        )
    });

    // Mirrored targets share a desktop mode and must route through one source.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, (_, settings)) in selected.iter().enumerate() {
        if let Some(mode) = settings.mode
            && let Some(group) = groups
                .iter_mut()
                .find(|group| selected[group[0]].1.mode == Some(mode))
        {
            group.push(index);
        } else {
            groups.push(vec![index]);
        }
    }
    let choices: Vec<_> = groups
        .iter()
        .map(|group| {
            selected[group[0]]
                .0
                .iter()
                .map(source)
                .filter(|key| {
                    group[1..]
                        .iter()
                        .all(|&index| selected[index].0.iter().any(|path| source(path) == *key))
                })
                .collect()
        })
        .collect();
    let sources =
        assign_sources(&choices).context("Windows cannot route this combination of displays.")?;
    let mut paths = Vec::with_capacity(selected.len());
    let mut modes = Vec::new();
    for (group, assigned_source) in groups.into_iter().zip(sources) {
        let mut mode_index = PATH_MODE_IDX_INVALID;
        for index in group {
            let (candidates, settings) = selected[index];
            let mut path = *candidates
                .iter()
                .find(|path| source(path) == assigned_source)
                .context("The selected display path is unavailable.")?;
            if let Some(mode) = settings.mode
                && mode_index == PATH_MODE_IDX_INVALID
            {
                mode_index = modes.len() as u32;
                modes.push(DISPLAYCONFIG_MODE_INFO {
                    infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                    id: path.sourceInfo.id,
                    adapterId: path.sourceInfo.adapterId,
                    Anonymous: DISPLAYCONFIG_MODE_INFO_0 {
                        sourceMode: DISPLAYCONFIG_SOURCE_MODE {
                            width: mode.width,
                            height: mode.height,
                            pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
                            position: POINTL {
                                x: mode.x,
                                y: mode.y,
                            },
                        },
                    },
                });
            }
            path.flags = PATH_ACTIVE;
            path.sourceInfo.Anonymous.modeInfoIdx = mode_index;
            path.targetInfo.Anonymous.modeInfoIdx = PATH_MODE_IDX_INVALID;
            if let Some(rotation) = settings.orientation {
                path.targetInfo.rotation = rotation.into();
            }
            if let Some(rate) = settings.refresh_rate {
                set_refresh_rate(&mut path.targetInfo, rate);
            } else if settings.mode.is_some() {
                // Let Windows pick a compatible rate for an explicit source mode.
                path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL::default();
                path.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED;
            }
            paths.push(path);
        }
    }
    Ok((paths, modes))
}

fn set_refresh_rate(target: &mut DISPLAYCONFIG_PATH_TARGET_INFO, rate: RefreshRate) {
    target.refreshRate = DISPLAYCONFIG_RATIONAL {
        Numerator: rate.numerator,
        Denominator: rate.denominator,
    };
    // Inactive paths have no scan-line ordering. Windows rejects that
    // placeholder when a refresh rate is explicitly supplied.
    if target.scanLineOrdering == DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED {
        target.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
    }
}

fn set_config(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
    flags: SET_DISPLAY_CONFIG_FLAGS,
) -> Result<()> {
    // SAFETY: Both arrays remain initialized for the call. Invalid indexes
    // ask Windows to select compatible modes for omitted source or target data.
    let (modes, flags) = if modes.is_empty() {
        (None, flags | SDC_ALLOW_CHANGES)
    } else {
        (Some(modes), flags)
    };
    unsafe {
        check(SetDisplayConfig(
            Some(paths),
            modes,
            flags | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
        ))
    }
}

/// Match each target to a unique source so that Windows extends the desktop.
/// Try an unused source first to preserve existing paths when possible.
fn assign_sources(choices: &[Vec<Endpoint>]) -> Option<Vec<Endpoint>> {
    fn place(
        target: usize,
        choices: &[Vec<Endpoint>],
        owners: &mut BTreeMap<Endpoint, usize>,
        visited: &mut BTreeSet<Endpoint>,
    ) -> bool {
        if let Some(&free) = choices[target]
            .iter()
            .find(|source| !owners.contains_key(source))
        {
            owners.insert(free, target);
            return true;
        }
        for &source in &choices[target] {
            if visited.insert(source) && place(owners[&source], choices, owners, visited) {
                owners.insert(source, target);
                return true;
            }
        }
        false
    }

    let mut owners = BTreeMap::new();
    for target in 0..choices.len() {
        if !place(target, choices, &mut owners, &mut BTreeSet::new()) {
            return None;
        }
    }
    let mut assignment = vec![(0, 0, 0); choices.len()];
    for (source, target) in owners {
        assignment[target] = source;
    }
    Some(assignment)
}

fn enumerate(flags: QUERY_DISPLAY_CONFIG_FLAGS) -> Result<DisplayPaths> {
    let (paths, modes) = query_paths(flags)?;
    let mut result = DisplayPaths::default();
    let mut names = BTreeMap::new();
    for path in paths {
        let active = path.flags & PATH_ACTIVE != 0;
        if active {
            result.active_paths.push((source(&path), target(&path)));
        }
        if !active && !path.targetInfo.targetAvailable.as_bool() {
            continue;
        }
        let info = names
            .entry(target(&path))
            .or_insert_with(|| identify(&path));
        let Some((id, name)) = info else {
            result.unidentified_active |= active;
            continue;
        };
        let (display, candidates) = result.displays.entry(id.clone()).or_insert_with(|| {
            (
                Display {
                    id: id.clone(),
                    name: name.clone(),
                    active: false,
                    settings: DisplaySettings::default(),
                    scaling: None,
                    brightness: None,
                    brightness_control: None,
                },
                Vec::new(),
            )
        });
        if active {
            display.active = true;
            display.settings = read_settings(&path, &modes);
            display.scaling = Scaling::read(path.sourceInfo).ok();
            display.settings.scale_percent = display.scaling.map(Scaling::current);
        }
        candidates.push(path);
    }
    Ok(result)
}

fn read_settings(
    path: &DISPLAYCONFIG_PATH_INFO,
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> DisplaySettings {
    // SAFETY: These paths were queried without virtual-mode awareness, so
    // the unions contain the ordinary mode indexes.
    let (source_index, target_index) = unsafe {
        (
            path.sourceInfo.Anonymous.modeInfoIdx,
            path.targetInfo.Anonymous.modeInfoIdx,
        )
    };
    let mode = modes
        .get(source_index as usize)
        .filter(|mode| mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
        .map(|mode| {
            // SAFETY: The type tag identifies the source union field.
            let source = unsafe { mode.Anonymous.sourceMode };
            DesktopMode {
                width: source.width,
                height: source.height,
                x: source.position.x,
                y: source.position.y,
            }
        });
    let mut rate = path.targetInfo.refreshRate;
    if (rate.Numerator == 0 || rate.Denominator == 0)
        && let Some(target) = modes
            .get(target_index as usize)
            .filter(|mode| mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET)
    {
        // SAFETY: The type tag identifies the target union field.
        rate = unsafe { target.Anonymous.targetMode.targetVideoSignalInfo.vSyncFreq };
    }
    DisplaySettings {
        orientation: orientation(path.targetInfo.rotation),
        mode,
        refresh_rate: (rate.Numerator != 0 && rate.Denominator != 0).then_some(RefreshRate {
            numerator: rate.Numerator,
            denominator: rate.Denominator,
        }),
        ..Default::default()
    }
}

fn orientation(value: DISPLAYCONFIG_ROTATION) -> Option<Orientation> {
    match value {
        DISPLAYCONFIG_ROTATION_IDENTITY => Some(Orientation::Landscape),
        DISPLAYCONFIG_ROTATION_ROTATE90 => Some(Orientation::Portrait),
        DISPLAYCONFIG_ROTATION_ROTATE180 => Some(Orientation::LandscapeFlipped),
        DISPLAYCONFIG_ROTATION_ROTATE270 => Some(Orientation::PortraitFlipped),
        _ => None,
    }
}

impl From<Orientation> for DISPLAYCONFIG_ROTATION {
    fn from(value: Orientation) -> Self {
        match value {
            Orientation::Landscape => DISPLAYCONFIG_ROTATION_IDENTITY,
            Orientation::Portrait => DISPLAYCONFIG_ROTATION_ROTATE90,
            Orientation::LandscapeFlipped => DISPLAYCONFIG_ROTATION_ROTATE180,
            Orientation::PortraitFlipped => DISPLAYCONFIG_ROTATION_ROTATE270,
        }
    }
}

fn identify(path: &DISPLAYCONFIG_PATH_INFO) -> Option<(String, String)> {
    let mut device = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        },
        ..Default::default()
    };
    // SAFETY: The header is the first field of the output struct. Use a
    // pointer to the whole struct because Windows writes past the header.
    let packet = std::ptr::from_mut(&mut device).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>();
    check(unsafe { DisplayConfigGetDeviceInfo(packet) }).ok()?;
    let id = utf16(&device.monitorDevicePath).to_ascii_lowercase();
    let name = utf16(&device.monitorFriendlyDeviceName);
    (!id.is_empty()).then(|| {
        let name = if name.is_empty() {
            format!("Display {}", path.targetInfo.id)
        } else {
            name
        };
        (id, name)
    })
}

fn query_paths(
    flags: QUERY_DISPLAY_CONFIG_FLAGS,
) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    for _ in 0..4 {
        let (mut path_count, mut mode_count) = (0, 0);
        // SAFETY: Both count pointers refer to initialized, writable u32s.
        let status =
            unsafe { GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count) };
        check(status.0 as i32).context("Could not size the Windows display configuration")?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); (path_count as usize).max(1)];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); (mode_count as usize).max(1)];
        // SAFETY: The arrays have room for the supplied counts and the
        // topology pointer is null for the query flags used here.
        let status = unsafe {
            QueryDisplayConfig(
                flags,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        check(status.0 as i32).context("Could not read the Windows display configuration")?;
        paths.truncate(path_count as usize);
        modes.truncate(mode_count as usize);
        return Ok((paths, modes));
    }
    bail!("Displays changed while Windows was enumerating them. Refresh and try again.")
}

fn source(path: &DISPLAYCONFIG_PATH_INFO) -> Endpoint {
    endpoint(path.sourceInfo.adapterId, path.sourceInfo.id)
}

fn target(path: &DISPLAYCONFIG_PATH_INFO) -> Endpoint {
    endpoint(path.targetInfo.adapterId, path.targetInfo.id)
}

fn endpoint(adapter: LUID, id: u32) -> Endpoint {
    (adapter.HighPart, adapter.LowPart, id)
}

fn utf16(value: &[u16]) -> String {
    String::from_utf16_lossy(value.split(|&unit| unit == 0).next().unwrap_or_default())
}

fn check(status: i32) -> Result<()> {
    if status == ERROR_SUCCESS.0 as i32 {
        Ok(())
    } else {
        Err(anyhow!(std::io::Error::from_raw_os_error(status)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_refresh_rate_sets_scan_order_for_an_inactive_path() {
        let rate = RefreshRate {
            numerator: 144_001,
            denominator: 1_000,
        };
        let mut target = DISPLAYCONFIG_PATH_TARGET_INFO::default();
        set_refresh_rate(&mut target, rate);
        assert_eq!(target.refreshRate.Numerator, rate.numerator);
        assert_eq!(target.refreshRate.Denominator, rate.denominator);
        assert_eq!(
            target.scanLineOrdering,
            DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE
        );
        target.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_INTERLACED;
        set_refresh_rate(&mut target, rate);
        assert_eq!(
            target.scanLineOrdering,
            DISPLAYCONFIG_SCANLINE_ORDERING_INTERLACED
        );
    }

    #[test]
    fn orientation_only_change_requires_apply() {
        let configured = |orientation| {
            Layout::from([(
                "monitor".into(),
                DisplaySettings {
                    orientation,
                    ..Default::default()
                },
            )])
        };
        let landscape = configured(Some(Orientation::Landscape));
        let portrait = configured(Some(Orientation::Portrait));
        let legacy = configured(None);
        assert!(!layout_matches(&portrait, &landscape));
        assert!(layout_matches(&portrait, &portrait));
        assert!(layout_matches(&legacy, &landscape));
    }

    #[test]
    fn reassigns_a_flexible_target_to_free_a_required_source() {
        let a = (0, 0, 1);
        let b = (0, 0, 2);
        assert_eq!(assign_sources(&[vec![a, b], vec![a]]), Some(vec![b, a]));
    }

    #[test]
    fn rejects_unroutable_display_sets() {
        let a = (0, 0, 1);
        assert_eq!(assign_sources(&[vec![a], vec![a]]), None);
    }
}
