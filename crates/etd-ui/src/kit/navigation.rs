//! WinUI NavigationView items with expandable groups, BreadcrumbBar,
//! SelectorBar and TabView, shown in the Fluent gallery. Values come from
//! the NavigationView, BreadcrumbBar, SelectorBar and TabView theme
//! resources and templates in microsoft-ui-xaml, cited where used.

use crate::i18n::t;

use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    base::LogicalStyledExt as _,
    component::{ActiveTheme as _, Icon, Sizable as _, Size},
    div, px,
};

use crate::kit::layout::{ScrollSize, scroll_handle, scroll_viewer_area};
use crate::kit::ui::keyboard_focus;
use crate::theme::{self, ControlState};

pub type IndexHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

pub(crate) fn glyph(path: &'static str, size: f32, color: Hsla) -> Icon {
    Icon::default()
        .path(path)
        .with_size(Size::Size(px(size)))
        .text_color(color)
}

/// `TextFillColorTertiary` (#72000000 / #87FFFFFF): pressed text in
/// BreadcrumbBar and SelectorBar.
fn text_tertiary(cx: &App) -> Hsla {
    theme::winui_brush(cx, 0x00000072, 0xFFFFFF87)
}

/// `DividerStrokeColorDefault` (#0F000000 / #15FFFFFF).
fn divider(cx: &App) -> Hsla {
    theme::winui_brush(cx, 0x0000000F, 0xFFFFFF15)
}

/// One NavigationView item in the left pane (NavigationView_themeresources):
/// at least 36 px tall (NavigationViewItemOnLeftMinHeight) with a 4,2 margin
/// (NavigationViewItemButtonMargin) and 4 px corners; the 16 px icon is
/// centred in the 40 px compact column and the label starts 4 px after it
/// (NavigationViewItemContentPresenterMargin 4,-1,8,-1). Each nesting level
/// indents 31 px (NavigationView.h c_itemIndentation). A group shows the
/// E70D chevron at 8 px (NavigationViewItemExpandedGlyph,
/// NavigationViewItemExpandedGlyphFontSize). Hover and pressed take
/// `SubtleFillColorSecondary` / `Tertiary`; the selected item keeps the
/// secondary fill with a 3×16 accent pill, 2 px corners
/// (NavigationViewSelectionIndicatorWidth/Height/Radius). In a `compact`
/// pane only the icon shows, with the label as its tooltip
/// (ClosedCompactAndTopLevelItem).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn nav_view_item(
    id: impl Into<ElementId>,
    icon: Option<&'static str>,
    label: &'static str,
    depth: usize,
    selected: bool,
    expanded: Option<bool>,
    compact: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    nav_item(
        id.into(),
        icon,
        label,
        depth,
        selected,
        expanded,
        compact,
        Some(Rc::new(on_click)),
        cx,
    )
}

/// A top-level [`nav_view_item`] whose gear icon plays WinUI's
/// `AnimatedSettingsVisualSource` rotation (`NavigationView.cpp:1431-1432`,
/// `AnimatedSettingsVisualSource.cpp:480-555`): 0° → −20° in 150 ms on hover
/// or press, −20° → 360° in 650 ms on click release, jump to 0° on hover exit,
/// and static 0° under reduced motion.
#[inline(never)]
pub fn nav_settings_item(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: &'static str,
    selected: bool,
    compact: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    AnimatedNavItem {
        id: id.into(),
        icon,
        label,
        selected,
        compact,
        on_click: Rc::new(on_click),
    }
    .into_any_element()
}

/// Pointer-driven rotation state matching WinUI's
/// `AnimatedSettingsVisualSource`
/// (`AnimatedSettingsVisualSource.cpp:480-555`).
#[derive(Clone, Copy, Debug, Default)]
struct SettingsGearState {
    hovered: bool,
    pressed: bool,
    anim: Option<GearAnim>,
}

#[derive(Clone, Copy, Debug)]
enum GearAnim {
    /// Normal → PointerOver / Pressed: 0° → −20° in 150 ms,
    /// cubic-bezier(0.167, 0.167, 1, 1).
    HoverIn { since: std::time::Instant },
    /// Pressed → PointerOver / Normal (click release): −20° → 360° in 650 ms,
    /// cubic-bezier(0, 0, 0, 1).
    Spin { since: std::time::Instant },
}

const GEAR_HOVER_DURATION: std::time::Duration = std::time::Duration::from_millis(150);
const GEAR_SPIN_DURATION: std::time::Duration = std::time::Duration::from_millis(650);
const GEAR_TILT_DEG: f32 = -20.;
const GEAR_SPIN_END_DEG: f32 = 360.;

impl SettingsGearState {
    fn is_spinning(&self, now: std::time::Instant) -> bool {
        matches!(
            self.anim,
            Some(GearAnim::Spin { since }) if now.saturating_duration_since(since) < GEAR_SPIN_DURATION
        )
    }

    fn on_hover(&mut self, hovered: bool, now: std::time::Instant) {
        if !self.is_spinning(now) && matches!(self.anim, Some(GearAnim::Spin { .. })) {
            self.anim = None;
        }
        if hovered && !self.hovered {
            self.hovered = true;
            if !self.pressed && !self.is_spinning(now) {
                self.anim = Some(GearAnim::HoverIn { since: now });
            }
        } else if !hovered && self.hovered {
            self.hovered = false;
            if !self.pressed && !self.is_spinning(now) {
                // PointerOver → Normal jumps back to 0°.
                self.anim = None;
            }
        }
    }

    fn on_press(&mut self, now: std::time::Instant) {
        if !self.is_spinning(now) && matches!(self.anim, Some(GearAnim::Spin { .. })) {
            self.anim = None;
        }
        self.pressed = true;
        if self.anim.is_none() {
            self.anim = Some(GearAnim::HoverIn { since: now });
        }
    }

    fn on_release(&mut self, now: std::time::Instant) {
        self.pressed = false;
        if !self.is_spinning(now) {
            self.anim = Some(GearAnim::Spin { since: now });
        }
    }

    fn on_cancel_press(&mut self, now: std::time::Instant) {
        self.pressed = false;
        if !self.hovered && !self.is_spinning(now) {
            self.anim = None;
        }
    }

    /// Returns `(angle_degrees, still_animating)` at `now`.
    fn angle_deg(&self, now: std::time::Instant, reduce_motion: bool) -> (f32, bool) {
        use gpui_kit::base::animation::cubic_bezier;
        if reduce_motion {
            return (0., false);
        }
        match self.anim {
            None => (
                if self.hovered || self.pressed {
                    GEAR_TILT_DEG
                } else {
                    0.
                },
                false,
            ),
            Some(GearAnim::HoverIn { since }) => {
                let elapsed = now.saturating_duration_since(since);
                if elapsed >= GEAR_HOVER_DURATION {
                    (GEAR_TILT_DEG, false)
                } else {
                    let t = elapsed.as_secs_f32() / GEAR_HOVER_DURATION.as_secs_f32();
                    let e = cubic_bezier(0.167, 0.167, 1., 1.)(t);
                    (GEAR_TILT_DEG * e, true)
                }
            }
            Some(GearAnim::Spin { since }) => {
                let elapsed = now.saturating_duration_since(since);
                if elapsed >= GEAR_SPIN_DURATION {
                    (GEAR_SPIN_END_DEG, false)
                } else {
                    let t = elapsed.as_secs_f32() / GEAR_SPIN_DURATION.as_secs_f32();
                    let e = cubic_bezier(0., 0., 0., 1.)(t);
                    (
                        GEAR_TILT_DEG + (GEAR_SPIN_END_DEG - GEAR_TILT_DEG) * e,
                        true,
                    )
                }
            }
        }
    }
}

#[derive(IntoElement)]
struct AnimatedNavItem {
    id: ElementId,
    icon: &'static str,
    label: &'static str,
    selected: bool,
    compact: bool,
    on_click: ClickHandler,
}

