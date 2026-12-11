use anyhow::{Context as _, Result, ensure};
use gpui::{
    Context, Div, FocusHandle, FontWeight, KeyDownEvent, Role, Window, div, prelude::*, px, rgba,
};

use crate::profiles::Profiles;
use crate::shortcuts::{Action, Chord, MAX_STEP, MIN_STEP, Recorder, ShortcutSettings};

use super::dropdown::Dropdown;
use super::theme::{ButtonStyle, Theme, icon, page, section_title};
use super::{Page, Panel, native_window};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ShortcutTarget {
    Global(Action),
    Profile,
}

pub(super) struct ShortcutCapture {
    target: ShortcutTarget,
    token: u64,
    recorder: Recorder,
    original: Option<Chord>,
    draft: Option<Chord>,
    modifier_preview: Option<Chord>,
    error: Option<String>,
    return_focus: Option<FocusHandle>,
    input: FocusHandle,
    reset: FocusHandle,
    clear: FocusHandle,
    save: FocusHandle,
    cancel: FocusHandle,
}

impl ShortcutTarget {
    fn default_chord(&self) -> Option<Chord> {
        match self {
            Self::Global(action) => ShortcutSettings::default().chord(action),
            Self::Profile => None,
        }
    }
}

impl Panel {
    pub(super) fn sync_shortcuts(&mut self) {
        if let Some(hotkeys) = &mut self.hotkeys {
            let defaults = ShortcutSettings::default();
            let settings = self
                .profiles
                .as_ref()
                .map_or(&defaults, |profiles| &profiles.shortcuts);
            self.shortcut_registration_errors = hotkeys.sync(settings);
        }
    }

    pub(super) fn shortcut_step(&self) -> i32 {
        self.profiles.as_ref().map_or_else(
            || ShortcutSettings::default().step(),
            |profiles| profiles.shortcuts.step(),
        )
    }

    fn start_shortcut_capture(
        &mut self,
        target: &ShortcutTarget,
        chord: Option<Chord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_capture.is_none()
            && !self.busy
            && !self.switching
            && self.hotkeys.is_some()
        {
            self.shortcut_edit_error = None;
            self.dismiss_dropdown(window, cx);
            self.shortcut_capture_token = self.shortcut_capture_token.wrapping_add(1);
            let token = self.shortcut_capture_token;
            let result = native_window(window).and_then(|hwnd| Recorder::new(hwnd, token));
            match result {
                Ok(recorder) => {
                    let return_focus = window.focused(cx);
                    let input = cx.focus_handle();
                    input.focus(window, cx);
                    self.shortcut_capture = Some(ShortcutCapture {
                        target: target.clone(),
                        token,
                        recorder,
                        original: chord,
                        draft: chord,
                        modifier_preview: None,
                        error: None,
                        return_focus,
                        input,
                        reset: cx.focus_handle(),
                        clear: cx.focus_handle(),
                        save: cx.focus_handle(),
                        cancel: cx.focus_handle(),
                    });
                }
                Err(error) => {
                    self.shortcut_edit_error = Some((target.clone(), format!("{error:#}")))
                }
            }
        }
        cx.notify();
    }

    pub(super) fn preview_shortcut(
        &mut self,
        token: u64,
        chord: Option<Chord>,
        cx: &mut Context<Self>,
    ) {
        if let Some(capture) = &mut self.shortcut_capture
            && capture.token == token
        {
            capture.modifier_preview = chord.filter(|chord| chord.is_modifier_only());
            if let Some(chord) = chord.filter(|chord| !chord.is_modifier_only()) {
                capture.draft = Some(chord);
                capture.error = None;
            }
            cx.notify();
        }
    }

    pub(super) fn pause_shortcut_capture(&mut self, cx: &mut Context<Self>) {
        if let Some(capture) = &mut self.shortcut_capture {
            capture.recorder.reset_pressed();
            if capture.modifier_preview.take().is_some() {
                cx.notify();
            }
        }
    }

    pub(super) fn is_recording_shortcut(&self) -> bool {
        self.shortcut_capture
            .as_ref()
            .is_some_and(|capture| capture.recorder.is_foreground())
    }

