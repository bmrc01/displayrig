use std::fs::{self, File};
use std::io::BufReader;
use std::sync::LazyLock;

use anyhow::{Context, Result};
use gpui::{
    App, ClickEvent, Div, ElementId, Font, FontFallbacks, FontWeight, Rgba, Stateful, Window,
    WindowAppearance, WindowBackgroundAppearance, div, font, prelude::*, px, rgb, rgba,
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
            Self::System => "System",
        }
    }

    pub(super) fn glyph(self) -> &'static str {
        match self {
            Self::Light => "\u{e706}",
            Self::Dark => "\u{e708}",
            Self::System => "\u{e7f4}",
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
            .rounded(px(8.))
            .border_1()
            .border_color(self.stroke)
            .bg(self.surface)
            .p(px(16.))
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
                el.bg(self.pressed)
                    .border_color(self.stroke)
                    .text_color(self.disabled)
            })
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