impl gpui_kit::RenderOnce for AnimatedNavItem {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state((self.id.clone(), "gear"), cx, |_, _| {
            SettingsGearState::default()
        });
        let now = cx.background_executor().now();
        let (deg, animating) = state.read(cx).angle_deg(now, cx.reduce_motion());
        if animating {
            window.request_animation_frame();
        }
        let fg = cx.theme().foreground;
        let icon_el = gpui_kit::svg()
            .path(self.icon)
            .size(px(16.))
            .text_color(fg)
            .with_transformation(gpui_kit::Transformation::rotate(gpui_kit::radians(
                deg.to_radians(),
            )));
        let key = self.id.clone();
        let hover_state = state.clone();
        let press_state = state.clone();
        let cancel_state = state.clone();
        let click_state = state.clone();
        let on_click = self.on_click;
        let mut item = nav_item_frame(
            self.id,
            SharedString::from(self.label),
            0,
            self.selected,
            true,
            cx,
        )
        .text_color(fg)
        .child(
            div()
                .flex_shrink_0()
                .w(px(40.))
                .flex()
                .justify_center()
                .child(icon_el),
        )
        .on_hover(move |hovered: &bool, window, cx| {
            let now = cx.background_executor().now();
            hover_state.update(cx, |s, _| s.on_hover(*hovered, now));
            window.refresh();
        })
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            let now = cx.background_executor().now();
            press_state.update(cx, |s, _| s.on_press(now));
            window.refresh();
        })
        .on_mouse_up_out(gpui_kit::MouseButton::Left, move |_, window, cx| {
            let now = cx.background_executor().now();
            cancel_state.update(cx, |s, _| s.on_cancel_press(now));
            window.refresh();
        })
        .on_click(move |_, window, cx| {
            let now = cx.background_executor().now();
            click_state.update(cx, |s, _| s.on_release(now));
            on_click(window, cx);
            window.refresh();
        });
        if self.compact {
            item = item
                .tooltip(crate::kit::feedback::fluent_tooltip(self.label))
                .tooltip_show_delay(crate::kit::feedback::TOOLTIP_SHOW_DELAY);
        } else {
            item = item.child(
                div()
                    .id("nav-label")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .ms(px(4.), cx)
                    .child(self.label),
            );
        }
        let item = item.test_support();
        keyboard_focus(key, move |focus| item.track_focus(focus).into_any_element())
    }
}

/// A top-level [`nav_view_item`] that can be disabled, for a command such
/// as "New network": disabled, it takes `TextFillColorDisabled`, no hover
/// or pressed fill, no clicks and no Tab stop (NavigationViewItem's
/// Disabled state).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn nav_command_item(
    id: impl Into<ElementId>,
    icon: &'static str,
    label: &'static str,
    selected: bool,
    enabled: bool,
    compact: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let on_click: Option<ClickHandler> = enabled.then(|| Rc::new(on_click) as ClickHandler);
    nav_item(
        id.into(),
        Some(icon),
        label,
        0,
        selected,
        None,
        compact,
        on_click,
        cx,
    )
}

type ClickHandler = Rc<dyn Fn(&mut Window, &mut App)>;

#[allow(clippy::too_many_arguments)]
fn nav_item(
    id: ElementId,
    icon: Option<&'static str>,
    label: &'static str,
    depth: usize,
    selected: bool,
    expanded: Option<bool>,
    compact: bool,
    on_click: Option<ClickHandler>,
    cx: &App,
) -> AnyElement {
    let key = id.clone();
    let enabled = on_click.is_some();
    let fg = if enabled {
        cx.theme().foreground
    } else {
        theme::text_disabled(cx)
    };
    let depth = if compact { 0 } else { depth };
    // Without an icon the column shrinks to 8 px (IconCollapsed state,
    // IconColumn.Width 8).
    let column = if icon.is_some() || compact { 40. } else { 8. };
    let mut item = nav_item_frame(id, SharedString::from(label), depth, selected, enabled, cx)
        .text_color(fg)
        .child(
            div()
                .flex_shrink_0()
                .w(px(column))
                .flex()
                .justify_center()
                .children(icon.map(|i| glyph(i, 16., fg))),
        );
    if let Some(on_click) = &on_click {
        let on_click = on_click.clone();
        item = item.on_click(move |_, window, cx| on_click(window, cx));
    }
    if compact {
        item = item
            .tooltip(crate::kit::feedback::fluent_tooltip(label))
            .tooltip_show_delay(crate::kit::feedback::TOOLTIP_SHOW_DELAY);
    } else {
        item = item.child(
            div()
                .id("nav-label")
                .test_support()
                .flex_1()
                .min_w_0()
                .ms(px(4.), cx)
                .child(label),
        );
        if let Some(open) = expanded {
            item = item
                .aria_expanded(open)
                .child(div().w(px(32.)).flex().justify_center().child(glyph(
                    if open {
                        "fluent/chevron-up.svg"
                    } else {
                        "fluent/chevron-down.svg"
                    },
                    8.,
                    fg,
                )));
        }
    }
    if !enabled {
        return A11yDisabled(item).test_support().into_any_element();
    }
    let item = item.test_support();
    keyboard_focus(key, move |focus| item.track_focus(focus).into_any_element())
}

/// Marks an element's accessibility node disabled, so assistive technology
/// does not offer a disabled item as actionable (GPUI has no
/// `aria_disabled`). It adds no layout node.
struct A11yDisabled<E>(E);

impl<E: gpui_kit::InteractiveElement> gpui_kit::InteractiveElement for A11yDisabled<E> {
    fn interactivity(&mut self) -> &mut gpui_kit::Interactivity {
        self.0.interactivity()
    }
}

impl<E: gpui_kit::Element> gpui_kit::Element for A11yDisabled<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.0.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.0.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&gpui_kit::GlobalElementId>,
        inspector: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui_kit::LayoutId, Self::RequestLayoutState) {
        self.0.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&gpui_kit::GlobalElementId>,
        inspector: Option<&gpui_kit::InspectorElementId>,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.0.prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&gpui_kit::GlobalElementId>,
        inspector: Option<&gpui_kit::InspectorElementId>,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .paint(id, inspector, bounds, layout, prepaint, window, cx)
    }

    fn a11y_role(&self) -> Option<Role> {
        self.0.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut gpui_kit::accesskit::Node) {
        self.0.write_a11y_info(node);
        node.set_disabled();
    }

    fn a11y_synthetic_children(
        &mut self,
        prepaint: &mut Self::PrepaintState,
        builder: &mut gpui_kit::A11ySubtreeBuilder,
    ) {
        self.0.a11y_synthetic_children(prepaint, builder);
    }
}

/// The NavigationViewItem surface shared by [`nav_view_item`] and
/// [`nav_view_item_content`]: margin, height, corners, text and the
/// hover, pressed and selected fills.
fn nav_item_frame(
    id: ElementId,
    label: SharedString,
    depth: usize,
    selected: bool,
    enabled: bool,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let subtle = theme::subtle_fill_secondary(cx);
    let pressed = theme::subtle_fill_tertiary(cx);
    let item = div()
        .id(id)
        .role(Role::TreeItem)
        .aria_label(label)
        .aria_selected(selected)
        .relative()
        .mx(px(4.))
        .my(px(2.))
        .min_h(px(36.))
        .rounded(px(4.))
        .flex()
        .flex_row()
        .items_center()
        .ps(px(31. * depth as f32), cx)
        .text_size(px(14.))
        .line_height(px(20.))
        .text_color(cx.theme().foreground);
    let item = if enabled {
        item.hover(move |s| s.bg(subtle))
            .active(move |s| s.bg(pressed))
    } else {
        item
    };
    if selected { item.bg(subtle) } else { item }
}

/// A [`nav_view_item`] whose parts the caller builds, for an item with live
/// content such as a network: `icon` sits in the 40 px compact column (an
/// [`InfoBadge`] dot, say), `label` after it with the 4 px start margin
/// (`None` in a compact pane, where only the icon shows), and `trailing`
/// after the label with 8 px gaps, as NavigationViewItem's InfoBadge sits at
/// the end of the row. `name` is the accessible name and the tooltip
/// (ToolTipService.ToolTip on the item). The selection pill is the pane's
/// [`nav_selection_indicator`].
#[allow(
    clippy::too_many_arguments,
    reason = "an item's parts; a struct would add a render level"
)]
#[inline(never)]
pub fn nav_view_item_content(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    icon: AnyElement,
    label: Option<AnyElement>,
    trailing: Vec<AnyElement>,
    selected: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let id = id.into();
    let key = id.clone();
    let name = name.into();
    let item = nav_item_frame(id, name.clone(), 0, selected, true, cx)
        .test_support()
        .tooltip(crate::kit::feedback::fluent_tooltip(name))
        .tooltip_show_delay(crate::kit::feedback::TOOLTIP_SHOW_DELAY)
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(
            div()
                .flex_shrink_0()
                .w(px(40.))
                .flex()
                .justify_center()
                .child(icon),
        )
        .children(label.map(|label| {
            div()
                .flex_1()
                .min_w_0()
                .ms(px(4.), cx)
                .me(px(8.), cx)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(label))
                .children(trailing)
        }));
    keyboard_focus(key, move |focus| item.track_focus(focus).into_any_element())
}