    pub(super) fn cancel_shortcut_capture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(capture) = self.shortcut_capture.take() else {
            return false;
        };
        if let Some(focus) = capture.return_focus {
            focus.focus(window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn move_shortcut_focus(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .shortcut_capture
            .as_mut()
            .and_then(|capture| capture.modifier_preview.take())
            .is_some()
        {
            cx.notify();
        }
        let Some(capture) = &self.shortcut_capture else {
            return false;
        };
        let mut controls = vec![&capture.input, &capture.reset];
        if capture.draft.is_some() {
            controls.push(&capture.clear);
        }
        if self.can_save_shortcut(capture) {
            controls.push(&capture.save);
        }
        controls.push(&capture.cancel);
        if reverse {
            controls.reverse();
        }
        let next = controls
            .iter()
            .position(|focus| focus.is_focused(window))
            .map_or(0, |index| (index + 1) % controls.len());
        controls[next].focus(window, cx);
        cx.stop_propagation();
        true
    }

    fn shortcut_error(&self, target: &ShortcutTarget, chord: Chord) -> Option<String> {
        let action = match target {
            ShortcutTarget::Global(action) => action.clone(),
            ShortcutTarget::Profile => self.editor.as_ref()?.shortcut_action(),
        };
        let defaults = ShortcutSettings::default();
        let settings = self
            .profiles
            .as_ref()
            .map_or(&defaults, |profiles| &profiles.shortcuts);
        settings
            .validate_binding(&action, chord)
            .err()
            .map(|error| error.to_string())
    }

    fn can_save_shortcut(&self, capture: &ShortcutCapture) -> bool {
        !self.busy
            && !self.switching
            && capture.modifier_preview.is_none()
            && capture
                .draft
                .is_none_or(|chord| self.shortcut_error(&capture.target, chord).is_none())
    }

    fn accept_shortcut(
        &mut self,
        chord: Option<Chord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(capture) = &self.shortcut_capture else {
            return;
        };
        if capture.original == chord {
            self.cancel_shortcut_capture(window, cx);
            return;
        }
        let result = match capture.target.clone() {
            ShortcutTarget::Global(action) => self.save_shortcut(&action, chord),
            ShortcutTarget::Profile => self.stage_profile_shortcut(chord),
        };
        match result {
            Ok(()) => {
                self.cancel_shortcut_capture(window, cx);
            }
            Err(error) => {
                if let Some(capture) = &mut self.shortcut_capture {
                    capture.error = Some(format!("{error:#}"));
                    capture.input.focus(window, cx);
                }
                cx.notify();
            }
        }
    }

    fn save_captured_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(capture) = &self.shortcut_capture
            && self.can_save_shortcut(capture)
        {
            self.accept_shortcut(capture.draft, window, cx);
        }
    }

    fn save_shortcut(&mut self, action: &Action, chord: Option<Chord>) -> Result<()> {
        ensure!(
            !self.busy && !self.switching,
            "Wait for the current display operation, then try again."
        );
        let mut profiles = Profiles::load()?;
        profiles.shortcuts.set(action, chord)?;
        if let Some(chord) = chord {
            self.save_with_shortcut(&profiles, action, chord)?;
        } else {
            profiles.save()?;
        }
        self.profiles = Some(profiles);
        self.sync_shortcuts();
        Ok(())
    }

    pub(super) fn save_with_shortcut(
        &mut self,
        profiles: &Profiles,
        action: &Action,
        chord: Chord,
    ) -> Result<()> {
        let hotkeys = self
            .hotkeys
            .as_mut()
            .context("Global shortcuts are unavailable.")?;
        let added = hotkeys.action(chord).is_none();
        hotkeys.register(action, chord)?;
        let result = profiles.save();
        if result.is_err() && added {
            hotkeys.remove(chord);
        }
        result
    }

    fn save_brightness_step(&mut self, step: i32) -> Result<()> {
        let mut profiles = Profiles::load()?;
        profiles.shortcuts.brightness_step = step;
        profiles.save()?;
        self.profiles = Some(profiles);
        self.sync_shortcuts();
        Ok(())
    }

    pub(super) fn shortcut_dialog(&self, theme: Theme, cx: &Context<Self>) -> Option<Div> {
        let capture = self.shortcut_capture.as_ref()?;
        let draft = capture.modifier_preview.or(capture.draft);
        let default = capture.target.default_chord();
        let can_save = self.can_save_shortcut(capture);
        let invalid = draft
            .filter(|chord| !chord.is_modifier_only())
            .and_then(|chord| self.shortcut_error(&capture.target, chord));
        let error = capture
            .error
            .as_ref()
            .filter(|_| capture.modifier_preview.is_none())
            .or(invalid.as_ref());
        let warning = draft.is_some_and(Chord::has_altgr_conflict);
        let action = |id, glyph, label, focus: &FocusHandle, chord| {
            theme
                .styled_button(
                    id,
                    ButtonStyle::Subtle,
                    !self.busy && !self.switching,
                    cx.listener(move |panel, _, window, cx| {
                        panel.accept_shortcut(chord, window, cx)
                    }),
                )
                .track_focus(focus)
                .gap_1()
                .text_size(px(12.))
                .child(icon(glyph, 12.))
                .child(label)
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(rgba(0x00000052))
                .occlude()
                .child(
                    div()
                        .id("shortcut-dialog")
                        .role(Role::Dialog)
                        .aria_label("Activation shortcut")
                        .w_full()
                        .max_w(px(548.))
                        .max_h_full()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.stroke)
                        .bg(theme.flyout)
                        .shadow_lg()
                        .on_key_down(cx.listener(move |panel, event: &KeyDownEvent, window, cx| {
                            if event.is_held || !panel.shortcut_capture.as_ref()
                                .is_some_and(|capture| capture.input.is_focused(window))
                            {
                                return;
                            }
                            match event.keystroke.key.as_str() {
                                "enter" => panel.save_captured_shortcut(window, cx),
                                "space" => {
                                    if let Some(capture) = &mut panel.shortcut_capture {
                                        capture.draft = Some(Chord::space());
                                        capture.modifier_preview = None;
                                        capture.error = None;
                                        cx.notify();
                                    }
                                }
                                _ => return,
                            }
                            cx.stop_propagation();
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .p_6()
                                .child(div().text_size(px(20.)).line_height(px(28.)).font_weight(FontWeight::SEMIBOLD).child("Activation shortcut"))
                                .child(div().mt_3().child("A shortcut must start with Windows, Ctrl, Alt, or Shift."))
                                .child(
                                    div()
                                        .id("shortcut-recording-area")
                                        .track_focus(&capture.input)
                                        .role(Role::Group)
                                        .aria_label("Press a key combination to change this shortcut")
                                        .mt_6()
                                        .min_h(px(88.))
                                        .px_2()
                                        .py_2()
                                        .rounded(px(8.))
                                        .bg(theme.inset)
                                        .border_1()
                                        .border_color(theme.inset)
                                        .focus_visible(move |el| el.border_color(theme.accent))
                                        .flex()
                                        .flex_wrap()
                                        .justify_center()
                                        .items_center()
                                        .gap_2()
                                        .when_some(draft, |el, chord| el.children(
                                            chord.key_labels().map(|label| {
                                                shortcut_keycap(label, theme, invalid.is_some(), true)
                                            }),
                                        ))
                                        .when(draft.is_none(), |el| el.child(
                                            theme.muted().text_center().child("Press a key combination to change this shortcut"),
                                        )),
                                )
                                .child(
                                    div().mt_1().flex().justify_center().gap_2()
                                        .child(action("reset-shortcut", "\u{e777}", "Reset", &capture.reset, default))
                                        .when(draft.is_some(), |el| el.child(
                                            action("clear-shortcut", "\u{e894}", "Clear", &capture.clear, None),
                                        )),
                                )
                                .child(
                                    div().min_h(px(52.)).pt_3().when_some(
                                        error.map(|message| (message.as_str(), true)).or_else(|| {
                                            warning.then_some(("Ctrl+Alt can interfere with AltGr on some keyboard layouts.", false))
                                        }),
                                        |el, (message, failed)| el.child(
                                            div().id("shortcut-feedback")
                                                .role(Role::Status)
                                                .flex().items_center().gap_2()
                                                .rounded(px(4.)).px_2().py_1()
                                                .bg(if failed { theme.error.alpha(0.14) } else { theme.info })
                                                .child(icon(if failed { "\u{ea39}" } else { "\u{e7ba}" }, 16.))
                                                .child(message.to_owned()),
                                        ),
                                    ),
                                ),
                        )
                        .child(
                            div().flex().gap_2().p_6().border_t_1()
                                .border_color(theme.stroke)
                                .bg(theme.dialog_footer)
                                .child(theme.styled_button(
                                    "save-shortcut", ButtonStyle::Accent, can_save,
                                    cx.listener(|panel, _, window, cx| panel.save_captured_shortcut(window, cx)),
                                ).track_focus(&capture.save).flex_1().child("Save"))
                                .child(theme.button(
                                    "cancel-shortcut", "Cancel", true,
                                    cx.listener(|panel, _, window, cx| {
                                        panel.cancel_shortcut_capture(window, cx);
                                    }),
                                ).track_focus(&capture.cancel).flex_1()),
                        ),
                ),
        )
    }

    pub(super) fn shortcuts_page(&self, theme: Theme, window: &Window, cx: &Context<Self>) -> Div {
        let defaults = ShortcutSettings::default();
        let settings = self
            .profiles
            .as_ref()
            .map_or(&defaults, |profiles| &profiles.shortcuts);
        page("Shortcuts")
            .when_some(self.shortcut_service_error.as_ref(), |el, error| {
                el.child(theme.muted().text_color(theme.error).child(error.clone()))
            })
            .child(section_title("Brightness").mb_2())
            .children([Action::Decrease, Action::Increase].map(|action| {
                let chord = settings.chord(&action);
                self.shortcut_row(ShortcutTarget::Global(action), chord, theme, cx)
            }))
            .child(
                theme.control_card(
                    theme
                        .control_row(
                            icon("\u{e9e9}", 20.),
                            "Brightness step",
                            Some(
                                "Adjusts each supported active display from its current level."
                                    .into(),
                            ),
                        )
                        .child(
                            Dropdown {
                                label: "Brightness step",
                                value: format!("{}%", settings.step()),
                                options: (MIN_STEP..=MAX_STEP)
                                    .map(|step| (format!("{step}%"), step))
                                    .collect(),
                                width: 86.,
                                enabled: !self.busy
                                    && !self.switching
                                    && self.shortcut_capture.is_none(),
                            }
                            .render(
                                self,
                                theme,
                                window,
                                cx,
                                |panel, step, cx| {
                                    if !panel.busy
                                        && !panel.switching
                                        && step != panel.shortcut_step()
                                    {
                                        if let Err(error) = panel.save_brightness_step(step) {
                                            panel.report_error(error);
                                        }
                                        cx.notify();
                                    }
                                },
                            ),
                        ),
                ),
            )
            .child(section_title("Profiles").mt_6())
            .child(theme.muted().mb_2().child(
                "Direct shortcuts apply profiles immediately. The picker asks you to confirm.",
            ))
            .child(self.shortcut_row(
                ShortcutTarget::Global(Action::Picker),
                settings.chord(&Action::Picker),
                theme,
                cx,
            ))
            .when_some(self.profiles.as_ref(), |el, profiles| {
                let bindings = settings
                    .profiles
                    .iter()
                    .filter(|(name, _)| profiles.entries.contains_key(*name));
                el.when(bindings.clone().next().is_none(), |el| {
                    el.child(
                        theme
                            .muted()
                            .py_2()
                            .child("Set direct shortcuts in the profile editor."),
                    )
                })
                .when(
                    self.editor.is_some()
                        && bindings
                            .clone()
                            .any(|(name, _)| !self.is_editing_profile(name)),
                    |el| {
                        el.child(
                            theme
                                .muted()
                                .py_2()
                                .child("Save or cancel the open profile before editing another."),
                        )
                    },
                )
                .children(bindings.map(|(name, chord)| {
                    let action = Action::Profile(name.clone());
                    let name = name.clone();
                    let matching_editor = self.is_editing_profile(&name);
                    let enabled =
                        !self.busy && !self.switching && (self.editor.is_none() || matching_editor);
                    let label = format!("Edit profile {name}");
                    theme
                        .control_card(
                            theme
                                .control_row(
                                    icon("\u{e7f4}", 20.),
                                    name.clone(),
                                    Some(chord.to_string().into()),
                                )
                                .child(
                                    theme
                                        .button(
                                            format!("edit-profile-shortcut-{name}"),
                                            "Edit profile",
                                            enabled,
                                            cx.listener(move |panel, _, _, cx| {
                                                panel.navigate(Page::Home, cx);
                                                panel.home_scroll = Default::default();
                                                if !matching_editor {
                                                    panel.open_editor(Some(name.clone()), cx);
                                                }
                                            }),
                                        )
                                        .aria_label(label),
                                ),
                        )
                        .when_some(
                            self.shortcut_registration_errors.get(&action),
                            |el, error| {
                                el.child(
                                    theme
                                        .muted()
                                        .px_4()
                                        .pb_3()
                                        .text_color(theme.error)
                                        .child(error.clone()),
                                )
                            },
                        )
                }))
            })
    }

    pub(super) fn shortcut_row(
        &self,
        target: ShortcutTarget,
        chord: Option<Chord>,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        let (title, glyph, registration_error) = match &target {
            ShortcutTarget::Global(action) => (
                action.label(),
                if *action == Action::Picker {
                    "\u{e8fd}"
                } else {
                    "\u{e706}"
                },
                self.shortcut_registration_errors.get(action),
            ),
            ShortcutTarget::Profile => ("Shortcut to apply", "\u{e7f4}", None),
        };
        let enabled = self.hotkeys.is_some() && !self.busy && !self.switching;
        let error = self
            .shortcut_edit_error
            .as_ref()
            .filter(|(current, _)| current == &target)
            .map(|(_, error)| error)
            .or(registration_error);
        let description = (target == ShortcutTarget::Profile)
            .then(|| "Optional. Applies this profile immediately.".into());
        let record = target.clone();
        theme
            .control_card(
                theme
                    .control_row(icon(glyph, 20.), title, description)
                    .child(
                        theme
                            .styled_button(
                                format!("assign-{title}"),
                                if chord.is_some() {
                                    ButtonStyle::Subtle
                                } else {
                                    ButtonStyle::Standard
                                },
                                enabled,
                                cx.listener(move |panel, _, window, cx| {
                                    panel.start_shortcut_capture(&record, chord, window, cx);
                                }),
                            )
                            .aria_label(chord.map_or_else(
                                || format!("Assign shortcut for {title}"),
                                |chord| format!("Change shortcut for {title}, {chord}"),
                            ))
                            .when_some(chord, |el, chord| {
                                el.px_1()
                                    .gap_1()
                                    .children(chord.key_labels().map(|label| {
                                        shortcut_keycap(
                                            label,
                                            theme,
                                            registration_error.is_some(),
                                            false,
                                        )
                                    }))
                                    .child(div().px_1().child(icon("\u{e70f}", 12.)))
                            })
                            .when(chord.is_none(), |el| {
                                el.child(icon("\u{e710}", 12.)).child("Assign shortcut")
                            }),
                    ),
            )
            .when_some(error, |el, error| {
                el.child(
                    theme
                        .muted()
                        .px_4()
                        .pb_3()
                        .text_color(theme.error)
                        .child(error.clone()),
                )
            })
    }
}

fn shortcut_keycap(label: String, theme: Theme, invalid: bool, large: bool) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(if large { 50. } else { 26. }))
        .min_w(px(if large { 50. } else { 28. }))
        .px(px(if large { 18. } else { 6. }))
        .rounded(px(if large { 8. } else { 4. }))
        .border_1()
        .border_color(if invalid { theme.error } else { theme.accent })
        .bg(if invalid {
            theme.error.alpha(0.14)
        } else {
            theme.accent
        })
        .text_color(if invalid {
            theme.error
        } else {
            theme.on_accent
        })
        .text_size(px(if large { 16. } else { 12. }))
        .font_weight(FontWeight::SEMIBOLD)
        .child(match label.as_str() {
            "Win" => icon("\u{e782}", if large { 19. } else { 12. }),
            "Shift" => div()
                .text_size(px(if large { 24. } else { 16. }))
                .child("⇧"),
            _ => div().child(label),
        })
}
