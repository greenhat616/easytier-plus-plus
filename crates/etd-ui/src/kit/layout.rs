//! WinUI layout pieces shown in the Fluent gallery: Expander, vertical and
//! horizontal ScrollViewers with the Fluent scroll bar and the card
//! container. Values come from `Expander_themeresources.xaml`,
//! `Expander.xaml` and `ScrollBar_themeresources.xaml` in microsoft-ui-xaml,
//! cited where used.
//! StackPanel and Grid need no control of their own: the gallery lays them
//! out with flex and grid styles, the way WinUI Gallery demonstrates them.

use gpui_kit::{
    AnyElement, App, Div, ElementId, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window,
    base::{LogicalStyledExt as _, ObservedElement},
    component::{ActiveTheme as _, Icon, Sizable as _, Size},
    div, px,
};

use crate::kit::controls::Handler;
use crate::kit::ui::keyboard_focus;
use crate::theme;

/// `ControlStrongFillColorDefault` (#72000000 / #8BFFFFFF): the scroll bar
/// thumb (ScrollBarThumbFill, ScrollBarPanningThumbBackground).
pub(crate) fn scroll_thumb(cx: &App) -> Hsla {
    theme::winui_brush(cx, 0x00000072, 0xFFFFFF8B)
}

/// WinUI Expander (Expander.xaml, Expander_themeresources.xaml). The header
/// is one toggle button at least 48 tall (ExpanderMinHeight) with 16 px
/// start padding (ExpanderHeaderPadding 16,0,0,0) on
/// `CardBackgroundFillColorDefault` with a 1 px `CardStrokeColorDefault`
/// border and 4 px corners (ControlCornerRadius). At its end sits a 32×32
/// chevron button (ExpanderChevronButtonSize) with 20,0,8,0 margin
/// (ExpanderChevronMargin) and a 12 px E70D/E70E glyph
/// (ExpanderChevronGlyphSize); pointing at the header fills it with
/// `SubtleFillColorSecondary`, pressing with `…Tertiary`. Open, the header
/// keeps its top corners and the content hangs below on
/// `CardBackgroundFillColorSecondary` with a 1,0,1,1 border
/// (ExpanderContentDownBorderThickness), 16 px padding
/// (ExpanderContentPadding) and the bottom corners.
#[inline(never)]
pub fn expander(
    id: &'static str,
    header: impl Into<SharedString>,
    content: AnyElement,
    expanded: bool,
    on_toggle: Handler,
    cx: &App,
) -> AnyElement {
    expander_items(id, header, vec![content], 0., expanded, on_toggle, cx)
}

/// Stack fields directly inside the expander card rather than nesting another
/// flex column. This matters on the Windows main-thread stack.
#[inline]
pub fn expander_items(
    id: &'static str,
    header: impl Into<SharedString>,
    content: Vec<AnyElement>,
    gap: f32,
    expanded: bool,
    on_toggle: Handler,
    cx: &App,
) -> AnyElement {
    expander_items_described(id, header, None, content, gap, expanded, on_toggle, cx)
}

