use std::collections::{BTreeMap, BTreeSet};

use anyhow::ensure;
use gpui::{DragMoveEvent, Point, point};

use super::dropdown::Dropdown;
use super::theme::page_title;
use super::*;
use crate::displays::{SCALE_PERCENTAGES, VideoMode};
use crate::editor::{Draft, Rect, snap};
use crate::profile_dialog;
use crate::profiles::{DesktopMode, DisplaySettings, Orientation, RefreshRate};
use crate::shortcuts::Chord;

pub(super) struct Editor {
    draft: Draft,
    // An explicit clear is staged as Some(None).
    shortcut_change: Option<Option<Chord>>,
    modes: BTreeMap<String, Vec<VideoMode>>,
    drop_target: Option<Rect>,
    replace_main: bool,
}

#[derive(Clone, Copy)]
enum Change {
    Orientation(Orientation),
    Resolution(u32, u32),
    Scale(Option<u32>),
    Refresh(Option<(RefreshRate, bool)>),
}

impl Editor {
    pub(super) fn shortcut_action(&self) -> ShortcutAction {
        ShortcutAction::Profile(self.draft.original_name.clone().unwrap_or_default())
    }

    fn saved_shortcut(&self, profiles: Option<&Profiles>) -> Option<Chord> {
        let name = self.draft.original_name.as_ref()?;
        profiles?.shortcuts.profiles.get(name).copied()
    }

    fn new(
        mut draft: Draft,
        mut modes: BTreeMap<String, Vec<VideoMode>>,
        displays: &[Display],
        profiles: &Profiles,
    ) -> Self {
        let mut remembered = Layout::new();
        let mut add = |id: &str, settings: DisplaySettings| {
            if let Some(mode) = settings.mode {
                remembered.entry(id.to_owned()).or_insert(settings);
                if let Some(rate) = settings.refresh_rate {
                    modes.entry(id.to_owned()).or_default().push(VideoMode {
                        width: mode.width,
                        height: mode.height,
                        rate,
                        nominal: settings.nominal_refresh_rate,
                    });
                }
            }
        };
        for display in displays {
            add(&display.id, display.settings);
        }
        for layout in profiles.entries.values() {
            for (id, settings) in layout {
                add(id, *settings);
            }
        }

        let mut next_x = draft
            .rectangles()
            .values()
            .map(|rect| rect.right())
            .max()
            .unwrap_or(0);
        for (id, settings) in &mut draft.layout {
            if settings.mode.is_none()
                && let Some(mut seed) = default_settings(id, &remembered, &modes)
            {
                let mode = seed.mode.as_mut().unwrap();
                (mode.x, mode.y) = (next_x, 0);
                settings.mode = seed.mode;
                settings.orientation = settings.orientation.or(seed.orientation);
                if settings.refresh_rate.is_none() {
                    settings.refresh_rate = seed.refresh_rate;
                    settings.nominal_refresh_rate = seed.nominal_refresh_rate;
                }
                next_x += settings.resolution().map_or(0, |(width, _)| width as i32);
            }
        }
        for display in displays {
            if !draft.layout.contains_key(&display.id)
                && let Some(seed) = default_settings(&display.id, &remembered, &modes)
            {
                draft.disabled.insert(display.id.clone(), seed);
            }
        }
        draft.selected = draft
            .primary()
            .or_else(|| draft.layout.keys().next().map(String::as_str))
            .map(str::to_owned);
        Self {
            draft,
            shortcut_change: None,
            modes,
            replace_main: false,
            drop_target: None,
        }
    }

    fn select(&mut self, id: &str) {
        if self.draft.selected.as_deref() != Some(id) {
            self.replace_main = false;
        }
        self.draft.selected = Some(id.to_owned());
    }

    fn enable(&mut self, id: &str, position: Option<Rect>) {
        let Some(mut settings) = self.draft.disabled.remove(id) else {
            return;
        };
        if let Some(mode) = settings.mode.as_mut() {
            let rect = position.or_else(|| {
                let others: Vec<_> = self.draft.rectangles().into_values().collect();
                let anchor = self
                    .draft
                    .primary()
                    .and_then(|id| self.draft.layout.get(id))
                    .and_then(|settings| Rect::from_settings(*settings));
                let (x, y) = anchor.map_or((0, 0), |rect| (rect.right(), rect.y));
                let mut next = Rect::from_settings(DisplaySettings {
                    mode: Some(*mode),
                    ..settings
                })?;
                (next.x, next.y) = (x, y);
                snap(next, &others, 12)
            });
            if let Some(rect) = rect {
                (mode.x, mode.y) = (rect.x, rect.y);
            }
        }
        self.draft.layout.insert(id.to_owned(), settings);
        self.draft.repair();
        self.select(id);
    }

