//! WinUI NavigationView on the left: the pane display modes, the pane
//! toggle, and the SplitView pane transition. Values come from
//! microsoft-ui-xaml (main 061fb6b): `controls/dev/NavigationView` and
//! `controls/dev/SplitView`, cited where used. The items, groups, footer and
//! selection indicator are the pieces in [`crate::kit::navigation`].

use std::time::Duration;

use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    base::{FocusTrapElement as _, LogicalStyledExt as _, animation::cubic_bezier},
    component::{Size, button::ButtonVariant},
    div, px,
};

use crate::i18n::t;
use crate::kit::ui::{BtnStyle, action_button_focusable};
use crate::theme;

/// `PaneDisplayMode` for the left pane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaneDisplayMode {
    /// Chosen from the width; see [`display_mode`].
    Auto,
    /// Always expanded.
    Left,
    /// Always the 48 px icon column.
    LeftCompact,
    /// Pane hidden behind the toggle button.
    LeftMinimal,
}

/// `NavigationViewDisplayMode`: how the pane is laid out now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayMode {
    Minimal,
    Compact,
    Expanded,
}

/// `CompactModeThresholdWidth` default (NavigationView.properties.cpp).
pub const COMPACT_MODE_THRESHOLD: f32 = 641.;
/// `ExpandedModeThresholdWidth` default (NavigationView.properties.cpp).
pub const EXPANDED_MODE_THRESHOLD: f32 = 1008.;
/// `CompactPaneLength` default (NavigationView.properties.cpp).
pub const COMPACT_PANE_LENGTH: f32 = 48.;
/// `OpenPaneLength` default (NavigationView.properties.cpp).
pub const OPEN_PANE_LENGTH: f32 = 320.;
/// `NavigationViewPaneHeaderRowMinHeight`.
const HEADER_ROW: f32 = 40.;

/// The display mode for `mode` at `width`, as NavigationView.cpp:1645-1660
/// decides it: Auto is Expanded from 1008 px, Minimal below 641 px (and
/// above 0), Compact between.
pub fn display_mode(mode: PaneDisplayMode, width: f32) -> DisplayMode {
    match mode {
        PaneDisplayMode::Auto if width >= EXPANDED_MODE_THRESHOLD => DisplayMode::Expanded,
        PaneDisplayMode::Auto if width > 0. && width < COMPACT_MODE_THRESHOLD => {
            DisplayMode::Minimal
        }
        PaneDisplayMode::Auto | PaneDisplayMode::LeftCompact => DisplayMode::Compact,
        PaneDisplayMode::Left => DisplayMode::Expanded,
        PaneDisplayMode::LeftMinimal => DisplayMode::Minimal,
    }
}

/// The owner's NavigationView state, kept in an entity so item handlers can
/// close an overlay pane after they navigate.
pub struct NavigationState {
    /// `IsPaneOpen` while Expanded: open is the full pane, closed the 48 px
    /// column (SplitView CompactInline).
    pub pane_open: bool,
    /// `IsPaneOpen` while Compact or Minimal: the pane over the content
    /// (SplitView CompactOverlay / Overlay).
    pub overlay_open: bool,
    display: Option<DisplayMode>,
    /// The pane transition in progress: target, start openness, start time.
    motion: Option<(bool, f32, std::time::Instant)>,
    /// How open the pane was last frame, 0 to 1.
    shown: f32,
    /// An overlay pane just closed: focus goes back to the pane toggle.
    restore_focus: bool,
}

impl Default for NavigationState {
    fn default() -> Self {
        Self {
            pane_open: true,
            overlay_open: false,
            display: None,
            motion: None,
            shown: 1.,
            restore_focus: false,
        }
    }
}

impl NavigationState {
    /// Closes an overlay pane, as NavigationView does when an item is
    /// invoked in Compact or Minimal mode (ClosePaneIfNeccessaryAfterItemIsClicked).
    /// Keyboard focus then returns to the pane toggle, as SplitView returns
    /// it to the element focused before the pane opened.
    pub fn close_overlay(&mut self) {
        self.restore_focus |= self.overlay_open;
        self.overlay_open = false;
    }

