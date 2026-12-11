use std::fs::{self, File};
use std::io::BufReader;
use std::sync::LazyLock;

use anyhow::{Context, Result};
use gpui::{
    App, ClickEvent, Div, ElementId, Font, FontFallbacks, FontWeight, Rgba, Role, SharedString,
    Stateful, Toggled, Window, WindowAppearance, WindowBackgroundAppearance, div, font, prelude::*,
    px, relative, rgb, rgba,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DwmGetWindowAttribute,
};

pub(crate) const BODY_FONT: &str = "Segoe UI Variable Text";
pub(crate) const WINDOW_BACKDROP: WindowBackgroundAppearance =
    WindowBackgroundAppearance::MicaBackdrop;

static ICON_FONT: LazyLock<Font> = LazyLock::new(|| Font {
    fallbacks: Some(FontFallbacks::from_fonts(vec!["Segoe MDL2 Assets".into()])),
    ..font("Segoe Fluent Icons")
});

thread_local! {
    static UI_SETTINGS: Option<UISettings> = UISettings::new().ok();
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ThemeChoice {
    Light,
    Dark,
    #[default]
    System,
}

impl ThemeChoice {
    pub(super) const ALL: [Self; 3] = [Self::Light, Self::Dark, Self::System];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::System => "Use system setting",
        }
    }

    pub(super) fn load() -> Self {
        crate::data_dir()
            .ok()
            .and_then(|dir| File::open(dir.join("theme.json")).ok())
            .and_then(|file| serde_json::from_reader(BufReader::new(file)).ok())
            .unwrap_or_default()
    }

    pub(super) fn save(self) -> Result<()> {
        let dir = crate::data_dir()?;
        let result = || -> Result<()> {
            fs::create_dir_all(&dir)?;
            let mut file = NamedTempFile::new_in(&dir)?;
            serde_json::to_writer(file.as_file_mut(), &self)?;
            file.as_file().sync_all()?;
            file.persist(dir.join("theme.json"))?;
            Ok(())
        };
        result().context("Could not save the theme preference")
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub backdrop: Rgba,
    pub(super) content_layer: Rgba,
    pub(super) flyout: Rgba,
    pub(super) dialog_footer: Rgba,
    pub(super) nav_selected: Rgba,
    pub text: Rgba,
    pub secondary: Rgba,
    pub stroke: Rgba,
    pub surface: Rgba,
    pub inset: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    pub selection: Rgba,
    pub track: Rgba,
    pub thumb: Rgba,
    pub info: Rgba,
    pub error: Rgba,
    control: Rgba,
    pub(super) hover: Rgba,
    pub(super) pressed: Rgba,
    disabled: Rgba,
}

#[derive(Clone, Copy)]
pub(crate) enum ButtonStyle {
    Standard,
    Accent,
    Subtle,
}

