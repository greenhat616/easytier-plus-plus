//! Multiline WinUI TextBox and plain code editor, sharing native editing and
//! clipboard behavior while matching [`crate::kit::ui::FluentInput`] frame,
//! fill, hover, and 2 px bottom accent focus styling.
use gpui_kit::{
    AnyElement, App, BoxShadow, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderOnce, Styled as _, Window,
    component::{
        ActiveTheme as _,
        input::{Textarea, TextareaState},
    },
    div, point, px,
};

#[derive(Clone, Copy)]
pub enum TextStyle {
    Prose,
    Code,
}

pub fn code_box(
    id: &'static str,
    label: &'static str,
    state: &Entity<TextareaState>,
    style: TextStyle,
    cx: &App,
) -> AnyElement {
    code_box_readonly(id, label, state, style, false, cx)
}

pub fn code_box_readonly(
    id: &'static str,
    label: &'static str,
    state: &Entity<TextareaState>,
    style: TextStyle,
    readonly: bool,
    _cx: &App,
) -> AnyElement {
    FluentCodeBox {
        id,
        label,
        state: state.clone(),
        style,
        readonly,
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct FluentCodeBox {
    id: &'static str,
    label: &'static str,
    state: Entity<TextareaState>,
    style: TextStyle,
    readonly: bool,
}

impl RenderOnce for FluentCodeBox {
    #[inline(never)]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        let fill = crate::theme::text_control_fill(focused, false, false, cx);
        let hover = (!focused).then(|| crate::theme::text_control_fill(false, true, false, cx));
        let (edge_height, edge_color) = if focused && !self.readonly {
            (px(2.), cx.theme().primary)
        } else {
            (px(1.), crate::theme::control_strong_stroke(cx))
        };
        let mut input = Textarea::new(&self.state)
            .accessibility_id(self.id)
            .aria_label(self.label)
            .readonly(self.readonly)
            .appearance(false)
            .bordered(false)
            .h(px(144.));
        if matches!(self.style, TextStyle::Code) {
            input = input.font_family(cx.theme().mono_font_family.clone());
        }
        let mut fill_box = div().w_full().rounded_t(px(3.)).rounded_b(px(4.)).bg(fill);
        if let Some(hover) = hover {
            fill_box = fill_box.hover(move |s| s.bg(hover));
        }
        div()
            .relative()
            .w_full()
            .rounded(px(4.))
            .border_1()
            .border_b_0()
            .border_color(crate::theme::text_control_frame(cx))
            .child(fill_box.child(input))
            .child(
                div()
                    .absolute()
                    .top(px(-1.))
                    .left(px(-1.))
                    .right(px(-1.))
                    .bottom_0()
                    .rounded(px(4.))
                    .shadow(vec![BoxShadow {
                        color: edge_color,
                        offset: point(px(0.), -edge_height),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: true,
                    }]),
            )
    }
}