/// An [`expander_items`] whose header shows `description` as a secondary
/// line under the title (SettingsExpander's Description).
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors expander_items plus one line"
)]
#[inline(never)]
pub fn expander_items_described(
    id: &'static str,
    header: impl Into<SharedString>,
    description: Option<SharedString>,
    content: Vec<AnyElement>,
    gap: f32,
    expanded: bool,
    on_toggle: Handler,
    cx: &App,
) -> AnyElement {
    let header = header.into();
    let stroke = theme::card_stroke(cx);
    let subtle = theme::subtle_fill_secondary(cx);
    let subtle_pressed = theme::subtle_fill_tertiary(cx);
    let fg = cx.theme().foreground;
    let group = SharedString::from(format!("fluent-expander:{id}"));
    let chevron = div()
        .id(SharedString::from(format!("{id}-chevron")))
        .flex_shrink_0()
        .ms(px(20.), cx)
        .me(px(8.), cx)
        .size(px(32.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .group_hover(group.clone(), move |s| s.bg(subtle))
        .group_active(group.clone(), move |s| s.bg(subtle_pressed))
        .child(
            Icon::default()
                .path(if expanded {
                    "fluent/chevron-up.svg"
                } else {
                    "fluent/chevron-down.svg"
                })
                .with_size(Size::Size(px(12.)))
                .text_color(fg),
        );
    let head_id = SharedString::from(format!("{id}-header"));
    let mut head = div()
        .id(head_id.clone())
        .test_support()
        .role(Role::Button)
        .aria_label(header.clone())
        .aria_expanded(expanded)
        .group(group)
        .on_click(move |event, window, cx| on_toggle(event, window, cx))
        .w_full()
        .min_h(px(48.))
        .ps(px(16.), cx)
        .border_1()
        .border_color(stroke)
        .bg(theme::card_fill(cx))
        .flex()
        .flex_row()
        .items_center()
        .text_size(px(14.))
        .line_height(px(20.))
        .text_color(fg)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py(px(if description.is_some() { 6. } else { 0. }))
                .child(header)
                .children(description.map(|text| {
                    div()
                        .id(SharedString::from(format!("{id}-summary")))
                        .test_support()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(theme::text_secondary(cx))
                        .child(text)
                })),
        )
        .child(chevron);
    head = if expanded {
        head.rounded_t(px(4.))
    } else {
        head.rounded(px(4.))
    };
    let head = keyboard_focus(head_id, move |focus| {
        head.track_focus(focus).into_any_element()
    });
    div()
        .id(id)
        .test_support()
        .w_full()
        .min_w(px(96.))
        .flex()
        .flex_col()
        .child(head)
        .child(crate::kit::motion::expander_content(
            format!("{id}-content-motion"),
            expanded,
            div()
                .id(SharedString::from(format!("{id}-content")))
                .test_support()
                .w_full()
                .p(px(16.))
                .rounded_b(px(4.))
                .border_1()
                .border_t_0()
                .border_color(stroke)
                .bg(theme::card_fill_secondary(cx))
                .text_size(px(14.))
                .line_height(px(20.))
                .text_color(fg)
                .flex()
                .flex_col()
                .gap(px(gap))
                .children(content)
                .into_any_element(),
        ))
        .into_any_element()
}

/// A vertical WinUI ScrollViewer with the Fluent scroll bar
/// (ScrollBar_themeresources.xaml). At rest the thumb is a 2 px line
/// (ScrollBarVerticalThumbMinWidth 8 less the 6 px
/// ScrollBarThumbStrokeThickness), 2 px in from the edge
/// (ScrollBarThumbOffset); pointing at the bar widens the track to 12 px
/// (ScrollBarSize) on `AcrylicInAppFillColorDefault` and the thumb to 6 px.
/// The thumb is `ControlStrongFillColorDefault`, 3 px corners
/// (ScrollBarCornerRadius) and at least 30 long
/// (ScrollBarVerticalThumbMinHeight).
#[inline(never)]
pub fn scroll_viewer(
    id: &'static str,
    height: f32,
    content: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let handle = scroll_handle(id, window, cx);
    scroll_viewer_area(
        id,
        ScrollSize::Height(height),
        &handle,
        div().child(content),
        cx,
    )
    .into_any_element()
}

/// A [`scroll_viewer`] that fills the rest of a flex column instead of
/// taking a fixed height, for content in a resizable window.
pub fn scroll_viewer_fill(
    id: &'static str,
    content: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let handle = scroll_handle(id, window, cx);
    scroll_viewer_area(id, ScrollSize::Fill, &handle, div().child(content), cx).into_any_element()
}

/// How a [`scroll_viewer_area`] takes its height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollSize {
    /// A fixed height.
    Height(f32),
    /// The rest of a flex column (`flex: 1`, no minimum height).
    Fill,
    /// The whole parent, for a page that is the only child of its frame.
    Full,
    /// As tall as the content, up to the given height (or up to what a
    /// flex column with a maximum height leaves it), then scrolling.
    Fit(Option<f32>),
}