    fn disable(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.draft.layout.len() > 1,
            "Keep at least one display enabled."
        );
        if let Some(settings) = self.draft.layout.remove(id) {
            self.draft.disabled.insert(id.to_owned(), settings);
            self.draft.repair();
        }
        self.replace_main = false;
        self.draft.selected = self.draft.primary().map(str::to_owned);
        Ok(())
    }

    fn change(&mut self, id: &str, change: Change) {
        let Some(settings) = self.draft.layout.get_mut(id) else {
            return;
        };
        let mut repair = true;
        match change {
            Change::Orientation(orientation) => settings.orientation = Some(orientation),
            Change::Resolution(width, height) => {
                if let Some(mode) = settings.mode.as_mut() {
                    (mode.width, mode.height) = (width, height);
                    let supports_rate = self.modes.get(id).is_some_and(|modes| {
                        modes.iter().any(|choice| {
                            (choice.width, choice.height) == (width, height)
                                && settings.refresh_rate.is_some_and(|rate| {
                                    (choice.rate.hz() - rate.hz()).abs() < 0.001
                                })
                        })
                    });
                    if !supports_rate {
                        settings.refresh_rate = None;
                        settings.nominal_refresh_rate = false;
                    }
                }
            }
            Change::Scale(percent) => {
                settings.scale_percent = percent;
                if let Some(mode) = settings.mode {
                    // Mirrored displays share a Windows desktop source and its DPI.
                    for settings in self.draft.layout.values_mut() {
                        if settings.mode == Some(mode) {
                            settings.scale_percent = percent;
                        }
                    }
                }
                repair = false;
            }
            Change::Refresh(refresh) => {
                settings.refresh_rate = refresh.map(|(rate, _)| rate);
                settings.nominal_refresh_rate = refresh.is_some_and(|(_, nominal)| nominal);
                repair = false;
            }
        }
        if repair {
            self.draft.repair();
        }
    }

    fn drop_position(
        &self,
        drag: &DisplayDrag,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        frame: LayoutFrame,
    ) -> Option<Rect> {
        if !bounds.contains(&cursor) {
            return None;
        }
        let settings = *self
            .draft
            .layout
            .get(&drag.id)
            .or_else(|| self.draft.disabled.get(&drag.id))?;
        let mut wanted = Rect::from_settings(settings)?;
        let offset = if self.draft.layout.contains_key(&drag.id) {
            drag.offset.get()
        } else {
            point(
                px(wanted.width as f32 * frame.scale / 2.),
                px(wanted.height as f32 * frame.scale / 2.),
            )
        };
        let local = cursor - bounds.origin - offset;
        wanted.x = ((f32::from(local.x) - frame.origin_x) / frame.scale).round() as i32;
        wanted.y = ((f32::from(local.y) - frame.origin_y) / frame.scale).round() as i32;
        let others: Vec<_> = self
            .draft
            .rectangles()
            .into_iter()
            .filter(|(id, _)| *id != drag.id)
            .map(|(_, rect)| rect)
            .collect();
        snap(wanted, &others, (10. / frame.scale).round() as i32)
    }
}

fn default_settings(
    id: &str,
    remembered: &Layout,
    modes: &BTreeMap<String, Vec<VideoMode>>,
) -> Option<DisplaySettings> {
    remembered.get(id).copied().or_else(|| {
        let preferred = modes.get(id)?.first()?;
        Some(DisplaySettings {
            orientation: Some(Orientation::Landscape),
            mode: Some(DesktopMode {
                width: preferred.width,
                height: preferred.height,
                x: 0,
                y: 0,
            }),
            refresh_rate: Some(preferred.rate),
            nominal_refresh_rate: preferred.nominal,
            ..Default::default()
        })
    })
}

impl Panel {
    pub(super) fn is_editing_profile(&self, name: &str) -> bool {
        self.editor
            .as_ref()
            .and_then(|editor| editor.draft.original_name.as_deref())
            == Some(name)
    }