/// NavigationViewItemHeader (NavigationView.xaml): a 40 px row with the
/// label 16 px in (NavigationViewItemInnerHeaderMargin 16,0) in
/// NavigationViewItemHeaderTextStyle (14 px SemiBold) and
/// `TextFillColorSecondary`. A compact pane collapses it to no height
/// (HeaderTextCollapsed), keeping the group semantics. The open height
/// equals [`NAV_ITEM_STRIDE`], so headers and items share one slot grid.
pub fn group_header(id: &'static str, label: &'static str, compact: bool, cx: &App) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Heading)
        .aria_label(label)
        .flex_shrink_0()
        .h(px(if compact { 0. } else { NAV_ITEM_STRIDE }))
        .overflow_hidden()
        .ps(px(16.), cx)
        .pe(px(16.), cx)
        .flex()
        .items_center()
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(theme::text_secondary(cx))
        .children((!compact).then(|| div().truncate().child(label)))
        .into_any_element()
}

#[derive(Clone, Copy)]
pub enum InfoBadge {
    Count(usize),
    Dot(crate::kit::feedback::Status),
    Icon(&'static str),
}

impl InfoBadge {
    pub fn render(self, id: impl Into<ElementId>, label: SharedString, cx: &App) -> AnyElement {
        let fg = theme::text_on_accent(cx);
        let pill = div()
            .id(id)
            .test_support()
            .role(Role::Status)
            .aria_label(label)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme::accent_fill(ControlState::Rest, cx))
            .text_color(fg);
        match self {
            Self::Dot(status) => pill
                .size(px(8.))
                .bg(crate::kit::feedback::status_colors(status, cx).0),
            Self::Count(n) => pill
                .min_w(px(18.))
                .min_h(px(18.))
                .px(px(4.))
                .text_size(px(12.))
                .child(n.to_string()),
            Self::Icon(path) => pill.size(px(18.)).child(glyph(path, 12., fg)),
        }
        .into_any_element()
    }
}

/// Where a selectable pane row starts: `Body` px down the scrolling items
/// (before scrolling), or `Footer` px down the fixed footer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PaneSlot {
    Body(f32),
    Footer(f32),
}

/// The pane's selection indicator transition from row `from` to row `to`.
///
/// Matches WinUI's `NavigationView::AnimateSelectionChanged`
/// (`NavigationView.cpp:2239-2483`): when `from_level == to_level` both the
/// outgoing and incoming pills play `PlayIndicatorAnimations` (600 ms
/// stretch-and-shrink, outgoing fading 1→0 over 200–600 ms); when
/// `from_level != to_level` they play `PlayIndicatorNonSameLevelAnimations`
/// (in-place Scale.Y 1→0 and 0→1 from the edge facing the other item). Each
/// pill is clipped to its own list (body viewport or footer).
#[derive(Clone, Copy, Debug)]
pub struct PaneSelection {
    pub id: &'static str,
    pub from: PaneSlot,
    pub to: PaneSlot,
    /// Nesting depth of `from` (0 for top-level, 1 for first child level, …).
    pub from_level: usize,
    /// Nesting depth of `to`.
    pub to_level: usize,
}

/// What a pane builder returns: the scrolling items, the footer and the
/// selection, if a row is selected.
pub struct PaneParts {
    pub body: Vec<AnyElement>,
    pub footer: AnyElement,
    pub selection: Option<PaneSelection>,
}

/// Fill the available height, keeping the footer reachable when groups
/// overflow; the groups scroll in a Fluent [`scroll_viewer_area`].
///
/// The outgoing and incoming selection indicators are each clipped to their
/// own list (the body scroll viewport or the footer), matching WinUI's
/// `MenuItemsScrollViewer` / `FooterItemsScrollViewer` (`NavigationView.xaml:362-387`).
pub fn navigation_pane(
    id: &'static str,
    parts: PaneParts,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let handle = scroll_handle(id, window, cx);
    let viewport = handle.bounds().size.height;
    let scrolled = f32::from(handle.offset().y);
    // A row's key stays put while the items scroll, so scrolling never
    // restarts a slide; its shift places it in the pane. Footer keys sit far
    // below any body row so the two never collide.
    const FOOTER: f32 = -1.0e6;
    let place = |slot: PaneSlot| match slot {
        PaneSlot::Body(top) => (top, scrolled, false),
        PaneSlot::Footer(top) => (FOOTER + top, f32::from(viewport) - FOOTER, true),
    };
    div()
        .id((ElementId::from(id), "pane"))
        .role(Role::Navigation)
        .relative()
        .overflow_hidden()
        .h_full()
        .flex()
        .flex_col()
        .child(scroll_viewer_area(
            id,
            ScrollSize::Fill,
            &handle,
            div().children(parts.body),
            cx,
        ))
        .child(div().flex_shrink_0().child(parts.footer))
        .children(parts.selection.map(|selection| {
            let (from, from_shift, from_footer) = place(selection.from);
            let (to, to_shift, to_footer) = place(selection.to);
            NavIndicator {
                id: selection.id,
                from,
                to,
                from_level: selection.from_level,
                to_level: selection.to_level,
                from_footer,
                to_footer,
                shift: (from_shift, to_shift),
                viewport: (viewport > px(0.)).then_some(f32::from(viewport)),
                color: theme::accent_fill(ControlState::Rest, cx),
            }
        }))
        .into_any_element()
}

/// Distance between the tops of two [`nav_view_item`]s: 36 px tall with a
/// 2 px margin above and below (NavigationViewItemOnLeftMinHeight,
/// NavigationViewItemButtonMargin 4,2).
pub const NAV_ITEM_STRIDE: f32 = 40.;

/// The pane's selection indicator, a 3x16 accent pill with 2 px corners
/// (NavigationViewSelectionIndicatorWidth/Height/Radius), 10 px into the
/// item at visible position `to`. Placed absolutely in a pane whose items
/// start `top` px down, 4 px in from its start edge.
///
/// Moving from item `from`, it plays WinUI's indicator animation
/// (NavigationView.cpp PlayIndicatorAnimations, 600 ms): for the first
/// third it stretches from the old item towards the new one on
/// cubic-bezier 0.9,0.1,1,0.2 (c_frame1point1/2), anchored at the old end;
/// for the rest it shrinks into the new item on 0.1,0.9,0.2,1
/// (c_frame2point1/2), anchored at the new end.
pub fn nav_selection_indicator(
    id: &'static str,
    top: f32,
    from: usize,
    to: usize,
    cx: &App,
) -> AnyElement {
    let slot = |ix: usize| top + ix as f32 * NAV_ITEM_STRIDE;
    nav_selection_indicator_at(id, slot(from), slot(to), cx)
}

/// A [`nav_selection_indicator`] between item slots that start `from` and
/// `to` px down the pane, for a pane whose rows are not one even grid.
pub fn nav_selection_indicator_at(id: &'static str, from: f32, to: f32, cx: &App) -> AnyElement {
    NavIndicator {
        id,
        from,
        to,
        from_level: 0,
        to_level: 0,
        from_footer: false,
        to_footer: false,
        shift: (0., 0.),
        viewport: None,
        color: theme::accent_fill(ControlState::Rest, cx),
    }
    .into_any_element()
}

const INDICATOR_SIZE: f32 = 16.;
const INDICATOR_DURATION: std::time::Duration = std::time::Duration::from_millis(600);
const INDICATOR_BASE_INSET: f32 = 4.;
const INDICATOR_LEVEL_INDENT: f32 = 31.;

/// Computed geometry and opacity of one selection indicator pill at progress `t`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PillFrame {
    top: f32,
    height: f32,
    opacity: f32,
    inset_s: f32,
}

fn clip_span(top: f32, height: f32, clip: Option<(f32, f32)>) -> (f32, f32) {
    match clip {
        Some((low, high)) => {
            let bottom = (top + height).clamp(low, high);
            let top = top.clamp(low, high);
            (top, (bottom - top).max(0.))
        }
        None => (top, height),
    }
}