/// The scroll position a [`scroll_viewer_area`] named `id` keeps between
/// frames, for a viewer whose owner holds no [`ScrollHandle`] of its own.
pub fn scroll_handle(
    id: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> ScrollHandle {
    let id: SharedString = id.into();
    window
        .use_keyed_state(
            SharedString::from(format!("{id}-fluent-scroll")),
            cx,
            |_, _| ScrollHandle::default(),
        )
        .read(cx)
        .clone()
}

/// The [`scroll_viewer`] behind every variant. `area` is the scrolling
/// element itself: the caller lays it out and fills it, so the viewer adds
/// only its outer frame and the scroll bar, not another level around the
/// content. The outer frame carries `id`; the area is `{id}-area` and the
/// bar `{id}-bar`. The area tracks `handle`: the owner's own (to scroll to
/// a row from elsewhere) or one from [`scroll_handle`]. The frame is
/// returned so the caller can name or size it (`aria_label`, `w`).
#[inline(never)]
pub fn scroll_viewer_area(
    id: impl Into<SharedString>,
    size: ScrollSize,
    handle: &ScrollHandle,
    area: Div,
    _cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let id: SharedString = id.into();
    let outer = div().id(id.clone());
    let (outer, area) = match size {
        ScrollSize::Height(height) => (outer.h(px(height)), area.size_full()),
        ScrollSize::Fill => (outer.flex_1().min_h_0(), area.size_full()),
        ScrollSize::Full => (outer.size_full().min_h_0(), area.size_full()),
        ScrollSize::Fit(max) => {
            let outer = outer.flex_auto().min_h_0().flex().flex_col();
            (
                match max {
                    Some(max) => outer.max_h(px(max)),
                    None => outer,
                },
                area.w_full().flex_auto().min_h_0(),
            )
        }
    };
    outer
        .test_support()
        .relative()
        .w_full()
        .child(vertical_scroll_fence(handle.clone()))
        .child(
            // Only the frame is observed: one level less on deep pages.
            one_axis(
                area.id(SharedString::from(format!("{id}-area")))
                    .overflow_y_scroll()
                    .track_scroll(handle),
            ),
        )
        .child(wheel_rule(WheelAxis::Vertical))
        .child(crate::kit::scroll_bar::vertical(&id, handle))
}

/// Which way a ScrollViewer scrolls, for [`wheel_rule`].
pub(crate) enum WheelAxis {
    Vertical,
    /// Horizontal, through this handle.
    Horizontal(ScrollHandle),
}

/// Registered *before* a vertical ScrollViewer's scrolling element so it runs
/// *after* that element's own scroll listener in GPUI's reverse-paint Bubble
/// phase, stopping plain vertical wheel propagation to any ancestor vertical
/// ScrollViewer when this viewer has vertical overflow.
pub(crate) fn vertical_scroll_fence(handle: ScrollHandle) -> impl IntoElement {
    use gpui_kit::{DispatchPhase, HitboxBehavior, ScrollEvent, canvas};
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || event.modifiers.control
                    || !hitbox.should_handle_scroll(window)
                {
                    return;
                }
                if handle.max_offset().y > px(0.) {
                    let delta = event.delta.pixel_delta(window.line_height());
                    if delta.y != px(0.) && delta.y.abs() >= delta.x.abs() {
                        cx.stop_propagation();
                    }
                }
            })
        },
    )
    .absolute()
    .inset_0()
}

/// Makes a scrolling element take only the wheel axis it scrolls: a plain
/// wheel moves a vertical viewer, a horizontal wheel or tilt a horizontal
/// one, and one wheel event never moves both axes.
pub(crate) fn one_axis<E: Styled>(mut element: E) -> E {
    element.style().restrict_scroll_to_axis = Some(true);
    element
}