    pub(super) fn stage_profile_shortcut(&mut self, chord: Option<Chord>) -> Result<()> {
        if let Some(editor) = &mut self.editor {
            if let Some(chord) = chord
                && let Some(profiles) = &self.profiles
            {
                profiles
                    .shortcuts
                    .validate_binding(&editor.shortcut_action(), chord)?;
            }
            let saved = editor.saved_shortcut(self.profiles.as_ref());
            editor.shortcut_change = (chord != saved).then_some(chord);
        }
        Ok(())
    }

    pub(super) fn open_editor(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let layout = if let Some(name) = &name {
            self.profiles
                .as_ref()
                .and_then(|profiles| profiles.entries.get(name))
                .cloned()
        } else {
            self.active.clone()
        };
        let Some(layout) = layout else { return };
        self.work(
            "Reading display modes…",
            move || {
                Ok((
                    displays::editor_modes()?,
                    if name.is_none() {
                        displays::current_layout()?
                    } else {
                        layout
                    },
                    name,
                ))
            },
            |panel, (modes, layout, name), _| {
                if let Some(profiles) = &panel.profiles {
                    panel.shortcut_edit_error = None;
                    panel.editor = Some(Editor::new(
                        Draft {
                            name: name.clone().unwrap_or_default(),
                            original_name: name,
                            layout,
                            ..Default::default()
                        },
                        modes,
                        &panel.displays,
                        profiles,
                    ));
                }
            },
            cx,
        );
    }