    /// The pane as last shown.
    pub fn display(&self) -> Option<DisplayMode> {
        self.display
    }
}

/// What the pane builder needs to know about this frame.
#[derive(Clone, Copy, Debug)]
pub struct PaneFrame {
    pub display: DisplayMode,
    /// Only the icon column shows: items drop labels, chevrons and headings.
    pub compact: bool,
}

/// The SplitView pane transition (SplitView_themeresources.xaml):
/// inline (Expanded) it opens and closes over 200 ms on spline
/// 0,0.35 0.15,1 (SplitViewPaneAnimationOpenDuration, transitions
/// ClosedCompactLeft ↔ OpenInlineLeft); as an overlay it opens over 350 ms
/// and closes over 120 ms on spline 0.1,0.9 0.2,1 (Closed[Compact]Left ↔
/// Open[Compact]OverlayLeft).
fn pane_motion(display: DisplayMode, open: bool) -> (Duration, fn(f32) -> f32) {
    fn inline(t: f32) -> f32 {
        cubic_bezier(0., 0.35, 0.15, 1.)(t)
    }
    fn overlay(t: f32) -> f32 {
        cubic_bezier(0.1, 0.9, 0.2, 1.)(t)
    }
    match (display, open) {
        (DisplayMode::Expanded, _) => (Duration::from_millis(200), inline),
        (_, true) => (Duration::from_millis(350), overlay),
        (_, false) => (Duration::from_millis(120), overlay),
    }
}

/// How open the pane is, 0 (closed) to 1 (open), on the SplitView curves.
/// A new display mode starts settled; only a change of `open` within one
/// mode animates, from wherever the pane is.
fn openness(
    state: &Entity<NavigationState>,
    display: DisplayMode,
    open: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let now = cx.background_executor().now();
    let reduce = cx.reduce_motion();
    let target = if open { 1. } else { 0. };
    let (f, running) = state.update(cx, |s, _| {
        let fresh = s.display != Some(display);
        s.display = Some(display);
        if fresh {
            // A new layout starts with its overlay closed and no motion;
            // closing it this way also returns focus to the toggle.
            s.close_overlay();
            let open = display == DisplayMode::Expanded && s.pane_open;
            s.motion = None;
            s.shown = if open { 1. } else { 0. };
            return (s.shown, false);
        }
        if reduce {
            s.motion = None;
            s.shown = target;
            return (target, false);
        }
        match s.motion {
            Some((to, _, _)) if to == open => {}
            _ if s.motion.is_none() && s.shown == target => return (target, false),
            _ => s.motion = Some((open, s.shown, now)),
        }
        let (to, from, start) = s.motion.expect("set above");
        let (duration, curve) = pane_motion(display, to);
        let t =
            (now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32()).min(1.);
        let goal = if to { 1. } else { 0. };
        let f = from + (goal - from) * curve(t);
        s.shown = f;
        if t >= 1. {
            s.motion = None;
        }
        (f, t < 1.)
    });
    if running {
        window.request_animation_frame();
    }
    f
}