/// The Ctrl+wheel half of the wheel rule, laid over a ScrollViewer's frame
/// (an `absolute` layer, after the scrolling element; its parent must be
/// `relative`). Every ScrollViewer here follows one rule: a plain wheel
/// scrolls vertically, a horizontal wheel or tilt horizontally, and
/// Ctrl+wheel horizontally ([`one_axis`] does the rest).
///
/// A horizontal viewer takes Ctrl+wheel before anything under it (the
/// capture phase, outermost first) and scrolls sideways by the wheel's
/// distance. A vertical viewer never scrolls on Ctrl+wheel: it stops the
/// event before its own scroll listener, which was registered earlier and
/// so runs later in the bubble phase. Both take the wheel only where the
/// viewer is hit, as GPUI's own scroll listeners do, so a dialog, menu or
/// flyout over the viewer keeps its events. A horizontal viewer with
/// nothing to scroll sideways lets Ctrl+wheel through.
pub(crate) fn wheel_rule(axis: WheelAxis) -> impl IntoElement {
    use gpui_kit::{DispatchPhase, HitboxBehavior, ScrollEvent, canvas, point};
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| match axis {
            WheelAxis::Horizontal(handle) => {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    let max = handle.max_offset().x;
                    if phase != DispatchPhase::Capture
                        || !event.modifiers.control
                        || max <= px(0.)
                        || !hitbox.should_handle_scroll(window)
                    {
                        return;
                    }
                    let delta = event.delta.pixel_delta(window.line_height());
                    let by = if delta.x != px(0.) { delta.x } else { delta.y };
                    let offset = handle.offset();
                    let x = (offset.x + by).clamp(-max, px(0.));
                    if x != offset.x {
                        handle.set_offset(point(x, offset.y));
                        window.refresh();
                    }
                    cx.stop_propagation();
                })
            }
            WheelAxis::Vertical => {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.modifiers.control
                        && hitbox.should_handle_scroll(window)
                    {
                        cx.stop_propagation();
                    }
                })
            }
        },
    )
    .absolute()
    .inset_0()
}

/// A horizontal WinUI ScrollViewer (`HorizontalScrollBarVisibility="Auto"`,
/// `VerticalScrollMode="Disabled"`) for content wider than its column, such
/// as a table. The bar is the [`scroll_viewer_area`] bar turned on its side
/// (ScrollBarHorizontalThumbMinHeight / MinWidth match the vertical
/// metrics) and overlays the bottom edge of the content, as WinUI's
/// auto-hiding bars do; it is absent while the content fits. As with
/// [`scroll_viewer_area`], `area` is the scrolling element itself, named
/// `{id}-area`, and the frame `id` is returned for the caller to size.
#[inline(never)]
pub fn scroll_viewer_horizontal(
    id: impl Into<SharedString>,
    handle: &ScrollHandle,
    area: Div,
    _cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .test_support()
        .relative()
        .w_full()
        .min_w_0()
        .child(one_axis(
            area.id(SharedString::from(format!("{id}-area")))
                .w_full()
                .overflow_x_scroll()
                .track_scroll(handle),
        ))
        .child(wheel_rule(WheelAxis::Horizontal(handle.clone())))
        .child(crate::kit::scroll_bar::horizontal(&id, handle))
}

/// A card container as WinUI Gallery draws its sample and content cards:
/// `CardBackgroundFillColorDefault` with a 1 px `CardStrokeColorDefault`
/// border, 8 px corners (OverlayCornerRadius) and 16 px padding (the
/// SettingsCard and ExpanderContentPadding inset). It returns the styled
/// element itself, so the caller lays it out and adds children without a
/// wrapper level.
pub fn card(id: impl Into<ElementId>, cx: &App) -> ObservedElement<Stateful<Div>> {
    div()
        .id(id)
        .test_support()
        .min_w_0()
        .p(px(16.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::card_stroke(cx))
        .bg(theme::card_fill(cx))
}

/// A page's margins, from WinUI Gallery's pages (Pages/ItemPage.xaml): in a
/// window at least 640 px wide (Breakpoint640Plus) the header sits
/// 36,24,36,0 in and the content 36,0,36,36; narrower, 16,12,16,0 and
/// 16,0,16,16. Every page takes its margins from here, not from numbers of
/// its own.
#[derive(Clone, Copy, Debug)]
pub struct PageInsets {
    /// Left and right of the header and content.
    pub side: Pixels,
    /// Above the header.
    pub top: Pixels,
    /// Below the content.
    pub bottom: Pixels,
}

pub fn page_insets(window: &Window) -> PageInsets {
    if window.viewport_size().width >= px(640.) {
        PageInsets {
            side: px(36.),
            top: px(24.),
            bottom: px(36.),
        }
    } else {
        PageInsets {
            side: px(16.),
            top: px(12.),
            bottom: px(16.),
        }
    }
}

/// A whole page, header and content, inset by [`page_insets`].
///
/// Never wrap a [`scroll_viewer_area`] inside `page_column` or [`page_body`]:
/// doing so pulls the scroll bar inward by the page's side margin. Put the
/// inset inside the scrolled area, or use [`page_scroll`].
pub fn page_column(window: &Window) -> Div {
    let inset = page_insets(window);
    div()
        .flex()
        .flex_col()
        .px(inset.side)
        .pt(inset.top)
        .pb(inset.bottom)
}

/// A page's content under a header laid out on its own: the sides and
/// bottom of [`page_insets`].
///
/// Never wrap a [`scroll_viewer_area`] inside `page_body` or [`page_column`];
/// pass `page_body` as the scrolling area inside [`scroll_viewer_area`], or
/// use [`page_scroll`].
pub fn page_body(window: &Window) -> Div {
    let inset = page_insets(window);
    div().flex().flex_col().px(inset.side).pb(inset.bottom)
}

/// Lays out a fixed `header` inset by [`page_insets`] (`side`, `top`, `side`,
/// `0`) above a full-width `body` (`flex_1`, `min_h_0`), matching WinUI
/// Gallery's `Pages/ItemPage.xaml`. Used by [`page_scroll`] and by tabbed
/// pages whose tab frame owns each tab's full-width [`scroll_viewer_area`]
/// (with [`page_body`] inside it).
#[inline(never)]
pub fn page_header_layout(
    id: impl Into<SharedString>,
    header: AnyElement,
    body: AnyElement,
    window: &Window,
) -> ObservedElement<Stateful<Div>> {
    let inset = page_insets(window);
    div()
        .id(id.into())
        .test_support()
        .size_full()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_shrink_0()
                .px(inset.side)
                .pt(inset.top)
                .child(header),
        )
        .child(div().flex_1().min_h_0().w_full().child(body))
}