    fn ask_name(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let initial = editor.draft.name.clone();
        cx.spawn(async move |panel, cx| {
            let result = profile_dialog::ask(&initial);
            let _ = panel.update(cx, |panel, cx| {
                match result {
                    Ok(Some(name)) => {
                        if let Some(editor) = &mut panel.editor {
                            editor.draft.name = name;
                            if save {
                                panel.save_editor(cx);
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) => panel.report_error(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_editor(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.switching || self.shortcut_capture.is_some() {
            return;
        }
        let Some(editor) = &self.editor else { return };
        if editor.draft.name.is_empty() {
            self.ask_name(true, cx);
            return;
        }
        let name = editor.draft.name.clone();
        let original = editor.draft.original_name.clone();
        let layout = editor.draft.layout.clone();
        let shortcut_change = editor.shortcut_change;
        let shortcut_to_register = shortcut_change.flatten();
        // Keep the registered owner until the profile rename is saved.
        let registration_action =
            ShortcutAction::Profile(original.clone().unwrap_or_else(|| name.clone()));
        let message = format!("{name} saved.");
        self.work(
            "Saving profile…",
            move || {
                let mut profiles = Profiles::load()?;
                if let Some(original) = original {
                    ensure!(
                        profiles.entries.contains_key(&original),
                        "The profile could not be found."
                    );
                    profiles.rename(&original, name.clone())?;
                } else {
                    ensure!(
                        !profiles.entries.contains_key(&name),
                        "A profile with that name already exists."
                    );
                }
                if let Some(chord) = shortcut_change {
                    profiles
                        .shortcuts
                        .set(&ShortcutAction::Profile(name.clone()), chord)?;
                }
                profiles.entries.insert(name, layout);
                if shortcut_to_register.is_none() {
                    profiles.save()?;
                }
                Ok(profiles)
            },
            move |panel, profiles, _| {
                if let Some(chord) = shortcut_to_register
                    && let Err(error) =
                        panel.save_with_shortcut(&profiles, &registration_action, chord)
                {
                    panel.report_error(error);
                    return;
                }
                panel.profiles = Some(profiles);
                panel.sync_shortcuts();
                panel.editor = None;
                panel.status = message;
            },
            cx,
        );
    }

    pub(super) fn editor_page(
        &self,
        editor: &Editor,
        content_width: f32,
        theme: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let can_edit = !self.busy && !self.switching && self.shortcut_capture.is_none();
        let chord = editor
            .shortcut_change
            .unwrap_or_else(|| editor.saved_shortcut(self.profiles.as_ref()));
        let title = if editor.draft.name.is_empty() {
            "New profile"
        } else {
            &editor.draft.name
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .min_w_0()
                            .max_w_full()
                            .child(page_title(title).truncate()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(theme.button(
                                "editor-name",
                                if editor.draft.name.is_empty() {
                                    "Name profile"
                                } else {
                                    "Rename"
                                },
                                can_edit,
                                cx.listener(|panel, _, _, cx| panel.ask_name(false, cx)),
                            ))
                            .child(theme.button(
                                "editor-cancel",
                                "Cancel",
                                can_edit,
                                cx.listener(|panel, _, _, cx| {
                                    panel.editor = None;
                                    panel.status.clear();
                                    cx.notify();
                                }),
                            ))
                            .child(
                                theme
                                    .styled_button(
                                        "editor-save",
                                        ButtonStyle::Accent,
                                        can_edit && !editor.draft.layout.is_empty(),
                                        cx.listener(|panel, _, _, cx| panel.save_editor(cx)),
                                    )
                                    .child("Save"),
                            ),
                    ),
            )
            .child(self.shortcut_row(ShortcutTarget::Profile, chord, theme, cx))
            .child(self.arrangement(editor, content_width, theme, cx))
            .child(self.disabled_displays(editor, theme, cx))
            .children(
                editor
                    .draft
                    .selected
                    .as_deref()
                    .map(|id| self.display_settings(editor, id, theme, window, cx)),
            )
    }

    fn display_name(&self, id: &str) -> String {
        self.displays
            .iter()
            .find(|display| display.id == id)
            .map_or_else(
                || {
                    id.split('#')
                        .nth(1)
                        .filter(|name| !name.is_empty())
                        .map_or_else(
                            || "Disconnected display".into(),
                            |name| name.to_ascii_uppercase(),
                        )
                },
                |display| display.name.clone(),
            )
    }

    fn arrangement(
        &self,
        editor: &Editor,
        content_width: f32,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        let rectangles = editor.draft.rectangles();
        let width = content_width - 2. * PAGE_PADDING;
        let height = 254.;
        let frame = LayoutFrame::fit(rectangles.values().copied(), width, height);
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let canvas_bounds = Rc::clone(&bounds);
        let surface = div()
            .id("arrangement")
            .relative()
            .w_full()
            .h(px(height))
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.inset)
            .child(
                canvas(move |area, _, _| canvas_bounds.set(area), |_, (), _, _| {})
                    .absolute()
                    .size_full(),
            )
            .on_drag_move(
                cx.listener(move |panel, event: &DragMoveEvent<DisplayDrag>, _, cx| {
                    if let Some(editor) = panel.editor.as_mut() {
                        let candidate = editor.drop_position(
                            event.drag(cx),
                            event.event.position,
                            event.bounds,
                            frame,
                        );
                        if editor.drop_target != candidate {
                            editor.drop_target = candidate;
                            cx.notify();
                        }
                    }
                }),
            )
            .on_drop(cx.listener(move |panel, drag: &DisplayDrag, window, cx| {
                if let Some(editor) = panel.editor.as_mut()
                    && !panel.busy
                {
                    editor.drop_target = None;
                    if let Some(rect) =
                        editor.drop_position(drag, window.mouse_position(), bounds.get(), frame)
                    {
                        if editor.draft.layout.contains_key(&drag.id) {
                            editor.draft.position(&drag.id, rect);
                            editor.select(&drag.id);
                        } else {
                            editor.enable(&drag.id, Some(rect));
                        }
                    }
                    cx.notify();
                }
            }))
            .children(rectangles.iter().map(|(&id, &rect)| {
                let name = self.display_name(id);
                let selected = editor.draft.selected.as_deref() == Some(id);
                let main = editor.draft.layout[id]
                    .mode
                    .is_some_and(DesktopMode::is_primary);
                let target = id.to_owned();
                let connected = self.displays.iter().any(|display| display.id == id);
                let area = frame.project(rect);
                let w = area.size.width;
                let h = area.size.height;
                div()
                    .id((ElementId::from(id.to_owned()), "tile"))
                    .absolute()
                    .left(area.origin.x)
                    .top(area.origin.y)
                    .w(w)
                    .h(h)
                    .border_1()
                    .border_color(if selected {
                        theme.accent
                    } else {
                        theme.track.alpha(0.5)
                    })
                    .rounded(px(4.))
                    .bg(if selected {
                        theme.selection
                    } else {
                        theme.surface
                    })
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .px_1()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    )
                    .when(main, |el| el.child(theme.muted().child("Main display")))
                    .when(!connected && h > px(38.), |el| {
                        el.child(theme.muted().child("Disconnected"))
                    })
                    .when(!self.busy, |el| {
                        el.tab_index(0)
                            .cursor_move()
                            .focus_visible(move |el| el.border_color(theme.text))
                            .on_click(cx.listener(move |panel, _, _, cx| {
                                if let Some(editor) = panel.editor.as_mut() {
                                    editor.select(&target);
                                    cx.notify();
                                }
                            }))
                            .on_drag(DisplayDrag::new(id), drag_ghost(name, theme))
                    })
            }))
            .when_some(
                editor.drop_target.filter(|_| cx.has_active_drag()),
                |el, rect| {
                    let area = frame.project(rect);
                    el.child(
                        div()
                            .absolute()
                            .left(area.origin.x)
                            .top(area.origin.y)
                            .w(area.size.width)
                            .h(area.size.height)
                            .rounded(px(4.))
                            .border_2()
                            .border_color(theme.accent),
                    )
                },
            );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading("Arrangement"))
            .child(
                theme
                    .muted()
                    .child("Drag displays to arrange them. Edges snap together."),
            )
            .child(surface)
            .children(
                editor
                    .draft
                    .layout
                    .keys()
                    .filter(|id| {
                        rectangles.get(id.as_str()).is_none_or(|rect| {
                            rectangles.values().filter(|other| *other == rect).count() > 1
                        })
                    })
                    .map(|id| {
                        let target = id.clone();
                        theme.button(
                            (ElementId::from(id.clone()), "unplaced"),
                            &self.display_name(id),
                            !self.busy,
                            cx.listener(move |panel, _, _, cx| {
                                if let Some(editor) = panel.editor.as_mut() {
                                    editor.select(&target);
                                    cx.notify();
                                }
                            }),
                        )
                    }),
            )
    }

    fn disabled_displays(&self, editor: &Editor, theme: Theme, cx: &Context<Self>) -> Div {
        let mut ids: BTreeSet<_> = editor.draft.disabled.keys().map(String::as_str).collect();
        ids.extend(
            self.displays
                .iter()
                .filter(|display| !editor.draft.layout.contains_key(&display.id))
                .map(|display| display.id.as_str()),
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!ids.is_empty(), |el| el.child(heading("Disabled displays")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(ids.into_iter().map(|id| {
                        let target = id.to_owned();
                        let name = self.display_name(id);
                        let can_enable = editor
                            .draft
                            .disabled
                            .get(id)
                            .is_some_and(|settings| settings.mode.is_some())
                            && self.displays.iter().any(|display| display.id == id);
                        theme
                            .card()
                            .p_2()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id((ElementId::from(id.to_owned()), "disabled-tile"))
                                    .min_w_0()
                                    .truncate()
                                    .child(name.clone())
                                    .when(can_enable && !self.busy, |el| {
                                        el.cursor_move()
                                            .on_drag(DisplayDrag::new(id), drag_ghost(name, theme))
                                    }),
                            )
                            .child(theme.button(
                                (ElementId::from(id.to_owned()), "enable"),
                                "Enable",
                                can_enable && !self.busy,
                                cx.listener(move |panel, _, _, cx| {
                                    if let Some(editor) = panel.editor.as_mut() {
                                        editor.enable(&target, None);
                                        cx.notify();
                                    }
                                }),
                            ))
                    })),
            )
    }

    fn display_settings(
        &self,
        editor: &Editor,
        id: &str,
        theme: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let Some(settings) = editor.draft.layout.get(id) else {
            return div();
        };
        let primary = settings.mode.is_some_and(DesktopMode::is_primary);
        let main_id = id.to_owned();
        let disable_id = id.to_owned();
        let (orientation, resolution, refresh) = mode_options(editor, id, *settings);
        let mut scales = self
            .displays
            .iter()
            .find(|display| display.id == id)
            .map_or(SCALE_PERCENTAGES.as_slice(), |display| {
                if display.settings.resolution() == settings.resolution() {
                    display.scale_options()
                } else {
                    // Windows can report a different range once the new mode is active.
                    &SCALE_PERCENTAGES
                }
            })
            .to_vec();
        scales.extend(settings.scale_percent);
        scales.sort_unstable();
        scales.dedup();
        let scaling = std::iter::once(("Leave unchanged".into(), Change::Scale(None)))
            .chain(
                scales
                    .into_iter()
                    .map(|percent| (format!("{percent}%"), Change::Scale(Some(percent)))),
            )
            .collect();
        let mut section = theme.card().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_2()
                .child(heading(&self.display_name(id)))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(theme.button(
                            "primary",
                            if primary { "Main display" } else { "Make main" },
                            !primary && !self.busy && settings.mode.is_some(),
                            cx.listener(move |panel, _, _, cx| {
                                if let Some(editor) = panel.editor.as_mut() {
                                    editor.draft.make_primary(&main_id);
                                    editor.replace_main = false;
                                    panel.status.clear();
                                    cx.notify();
                                }
                            }),
                        ))
                        .child(theme.button(
                            "disable",
                            "Disable",
                            editor.draft.layout.len() > 1 && !self.busy,
                            cx.listener(move |panel, _, _, cx| {
                                if let Some(editor) = panel.editor.as_mut() {
                                    if editor.draft.primary() == Some(disable_id.as_str())
                                        && !editor.draft.layout.iter().any(|(other, mode)| {
                                            other != &disable_id
                                                && mode.mode.is_some_and(DesktopMode::is_primary)
                                        })
                                    {
                                        editor.replace_main = true;
                                    } else {
                                        match editor.disable(&disable_id) {
                                            Ok(()) => panel.status.clear(),
                                            Err(error) => panel.report_error(error),
                                        }
                                    }
                                    cx.notify();
                                }
                            }),
                        )),
                ),
        );
        if editor.replace_main {
            section = section
                .child(
                    theme
                        .muted()
                        .child("Choose a new main display to disable this one."),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(
                            editor
                                .draft
                                .layout
                                .iter()
                                .filter(|(other, mode)| other.as_str() != id && mode.mode.is_some())
                                .map(|(other, _)| {
                                    let replacement = other.clone();
                                    let disabled = id.to_owned();
                                    theme.button(
                                        (ElementId::from(other.clone()), "replacement"),
                                        &self.display_name(other),
                                        !self.busy,
                                        cx.listener(move |panel, _, _, cx| {
                                            if let Some(editor) = panel.editor.as_mut() {
                                                editor.draft.make_primary(&replacement);
                                                if let Err(error) = editor.disable(&disabled) {
                                                    panel.report_error(error);
                                                } else {
                                                    panel.status.clear();
                                                }
                                                cx.notify();
                                            }
                                        }),
                                    )
                                }),
                        )
                        .child(theme.button(
                            "cancel-main-replacement",
                            "Cancel",
                            !self.busy,
                            cx.listener(|panel, _, _, cx| {
                                if let Some(editor) = panel.editor.as_mut() {
                                    editor.replace_main = false;
                                    cx.notify();
                                }
                            }),
                        )),
                );
        }
        let controls = [
            (
                "\u{e7ad}",
                "Orientation",
                settings
                    .orientation
                    .map_or("Windows default", Orientation::label)
                    .into(),
                orientation,
            ),
            (
                "\u{e7f4}",
                "Resolution",
                settings
                    .resolution()
                    .map_or("Windows default".into(), |(w, h)| format!("{w} × {h}")),
                resolution,
            ),
            (
                "\u{e8a3}",
                "Scale",
                settings
                    .scale_percent
                    .map_or("Leave unchanged".into(), |percent| format!("{percent}%")),
                scaling,
            ),
            (
                "\u{e823}",
                "Refresh rate",
                settings
                    .refresh_rate
                    .map_or("Windows default".into(), rate_label),
                refresh,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(section)
            .children(controls.into_iter().map(|(glyph, label, value, options)| {
                let target = id.to_owned();
                let control = Dropdown {
                    label,
                    value,
                    options,
                    width: 180.,
                    enabled: !self.busy,
                }
                .render(self, theme, window, cx, move |panel, change, _| {
                    if let Some(editor) = panel.editor.as_mut() {
                        editor.change(&target, change);
                    }
                });
                theme.control_card(
                    theme
                        .control_row(icon(glyph, 20.), label, None)
                        .child(control),
                )
            }))
    }
}

type Options = Vec<(String, Change)>;

fn mode_options(
    editor: &Editor,
    id: &str,
    settings: DisplaySettings,
) -> (Options, Options, Options) {
    let modes = editor.modes.get(id).map(Vec::as_slice).unwrap_or_default();
    let orientation = Orientation::ALL
        .into_iter()
        .map(|value| (value.label().into(), Change::Orientation(value)))
        .collect();
    let mut dimensions: Vec<_> = modes.iter().map(|mode| (mode.width, mode.height)).collect();
    if let Some(mode) = settings.mode {
        dimensions.push((mode.width, mode.height));
    }
    dimensions.sort_unstable_by(|a, b| b.cmp(a));
    dimensions.dedup();
    let resolution = dimensions
        .into_iter()
        .map(|(w, h)| {
            let shown = if settings.orientation.is_some_and(Orientation::swaps_axes) {
                (h, w)
            } else {
                (w, h)
            };
            (
                format!("{} × {}", shown.0, shown.1),
                Change::Resolution(w, h),
            )
        })
        .collect();

    let mut candidates: Vec<_> = modes
        .iter()
        .filter(|choice| {
            settings
                .mode
                .is_some_and(|mode| (choice.width, choice.height) == (mode.width, mode.height))
        })
        .map(|choice| (choice.rate, choice.nominal))
        .collect();
    if let Some(rate) = settings.refresh_rate {
        candidates.push((rate, settings.nominal_refresh_rate));
    }
    candidates.sort_by(|a, b| b.0.hz().total_cmp(&a.0.hz()).then_with(|| a.1.cmp(&b.1)));
    let mut shown = BTreeSet::new();
    let mut refresh = vec![("Windows default".into(), Change::Refresh(None))];
    for (rate, nominal) in &candidates {
        if *nominal
            && candidates
                .iter()
                .any(|(precise, is_nominal)| !is_nominal && precise.hz().round() == rate.hz())
        {
            continue;
        }
        let label = rate_label(*rate);
        if shown.insert(label.clone()) {
            refresh.push((label, Change::Refresh(Some((*rate, *nominal)))));
        }
    }
    (orientation, resolution, refresh)
}

fn rate_label(rate: RefreshRate) -> String {
    if rate.hz().fract() == 0. {
        format!("{:.0} Hz", rate.hz())
    } else {
        format!("{:.3} Hz", rate.hz())
    }
}

#[derive(Clone, Copy)]
struct LayoutFrame {
    scale: f32,
    origin_x: f32,
    origin_y: f32,
}

impl LayoutFrame {
    fn fit(rects: impl Iterator<Item = Rect>, width: f32, height: f32) -> Self {
        let (left, top, right, bottom) = rects.fold((0, 0, 0, 0), |(l, t, r, b), rect| {
            (
                l.min(rect.x),
                t.min(rect.y),
                r.max(rect.right()),
                b.max(rect.bottom()),
            )
        });
        let w = (right - left).max(1) as f32;
        let h = (bottom - top).max(1) as f32;
        let scale = ((width - 90.) / w).min((height - 76.) / h).min(0.105);
        Self {
            scale,
            origin_x: (width - w * scale) / 2. - left as f32 * scale,
            origin_y: (height - h * scale) / 2. - top as f32 * scale,
        }
    }

    fn project(self, rect: Rect) -> Bounds<Pixels> {
        Bounds {
            origin: point(
                px(self.origin_x + rect.x as f32 * self.scale),
                px(self.origin_y + rect.y as f32 * self.scale),
            ),
            size: size(
                px(rect.width as f32 * self.scale),
                px(rect.height as f32 * self.scale),
            ),
        }
    }
}

struct DisplayDrag {
    id: String,
    offset: Cell<Point<Pixels>>,
}

impl DisplayDrag {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            offset: Cell::default(),
        }
    }
}

fn drag_ghost(
    name: String,
    theme: Theme,
) -> impl Fn(&DisplayDrag, Point<Pixels>, &mut Window, &mut App) -> gpui::Entity<DragLabel> {
    move |drag, offset, _, cx| {
        drag.offset.set(offset);
        cx.new(|_| DragLabel {
            name: name.clone(),
            theme,
        })
    }
}

struct DragLabel {
    name: String,
    theme: Theme,
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded(px(4.))
            .px_2()
            .py_1()
            .bg(self.theme.accent)
            .font_family(BODY_FONT)
            .text_size(px(14.))
            .text_color(self.theme.on_accent)
            .child(self.name.clone())
    }
}