/// WinUI NavigationView with a left pane.
///
/// - `width` is the NavigationView's own width, which picks the display
///   mode in [`PaneDisplayMode::Auto`].
/// - `pane` builds the pane body and its footer (Settings) for this frame.
/// - Expanded, the toggle collapses the pane to the 48 px column and the
///   content follows it; Compact, the toggle opens the pane over the
///   content; Minimal, only the toggle shows, in a 40 px row above the
///   content, and opens the pane over it. An overlay pane closes on a
///   press outside it (the light-dismiss layer) or Escape.
#[allow(
    clippy::too_many_arguments,
    reason = "the control's inputs; a builder would add a render level"
)]
#[inline(never)]
pub fn navigation_view(
    id: &'static str,
    state: &Entity<NavigationState>,
    mode: PaneDisplayMode,
    width: Pixels,
    open_pane_length: f32,
    title: SharedString,
    pane: impl FnOnce(PaneFrame, &mut Window, &mut App) -> (Vec<AnyElement>, AnyElement),
    content: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let display = display_mode(mode, f32::from(width));
    let open = {
        let s = state.read(cx);
        let fresh = s.display != Some(display);
        if display == DisplayMode::Expanded {
            s.pane_open
        } else {
            s.overlay_open && !fresh
        }
    };
    let f = openness(state, display, open, window, cx);
    let closed_len = if display == DisplayMode::Minimal {
        0.
    } else {
        COMPACT_PANE_LENGTH
    };
    let pane_w = closed_len + (open_pane_length - closed_len) * f;
    let compact = f == 0.;
    let overlay = display != DisplayMode::Expanded;
    // Opening an overlay pane moves focus into it and Tab stays inside it;
    // closing it returns focus to the toggle that opened it, unless the
    // page took focus meanwhile.
    let mut handle = |name: &str| {
        window
            .use_keyed_state(SharedString::from(format!("{id}-{name}")), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone()
    };
    let pane_focus = handle("pane-focus");
    let toggle_focus = handle("toggle-focus");
    let minimal_focus = handle("minimal-focus");
    let restore = state.update(cx, |s, _| {
        let restore = s.restore_focus && !s.overlay_open;
        s.restore_focus &= !restore;
        restore
    });
    if restore && (window.focused(cx).is_none() || pane_focus.contains_focused(window, cx)) {
        let target = if display == DisplayMode::Minimal {
            minimal_focus.clone()
        } else {
            toggle_focus.clone()
        };
        window.defer(cx, move |window, cx| window.focus(&target, cx));
    }

    let toggle = {
        let state = state.clone();
        let focus = pane_focus.clone();
        action_button_focusable(
            SharedString::from(format!("{id}-toggle")),
            if open {
                t!("kit.close_navigation")
            } else {
                t!("kit.open_navigation")
            },
            BtnStyle::new(ButtonVariant::Ghost, Size::Medium)
                .icon("fluent/navigation.svg")
                .icon_only(),
            &toggle_focus,
            move |_, window, cx| {
                let opened = state.update(cx, |s, _| {
                    if s.display == Some(DisplayMode::Expanded) {
                        s.pane_open = !s.pane_open;
                        false
                    } else if s.overlay_open {
                        s.close_overlay();
                        false
                    } else {
                        s.overlay_open = true;
                        true
                    }
                });
                if opened {
                    window.focus(&focus, cx);
                }
                window.refresh();
            },
        )
    };
    // PaneToggleButton: 40 px wide (PaneToggleButtonWidth) inside the 4 px
    // item margin, so its glyph lines up with the item icons.
    let header = |toggle: AnyElement, show_title: bool, cx: &App| {
        div()
            .flex_shrink_0()
            .h(px(HEADER_ROW))
            .flex()
            .flex_row()
            .items_center()
            .ps(px(4.), cx)
            .child(div().w(px(40.)).flex().justify_center().child(toggle))
            .children(show_title.then(|| {
                div()
                    .min_w_0()
                    .truncate()
                    .ps(px(8.), cx)
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(title.clone())
            }))
            .into_any_element()
    };

    let (body, footer) = pane(PaneFrame { display, compact }, window, cx);
    let pane_body = crate::kit::navigation::navigation_pane(id, body, footer, window, cx);

    // Labels never re-layout during the transition: the pane's contents keep
    // the open width and the pane clips them.
    let inner_w = if compact {
        closed_len
    } else {
        open_pane_length
    };
    let show_pane = display != DisplayMode::Minimal || f > 0.;
    let mut pane_el = div()
        .id(SharedString::from(format!("{id}-pane")))
        .test_support()
        .role(Role::Navigation)
        .aria_label(title.clone())
        .absolute()
        .top_0()
        .bottom_0()
        .inset_s(px(0.), cx)
        .w(px(pane_w))
        .overflow_hidden()
        .child(
            div()
                .w(px(inner_w))
                .h_full()
                .flex()
                .flex_col()
                .child(header(toggle, !compact, cx))
                .child(div().flex_1().min_h_0().child(pane_body)),
        );
    if overlay && f > 0. {
        // NavigationViewDefaultPaneBackground: in-app acrylic (its fallback
        // colour), over the content with the flyout stroke and shadow, and
        // the SplitView's OverlayCornerRadius (8) on its end corners.
        // It takes the pointer, so a press on it never reaches the
        // light-dismiss layer beneath.
        pane_el = pane_el
            .occlude()
            .rounded_e(px(8.), cx)
            .bg(theme::flyout_fill(cx))
            .border_e(px(1.), cx)
            .border_color(theme::flyout_stroke(cx))
            .shadow(crate::kit::dialogs::shadow16(cx));
    }

    // Inline, WinUI gives the content its final column at once and slides
    // it from the old pane edge (SplitView ContentTransform).
    let content_start = match display {
        DisplayMode::Expanded => {
            if open {
                open_pane_length
            } else {
                COMPACT_PANE_LENGTH
            }
        }
        DisplayMode::Compact => COMPACT_PANE_LENGTH,
        DisplayMode::Minimal => 0.,
    };
    let slide = if display == DisplayMode::Expanded {
        pane_w - content_start
    } else {
        0.
    };
    // The content goes straight into its positioned column, with no wrapper
    // level: every level costs main-thread stack in layout. Minimal's toggle
    // row is a sibling above it.
    let minimal = display == DisplayMode::Minimal;
    let body = div()
        .absolute()
        .top(px(if minimal { HEADER_ROW } else { 0. }))
        .bottom_0()
        .inset_s(px(content_start + slide), cx)
        .w(width - px(content_start))
        .flex()
        .flex_col()
        .child(content);
    let mut minimal_row = None;
    if minimal {
        let minimal_toggle = {
            let state = state.clone();
            let focus = pane_focus.clone();
            action_button_focusable(
                SharedString::from(format!("{id}-minimal-toggle")),
                t!("kit.open_navigation"),
                BtnStyle::new(ButtonVariant::Ghost, Size::Medium)
                    .icon("fluent/navigation.svg")
                    .icon_only(),
                &minimal_focus,
                move |_, window, cx| {
                    state.update(cx, |s, _| s.overlay_open = true);
                    window.focus(&focus, cx);
                    window.refresh();
                },
            )
        };
        minimal_row = Some(
            div()
                .absolute()
                .top_0()
                .inset_s(px(0.), cx)
                .w(width)
                .child(header(minimal_toggle, true, cx)),
        );
    }

    let mut root = div()
        .id(id)
        .test_support()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(body)
        .children(minimal_row);
    if overlay && open {
        let dismiss = state.clone();
        root = root.child(
            div()
                .id(SharedString::from(format!("{id}-light-dismiss")))
                .test_support()
                .absolute()
                .inset_0()
                .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
                    dismiss.update(cx, |s, _| s.close_overlay());
                    window.refresh();
                    cx.stop_propagation();
                }),
        );
        let escape = state.clone();
        root = root.on_key_down(move |event, window, cx| {
            if event.keystroke.key == "escape" {
                escape.update(cx, |s, _| s.close_overlay());
                window.refresh();
                cx.stop_propagation();
            }
        });
    }
    if show_pane {
        let pane_el = pane_el.track_focus(&pane_focus);
        // The trap takes the pane's own id: it stands in for the pane element.
        root = if overlay && open {
            root.child(pane_el.focus_trap(SharedString::from(format!("{id}-pane")), &pane_focus))
        } else {
            root.child(pane_el)
        };
    }
    root.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_follows_the_winui_width_thresholds() {
        let auto = |w| display_mode(PaneDisplayMode::Auto, w);
        assert_eq!(auto(640.), DisplayMode::Minimal);
        assert_eq!(auto(641.), DisplayMode::Compact);
        assert_eq!(auto(1007.), DisplayMode::Compact);
        assert_eq!(auto(1008.), DisplayMode::Expanded);
        // An unmeasured view is not Minimal (width > 0 in WinUI).
        assert_eq!(auto(0.), DisplayMode::Compact);
        for w in [300., 800., 1200.] {
            assert_eq!(
                display_mode(PaneDisplayMode::Left, w),
                DisplayMode::Expanded
            );
            assert_eq!(
                display_mode(PaneDisplayMode::LeftCompact, w),
                DisplayMode::Compact
            );
            assert_eq!(
                display_mode(PaneDisplayMode::LeftMinimal, w),
                DisplayMode::Minimal
            );
        }
    }
}