/// A page with a fixed header and one full-width vertical ScrollViewer,
/// matching WinUI Gallery's `Pages/ItemPage.xaml`. `header` sits outside the
/// scroller with the [`page_insets`] side and top margins; the scroller (`id`)
/// takes the full pane width with no margin so its scroll bar sits on the
/// pane's right edge, and `content` sits inside [`page_body`] so the scrolled
/// content keeps the side and bottom insets.
///
/// Never wrap a [`scroll_viewer_area`] inside [`page_column`] or
/// [`page_body`].
#[inline(never)]
pub fn page_scroll(
    id: impl Into<SharedString>,
    header: AnyElement,
    content: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> ObservedElement<Stateful<Div>> {
    let id: SharedString = id.into();
    let handle = scroll_handle(id.clone(), window, cx);
    let scroller = scroll_viewer_area(
        id.clone(),
        ScrollSize::Full,
        &handle,
        page_body(window).child(content),
        cx,
    );
    page_header_layout(
        SharedString::from(format!("{id}-page")),
        header,
        scroller.into_any_element(),
        window,
    )
}

/// The header of a page in a window without a NavigationView: an optional
/// back button (NavigationBackButton: an icon-only subtle button with the
/// arrow glyph, named "Back"), the title in SubtitleTextBlockStyle (20/28
/// SemiBold), and trailing `commands`, usually a compact
/// [`crate::kit::menus::command_bar`]. A `CardStrokeColorDefault` line
/// separates it from the page.
#[inline(never)]
pub fn page_header(
    id: impl Into<ElementId>,
    back: Option<(SharedString, Handler)>,
    title: impl Into<SharedString>,
    commands: Option<AnyElement>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    // The title lines up with the page content's inset.
    let side = page_insets(window).side - px(4.);
    let title: SharedString = title.into();
    let back = back.map(|(id, on_back)| {
        crate::kit::ui::action_button(
            id,
            crate::i18n::t!("UI1-ui.back"),
            crate::kit::ui::BtnStyle::new(
                gpui_kit::component::button::ButtonVariant::Ghost,
                Size::Medium,
            )
            .icon("fluent/arrow-left.svg")
            .icon_only(),
            move |event, window, cx| on_back(event, window, cx),
        )
    });
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(title.clone())
        .w_full()
        .min_h(px(48.))
        .flex()
        .items_center()
        .gap(px(4.))
        .px(side)
        .border_b_1()
        .border_color(theme::card_stroke(cx))
        .children(back)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .px(px(4.))
                .text_size(px(20.))
                .line_height(px(28.))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(title),
        )
        .children(commands.map(|c| div().flex_shrink_0().child(c)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        AppContext as _, Context, InputEvent as _, Modifiers, Point, Render, ScrollDelta,
        ScrollEvent, TestAppContext, WindowOptions, point, test::TestWindowExt as _,
    };

    /// A vertical viewer inside a horizontal one, as a table's rows sit in
    /// its column scroller, and a vertical viewer on its own.
    struct Wheel {
        outer: ScrollHandle,
        inner: ScrollHandle,
        alone: ScrollHandle,
        /// A layer over the outer viewer, as a dialog or menu would be.
        covered: bool,
    }

    impl Render for Wheel {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tall = |n: usize| {
                div()
                    .w(px(800.))
                    .flex()
                    .flex_col()
                    .children((0..n).map(|_| div().flex_shrink_0().h(px(40.)).w_full()))
            };
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    scroll_viewer_horizontal(
                        "outer",
                        &self.outer,
                        div().child(
                            scroll_viewer_area(
                                "inner",
                                ScrollSize::Height(200.),
                                &self.inner,
                                tall(20),
                                cx,
                            )
                            .w(px(800.)),
                        ),
                        cx,
                    )
                    .w(px(300.)),
                )
                .child(
                    scroll_viewer_area(
                        "alone",
                        ScrollSize::Height(200.),
                        &self.alone,
                        tall(20),
                        cx,
                    )
                    .w(px(300.)),
                )
                .children(self.covered.then(|| {
                    div()
                        .id("cover")
                        .test_support()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(300.))
                        .h(px(200.))
                        .occlude()
                }))
        }
    }

    fn wheel(w: &mut Window, id: &'static str, delta: Point<f32>, control: bool, cx: &mut App) {
        w.render_frame(cx);
        // Near the top left of what shows: the inner viewer is wider than
        // the outer one and moves with it.
        let origin = w.find(id).bounds().origin;
        let position = point(origin.x.max(px(0.)), origin.y.max(px(0.))) + point(px(20.), px(20.));
        w.dispatch_event(
            gpui_kit::MouseMoveEvent {
                position,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        w.dispatch_event(
            ScrollEvent {
                position,
                // A mouse wheel reports lines, not precise pixels.
                delta: ScrollDelta::Lines(delta),
                modifiers: Modifiers {
                    control,
                    ..Default::default()
                },
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        w.render_frame(cx);
    }

    /// A plain wheel scrolls only vertically, a horizontal wheel only
    /// horizontally and Ctrl+wheel only horizontally; a vertical viewer
    /// alone does not move on Ctrl+wheel.
    #[gpui_kit::test]
    fn one_wheel_event_scrolls_one_axis(cx: &mut TestAppContext) {
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Wheel {
                    outer: ScrollHandle::new(),
                    inner: ScrollHandle::new(),
                    alone: ScrollHandle::new(),
                    covered: false,
                })
            })
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();
        // Which of the three viewers have moved from the start.
        let moved = |cx: &mut TestAppContext| {
            view.read_with(cx, |v, _| {
                (
                    v.outer.offset().x != px(0.),
                    v.inner.offset().y != px(0.),
                    v.alone.offset().y != px(0.),
                )
            })
        };
        // What, where, the wheel's lines, Ctrl, and which viewers moved.
        type Step = (
            &'static str,
            &'static str,
            Point<f32>,
            bool,
            (bool, bool, bool),
        );
        let steps: [Step; 5] = [
            (
                "plain wheel",
                "inner",
                point(0., -2.),
                false,
                (false, true, false),
            ),
            (
                "horizontal wheel",
                "inner",
                point(-2., 0.),
                false,
                (true, true, false),
            ),
            (
                "Ctrl+wheel, vertical only",
                "alone",
                point(0., -2.),
                true,
                (true, true, false),
            ),
            (
                "tilt, vertical only",
                "alone",
                point(-2., 0.),
                false,
                (true, true, false),
            ),
            (
                "plain wheel alone",
                "alone",
                point(0., -2.),
                false,
                (true, true, true),
            ),
        ];
        for (what, id, delta, control, expected) in steps {
            cx.update_window(handle, |_, w, cx| wheel(w, id, delta, control, cx))
                .unwrap();
            assert_eq!(moved(cx), expected, "{what}");
        }
        // Ctrl+wheel moves the horizontal viewer, never the vertical one.
        let before = view.read_with(cx, |v, _| (v.outer.offset().x, v.inner.offset().y));
        cx.update_window(handle, |_, w, cx| {
            wheel(w, "inner", point(0., -2.), true, cx)
        })
        .unwrap();
        let after = view.read_with(cx, |v, _| (v.outer.offset().x, v.inner.offset().y));
        assert!(
            after.0 < before.0,
            "Ctrl+wheel scrolls sideways: {before:?} {after:?}"
        );
        assert_eq!(after.1, before.1, "Ctrl+wheel does not scroll vertically");
        // Over a layer covering the viewer, Ctrl+wheel belongs to the layer.
        view.update(cx, |v, cx| {
            v.covered = true;
            cx.notify();
        });
        cx.update_window(handle, |_, w, cx| {
            wheel(w, "cover", point(0., -2.), true, cx)
        })
        .unwrap();
        let covered = view.read_with(cx, |v, _| (v.outer.offset().x, v.inner.offset().y));
        assert_eq!(covered, after, "a covered viewer keeps still");
    }

    struct PageScrollView;

    impl Render for PageScrollView {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let header = div()
                .id("ps-header")
                .test_support()
                .h(px(32.))
                .pb_4()
                .into_any_element();
            let content = div()
                .id("ps-content")
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .children((0..30).map(|_| div().flex_shrink_0().h(px(40.)).w_full()))
                .into_any_element();
            div()
                .id("ps-pane")
                .test_support()
                .size_full()
                .child(page_scroll("ps-scroll", header, content, window, cx))
        }
    }

    /// `page_scroll` puts the scroller flush against the pane's right edge,
    /// keeps header and content inset by `page_insets.side`, and holds the
    /// header fixed while scrolling.
    #[gpui_kit::test]
    fn page_scroll_keeps_header_fixed_and_bar_on_pane_edge(cx: &mut TestAppContext) {
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        Default::default(),
                        gpui_kit::size(px(900.), px(400.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| PageScrollView),
            )
        });
        let (handle, _) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let pane = w.find("ps-pane").bounds();
            let scroller = w.find("ps-scroll").bounds();
            let header = w.find("ps-header").bounds();
            let content = w.find("ps-content").bounds();
            assert_eq!(scroller.right(), pane.right());
            assert_eq!(header.left(), pane.left() + px(36.));
            assert_eq!(content.left(), pane.left() + px(36.));
            assert_eq!(content.right(), pane.right() - px(36.));
            let header_top = header.top();
            let content_top = content.top();
            w.scroll(
                "ps-scroll",
                ScrollDelta::Pixels(point(px(0.), px(-120.))),
                cx,
            );
            w.render_frame(cx);
            assert_eq!(w.find("ps-header").bounds().top(), header_top);
            assert!(w.find("ps-content").bounds().top() < content_top);
        })
        .unwrap();
    }

    struct NestedVerticalScrollView {
        outer: ScrollHandle,
        inner: ScrollHandle,
    }

    impl Render for NestedVerticalScrollView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let inner = scroll_viewer_area(
                "nested-inner-v",
                ScrollSize::Height(120.),
                &self.inner,
                div().children((0..20).map(|_| div().h(px(30.)).w_full())),
                cx,
            );
            scroll_viewer_area(
                "nested-outer-v",
                ScrollSize::Height(240.),
                &self.outer,
                div()
                    .flex()
                    .flex_col()
                    .child(inner)
                    .children((0..20).map(|_| div().h(px(40.)).w_full())),
                cx,
            )
        }
    }

    /// Plain vertical wheel inside an overflowing inner vertical `ScrollViewer`
    /// scrolls only the inner viewer and does not also move an outer vertical
    /// viewer.
    #[gpui_kit::test]
    fn nested_vertical_viewer_isolates_plain_wheel(cx: &mut TestAppContext) {
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| NestedVerticalScrollView {
                    outer: ScrollHandle::new(),
                    inner: ScrollHandle::new(),
                })
            })
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            wheel(w, "nested-inner-v", point(0., -3.), false, cx);
        })
        .unwrap();
        let (outer_y, inner_y) =
            view.read_with(cx, |v, _| (v.outer.offset().y, v.inner.offset().y));
        assert!(inner_y < px(0.), "inner viewer should scroll: {inner_y:?}");
        assert_eq!(
            outer_y,
            px(0.),
            "outer viewer must not scroll when inner viewer handles the wheel"
        );
    }
}
