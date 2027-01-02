//! WinUI AutoSuggestBox: [`FluentInput`] paired with a Fluent flyout list,
//! live filtering, and keyboard/pointer selection without raw kit list items.
use crate::{
    i18n::t,
    kit::{
        controls::{flyout_surface, layer},
        layout::{ScrollSize, scroll_viewer_area},
        ui::FluentInput,
    },
    theme::{self, ControlState},
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, Window, anchored,
    base::LogicalStyledExt as _,
    component::{
        ActiveTheme as _,
        input::{InputEvent, InputState},
    },
    deferred, div, point, px,
};

const SUGGEST_ROW_ESTIMATE: f32 = 36.;
const SUGGEST_MAX_HEIGHT: f32 = 240.;

pub struct SuggestBox {
    id: &'static str,
    input: Entity<InputState>,
    all: Vec<SharedString>,
    matches: Vec<usize>,
    open: bool,
    highlighted: Option<usize>,
    last_committed: Option<SharedString>,
    scroll: ScrollHandle,
}

impl SuggestBox {
    pub fn new(
        id: &'static str,
        choices: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let matches = (0..choices.len()).collect();
        cx.subscribe_in(
            &input,
            window,
            |this, input, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    let raw = input.read(cx).value();
                    let query = raw.to_lowercase();
                    this.matches = this
                        .all
                        .iter()
                        .enumerate()
                        .filter_map(|(i, value)| value.to_lowercase().contains(&query).then_some(i))
                        .collect();
                    this.highlighted = None;
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    if this.last_committed.as_ref() == Some(&raw) {
                        this.open = false;
                    } else {
                        this.last_committed = None;
                        this.open = !this.matches.is_empty();
                    }
                    cx.notify();
                }
                InputEvent::Blur if this.open => {
                    this.open = false;
                    this.highlighted = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        Self {
            id,
            input,
            all: choices,
            matches,
            open: false,
            highlighted: None,
            last_committed: None,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn value(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    fn reveal_highlighted(&self, pos: usize) {
        let max_y = f32::from(self.scroll.max_offset().y).max(0.);
        if max_y <= 0. {
            return;
        }
        let view_h = f32::from(self.scroll.bounds().size.height);
        let view_h = if view_h > 0. {
            view_h
        } else {
            SUGGEST_MAX_HEIGHT
        };
        let top = pos as f32 * SUGGEST_ROW_ESTIMATE;
        let bottom = top + SUGGEST_ROW_ESTIMATE;
        let cur = -f32::from(self.scroll.offset().y);
        let next = if top < cur {
            top
        } else if bottom > cur + view_h {
            bottom - view_h
        } else {
            cur
        };
        let clamped = next.clamp(0., max_y);
        if (clamped - cur).abs() > 0.5 {
            self.scroll.set_offset(point(px(0.), px(-clamped)));
        }
    }

    fn commit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(value) = self.all.get(index).cloned() {
            let query = value.to_lowercase();
            self.matches = self
                .all
                .iter()
                .enumerate()
                .filter_map(|(i, v)| v.to_lowercase().contains(&query).then_some(i))
                .collect();
            self.last_committed = Some(value.clone());
            self.open = false;
            self.highlighted = None;
            self.input
                .update(cx, |input, cx| input.set_value(value, window, cx));
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "down" => {
                if self.matches.is_empty() {
                    return;
                }
                let next = if !self.open {
                    self.open = true;
                    0
                } else {
                    match self.highlighted {
                        None => 0,
                        Some(pos) => (pos + 1).min(self.matches.len() - 1),
                    }
                };
                self.highlighted = Some(next);
                self.reveal_highlighted(next);
                cx.stop_propagation();
                cx.notify();
            }
            "up" => {
                if !self.open || self.matches.is_empty() {
                    return;
                }
                let next = match self.highlighted {
                    None => self.matches.len() - 1,
                    Some(pos) => pos.saturating_sub(1),
                };
                self.highlighted = Some(next);
                self.reveal_highlighted(next);
                cx.stop_propagation();
                cx.notify();
            }
            "enter" => {
                if self.open
                    && let Some(pos) = self.highlighted
                    && let Some(&index) = self.matches.get(pos)
                {
                    self.commit(index, window, cx);
                    cx.stop_propagation();
                }
            }
            "escape" if self.open => {
                self.open = false;
                self.highlighted = None;
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Render for SuggestBox {
    #[inline(never)]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = FluentInput::new(self.id, t!("kit.suggestions"), &self.input)
            .role(Role::EditableComboBox);
        let popup = (self.open && !self.matches.is_empty()).then(|| {
            let subtle = theme::subtle_fill_secondary(cx);
            let subtle_pressed = theme::subtle_fill_tertiary(cx);
            let accent = theme::accent_fill(ControlState::Rest, cx);
            let fg = cx.theme().foreground;
            let mut rows = Vec::with_capacity(self.matches.len());
            for (pos, &index) in self.matches.iter().enumerate() {
                let value = self.all[index].clone();
                let active = self.highlighted == Some(pos);
                let mut row = div()
                    .id((self.id, index))
                    .test_support()
                    .role(Role::MenuItem)
                    .aria_label(value.clone())
                    .aria_selected(active)
                    .relative()
                    .mx(px(4.))
                    .my(px(2.))
                    .ps(px(14.), cx)
                    .pe(px(11.), cx)
                    .py(px(6.))
                    .rounded(px(4.))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(fg)
                    .hover(move |s| s.bg(subtle))
                    .active(move |s| s.bg(subtle_pressed))
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        // Keep keyboard focus on the input until click completes.
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.commit(index, window, cx);
                    }))
                    .child(value);
                if active {
                    row = row.bg(subtle).child(
                        div()
                            .absolute()
                            .inset_s(px(3.), cx)
                            .top_0()
                            .bottom_0()
                            .flex()
                            .items_center()
                            .child(div().w(px(3.)).h(px(16.)).rounded(px(1.5)).bg(accent)),
                    );
                }
                rows.push(row);
            }
            let scroll_id = SharedString::from(format!("{}-popup-scroll", self.id));
            let list = scroll_viewer_area(
                scroll_id,
                ScrollSize::Fit(Some(SUGGEST_MAX_HEIGHT)),
                &self.scroll,
                div().py(px(2.)).flex().flex_col().children(rows),
                cx,
            );
            let surface = flyout_surface(cx)
                .id((gpui_kit::ElementId::from(self.id), "popup"))
                .test_support()
                .role(Role::Menu)
                .occlude()
                .mt(px(4.))
                .min_w(px(220.))
                .flex()
                .flex_col()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                    // Keep input focus alive while interacting with popup items or scrollbar.
                    cx.stop_propagation();
                })
                .child(list);
            // Dismiss is handled via `InputEvent::Blur` (triggered when focus
            // leaves the input to outside controls or background) so clicking
            // back into the text input is never eaten by a full-window layer.
            deferred(anchored().snap_to_window_with_margin(px(8.)).child(surface))
                .with_priority(layer::POPUP)
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(Self::key_down))
            .child(input)
            .children(popup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, size, test::TestWindowExt as _};

    #[gpui_kit::test]
    fn suggest_box_does_not_eat_input_clicks_and_scrolls_long_lists(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let choices: Vec<SharedString> = (0..18).map(|i| format!("node-{i:02}").into()).collect();
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(true);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(500.), px(420.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| SuggestBox::new("sg", choices, window, cx)),
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click("sg", cx);
            w.input("node-", cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find(("sg", 0usize)).visible());

            // Clicking back into the input is not intercepted by a dismiss layer.
            w.click("sg", cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find(("sg", 0usize)).visible());

            // Arrow down through the long list advances scroll to follow highlight.
            for _ in 0..12 {
                w.press("down", cx);
            }
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        let offset_y = view.read_with(cx, |v, _| v.scroll.offset().y);
        assert!(
            offset_y < px(0.),
            "down arrow past visible rows should scroll popup: {offset_y:?}"
        );

        cx.update_window(handle, |_, w, cx| {
            w.press("enter", cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("sg", 0usize)).is_none());
        })
        .unwrap();
        assert_eq!(view.read_with(cx, |v, cx| v.value(cx)), "node-11");
    }
}