/// WinUI `PlayIndicatorAnimations` (`NavigationView.cpp:2410-2483`) for
/// same-level transitions and `PlayIndicatorNonSameLevelAnimations`
/// (`NavigationView.cpp:2363-2386`) for different-level transitions.
/// Returns `(outgoing, incoming)` frames at normalized progress `t` in `[0, 1]`.
#[allow(
    clippy::too_many_arguments,
    reason = "pure frame calculation for both indicator pills"
)]
fn indicator_frames(
    from_y: f32,
    to_y: f32,
    from_level: usize,
    to_level: usize,
    from_clip: Option<(f32, f32)>,
    to_clip: Option<(f32, f32)>,
    t: f32,
) -> (PillFrame, PillFrame) {
    use gpui_kit::base::animation::cubic_bezier;
    let t = t.clamp(0., 1.);
    let down = from_y < to_y;
    let from_inset = INDICATOR_BASE_INSET + INDICATOR_LEVEL_INDENT * from_level as f32;
    let to_inset = INDICATOR_BASE_INSET + INDICATOR_LEVEL_INDENT * to_level as f32;

    if from_level == to_level {
        let distance = (to_y - from_y).abs();
        let (raw_top, raw_height) = if t < 1. / 3. {
            let grow = cubic_bezier(0.9, 0.1, 1., 0.2)(t * 3.) * distance;
            if down {
                (from_y, INDICATOR_SIZE + grow)
            } else {
                (from_y - grow, INDICATOR_SIZE + grow)
            }
        } else {
            let left = (1. - cubic_bezier(0.1, 0.9, 0.2, 1.)((t - 1. / 3.) * 1.5)) * distance;
            if down {
                (to_y - left, INDICATOR_SIZE + left)
            } else {
                (to_y, INDICATOR_SIZE + left)
            }
        };
        // Outgoing pill fades 1 → 0 between 200 ms (1/3) and 600 ms (1.0) on
        // c_frame2 (0.1, 0.9, 0.2, 1.0) (`NavigationView.cpp:2427-2438`).
        let out_opacity = if t <= 1. / 3. {
            1.
        } else {
            (1. - cubic_bezier(0.1, 0.9, 0.2, 1.)((t - 1. / 3.) * 1.5)).clamp(0., 1.)
        };
        let (out_top, out_h) = clip_span(raw_top, raw_height, from_clip);
        let (in_top, in_h) = clip_span(raw_top, raw_height, to_clip);
        (
            PillFrame {
                top: out_top,
                height: out_h,
                opacity: out_opacity,
                inset_s: from_inset,
            },
            PillFrame {
                top: in_top,
                height: in_h,
                opacity: 1.,
                inset_s: to_inset,
            },
        )
    } else {
        // Different-level path (`PlayIndicatorNonSameLevelAnimations`,
        // `NavigationView.cpp:2363-2386`): Scale.Y 1→0 in place on the old pill
        // and 0→1 in place on the new one, anchored at the edge facing the
        // other item, using Composition's default linear keyframe interpolation
        // (no custom easing function is passed at `:2373-2375`).
        let e = t;
        let out_raw_h = INDICATOR_SIZE * (1. - e);
        let out_raw_top = if down {
            from_y + INDICATOR_SIZE * e
        } else {
            from_y
        };
        let in_raw_h = INDICATOR_SIZE * e;
        let in_raw_top = if down {
            to_y
        } else {
            to_y + INDICATOR_SIZE * (1. - e)
        };
        let (out_top, out_h) = clip_span(out_raw_top, out_raw_h, from_clip);
        let (in_top, in_h) = clip_span(in_raw_top, in_raw_h, to_clip);
        (
            PillFrame {
                top: out_top,
                height: out_h,
                opacity: 1.,
                inset_s: from_inset,
            },
            PillFrame {
                top: in_top,
                height: in_h,
                opacity: 1.,
                inset_s: to_inset,
            },
        )
    }
}

#[derive(Clone, Copy)]
struct IndicatorState {
    from: f32,
    to: f32,
    from_level: usize,
    to_level: usize,
    from_footer: bool,
    to_footer: bool,
    started: Option<std::time::Instant>,
}

#[derive(IntoElement)]
struct NavIndicator {
    id: &'static str,
    /// The rows' keys: where they start, before `shift`.
    from: f32,
    to: f32,
    from_level: usize,
    to_level: usize,
    from_footer: bool,
    to_footer: bool,
    /// Added to `from` and `to` to place them, in px down the parent.
    shift: (f32, f32),
    /// The body viewport height, used to clip body pills to `[0, viewport]`
    /// and footer pills to `[viewport, ∞)`.
    viewport: Option<f32>,
    color: Hsla,
}

impl gpui_kit::RenderOnce for NavIndicator {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            from,
            to,
            from_level,
            to_level,
            from_footer,
            to_footer,
            shift,
            viewport,
            color,
        } = self;
        let asked_from = from;
        let now = cx.background_executor().now();
        // The pane can remount with the shell still reporting the previous
        // selection. Only start a transition observed by this mounted marker.
        let state = window.use_keyed_state((ElementId::from(id), "selection"), cx, |_, _| {
            IndicatorState {
                from: to,
                to,
                from_level: to_level,
                to_level,
                from_footer: to_footer,
                to_footer,
                started: None,
            }
        });
        let cur = state.update(cx, |s, cx| {
            if cx.reduce_motion() || from == to {
                *s = IndicatorState {
                    from: to,
                    to,
                    from_level: to_level,
                    to_level,
                    from_footer: to_footer,
                    to_footer,
                    started: None,
                };
            } else if s.to != to || s.to_level != to_level || s.to_footer != to_footer {
                *s = IndicatorState {
                    from,
                    to,
                    from_level,
                    to_level,
                    from_footer,
                    to_footer,
                    started: Some(now),
                };
            }
            if let Some(since) = s.started
                && now.saturating_duration_since(since) >= INDICATOR_DURATION
            {
                s.from = s.to;
                s.from_level = s.to_level;
                s.from_footer = s.to_footer;
                s.started = None;
            }
            *s
        });
        let clip_for = |is_footer: bool| {
            viewport.map(|vp| {
                if is_footer {
                    (vp, f32::INFINITY)
                } else {
                    (0., vp)
                }
            })
        };
        let to_clip = clip_for(cur.to_footer);
        let from_clip = clip_for(cur.from_footer);
        // The kept start is the asked one or, settled, the target itself.
        let from_shift = if cur.from == asked_from {
            shift.0
        } else {
            shift.1
        };
        // The pill sits 10 px into the item, below its 2 px top margin.
        let (from_y, to_y) = (cur.from + from_shift + 12., cur.to + shift.1 + 12.);
        let paint = |el_id: ElementId, frame: PillFrame| {
            div()
                .id(el_id)
                .test_support()
                .absolute()
                .inset_s(px(frame.inset_s), cx)
                .top(px(frame.top))
                .w(px(3.))
                .h(px(frame.height))
                .rounded(px(2.))
                .bg(color)
                .opacity(frame.opacity)
        };
        let Some(since) = cur.started else {
            let (top, height) = clip_span(to_y, INDICATOR_SIZE, to_clip);
            let inset_s = INDICATOR_BASE_INSET + INDICATOR_LEVEL_INDENT * cur.to_level as f32;
            return paint(
                ElementId::from(id),
                PillFrame {
                    top,
                    height,
                    opacity: 1.,
                    inset_s,
                },
            )
            .into_any_element();
        };
        window.request_animation_frame();
        let t =
            now.saturating_duration_since(since).as_secs_f32() / INDICATOR_DURATION.as_secs_f32();
        let (out_frame, in_frame) = indicator_frames(
            from_y,
            to_y,
            cur.from_level,
            cur.to_level,
            from_clip,
            to_clip,
            t,
        );
        div()
            .absolute()
            .inset_0()
            .child(paint(
                SharedString::from(format!("{id}-outgoing")).into(),
                out_frame,
            ))
            .child(paint(ElementId::from(id), in_frame))
            .into_any_element()
    }
}

