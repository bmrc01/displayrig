use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Bounds, DispatchPhase, Div, HitboxBehavior, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollHandle, Stateful, canvas, div, fill, point, prelude::*, px, size,
};

use super::theme::Theme;

#[derive(Default)]
pub(crate) struct Scrollbar {
    scroll: ScrollHandle,
    drag_origin: Rc<Cell<Option<Pixels>>>,
}

impl Scrollbar {
    pub(super) fn handle(&self) -> &ScrollHandle {
        &self.scroll
    }

    pub(crate) fn wrap(&self, viewport: Stateful<Div>, theme: Theme) -> Div {
        self.wrap_viewport(viewport, theme, false)
    }

    pub(super) fn wrap_dropdown(&self, viewport: Stateful<Div>, theme: Theme) -> Div {
        self.wrap_viewport(viewport, theme, true)
    }

    fn wrap_viewport(&self, viewport: Stateful<Div>, theme: Theme, dropdown: bool) -> Div {
        let scroll = self.scroll.clone();
        let drag_origin = Rc::clone(&self.drag_origin);
        let vertical_inset = px(if dropdown { 12. } else { 4. });
        let bar = canvas(
            {
                let scroll = scroll.clone();
                move |track, window, _| {
                    // The viewport prepaints first, so its bounds and offset already reflect
                    // resizes, content changes, and GPUI's own scrolling.
                    let thumb = Thumb::new(
                        track,
                        scroll.bounds().size.height,
                        scroll.max_offset().y,
                        scroll.offset().y,
                    )?;
                    let hitbox =
                        window.insert_hitbox(track, HitboxBehavior::BlockMouseExceptScroll);
                    Some((thumb, hitbox))
                }
            },
            move |_, state, window, _| {
                let Some((thumb, hitbox)) = state else {
                    drag_origin.set(None);
                    return;
                };
                let hovered = hitbox.is_hovered(window);
                let expanded = hovered || drag_origin.get().is_some();
                let thumb_width = if expanded {
                    px(6.)
                } else if dropdown {
                    px(2.)
                } else {
                    px(3.)
                };
                let thumb_x = if dropdown {
                    hitbox.bounds.right() - thumb_width
                } else {
                    hitbox.center().x - thumb_width / 2.
                };
                let thumb_bounds =
                    Bounds::new(point(thumb_x, thumb.top), size(thumb_width, thumb.height));
                if expanded {
                    window.paint_quad(fill(hitbox.bounds, theme.hover).corner_radii(px(5.)));
                }
                window.paint_quad(fill(thumb_bounds, theme.track).corner_radii(thumb_width / 2.));

                let down_scroll = scroll.clone();
                let down_drag = Rc::clone(&drag_origin);
                let down_hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || event.button != MouseButton::Left
                        || !down_hitbox.is_hovered(window)
                    {
                        return;
                    }
                    let y = event.position.y;
                    if y >= thumb.top && y < thumb.top + thumb.height {
                        down_drag.set(Some(y - thumb.top));
                    } else {
                        let page = down_scroll.bounds().size.height;
                        let mut offset = down_scroll.offset();
                        offset.y += if y < thumb.top { page } else { -page };
                        offset.y = offset.y.clamp(-thumb.max_offset, px(0.));
                        down_scroll.set_offset(offset);
                    }
                    window.refresh();
                    cx.stop_propagation();
                });

                let move_drag = Rc::clone(&drag_origin);
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if let Some(grab) = move_drag.get() {
                        if event.pressed_button == Some(MouseButton::Left) {
                            let mut offset = scroll.offset();
                            offset.y = thumb.offset_for_top(event.position.y - grab);
                            scroll.set_offset(offset);
                            cx.stop_propagation();
                        } else {
                            move_drag.set(None);
                        }
                        window.refresh();
                    } else if hitbox.is_hovered(window) != hovered {
                        window.refresh();
                    }
                });

                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && drag_origin.take().is_some()
                    {
                        window.refresh();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .top(vertical_inset)
        .bottom(vertical_inset)
        .right(px(if dropdown { 0. } else { 1. }))
        .w(px(if dropdown { 8. } else { 12. }));

        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                viewport
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll),
            )
            .child(bar)
    }
}

#[derive(Clone, Copy)]
struct Thumb {
    track_top: Pixels,
    travel: Pixels,
    max_offset: Pixels,
    top: Pixels,
    height: Pixels,
}

impl Thumb {
    fn new(
        track: Bounds<Pixels>,
        viewport: Pixels,
        max_offset: Pixels,
        offset: Pixels,
    ) -> Option<Self> {
        if max_offset < px(1.) || track.size.height <= px(0.) {
            return None;
        }
        let height = (track.size.height * (viewport / (viewport + max_offset)))
            .max(px(24.))
            .min(track.size.height);
        let travel = track.size.height - height;
        let track_top = track.top();
        let fraction = (-offset / max_offset).clamp(0., 1.);
        Some(Self {
            track_top,
            travel,
            max_offset,
            top: track_top + travel * fraction,
            height,
        })
    }

    fn offset_for_top(self, top: Pixels) -> Pixels {
        if self.travel > px(0.) {
            -self.max_offset * ((top - self.track_top) / self.travel).clamp(0., 1.)
        } else {
            px(0.)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_only_appears_when_content_overflows() {
        let track = Bounds::new(point(px(0.), px(4.)), size(px(12.), px(100.)));
        assert!(Thumb::new(track, px(108.), px(0.), px(0.)).is_none());
        let thumb = Thumb::new(track, px(108.), px(108.), px(-54.)).unwrap();
        assert_eq!(thumb.height, px(50.));
        assert_eq!(thumb.top, px(29.));
    }

    #[test]
    fn dragging_clamps_to_both_ends_after_the_thumb_reaches_its_minimum_size() {
        let track = Bounds::new(point(px(0.), px(4.)), size(px(12.), px(100.)));
        let thumb = Thumb::new(track, px(108.), px(1_000.), px(0.)).unwrap();
        assert_eq!(thumb.height, px(24.));
        assert_eq!(thumb.offset_for_top(px(0.)), px(0.));
        assert_eq!(thumb.offset_for_top(px(42.)), px(-500.));
        assert_eq!(thumb.offset_for_top(px(100.)), px(-1_000.));
    }
}
