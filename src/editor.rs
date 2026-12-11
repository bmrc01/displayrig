use std::collections::BTreeMap;

use crate::profiles::{DesktopMode, DisplaySettings, Layout};

#[derive(Default)]
pub(crate) struct Draft {
    pub original_name: Option<String>,
    pub name: String,
    pub layout: Layout,
    pub selected: Option<String>,
    pub disabled: Layout,
}

impl Draft {
    pub fn primary(&self) -> Option<&str> {
        self.layout.iter().find_map(|(id, settings)| {
            settings
                .mode
                .is_some_and(DesktopMode::is_primary)
                .then_some(id.as_str())
        })
    }

    pub fn make_primary(&mut self, id: &str) {
        let Some(origin) = self.layout.get(id).and_then(|settings| settings.mode) else {
            return;
        };
        for mode in self
            .layout
            .values_mut()
            .filter_map(|settings| settings.mode.as_mut())
        {
            mode.x -= origin.x;
            mode.y -= origin.y;
        }
    }

    pub fn rectangles(&self) -> BTreeMap<&str, Rect> {
        self.layout
            .iter()
            .filter_map(|(id, settings)| {
                Rect::from_settings(*settings).map(|rect| (id.as_str(), rect))
            })
            .collect()
    }

    pub fn position(&mut self, id: &str, rect: Rect) {
        let primary = self.primary().unwrap_or(id).to_owned();
        if let Some(mode) = self
            .layout
            .get_mut(id)
            .and_then(|settings| settings.mode.as_mut())
        {
            (mode.x, mode.y) = (rect.x, rect.y);
            self.make_primary(&primary);
        }
    }

    pub fn repair(&mut self) {
        let primary = self
            .primary()
            .or_else(|| self.layout.keys().next().map(String::as_str));
        let Some(primary) = primary.map(str::to_owned) else {
            return;
        };
        let rects = self.rectangles();
        if valid(&rects.values().copied().collect::<Vec<_>>()) {
            self.make_primary(&primary);
            return;
        }
        let Some(&anchor) = rects.get(primary.as_str()) else {
            return;
        };
        let mut placed = vec![(primary.clone(), anchor)];
        let mut pending: Vec<_> = rects.into_iter().filter(|(id, _)| *id != primary).collect();
        while !pending.is_empty() {
            let (index, rect) = pending
                .iter()
                .enumerate()
                .filter_map(|(index, (_, rect))| {
                    let occupied: Vec<_> = placed.iter().map(|(_, rect)| *rect).collect();
                    snap(*rect, &occupied, 0).map(|snapped| (index, snapped))
                })
                .min_by_key(|&(index, snapped)| pending[index].1.distance(snapped))
                .expect("a display can always attach to the outside of a valid layout");
            let (id, _) = pending.remove(index);
            placed.push((id.to_owned(), rect));
        }
        for (id, rect) in placed {
            if let Some(mode) = self
                .layout
                .get_mut(&id)
                .and_then(|settings| settings.mode.as_mut())
            {
                (mode.x, mode.y) = (rect.x - anchor.x, rect.y - anchor.y);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn from_settings(settings: DisplaySettings) -> Option<Self> {
        let mode = settings.mode?;
        let (width, height) = settings.resolution()?;
        Some(Self {
            x: mode.x,
            y: mode.y,
            width: width as i32,
            height: height as i32,
        })
    }

    pub fn right(self) -> i32 {
        self.x + self.width
    }
    pub fn bottom(self) -> i32 {
        self.y + self.height
    }

    fn distance(self, other: Self) -> i64 {
        let dx = i64::from(self.x) - i64::from(other.x);
        let dy = i64::from(self.y) - i64::from(other.y);
        dx * dx + dy * dy
    }

    fn overlap(self, other: Self) -> bool {
        self != other
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    fn touches(self, other: Self) -> bool {
        self == other // Mirrored displays use the same rectangle.
            || ((self.right() == other.x || self.x == other.right())
                && self.y < other.bottom() && self.bottom() > other.y)
            || ((self.bottom() == other.y || self.y == other.bottom())
                && self.x < other.right() && self.right() > other.x)
    }
}

fn valid(rects: &[Rect]) -> bool {
    if rects.is_empty() {
        return true;
    }
    let mut connected = vec![false; rects.len()];
    let mut visit = vec![0];
    connected[0] = true;
    while let Some(index) = visit.pop() {
        for (other, rect) in rects.iter().enumerate() {
            if rects[index].overlap(*rect) {
                return false;
            }
            if !connected[other] && rects[index].touches(*rect) {
                connected[other] = true;
                visit.push(other);
            }
        }
    }
    connected.into_iter().all(|connected| connected)
}

/// Find the nearest connected, non-overlapping placement. The free axis can
/// follow the pointer, with a small attraction to edges for easy alignment.
pub(crate) fn snap(wanted: Rect, others: &[Rect], attraction: i32) -> Option<Rect> {
    if others.is_empty() {
        return Some(wanted);
    }
    let mut xs = vec![wanted.x];
    let mut ys = vec![wanted.y];
    for rect in others {
        for edge in [rect.x, rect.right()] {
            xs.extend([edge, edge - wanted.width]);
        }
        for edge in [rect.y, rect.bottom()] {
            ys.extend([edge, edge - wanted.height]);
        }
        xs.extend([rect.x - wanted.width + 1, rect.right() - 1]);
        ys.extend([rect.y - wanted.height + 1, rect.bottom() - 1]);
    }
    let mut all = others.to_vec();
    all.push(wanted);
    xs.iter()
        .flat_map(|&x| ys.iter().map(move |&y| Rect { x, y, ..wanted }))
        .filter(|candidate| {
            if others.contains(candidate) {
                return false;
            }
            all[others.len()] = *candidate;
            valid(&all)
        })
        .min_by_key(|candidate| {
            let aligned = others.iter().any(|rect| {
                ((candidate.x == rect.x || candidate.right() == rect.right())
                    && (candidate.y == rect.bottom() || candidate.bottom() == rect.y))
                    || ((candidate.y == rect.y || candidate.bottom() == rect.bottom())
                        && (candidate.x == rect.right() || candidate.right() == rect.x))
            });
            candidate.distance(wanted)
                - if aligned {
                    i64::from(attraction).pow(2)
                } else {
                    0
                }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: i32, y: i32) -> Rect {
        Rect {
            x,
            y,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn dragging_snaps_to_a_shared_edge_without_mirroring() {
        let main = screen(0, 0);
        assert_eq!(snap(screen(5, 6), &[main], 16), Some(screen(0, 1080)));
        assert_eq!(snap(screen(-1900, 5), &[main], 16), Some(screen(-1920, 0)));
        assert_eq!(
            snap(screen(1919, 300), &[main], 16),
            Some(screen(1920, 300))
        );
    }

    #[test]
    fn changing_primary_rebases_the_entire_desktop() {
        let settings = |x| DisplaySettings {
            mode: Some(DesktopMode {
                width: 1920,
                height: 1080,
                x,
                y: 0,
            }),
            ..Default::default()
        };
        let mut draft = Draft {
            layout: Layout::from([
                ("left".into(), settings(-1920)),
                ("right".into(), settings(0)),
            ]),
            ..Default::default()
        };
        draft.make_primary("left");
        assert_eq!(draft.primary(), Some("left"));
        assert_eq!(draft.layout["right"].mode.unwrap().x, 1920);
    }
}