/// WinUI BreadcrumbBar (BreadcrumbBar.xaml, BreadcrumbBar_themeresources):
/// 14 px items, line height 20, 1,3 padding, `TextFillColorPrimary` that
/// turns `TextFillColorSecondary` on hover and `TextFillColorTertiary`
/// pressed; each is followed by the E974 chevron at 12 px with 2,0 padding
/// (BreadcrumbBarChevronFontSize, BreadcrumbBarChevronPadding). The last
/// item is the current location and is not a button.
#[inline(never)]
pub fn breadcrumb_bar(
    id: &'static str,
    items: &[&'static str],
    on_click: IndexHandler,
    cx: &App,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let hover = theme::text_secondary(cx);
    let pressed = text_tertiary(cx);
    let last = items.len().saturating_sub(1);
    let mut bar = div()
        .id(id)
        .test_support()
        .role(Role::Navigation)
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .text_size(px(14.))
        .line_height(px(20.))
        .text_color(fg);
    for (ix, label) in items.iter().enumerate() {
        let item_id = SharedString::from(format!("{id}-{ix}"));
        if ix == last {
            bar = bar.child(
                div()
                    .id(item_id)
                    .test_support()
                    .aria_label(SharedString::from(*label))
                    .px(px(1.))
                    .py(px(3.))
                    .child(*label),
            );
            continue;
        }
        let on_click = on_click.clone();
        let crumb = div()
            .id(item_id.clone())
            .test_support()
            .role(Role::Link)
            .aria_label(SharedString::from(*label))
            .px(px(1.))
            .py(px(3.))
            .rounded(px(4.))
            .hover(move |s| s.text_color(hover))
            .active(move |s| s.text_color(pressed))
            .on_click(move |_, window, cx| on_click(ix, window, cx))
            .child(*label);
        bar = bar
            .child(keyboard_focus(item_id, move |focus| {
                crumb.track_focus(focus).into_any_element()
            }))
            .child(div().px(px(2.)).flex().items_center().child(glyph(
                "fluent/chevron-right.svg",
                12.,
                fg,
            )));
    }
    bar.into_any_element()
}

/// WinUI SelectorBar (SelectorBar.xaml, SelectorBar_themeresources): 0,4
/// padding, items with 12,10,12,7 padding (SelectorBarItemPadding) and 4 px
/// corners, 14 px text that turns `TextFillColorSecondary` on hover and
/// `TextFillColorTertiary` pressed. The selected item shows the accent
/// pill at its bottom centre: 4×3 scaled ×4 to 16×3
/// (SelectorBarItemPillWidth/Height, PillTransform ScaleX 4).
#[inline(never)]
pub fn selector_bar(
    id: &'static str,
    items: &[&'static str],
    selected: usize,
    on_select: IndexHandler,
    cx: &App,
) -> AnyElement {
    keyed_selector_bar(
        id,
        items
            .iter()
            .enumerate()
            .map(|(index, label)| {
                (
                    SharedString::from(format!("{id}-{index}")),
                    SharedString::from(*label),
                )
            })
            .collect(),
        selected,
        on_select,
        cx,
    )
}

/// A SelectorBar whose item identities remain stable when capabilities change.
///
/// The 16×3 px bottom accent pill slides between items on the same row using
/// WinUI's horizontal `PlayIndicatorAnimations` stretch-and-shrink curve
/// (`microsoft-ui-xaml/dev/NavigationView/NavigationView.cpp:2410-2483`, 600 ms:
/// first third stretches on `(0.9, 0.1, 1.0, 0.2)`, remaining two thirds shrink
/// into the target on `(0.1, 0.9, 0.2, 1.0)`). Under reduced motion it moves
/// immediately.
pub(crate) fn keyed_selector_bar(
    id: &'static str,
    items: Vec<(SharedString, SharedString)>,
    selected: usize,
    on_select: IndexHandler,
    cx: &App,
) -> AnyElement {
    SelectorBar {
        id,
        items,
        selected,
        on_select,
        fg: cx.theme().foreground,
        hover: theme::text_secondary(cx),
        pressed: text_tertiary(cx),
        accent: theme::accent_fill(ControlState::Rest, cx),
    }
    .into_any_element()
}

const SELECTOR_PILL_WIDTH: f32 = 16.;
const SELECTOR_PILL_HEIGHT: f32 = 3.;

/// Horizontal `PlayIndicatorAnimations` span `(left, width)` for a 16 px pill
/// moving from `from_x` to `to_x` at normalized progress `t` in `[0, 1]`
/// (`microsoft-ui-xaml/dev/NavigationView/NavigationView.cpp:2410-2483`).
fn selector_pill_span(from_x: f32, to_x: f32, t: f32) -> (f32, f32) {
    use gpui_kit::base::animation::cubic_bezier;
    let t = t.clamp(0., 1.);
    let right = from_x < to_x;
    let distance = (to_x - from_x).abs();
    if t < 1. / 3. {
        let grow = cubic_bezier(0.9, 0.1, 1., 0.2)(t * 3.) * distance;
        if right {
            (from_x, SELECTOR_PILL_WIDTH + grow)
        } else {
            (from_x - grow, SELECTOR_PILL_WIDTH + grow)
        }
    } else {
        let left = (1. - cubic_bezier(0.1, 0.9, 0.2, 1.)((t - 1. / 3.) * 1.5)) * distance;
        if right {
            (to_x - left, SELECTOR_PILL_WIDTH + left)
        } else {
            (to_x, SELECTOR_PILL_WIDTH + left)
        }
    }
}

#[derive(Default)]
struct SelectorPillState {
    bar_origin: Option<gpui_kit::Point<gpui_kit::Pixels>>,
    /// Relative `(pill_left, pill_bottom_y)` for each item slot measured on the
    /// last paint pass.
    slots: Vec<Option<(f32, f32)>>,
    current: Option<usize>,
    /// Active slide `(from_x, from_y, to_x, to_y, started)`.
    slide: Option<(f32, f32, f32, f32, std::time::Instant)>,
}

#[derive(gpui_kit::IntoElement)]
struct SelectorBar {
    id: &'static str,
    items: Vec<(SharedString, SharedString)>,
    selected: usize,
    on_select: IndexHandler,
    fg: gpui_kit::Hsla,
    hover: gpui_kit::Hsla,
    pressed: gpui_kit::Hsla,
    accent: gpui_kit::Hsla,
}

impl gpui_kit::RenderOnce for SelectorBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl gpui_kit::IntoElement {
        let count = self.items.len();
        let selected = self.selected;
        let now = cx.background_executor().now();
        let reduce = cx.reduce_motion();
        let state = window.use_keyed_state(
            SharedString::from(format!("{}-selector-pill", self.id)),
            cx,
            |_, _| SelectorPillState {
                slots: vec![None; count],
                current: Some(selected),
                ..Default::default()
            },
        );
        let animated_pill = state.update(cx, |s, _| {
            if s.slots.len() != count {
                s.slots.resize(count, None);
            }
            if s.current != Some(selected) {
                let prev = s.current;
                s.current = Some(selected);
                if !reduce
                    && let Some(from_ix) = prev
                    && let Some(Some((fx, fy))) = s.slots.get(from_ix)
                    && let Some(Some((tx, ty))) = s.slots.get(selected)
                    && (*fy - *ty).abs() < 2.
                    && (*fx - *tx).abs() >= 1.
                {
                    s.slide = Some((*fx, *fy, *tx, *ty, now));
                } else {
                    s.slide = None;
                }
            }
            if reduce {
                s.slide = None;
                return None;
            }
            if let Some((fx, _fy, tx, ty, since)) = s.slide {
                let elapsed = now.saturating_duration_since(since);
                if elapsed < INDICATOR_DURATION {
                    let t = elapsed.as_secs_f32() / INDICATOR_DURATION.as_secs_f32();
                    let (left, width) = selector_pill_span(fx, tx, t);
                    return Some((left, ty, width));
                }
                s.slide = None;
            }
            None
        });
        if animated_pill.is_some() {
            window.request_animation_frame();
        }
        let accent = self.accent;
        let bar_state = state.clone();
        let bar_probe = gpui_kit::canvas(
            move |bounds: gpui_kit::Bounds<gpui_kit::Pixels>, _, cx| {
                bar_state.update(cx, |s, _| {
                    s.bar_origin = Some(bounds.origin);
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let mut bar = div()
            .id(self.id)
            .test_support()
            .role(Role::TabList)
            .relative()
            .py(px(4.))
            .flex()
            .flex_row()
            .flex_wrap()
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(self.fg)
            .child(bar_probe);
        let show_static = animated_pill.is_none();
        for (ix, (item_id, label)) in self.items.into_iter().enumerate() {
            let on_select = self.on_select.clone();
            let key_select = on_select.clone();
            let is_selected = ix == selected;
            let hover = self.hover;
            let pressed = self.pressed;
            let slot_state = state.clone();
            let slot_probe = gpui_kit::canvas(
                move |bounds: gpui_kit::Bounds<gpui_kit::Pixels>, _, cx| {
                    slot_state.update(cx, |s, _| {
                        if let Some(origin) = s.bar_origin
                            && ix < s.slots.len()
                        {
                            let rel_left = f32::from(bounds.origin.x - origin.x)
                                + (f32::from(bounds.size.width) - SELECTOR_PILL_WIDTH) / 2.;
                            let rel_top = f32::from(bounds.origin.y - origin.y)
                                + f32::from(bounds.size.height)
                                - SELECTOR_PILL_HEIGHT;
                            s.slots[ix] = Some((rel_left, rel_top));
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0();
            let item = div()
                .id(item_id.clone())
                .test_support()
                .role(Role::Tab)
                .aria_label(label.clone())
                .aria_selected(is_selected)
                .relative()
                .pt(px(10.))
                .pb(px(7.))
                .px(px(12.))
                .rounded(px(4.))
                .hover(move |s| s.text_color(hover))
                .active(move |s| s.text_color(pressed))
                .on_key_down(move |event, window, cx| {
                    let target = match event.keystroke.key.as_str() {
                        "left" if ix > 0 => {
                            window.focus_prev(cx);
                            ix - 1
                        }
                        "right" if ix + 1 < count => {
                            window.focus_next(cx);
                            ix + 1
                        }
                        _ => return,
                    };
                    cx.stop_propagation();
                    key_select(target, window, cx);
                })
                .child(slot_probe)
                .child(label)
                .children((is_selected && show_static).then(|| {
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id(SharedString::from(format!("{}-indicator", self.id)))
                                .test_support()
                                .w(px(SELECTOR_PILL_WIDTH))
                                .h(px(SELECTOR_PILL_HEIGHT))
                                .rounded(px(1.5))
                                .bg(accent),
                        )
                }));
            bar = bar.child(keyboard_focus(item_id, move |focus| {
                let target = focus.clone();
                item.track_focus(focus)
                    .on_click(move |_, window, cx| {
                        target.focus(window, cx);
                        on_select(ix, window, cx);
                    })
                    .into_any_element()
            }));
        }
        if let Some((left, top, width)) = animated_pill {
            bar = bar.child(
                div()
                    .id(SharedString::from(format!("{}-indicator", self.id)))
                    .test_support()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(width))
                    .h(px(SELECTOR_PILL_HEIGHT))
                    .rounded(px(1.5))
                    .bg(accent),
            );
        }
        bar
    }
}

/// One tab of a [`tab_view`].
pub struct Tab {
    pub label: &'static str,
    pub icon: &'static str,
}

/// WinUI TabView (TabView.xaml, TabView_themeresources): the strip has 8 px
/// top padding (TabViewHeaderPadding); tabs are 100–240 px wide and at least
/// 32 tall (TabViewItemMinWidth/MaxWidth/MinHeight) with 8,3,4,3 padding, a
/// 16 px icon 10 px before 12 px text (TabViewItemHeaderIconSize,
/// HeaderIconMargin, HeaderFontSize) and a 32×24 close button with a 12 px
/// glyph (TabViewItemHeaderCloseButtonWidth/Height, CloseFontSize).
/// Unselected tabs are transparent, `LayerOnMicaBaseAltFillColorSecondary`
/// on hover and `…Default` pressed, divided by 1 px `DividerStrokeColorDefault`
/// lines with 8 px vertical margin (TabViewItemSeparatorMargin). The
/// selected tab is `SolidBackgroundFillColorTertiary` with
/// `CardStrokeColorDefault` on its top and sides, 8 px top corners
/// (OverlayCornerRadius), and joins the content below. The add button is
/// 32×24 with a 12 px glyph (TabViewItemAddButtonWidth/Height/FontSize).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn tab_view(
    id: &'static str,
    tabs: &[Tab],
    selected: usize,
    on_select: IndexHandler,
    on_close: IndexHandler,
    on_add: impl Fn(&mut Window, &mut App) + 'static,
    content: AnyElement,
    cx: &App,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let hover = theme::winui_brush(cx, 0x0000000A, 0xFFFFFF0F);
    let pressed = theme::winui_brush(cx, 0xFFFFFFB3, 0x3A3A3A73);
    let tertiary = crate::kit::dialogs::solid_tertiary(cx);
    let stroke = theme::card_stroke(cx);
    let subtle = theme::subtle_fill_secondary(cx);
    let subtle_pressed = theme::subtle_fill_tertiary(cx);
    let small_button = |bid: SharedString, label: &'static str, glyph_path: &'static str| {
        div()
            .id(bid)
            .test_support()
            .role(Role::Button)
            .aria_label(SharedString::from(label))
            .flex_shrink_0()
            .w(px(32.))
            .h(px(24.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .hover(move |s| s.bg(subtle))
            .active(move |s| s.bg(subtle_pressed))
            .child(glyph(glyph_path, 12., fg))
    };
    let mut strip = div()
        .id(SharedString::from(format!("{id}-strip")))
        .test_support()
        .role(Role::TabList)
        .pt(px(8.))
        .flex()
        .flex_row()
        .items_end();
    for (ix, tab) in tabs.iter().enumerate() {
        let is_selected = ix == selected;
        // The divider sits between two unselected tabs.
        if ix > 0 && !is_selected && ix - 1 != selected {
            strip = strip.child(
                div()
                    .border_b_1()
                    .border_color(stroke)
                    .child(div().my(px(8.)).w(px(1.)).h(px(16.)).bg(divider(cx))),
            );
        } else if ix > 0 {
            strip = strip.child(
                div()
                    .self_stretch()
                    .w(px(1.))
                    .border_b_1()
                    .border_color(stroke),
            );
        }
        let tab_id = SharedString::from(format!("{id}-{ix}"));
        let close_id = SharedString::from(format!("{id}-{ix}-close"));
        let on_select = on_select.clone();
        let on_close = on_close.clone();
        let close = small_button(
            close_id.clone(),
            t!("control.close_tab"),
            "fluent/dismiss.svg",
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_close(ix, window, cx)
        });
        let mut header = div()
            .id(tab_id.clone())
            .test_support()
            .role(Role::Tab)
            .aria_label(SharedString::from(tab.label))
            .aria_selected(is_selected)
            .min_w(px(100.))
            .max_w(px(240.))
            .min_h(px(32.))
            .ps(px(8.), cx)
            .pe(px(4.), cx)
            .py(px(3.))
            .rounded_t(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(fg)
            .on_click(move |_, window, cx| on_select(ix, window, cx))
            .child(div().me(px(10.), cx).child(glyph(tab.icon, 16., fg)))
            .child(div().flex_1().min_w_0().truncate().child(tab.label))
            .child(div().ms(px(4.), cx).child(close));
        header = if is_selected {
            header
                .bg(tertiary)
                .border_1()
                .border_b_0()
                .border_color(stroke)
        } else {
            header
                .border_b_1()
                .border_color(stroke)
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(pressed))
        };
        strip = strip.child(keyboard_focus(tab_id, move |focus| {
            header.track_focus(focus).into_any_element()
        }));
    }
    let add_id = SharedString::from(format!("{id}-add"));
    let add = small_button(add_id.clone(), t!("control.add_tab"), "fluent/add.svg")
        .on_click(move |_, window, cx| on_add(window, cx));
    strip = strip
        .child(
            div()
                .ps(px(3.), cx)
                .pb(px(3.))
                .border_b_1()
                .border_color(stroke)
                .child(keyboard_focus(add_id, move |focus| {
                    add.track_focus(focus).into_any_element()
                })),
        )
        // The strip's bottom line runs on to the right edge; only the selected
        // tab has none, so it joins the content.
        .child(
            div()
                .flex_1()
                .self_stretch()
                .border_b_1()
                .border_color(stroke),
        );
    div()
        .id(id)
        .test_support()
        .flex()
        .flex_col()
        .child(strip)
        .child(
            div()
                .id(SharedString::from(format!("{id}-content")))
                .test_support()
                .role(Role::TabPanel)
                .p(px(16.))
                .min_h(px(120.))
                .bg(tertiary)
                .border_1()
                .border_t_0()
                .border_color(stroke)
                .rounded_b(px(8.))
                .text_size(px(14.))
                .line_height(px(20.))
                .text_color(fg)
                .child(content),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Hsla, TestAppContext, component::ActiveTheme as _};

    use crate::kit::dialogs;
    use crate::kit::feedback::{Status, status_colors};
    use crate::kit::progress::{ProgressState, indicator_color};
    use crate::theme::{self, ControlState, contrast};

    #[gpui_kit::test]
    fn nav_marker_skips_stale_slide_on_mount_and_under_reduced_motion(cx: &mut TestAppContext) {
        use gpui_kit::{
            AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, Window,
            WindowOptions, div, px, test::TestWindowExt as _,
        };
        struct Pane {
            shown: bool,
            from: usize,
            to: usize,
        }
        impl Render for Pane {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().relative().size_full().children(
                    self.shown.then(|| {
                        super::nav_selection_indicator("marker", 0., self.from, self.to, cx)
                    }),
                )
            }
        }
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(false);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Pane {
                    shown: true,
                    from: 0,
                    to: 3,
                })
            })
        });
        let (handle, pane) = cx.foreground_executor().block_test(open).unwrap();
        let mut render = |shown, from, to, reduced| {
            cx.update_window(handle, |_, w, cx| {
                cx.set_reduce_motion(reduced);
                pane.update(cx, |pane, cx| {
                    pane.shown = shown;
                    pane.from = from;
                    pane.to = to;
                    cx.notify();
                });
                w.render_frame(cx);
                w.try_find("marker").map(|marker| marker.bounds())
            })
            .unwrap()
        };
        let initial = render(true, 0, 3, false).unwrap();
        assert_eq!(initial.top(), px(12. + 3. * super::NAV_ITEM_STRIDE));
        let reduced = render(true, 3, 1, true).unwrap();
        assert_eq!(reduced.top(), px(12. + super::NAV_ITEM_STRIDE));
        assert_eq!(reduced.size.height, px(16.));
        assert_eq!(render(true, 3, 1, false), Some(reduced));
        assert_eq!(render(false, 3, 1, false), None);
        assert_eq!(render(true, 3, 1, false), Some(reduced));
    }

    #[test]
    fn indicator_same_level_and_different_level_match_winui_paths() {
        // Same level: stretches over 0..200 ms, shrinks 200..600 ms; outgoing
        // fades 1 → 0 between 200 ms and 600 ms.
        let (out_0, in_0) = super::indicator_frames(12., 172., 0, 0, None, None, 0.);
        assert_eq!(out_0.top, 12.);
        assert_eq!(out_0.height, 16.);
        assert_eq!(out_0.opacity, 1.);
        assert_eq!(in_0.opacity, 1.);

        let (out_200, in_200) = super::indicator_frames(12., 172., 0, 0, None, None, 1. / 3.);
        assert!((out_200.height - 176.).abs() < 1.);
        assert_eq!(out_200.opacity, 1.);
        assert_eq!(in_200.top, out_200.top);
        assert_eq!(in_200.height, out_200.height);

        let (out_400, in_400) = super::indicator_frames(12., 172., 0, 0, None, None, 2. / 3.);
        assert!(out_400.opacity > 0. && out_400.opacity < 0.5);
        assert_eq!(in_400.opacity, 1.);
        assert!(in_400.height < out_200.height && in_400.height > 16.);

        let (out_600, in_600) = super::indicator_frames(12., 172., 0, 0, None, None, 1.);
        assert_eq!(out_600.opacity, 0.);
        assert_eq!(in_600.top, 172.);
        assert_eq!(in_600.height, 16.);

        // Different level (nested → top-level): in-place Scale.Y shrink/grow,
        // each anchored at the edge facing the other item, with distinct X inset.
        let (out_diff, in_diff) = super::indicator_frames(132., 12., 1, 0, None, None, 0.25);
        assert_eq!(out_diff.inset_s, 35.);
        assert_eq!(in_diff.inset_s, 4.);
        // Moving up: outgoing shrinks upward toward its top edge; incoming grows
        // upward from its bottom edge.
        assert_eq!(out_diff.top, 132.);
        assert!(out_diff.height < 16. && out_diff.height > 0.);
        assert!((in_diff.top + in_diff.height - 28.).abs() < 0.01);
        assert!(in_diff.height < 16. && in_diff.height > 0.);

        // Body → Footer clipping: outgoing pill stays inside [0, 300],
        // incoming pill stays inside [300, ∞).
        let (out_clip, in_clip) = super::indicator_frames(
            12.,
            312.,
            0,
            0,
            Some((0., 300.)),
            Some((300., f32::INFINITY)),
            1. / 3.,
        );
        assert!(out_clip.top + out_clip.height <= 300.);
        assert!(in_clip.top >= 300.);
    }

    #[test]
    fn selector_pill_stretches_then_shrinks_along_horizontal_axis() {
        let (l0, w0) = super::selector_pill_span(20., 120., 0.);
        assert_eq!((l0, w0), (20., 16.));
        let (l_peak, w_peak) = super::selector_pill_span(20., 120., 1. / 3.);
        assert_eq!(l_peak, 20.);
        assert!((w_peak - 116.).abs() < 1.);
        let (l_mid, w_mid) = super::selector_pill_span(20., 120., 2. / 3.);
        assert!(l_mid > 20. && l_mid < 120.);
        assert!(w_mid > 16. && w_mid < w_peak);
        let (l_end, w_end) = super::selector_pill_span(20., 120., 1.);
        assert_eq!((l_end, w_end), (120., 16.));
        // Reverse direction stretches left first, then shrinks onto target.
        let (rl_peak, rw_peak) = super::selector_pill_span(120., 20., 1. / 3.);
        assert!((rl_peak - 20.).abs() < 1.);
        assert!((rw_peak - 116.).abs() < 1.);
        let (rl_end, rw_end) = super::selector_pill_span(120., 20., 1.);
        assert_eq!((rl_end, rw_end), (20., 16.));
    }

    #[gpui_kit::test]
    fn selector_bar_pill_slides_between_tabs_and_snaps_under_reduce_motion(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{
            AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, Styled as _,
            Window, WindowBounds, WindowOptions, div, px, size, test::TestWindowExt as _,
        };
        use std::time::Duration;

        struct Tabs {
            selected: usize,
        }
        impl Render for Tabs {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let entity = cx.entity().downgrade();
                div().p(px(16.)).child(super::selector_bar(
                    "sel",
                    &["Join room", "Create room"],
                    self.selected,
                    std::rc::Rc::new(move |ix, _, cx| {
                        let _ = entity.update(cx, |this, cx| {
                            this.selected = ix;
                            cx.notify();
                        });
                    }),
                    cx,
                ))
            }
        }

        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init_gallery(crate::preferences::ThemePreference::Light, cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(400.), px(120.)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Tabs { selected: 0 }),
            )
        });
        let handle = cx.foreground_executor().block_test(open).unwrap().0;
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let start = w.find("sel-indicator").bounds();
            w.click("sel-1", cx);
            w.render_frame(cx);
            cx.background_executor()
                .advance_clock(Duration::from_millis(200));
            w.render_frame(cx);
            let mid = w.find("sel-indicator").bounds();
            assert!(
                f32::from(mid.size.width) > 24.,
                "expected stretched pill mid-slide, got {:?}",
                mid
            );
            cx.background_executor()
                .advance_clock(Duration::from_millis(450));
            w.render_frame(cx);
            let end = w.find("sel-indicator").bounds();
            assert!(f32::from(end.origin.x) > f32::from(start.origin.x));
            assert!((f32::from(end.size.width) - 16.).abs() < 1.);

            // Reduced motion snaps immediately.
            cx.set_reduce_motion(true);
            w.click("sel-0", cx);
            w.render_frame(cx);
            let snapped = w.find("sel-indicator").bounds();
            assert!((f32::from(snapped.origin.x) - f32::from(start.origin.x)).abs() < 1.);
            assert!((f32::from(snapped.size.width) - 16.).abs() < 1.);
        })
        .unwrap();
    }

    /// On a fake clock, moving between nested and top-level items uses the
    /// in-place path and moving between Body and Footer clips each pill to
    /// its own list.
    #[gpui_kit::test]
    fn pane_indicator_clips_lists_and_splits_different_levels(cx: &mut TestAppContext) {
        use gpui_kit::{
            AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, Styled as _,
            Window, WindowBounds, WindowOptions, div, px, size, test::TestWindowExt as _,
        };
        use std::time::Duration;
        struct TwoListPane {
            from: super::PaneSlot,
            to: super::PaneSlot,
            from_level: usize,
            to_level: usize,
        }
        impl Render for TwoListPane {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let parts = super::PaneParts {
                    body: vec![div().h(px(300.)).w_full().into_any_element()],
                    footer: div().h(px(40.)).w_full().into_any_element(),
                    selection: Some(super::PaneSelection {
                        id: "p3-ind",
                        from: self.from,
                        to: self.to,
                        from_level: self.from_level,
                        to_level: self.to_level,
                    }),
                };
                div()
                    .size_full()
                    .child(super::navigation_pane("p3-pane", parts, window, cx))
            }
        }
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(false);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(260.), px(400.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|_| TwoListPane {
                        from: super::PaneSlot::Body(0.),
                        to: super::PaneSlot::Body(0.),
                        from_level: 0,
                        to_level: 0,
                    })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| w.render_frame(cx))
            .unwrap();
        // Body → Footer: outgoing stays in body viewport, incoming stays in footer.
        view.update(cx, |p, cx| {
            p.from = super::PaneSlot::Body(0.);
            p.to = super::PaneSlot::Footer(0.);
            cx.notify();
        });
        cx.update_window(handle, |_, w, cx| w.render_frame(cx))
            .unwrap();
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let viewport = w.find("p3-pane").bounds();
            let outgoing = w.find("p3-ind-outgoing").bounds();
            let incoming = w.find("p3-ind").bounds();
            assert!(outgoing.bottom() <= viewport.bottom() + px(0.5));
            assert!(incoming.top() >= viewport.bottom() - px(0.5));
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(450));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("p3-ind-outgoing").is_none());
            assert_eq!(w.find("p3-ind").bounds().size.height, px(16.));
        })
        .unwrap();
        // Different level (Footer level 0 → Body nested level 1): in-place grow
        // at indented X (35 px) and in-place shrink at level 0 X (4 px).
        view.update(cx, |p, cx| {
            p.from = super::PaneSlot::Footer(0.);
            p.to = super::PaneSlot::Body(80.);
            p.from_level = 0;
            p.to_level = 1;
            cx.notify();
        });
        cx.update_window(handle, |_, w, cx| w.render_frame(cx))
            .unwrap();
        cx.executor().advance_clock(Duration::from_millis(150));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let outgoing = w.find("p3-ind-outgoing").bounds();
            let incoming = w.find("p3-ind").bounds();
            assert_eq!(outgoing.left(), px(4.));
            assert_eq!(incoming.left(), px(35.));
            assert!(outgoing.size.height < px(16.) && outgoing.size.height > px(0.));
            assert!(incoming.size.height < px(16.) && incoming.size.height > px(0.));
        })
        .unwrap();
    }

    /// WinUI `AnimatedSettingsVisualSource` timings: −20° at 150 ms after
    /// hover, 360° at 650 ms after click release, jump to 0° on hover exit,
    /// and 0° under reduced motion.
    #[test]
    fn settings_gear_rotation_matches_winui_keyframes() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut gear = super::SettingsGearState::default();
        assert_eq!(gear.angle_deg(t0, false), (0., false));

        // Normal → PointerOver: 0° → −20° over 150 ms.
        gear.on_hover(true, t0);
        assert_eq!(gear.angle_deg(t0, false), (0., true));
        let (mid, animating) = gear.angle_deg(t0 + Duration::from_millis(75), false);
        assert!(animating && mid < 0. && mid > -20., "mid={mid}");
        assert_eq!(
            gear.angle_deg(t0 + Duration::from_millis(150), false),
            (-20., false)
        );
        // Reduced motion: always 0°, never animating.
        assert_eq!(
            gear.angle_deg(t0 + Duration::from_millis(75), true),
            (0., false)
        );
        assert_eq!(
            gear.angle_deg(t0 + Duration::from_millis(150), true),
            (0., false)
        );

        // PointerOver → Normal jumps back to 0°.
        gear.on_hover(false, t0 + Duration::from_millis(200));
        assert_eq!(
            gear.angle_deg(t0 + Duration::from_millis(200), false),
            (0., false)
        );

        // Hover, press, then release: −20° → 360° over 650 ms with fast start.
        let t1 = t0 + Duration::from_millis(300);
        gear.on_hover(true, t1);
        let t2 = t1 + Duration::from_millis(150);
        gear.on_press(t2);
        assert_eq!(gear.angle_deg(t2, false), (-20., false));
        let t3 = t2 + Duration::from_millis(50);
        gear.on_release(t3);
        let (at_0, a0) = gear.angle_deg(t3, false);
        assert!(a0 && (at_0 - -20.).abs() < 0.01, "at_0={at_0}");
        let (at_100, a1) = gear.angle_deg(t3 + Duration::from_millis(100), false);
        assert!(a1 && at_100 > 100., "fast ease-out start: {at_100}");
        // Re-pressing and releasing mid-spin keeps the spin running with no
        // jump back to −20°.
        let t_mid = t3 + Duration::from_millis(200);
        let (before_repress, _) = gear.angle_deg(t_mid, false);
        gear.on_press(t_mid);
        gear.on_release(t_mid + Duration::from_millis(20));
        let (after_release, still) = gear.angle_deg(t_mid + Duration::from_millis(20), false);
        assert!(still && after_release >= before_repress);
        assert_eq!(
            gear.angle_deg(t3 + Duration::from_millis(650), false),
            (360., false)
        );
        assert_eq!(
            gear.angle_deg(t3 + Duration::from_millis(200), true),
            (0., false)
        );
    }

    /// A disabled command item is reported disabled, takes no click and is
    /// no Tab stop; enabled, it is none of these.
    #[gpui_kit::test]
    fn a_disabled_command_item_is_reported_disabled_and_inert(cx: &mut TestAppContext) {
        use gpui_kit::{
            AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, Window,
            WindowOptions, div, test::TestWindowExt as _,
        };
        use std::{cell::Cell, rc::Rc};
        struct Pane {
            enabled: bool,
            clicks: Rc<Cell<usize>>,
        }
        impl Render for Pane {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let clicks = self.clicks.clone();
                div().size_full().child(super::nav_command_item(
                    "new",
                    "fluent/add.svg",
                    "New",
                    false,
                    self.enabled,
                    false,
                    move |_, _| clicks.set(clicks.get() + 1),
                    cx,
                ))
            }
        }
        let clicks = Rc::new(Cell::new(0));
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            let clicks = clicks.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Pane {
                    enabled: false,
                    clicks,
                })
            })
        });
        let (handle, pane) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find("new").disabled(), Some(true));
            w.click("new", cx);
            w.press("tab", cx);
            w.render_frame(cx);
            assert_ne!(w.find("new").focused(), Some(true));
            pane.update(cx, |pane, cx| {
                pane.enabled = true;
                cx.notify();
            });
            w.render_frame(cx);
            assert_ne!(w.find("new").disabled(), Some(true));
            w.click("new", cx);
        })
        .unwrap();
        assert_eq!(clicks.get(), 1);
    }

    /// `top` composited over the opaque `bottom`, as 0xRRGGBB.
    fn over(top: Hsla, bottom: Hsla) -> u32 {
        let (t, b) = (top.to_rgb(), bottom.to_rgb());
        let mix = |a: f32, z: f32| ((a * t.a + z * (1. - t.a)).clamp(0., 1.) * 255.).round() as u32;
        mix(t.r, b.r) << 16 | mix(t.g, b.g) << 8 | mix(t.b, b.b)
    }

    /// Text in the FL5 gallery controls meets WCAG AA (4.5:1) on the fills
    /// it sits on, and the accent selection pills and the scroll bar thumb
    /// reach 3:1 against theirs.
    /// Pressed text (TextFillColorTertiary) is a momentary WinUI state and
    /// disabled text is exempt, so neither is checked.
    #[gpui_kit::test]
    fn fl5_text_and_fills_are_readable_in_both_themes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::install_palette(cx);
            for mode in [
                gpui_kit::component::ThemeMode::Light,
                gpui_kit::component::ThemeMode::Dark,
            ] {
                gpui_kit::component::Theme::change(mode, None, cx);
                let fg = cx.theme().foreground;
                let page = cx.theme().background;
                let card = cx.theme().popover;
                let base = dialogs::solid_base(cx);
                let tertiary = dialogs::solid_tertiary(cx);
                let layer = over(dialogs::layer_alt(cx), base);
                let accent = theme::accent_fill(ControlState::Rest, cx);
                for surface in [page, card] {
                    let selected = over(theme::subtle_fill_secondary(cx), surface);
                    let pairs = [
                        ("text on surface", over(fg, surface), over(surface, surface)),
                        (
                            "secondary text",
                            over(theme::text_secondary(cx), surface),
                            over(surface, surface),
                        ),
                        ("selected nav item", over(fg, surface), selected),
                        (
                            "Expander content",
                            over(fg, surface),
                            over(theme::card_fill_secondary(cx), surface),
                        ),
                        (
                            "Expander header",
                            over(fg, surface),
                            over(theme::card_fill(cx), surface),
                        ),
                    ];
                    for (what, text, fill) in pairs {
                        assert!(contrast(text, fill) >= 4.5, "{what} {mode:?}");
                    }
                    assert!(
                        contrast(over(accent, surface), selected) >= 3.,
                        "nav pill {mode:?}"
                    );
                    assert!(
                        contrast(over(accent, surface), over(surface, surface)) >= 3.,
                        "SelectorBar pill {mode:?}"
                    );
                    assert!(
                        contrast(
                            over(crate::kit::layout::scroll_thumb(cx), surface),
                            over(surface, surface)
                        ) >= 3.,
                        "scroll bar thumb {mode:?}"
                    );
                    for state in [
                        ProgressState::Running,
                        ProgressState::Paused,
                        ProgressState::Error,
                    ] {
                        assert!(
                            contrast(
                                over(indicator_color(state, cx), surface),
                                over(surface, surface)
                            ) >= 3.,
                            "{state:?} progress indicator {mode:?}"
                        );
                    }
                    for status in [
                        Status::Success,
                        Status::Caution,
                        Status::Critical,
                        Status::Informational,
                        Status::Neutral,
                    ] {
                        let (dot, fill) = status_colors(status, cx);
                        let fill = over(fill, surface);
                        assert!(
                            contrast(over(fg, surface), fill) >= 4.5,
                            "{status:?} badge text {mode:?}"
                        );
                        // The text carries the status; the coloured dots
                        // still reach 3:1. Neutral's SystemFillColorSolidNeutral
                        // dot is grey on grey by design and is left out.
                        assert!(
                            status == Status::Neutral || contrast(over(dot, surface), fill) >= 3.,
                            "{status:?} badge dot {mode:?}"
                        );
                    }
                }
                for (what, fill) in [
                    ("dialog body", layer),
                    ("dialog buttons", over(base, base)),
                    ("TabView / TeachingTip", over(tertiary, tertiary)),
                ] {
                    assert!(
                        contrast(over(fg, fill_hsla(fill)), fill) >= 4.5,
                        "{what} {mode:?}"
                    );
                }
            }
        });
    }

    fn fill_hsla(rgb: u32) -> Hsla {
        gpui_kit::rgb(rgb).into()
    }
}