impl Theme {
    pub(crate) fn for_window(window: &Window, choice: ThemeChoice) -> Self {
        let system_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let dark = match choice {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => system_dark,
        };
        // DWM uses the Windows app theme for Mica.
        let backdrop = if dark == system_dark && has_mica_backdrop(window) {
            rgba(0)
        } else if dark {
            rgb(0x202020)
        } else {
            rgb(0xf3f3f3)
        };
        let accent = UI_SETTINGS.with(|settings| {
            let which = if dark {
                UIColorType::AccentLight2
            } else {
                UIColorType::AccentDark1
            };
            settings
                .as_ref()
                .and_then(|settings| settings.GetColorValue(which).ok())
                .map(|color| rgb(u32::from_be_bytes([0, color.R, color.G, color.B])))
        });
        if dark {
            let accent = accent.unwrap_or_else(|| rgb(0x60cdff));
            Self {
                backdrop,
                content_layer: rgba(0xffffff08),
                flyout: rgb(0x2c2c2c),
                dialog_footer: rgb(0x202020),
                nav_selected: rgba(0xffffff12),
                text: rgb(0xffffff),
                secondary: rgb(0xc8c8c8),
                stroke: rgba(0xffffff16),
                surface: rgba(0xffffff0e),
                inset: rgb(0x262626),
                accent,
                on_accent: rgb(0x111111),
                selection: accent.alpha(0.18),
                track: rgb(0x999999),
                thumb: rgb(0x454545),
                info: rgb(0x263740),
                error: rgb(0xffb4aa),
                control: rgba(0xffffff12),
                hover: rgba(0xffffff20),
                pressed: rgba(0xffffff09),
                disabled: rgba(0xffffff60),
            }
        } else {
            let accent = accent.unwrap_or_else(|| rgb(0x005fb8));
            Self {
                backdrop,
                content_layer: rgba(0xffffff52),
                flyout: rgb(0xf9f9f9),
                dialog_footer: rgb(0xf3f3f3),
                nav_selected: rgba(0x0000000b),
                text: rgb(0x1b1b1b),
                secondary: rgb(0x505050),
                stroke: rgba(0x00000018),
                surface: rgba(0xffffff8c),
                inset: rgb(0xebebeb),
                accent,
                on_accent: rgb(0xffffff),
                selection: accent.alpha(0.13),
                track: rgb(0x858585),
                thumb: rgb(0xffffff),
                info: rgb(0xeaf4fa),
                error: rgb(0xa4262c),
                control: rgba(0xffffffbd),
                hover: rgba(0xffffff70),
                pressed: rgba(0x0000000b),
                disabled: rgba(0x00000061),
            }
        }
    }

