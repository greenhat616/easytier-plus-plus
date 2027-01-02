//! Query input shared by local filters. The owner observes the input state.
//! Renders a Fluent search glyph (`fluent/search.svg`) and delegates clearing
//! to [`FluentInput`]'s Fluent `DeleteButton` instead of raw kit icons.
use crate::kit::ui::FluentInput;
use gpui_kit::{
    AnyElement, App, Entity, IntoElement, RenderOnce, SharedString, Window,
    component::input::InputState,
};

pub fn search_box(
    id: &'static str,
    label: impl Into<SharedString>,
    state: &Entity<InputState>,
) -> AnyElement {
    FluentSearchBox {
        id,
        label: label.into(),
        state: state.clone(),
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct FluentSearchBox {
    id: &'static str,
    label: SharedString,
    state: Entity<InputState>,
}

impl RenderOnce for FluentSearchBox {
    #[inline(never)]
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let icon =
            super::navigation::glyph("fluent/search.svg", 14., crate::theme::text_secondary(cx));
        FluentInput::new(self.id, self.label, &self.state)
            .prefix(icon)
            .cleanable()
    }
}
