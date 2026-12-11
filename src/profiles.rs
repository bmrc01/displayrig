use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::shortcuts::ShortcutSettings;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Orientation {
    Landscape,
    Portrait,
    LandscapeFlipped,
    PortraitFlipped,
}

impl Orientation {
    pub const ALL: [Self; 4] = [
        Self::Landscape,
        Self::Portrait,
        Self::LandscapeFlipped,
        Self::PortraitFlipped,
    ];

    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::Portrait | Self::PortraitFlipped)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Landscape => "Landscape",
            Self::Portrait => "Portrait",
            Self::LandscapeFlipped => "Landscape (flipped)",
            Self::PortraitFlipped => "Portrait (flipped)",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct DesktopMode {
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
}

impl DesktopMode {
    pub fn is_primary(self) -> bool {
        (self.x, self.y) == (0, 0)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct RefreshRate {
    pub numerator: u32,
    pub denominator: u32,
}

impl RefreshRate {
    pub fn hz(self) -> f64 {
        f64::from(self.numerator) / f64::from(self.denominator)
    }
}

// Legacy profiles and ad hoc selections can leave individual fields unspecified.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct DisplaySettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<Orientation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<DesktopMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_rate: Option<RefreshRate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nominal_refresh_rate: bool,
}

impl DisplaySettings {
    pub fn resolution(self) -> Option<(u32, u32)> {
        self.mode.map(|mode| match self.orientation {
            // CCD stores the source dimensions before applying path rotation.
            Some(Orientation::Portrait | Orientation::PortraitFlipped) => (mode.height, mode.width),
            _ => (mode.width, mode.height),
        })
    }
}

pub(crate) type Layout = BTreeMap<String, DisplaySettings>;

pub(crate) fn layout_matches(requested: &Layout, actual: &Layout) -> bool {
    settings_match(requested, actual, true)
}

pub(crate) fn topology_matches(requested: &Layout, actual: &Layout) -> bool {
    settings_match(requested, actual, false)
}

fn settings_match(requested: &Layout, actual: &Layout, compare_scale: bool) -> bool {
    !requested.is_empty()
        && requested.len() == actual.len()
        && requested.iter().all(|(id, expected)| {
            actual.get(id).is_some_and(|current| {
                expected
                    .orientation
                    .is_none_or(|value| current.orientation == Some(value))
                    && expected.mode.is_none_or(|mode| current.mode == Some(mode))
                    && (!compare_scale
                        || expected
                            .scale_percent
                            .is_none_or(|scale| current.scale_percent == Some(scale)))
                    && expected.refresh_rate.is_none_or(|rate| {
                        let tolerance = if expected.nominal_refresh_rate {
                            1.0
                        } else {
                            0.001
                        };
                        current
                            .refresh_rate
                            .is_some_and(|current| (rate.hz() - current.hz()).abs() < tolerance)
                    })
            })
        })
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profiles {
    #[serde(deserialize_with = "read_entries")]
    pub entries: BTreeMap<String, Layout>,
    #[serde(default, skip_serializing_if = "ShortcutSettings::is_default")]
    pub shortcuts: ShortcutSettings,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedDisplay {
    Detailed(DisplaySettings),
    Orientation(Option<Orientation>),
}

fn read_entries<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Layout>, D::Error> {
    let entries = BTreeMap::<String, BTreeMap<String, SavedDisplay>>::deserialize(deserializer)?;
    Ok(entries
        .into_iter()
        .map(|(name, displays)| {
            (
                name,
                displays
                    .into_iter()
                    .map(|(id, saved)| {
                        let settings = match saved {
                            SavedDisplay::Detailed(settings) => settings,
                            SavedDisplay::Orientation(orientation) => DisplaySettings {
                                orientation,
                                ..Default::default()
                            },
                        };
                        (id, settings)
                    })
                    .collect(),
            )
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ProfileFile {
    Named(Profiles),
    Legacy {
        slots: [Option<BTreeSet<String>>; 3],
    },
}

impl Profiles {
    pub fn rename(&mut self, old: &str, new: String) -> Result<()> {
        if old == new {
            return Ok(());
        }
        ensure!(
            !self.entries.contains_key(&new),
            "A profile with that name already exists."
        );
        let layout = self
            .entries
            .remove(old)
            .context("The profile could not be found.")?;
        if let Some(shortcut) = self.shortcuts.profiles.remove(old) {
            self.shortcuts.profiles.insert(new.clone(), shortcut);
        }
        self.entries.insert(new, layout);
        Ok(())
    }

    pub fn load() -> Result<Self> {
        let path = profile_path()?;
        match File::open(&path) {
            Ok(file) => {
                let profiles = serde_json::from_reader(BufReader::new(file))
                    .with_context(|| format!("Could not read {}", path.display()))?;
                Ok(match profiles {
                    ProfileFile::Named(profiles) => profiles,
                    ProfileFile::Legacy { slots } => Self {
                        entries: slots
                            .into_iter()
                            .enumerate()
                            .filter_map(|(index, slot)| {
                                slot.map(|ids| {
                                    (format!("Profile {}", index + 1), legacy_layout(ids))
                                })
                            })
                            .collect(),
                        shortcuts: ShortcutSettings::default(),
                    },
                })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("Could not open {}", path.display())),
        }
    }

    pub fn save(&self) -> Result<()> {
        ensure!(
            self.entries.values().all(|layout| !layout.is_empty()),
            "Keep at least one display enabled in each profile."
        );
        let path = profile_path()?;
        self.write(&path)
            .with_context(|| format!("Could not save {}", path.display()))
    }

    fn write(&self, path: &Path) -> Result<()> {
        let folder = path.parent().context("Missing profile folder")?;
        fs::create_dir_all(folder)?;
        let mut temp = NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(&mut temp, self)?;
        temp.write_all(b"\n")?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
}

fn legacy_layout(ids: BTreeSet<String>) -> Layout {
    ids.into_iter()
        .map(|id| (id, DisplaySettings::default()))
        .collect()
}

fn profile_path() -> Result<PathBuf> {
    Ok(crate::data_dir()?.join("profiles.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_scale_matches_only_the_same_percentage() -> Result<()> {
        let layout = |scale_percent| {
            Layout::from([(
                "monitor".into(),
                DisplaySettings {
                    scale_percent,
                    ..Default::default()
                },
            )])
        };
        let expected = layout(Some(125));
        let saved = serde_json::to_string(&expected)?;
        let reopened: Layout = serde_json::from_str(&saved)?;
        assert_eq!(reopened, expected);
        assert!(layout_matches(&reopened, &layout(Some(125))));
        assert!(!layout_matches(&reopened, &layout(Some(150))));
        assert!(!layout_matches(&reopened, &layout(None)));
        assert!(topology_matches(&reopened, &layout(Some(150))));
        assert!(layout_matches(&layout(None), &reopened));
        Ok(())
    }

    #[test]
    fn active_profile_requires_the_saved_resolution_rate_and_primary() {
        let mode = DesktopMode {
            width: 2560,
            height: 1440,
            x: 0,
            y: 0,
        };
        let refresh_rate = RefreshRate {
            numerator: 144_000,
            denominator: 1_000,
        };
        let display = DisplaySettings {
            orientation: Some(Orientation::Landscape),
            mode: Some(mode),
            refresh_rate: Some(refresh_rate),
            ..Default::default()
        };
        let layout = |settings| Layout::from([("monitor".into(), settings)]);
        let expected = layout(display);
        assert!(layout_matches(
            &expected,
            &layout(DisplaySettings {
                refresh_rate: Some(RefreshRate {
                    numerator: 144,
                    denominator: 1
                }),
                ..display
            })
        ));
        for different in [
            DisplaySettings {
                mode: Some(DesktopMode {
                    width: 1920,
                    ..mode
                }),
                ..display
            },
            DisplaySettings {
                mode: Some(DesktopMode { x: -2560, ..mode }),
                ..display
            },
            DisplaySettings {
                refresh_rate: Some(RefreshRate {
                    numerator: 60,
                    denominator: 1,
                }),
                ..display
            },
        ] {
            assert!(!layout_matches(&expected, &layout(different)));
        }
    }

    #[test]
    fn preserves_orientations_when_replacing_the_other_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profiles.json");
        let mut profiles = Profiles::default();
        let mesa = Layout::from([(
            "monitor".into(),
            DisplaySettings {
                orientation: Some(Orientation::Portrait),
                mode: Some(DesktopMode {
                    width: 1080,
                    height: 1920,
                    x: 0,
                    y: 0,
                }),
                refresh_rate: Some(RefreshRate {
                    numerator: 60_000,
                    denominator: 1001,
                }),
                ..Default::default()
            },
        )]);
        profiles.entries.insert("Desk".into(), mesa.clone());
        profiles.write(&path)?;
        profiles.entries.insert(
            "Television".into(),
            Layout::from([("tv".into(), DisplaySettings::default())]),
        );
        profiles.write(&path)?;
        let reopened: Profiles = serde_json::from_reader(File::open(&path)?)?;
        assert_eq!(reopened.entries.get("Desk"), Some(&mesa));
        assert_eq!(reopened.entries, profiles.entries);
        Ok(())
    }

    #[test]
    fn reads_legacy_slots_without_inventing_orientations() -> Result<()> {
        let decoded = serde_json::from_str(r#"{"slots":[["aoc"],["tv"],null]}"#)?;
        let ProfileFile::Legacy {
            slots: [Some(mesa), Some(tv), None],
        } = decoded
        else {
            panic!("expected legacy slots");
        };
        assert_eq!(
            legacy_layout(mesa),
            Layout::from([("aoc".into(), DisplaySettings::default())])
        );
        assert_eq!(
            legacy_layout(tv),
            Layout::from([("tv".into(), DisplaySettings::default())])
        );
        Ok(())
    }

    #[test]
    fn reads_orientation_only_named_profiles() -> Result<()> {
        let profiles: Profiles =
            serde_json::from_str(r#"{"entries":{"Desk":{"aoc":"portrait","other":null}}}"#)?;
        assert!(profiles.shortcuts.is_default());
        assert_eq!(
            profiles.entries["Desk"]["aoc"].orientation,
            Some(Orientation::Portrait)
        );
        assert_eq!(
            profiles.entries["Desk"]["other"],
            DisplaySettings::default()
        );
        Ok(())
    }

    #[test]
    fn rename_preserves_the_layout_and_refuses_to_replace_another_profile() -> Result<()> {
        let original = Layout::from([(
            "display".into(),
            DisplaySettings {
                orientation: Some(Orientation::PortraitFlipped),
                ..Default::default()
            },
        )]);
        let mut profiles = Profiles {
            entries: BTreeMap::from([
                ("Desk".into(), original.clone()),
                (
                    "Projector".into(),
                    Layout::from([("projector".into(), DisplaySettings::default())]),
                ),
            ]),
            ..Profiles::default()
        };
        let shortcut = profiles
            .shortcuts
            .chord(&crate::shortcuts::Action::Picker)
            .unwrap();
        profiles
            .shortcuts
            .set(&crate::shortcuts::Action::Picker, None)?;
        profiles.shortcuts.set(
            &crate::shortcuts::Action::Profile("Desk".into()),
            Some(shortcut),
        )?;
        assert!(profiles.rename("Desk", "Projector".into()).is_err());
        assert_eq!(profiles.entries.get("Desk"), Some(&original));
        profiles.rename("Desk", "Work".into())?;
        assert_eq!(profiles.entries.get("Work"), Some(&original));
        assert!(!profiles.entries.contains_key("Desk"));
        assert_eq!(profiles.shortcuts.profiles.get("Work"), Some(&shortcut));
        assert!(!profiles.shortcuts.profiles.contains_key("Desk"));
        Ok(())
    }
}