    pub(crate) fn card(self) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .rounded(px(4.))
            .border_1()
            .border_color(self.stroke)
            .bg(self.surface)
            .p(px(16.))
    }

    pub(super) fn control_row(
        self,
        leading: impl IntoElement,
        title: impl Into<SharedString>,
        description: Option<SharedString>,
    ) -> Div {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_5()
            .min_h(px(64.))
            .px_4()
            .py_2()
            .child(leading)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(div().truncate().child(title.into()))
                    .when_some(description, |el, description| {
                        el.child(self.muted().child(description))
                    }),
            )
    }

    pub(super) fn control_card(self, row: Div) -> Div {
        self.card().p_0().child(row)
    }

    pub(crate) fn muted(self) -> Div {
        div()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(self.secondary)
    }

    pub(crate) fn button(
        self,
        id: impl Into<ElementId>,
        label: &str,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        self.styled_button(id, ButtonStyle::Standard, enabled, on_click)
            .child(label.to_owned())
    }

    pub(crate) fn styled_button(
        self,
        id: impl Into<ElementId>,
        style: ButtonStyle,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let (fill, border, text, hover, pressed) = match style {
            ButtonStyle::Standard => (
                self.control,
                self.stroke,
                self.text,
                self.hover,
                self.pressed,
            ),
            ButtonStyle::Accent => (
                self.accent,
                self.accent,
                self.on_accent,
                self.accent.alpha(0.88),
                self.accent.alpha(0.73),
            ),
            ButtonStyle::Subtle => (rgba(0), rgba(0), self.text, self.hover, self.pressed),
        };
        div()
            .id(id)
            .role(Role::Button)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap_2()
            .h(px(32.))
            .px_3()
            .rounded(px(4.))
            .border_1()
            .border_color(border)
            .bg(fill)
            .text_size(px(14.))
            .text_color(text)
            .when(enabled, |el| {
                el.tab_index(0)
                    .hover(move |el| el.bg(hover))
                    .active(move |el| el.bg(pressed))
                    .focus_visible(move |el| el.border_color(self.text))
                    .on_click(on_click)
            })
            .when(!enabled, |el| {
                el.bg(self.control.alpha(0.35))
                    .border_color(self.stroke)
                    .text_color(self.disabled)
            })
    }

    pub(super) fn toggle_switch(
        self,
        id: &'static str,
        label: &'static str,
        on: Option<bool>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let checked = on == Some(true);
        self.styled_button(id, ButtonStyle::Subtle, on.is_some(), on_click)
            .px_1()
            .gap_3()
            .group("toggle-switch")
            .role(Role::Switch)
            .aria_label(label)
            .aria_toggled(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
            .child(
                div()
                    .w(px(40.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .px(px(3.))
                    .rounded_full()
                    .border_1()
                    .border_color(if checked { self.accent } else { self.track })
                    .when(checked, |el| el.justify_end().bg(self.accent))
                    .child(
                        div()
                            .id("switch-thumb")
                            .size(px(12.))
                            .rounded_full()
                            .bg(if checked {
                                self.on_accent
                            } else {
                                self.secondary
                            })
                            .group_hover("toggle-switch", |el| el.size(px(14.))),
                    ),
            )
            .child(div().w(px(21.)).child(if checked { "On" } else { "Off" }))
    }

    pub(super) fn combo_button(
        self,
        id: impl Into<ElementId>,
        label: &'static str,
        value: impl Into<SharedString>,
        open: bool,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let value = value.into();
        self.styled_button(id, ButtonStyle::Standard, enabled, on_click)
            .justify_between()
            .role(Role::ComboBox)
            .aria_label(label)
            .aria_value(value.clone())
            .aria_expanded(open)
            .child(div().min_w_0().truncate().child(value))
            .child(icon(if open { "\u{e70e}" } else { "\u{e70d}" }, 10.))
    }

    pub(super) fn combo_list(self, id: impl Into<ElementId>, label: &'static str) -> Stateful<Div> {
        div()
            .id(id)
            .role(Role::ListBox)
            .aria_label(label)
            .flex()
            .flex_col()
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(self.stroke)
            .bg(self.flyout)
    }

    pub(super) fn combo_option(
        self,
        id: impl Into<ElementId>,
        selected: bool,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        self.styled_button(id, ButtonStyle::Subtle, enabled, on_click)
            .relative()
            .justify_start()
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .when(selected, |el| {
                el.bg(self.nav_selected).child(self.selection_marker())
            })
    }

    pub(super) fn selection_marker(self) -> Div {
        div()
            .absolute()
            .left_0()
            .top_1_2()
            .mt(px(-8.))
            .w(px(3.))
            .h(px(16.))
            .rounded_full()
            .bg(self.accent)
    }

    pub(super) fn slider_track(self, level: u32, dragging: bool) -> Div {
        let position = relative(level as f32 / 100.);
        div()
            .relative()
            .flex()
            .items_center()
            .size_full()
            .child(
                div()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(self.track)
                    .child(div().w(position).h_full().rounded_full().bg(self.accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(position)
                    .ml(px(-10.))
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(self.stroke)
                    .bg(self.thumb)
                    .child(
                        div()
                            .id("slider-thumb")
                            .size(px(if dragging { 8. } else { 10. }))
                            .rounded_full()
                            .bg(self.accent)
                            .when(!dragging, |el| {
                                el.group_hover("slider", |el| el.size(px(14.)))
                            }),
                    ),
            )
    }
}

fn has_mica_backdrop(window: &Window) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return false;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    let mut backdrop = DWM_SYSTEMBACKDROP_TYPE::default();
    // SAFETY: The window is live and the destination matches the DWM attribute type.
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&mut backdrop as *mut DWM_SYSTEMBACKDROP_TYPE).cast(),
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
    };
    result.is_ok() && backdrop == DWMSBT_MAINWINDOW
}

pub(crate) fn icon(glyph: &'static str, size: f32) -> Div {
    div()
        .flex_shrink_0()
        .font(ICON_FONT.clone())
        .text_size(px(size))
        .line_height(px(size))
        .child(glyph)
}

pub(crate) fn page_title(title: &str) -> Div {
    div()
        .font_family("Segoe UI Variable Display")
        .text_size(px(28.))
        .line_height(px(36.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.to_owned())
}

pub(super) fn page(title: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(page_title(title).mb_4())
}

pub(super) fn section_title(title: &str) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.to_owned())
}
