//! WinUI AutoSuggestBox: [`FluentInput`] paired with a Fluent flyout list,
//! live filtering, and keyboard/pointer selection without raw kit list items.
use crate::{
    i18n::t,
    kit::{
        controls::{flyout_surface, layer, light_dismiss_layer},
        layout::{ScrollSize, scroll_handle, scroll_viewer_area},
        ui::FluentInput,
    },
    theme::{self, ControlState},
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, anchored,
    base::LogicalStyledExt as _,
    component::{
        ActiveTheme as _,
        input::{InputEvent, InputState},
    },
    deferred, div, px,
};

pub struct SuggestBox {
    id: &'static str,
    input: Entity<InputState>,
    all: Vec<SharedString>,
    matches: Vec<usize>,
    open: bool,
    highlighted: Option<usize>,
    last_committed: Option<SharedString>,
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
        }
    }

    pub fn value(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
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
                if !self.open {
                    self.open = true;
                    self.highlighted = Some(0);
                } else {
                    self.highlighted = Some(match self.highlighted {
                        None => 0,
                        Some(pos) => (pos + 1).min(self.matches.len() - 1),
                    });
                }
                cx.stop_propagation();
                cx.notify();
            }
            "up" => {
                if !self.open || self.matches.is_empty() {
                    return;
                }
                self.highlighted = Some(match self.highlighted {
                    None => self.matches.len() - 1,
                    Some(pos) => pos.saturating_sub(1),
                });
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            let handle = scroll_handle(scroll_id.clone(), window, cx);
            let list = scroll_viewer_area(
                scroll_id,
                ScrollSize::Fit(Some(240.)),
                &handle,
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
                .child(list);
            let owner = cx.weak_entity();
            div()
                .child(light_dismiss_layer(move |_, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.open = false;
                        this.highlighted = None;
                        cx.notify();
                    });
                }))
                .child(
                    deferred(anchored().snap_to_window_with_margin(px(8.)).child(surface))
                        .with_priority(layer::POPUP),
                )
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
