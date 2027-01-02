//! WinUI ScrollBar (`mux/controls/dev/CommonStyles/ScrollBar_themeresources.xaml`
//! and `ScrollBar_Partial.cpp:748-775`).
//!
//! At rest the bar draws a 2 px panning thumb inset 2 px from the trailing
//! edge, auto-hiding after 2 s idle (`ScrollBarContractDelay`). Pointing at
//! the 12 px bar strip enters `ConsciousStates.Expanded`: after 0.40 s
//! (`ScrollBarExpandBeginTime`) the track (`AcrylicInAppFillColorDefault`
//! fallback) and both arrow repeat buttons fade 0→1 over 83 ms
//! (`ScrollBarOpacityChangeDuration`) while the thumb widens into the 12 px
//! bar (6 px visible pill, 3 px inset) over 167 ms (`ScrollBarExpandDuration`,
//! KeySpline 0,0,0,1). Leaving waits 0.50 s (`ScrollBarContractBeginTime`)
//! then contracts with the same durations.
//!
//! Supports thumb dragging, track-click paging, and arrow-button click +
//! hold-to-repeat. Replaces `gpui_component::scroll::Scrollbar` across every
//! kit scroll viewer while leaving `wheel_rule` and `one_axis` untouched.

use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, App, Bounds, DispatchPhase, ElementId, Entity, HitboxBehavior, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, PathBuilder, Pixels, Point, RenderOnce, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    UniformListScrollHandle, Window, base::animation::cubic_bezier, canvas, div, point, px,
};

use crate::kit::layout::scroll_thumb;
use crate::theme;

/// `ScrollBarSize` (`ScrollBar_themeresources.xaml`): 12 px track width/height.
pub(crate) const SCROLL_BAR_SIZE: f32 = 12.;
/// `VerticalSmallDecrease` / `HorizontalSmallDecrease` length (`ScrollBarSize`).
const ARROW_EXTENT: f32 = SCROLL_BAR_SIZE;
/// `ScrollBarVerticalThumbMinHeight` / `ScrollBarHorizontalThumbMinWidth`.
const MIN_THUMB_LEN: f32 = 30.;
/// WinUI `c_scrollPresenterLineDelta` / `ScrollViewerLineDelta` (16 px).
pub(crate) const LINE_STEP: f32 = 16.;

/// `ScrollBarExpandBeginTime` (`ScrollBar_themeresources.xaml:173-189`).
pub(crate) const EXPAND_BEGIN: Duration = Duration::from_millis(400);
/// `ScrollBarOpacityChangeDuration`: track and arrows fade 0↔1.
pub(crate) const OPACITY_DURATION: Duration = Duration::from_millis(83);
/// `ScrollBarExpandDuration`: thumb expands/contracts on KeySpline 0,0,0,1.
pub(crate) const EXPAND_DURATION: Duration = Duration::from_millis(167);
/// `ScrollBarContractBeginTime`: wait before collapsing after pointer leaves.
pub(crate) const CONTRACT_BEGIN: Duration = Duration::from_millis(500);
/// `ScrollBarContractDelay`: idle time before auto-hiding the rest thumb.
pub(crate) const IDLE_HIDE_DELAY: Duration = Duration::from_millis(2000);
const HIDE_FADE_DURATION: Duration = Duration::from_millis(250);
const ARROW_REPEAT_INITIAL: Duration = Duration::from_millis(400);
const ARROW_REPEAT_INTERVAL: Duration = Duration::from_millis(50);

/// `AcrylicInAppFillColorDefault` fallback (`#F9F9F9` light / `#2C2C2C` dark).
fn track_fill(cx: &App) -> Hsla {
    theme::winui_brush(cx, 0xF9F9F9FF, 0x2C2C2CFF)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Axis {
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ArrowDir {
    Dec,
    Inc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum BarPhase {
    #[default]
    Collapsed,
    Expanding {
        since: Instant,
        start_track: f32,
        start_thumb: f32,
    },
    Expanded,
    Contracting {
        since: Instant,
        start_track: f32,
        start_thumb: f32,
    },
}

#[derive(Clone, Copy, Debug)]
struct DragState {
    pointer_origin: f32,
    offset_origin: f32,
    track_span: f32,
    max_offset: f32,
    locked_corner: f32,
}

/// Visual state of the scrollbar at a given instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BarMetrics {
    /// Whole-bar visibility (auto-hides to 0 after 2 s idle).
    pub bar_opacity: f32,
    /// Track fill and arrow repeat buttons opacity (0 at rest, 1 expanded).
    pub track_opacity: f32,
    /// Thumb expansion progress 0 (rest) to 1 (expanded, KeySpline 0,0,0,1).
    pub thumb_expand: f32,
    /// Visible thumb pill thickness: 2 px at rest → 6 px expanded.
    pub thumb_thickness_px: f32,
    /// WinUI thumb container width (`ScrollBarSize` = 12 px when expanded).
    pub container_thickness_px: f32,
    /// True while interpolating so the element requests animation frames.
    pub needs_frame: bool,
    /// Remaining wait before the next delayed transition begins.
    pub next_wake: Option<Duration>,
}

/// Pure, clock-driven state machine for one WinUI ScrollBar.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScrollBarState {
    hovered: bool,
    hovered_arrow: Option<ArrowDir>,
    dragging: Option<DragState>,
    arrow_held: Option<(ArrowDir, u64)>,
    last_activity: Option<Instant>,
    last_offset: Option<Pixels>,
    phase: BarPhase,
    wake_gen: u64,
    scheduled_gen: u64,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0., 1.)
}

impl ScrollBarState {
    fn current_visuals(
        &self,
        now: Instant,
        reduce_motion: bool,
    ) -> (f32, f32, bool, Option<Duration>) {
        let ease = cubic_bezier(0., 0., 0., 1.);
        match self.phase {
            BarPhase::Collapsed => (0., 0., false, None),
            BarPhase::Expanded => (1., 1., false, None),
            BarPhase::Expanding {
                since,
                start_track,
                start_thumb,
            } => {
                let elapsed = now.saturating_duration_since(since);
                if elapsed < EXPAND_BEGIN {
                    return (
                        start_track,
                        start_thumb,
                        false,
                        Some(EXPAND_BEGIN - elapsed),
                    );
                }
                if reduce_motion {
                    return (1., 1., false, None);
                }
                let dt = elapsed - EXPAND_BEGIN;
                let track_t = (dt.as_secs_f32() / OPACITY_DURATION.as_secs_f32()).clamp(0., 1.);
                let thumb_t = (dt.as_secs_f32() / EXPAND_DURATION.as_secs_f32()).clamp(0., 1.);
                let track = lerp(start_track, 1., track_t);
                let thumb = lerp(start_thumb, 1., ease(thumb_t));
                let active = dt < EXPAND_DURATION;
                (track, thumb, active, None)
            }
            BarPhase::Contracting {
                since,
                start_track,
                start_thumb,
            } => {
                let elapsed = now.saturating_duration_since(since);
                if elapsed < CONTRACT_BEGIN {
                    return (
                        start_track,
                        start_thumb,
                        false,
                        Some(CONTRACT_BEGIN - elapsed),
                    );
                }
                if reduce_motion {
                    return (0., 0., false, None);
                }
                let dt = elapsed - CONTRACT_BEGIN;
                let track_t = (dt.as_secs_f32() / OPACITY_DURATION.as_secs_f32()).clamp(0., 1.);
                let thumb_t = (dt.as_secs_f32() / EXPAND_DURATION.as_secs_f32()).clamp(0., 1.);
                let track = lerp(start_track, 0., track_t);
                let thumb = lerp(start_thumb, 0., ease(thumb_t));
                let active = dt < EXPAND_DURATION;
                (track, thumb, active, None)
            }
        }
    }

    /// Observe an external scroll offset change (wheel, keyboard, programmatic).
    pub(crate) fn observe_offset(&mut self, offset: Pixels, now: Instant) {
        if let Some(prev) = self.last_offset
            && prev != offset
        {
            self.last_activity = Some(now);
            self.wake_gen = self.wake_gen.wrapping_add(1);
        }
        self.last_offset = Some(offset);
    }

    pub(crate) fn set_hovered(&mut self, hovered: bool, now: Instant, reduce_motion: bool) {
        if self.hovered == hovered {
            return;
        }
        self.hovered = hovered;
        if hovered {
            self.last_activity = Some(now);
            let (track, thumb, _, _) = self.current_visuals(now, reduce_motion);
            if track >= 1. && thumb >= 1. {
                self.phase = BarPhase::Expanded;
            } else {
                self.phase = BarPhase::Expanding {
                    since: now,
                    start_track: track,
                    start_thumb: thumb,
                };
            }
            self.wake_gen = self.wake_gen.wrapping_add(1);
        } else {
            self.hovered_arrow = None;
            if self.dragging.is_none() && self.arrow_held.is_none() {
                self.begin_contract(now, reduce_motion);
            }
        }
    }

    fn begin_contract(&mut self, now: Instant, reduce_motion: bool) {
        let (track, thumb, _, _) = self.current_visuals(now, reduce_motion);
        self.last_activity = Some(now);
        if track <= 0. && thumb <= 0. {
            self.phase = BarPhase::Collapsed;
        } else {
            self.phase = BarPhase::Contracting {
                since: now,
                start_track: track,
                start_thumb: thumb,
            };
        }
        self.wake_gen = self.wake_gen.wrapping_add(1);
    }

    /// Advance settled phases and compute the visual metrics at `now`.
    pub(crate) fn snapshot(&mut self, now: Instant, reduce_motion: bool) -> BarMetrics {
        let (track_opacity, thumb_expand, mut needs_frame, mut next_wake) =
            self.current_visuals(now, reduce_motion);
        match self.phase {
            BarPhase::Expanding { since, .. }
                if now.saturating_duration_since(since) >= EXPAND_BEGIN + EXPAND_DURATION =>
            {
                self.phase = BarPhase::Expanded;
            }
            BarPhase::Contracting { since, .. }
                if now.saturating_duration_since(since) >= CONTRACT_BEGIN + EXPAND_DURATION =>
            {
                self.phase = BarPhase::Collapsed;
                self.last_activity = Some(now);
            }
            _ => {}
        }
        let engaged = self.hovered
            || self.dragging.is_some()
            || self.arrow_held.is_some()
            || !matches!(self.phase, BarPhase::Collapsed);
        let bar_opacity = if engaged {
            1.
        } else if let Some(at) = self.last_activity {
            let idle = now.saturating_duration_since(at);
            if idle < IDLE_HIDE_DELAY {
                let rem = IDLE_HIDE_DELAY - idle;
                next_wake = Some(next_wake.map_or(rem, |w| w.min(rem)));
                1.
            } else if reduce_motion {
                0.
            } else {
                let fade = idle - IDLE_HIDE_DELAY;
                if fade < HIDE_FADE_DURATION {
                    needs_frame = true;
                    1. - (fade.as_secs_f32() / HIDE_FADE_DURATION.as_secs_f32()).clamp(0., 1.)
                } else {
                    0.
                }
            }
        } else {
            0.
        };
        BarMetrics {
            bar_opacity,
            track_opacity,
            thumb_expand,
            thumb_thickness_px: 2. + 4. * thumb_expand,
            container_thickness_px: 2. + (SCROLL_BAR_SIZE - 2.) * thumb_expand,
            needs_frame,
            next_wake,
        }
    }
}

/// Vertical Fluent ScrollBar bound to a [`ScrollHandle`] in a single-axis viewer.
pub(crate) fn vertical(id: &SharedString, handle: &ScrollHandle) -> AnyElement {
    FluentScrollBar {
        id: SharedString::from(format!("{id}-bar")),
        axis: Axis::Vertical,
        handle: handle.clone(),
        pair: None,
    }
    .into_any_element()
}

/// Horizontal Fluent ScrollBar bound to a [`ScrollHandle`] in a single-axis viewer.
pub(crate) fn horizontal(id: &SharedString, handle: &ScrollHandle) -> AnyElement {
    FluentScrollBar {
        id: SharedString::from(format!("{id}-bar")),
        axis: Axis::Horizontal,
        handle: handle.clone(),
        pair: None,
    }
    .into_any_element()
}

/// Horizontal Fluent ScrollBar paired with a perpendicular vertical bar in a 2D
/// viewer (such as `LogView`); reserves the bottom-right corner only while the
/// vertical bar is actually overflowing and expanded.
pub(crate) fn horizontal_paired(
    id: &SharedString,
    other_id: &SharedString,
    handle: &ScrollHandle,
) -> AnyElement {
    FluentScrollBar {
        id: SharedString::from(format!("{id}-bar")),
        axis: Axis::Horizontal,
        handle: handle.clone(),
        pair: Some(SharedString::from(format!("{other_id}-bar-state"))),
    }
    .into_any_element()
}

/// Vertical Fluent ScrollBar bound to a [`UniformListScrollHandle`].
pub(crate) fn vertical_uniform(id: &SharedString, handle: &UniformListScrollHandle) -> AnyElement {
    let base = handle.0.borrow().base_handle.clone();
    vertical(id, &base)
}

/// Vertical Fluent ScrollBar for a 2D `uniform_list` paired with a horizontal bar.
pub(crate) fn vertical_uniform_paired(
    id: &SharedString,
    other_id: &SharedString,
    handle: &UniformListScrollHandle,
) -> AnyElement {
    let base = handle.0.borrow().base_handle.clone();
    FluentScrollBar {
        id: SharedString::from(format!("{id}-bar")),
        axis: Axis::Vertical,
        handle: base,
        pair: Some(SharedString::from(format!("{other_id}-bar-state"))),
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct FluentScrollBar {
    id: SharedString,
    axis: Axis,
    handle: ScrollHandle,
    /// Keyed state ID of the perpendicular scrollbar when both axes are mounted
    /// in the same viewport (`None` for single-axis viewers).
    pair: Option<SharedString>,
}

fn axis_coord(p: Point<Pixels>, axis: Axis) -> f32 {
    match axis {
        Axis::Vertical => f32::from(p.y),
        Axis::Horizontal => f32::from(p.x),
    }
}

fn axis_extent(b: Bounds<Pixels>, axis: Axis) -> f32 {
    match axis {
        Axis::Vertical => f32::from(b.size.height),
        Axis::Horizontal => f32::from(b.size.width),
    }
}

fn scroll_by(handle: &ScrollHandle, axis: Axis, delta: f32) -> bool {
    let max = match axis {
        Axis::Vertical => f32::from(handle.max_offset().y),
        Axis::Horizontal => f32::from(handle.max_offset().x),
    };
    if max <= 0. {
        return false;
    }
    let off = handle.offset();
    let cur = axis_coord(off, axis);
    let next = (cur + delta).clamp(-max, 0.);
    if (next - cur).abs() < 0.01 {
        return false;
    }
    match axis {
        Axis::Vertical => handle.set_offset(point(off.x, px(next))),
        Axis::Horizontal => handle.set_offset(point(px(next), off.y)),
    }
    true
}

fn set_axis_offset(handle: &ScrollHandle, axis: Axis, value: f32) {
    let max = match axis {
        Axis::Vertical => f32::from(handle.max_offset().y),
        Axis::Horizontal => f32::from(handle.max_offset().x),
    };
    let clamped = value.clamp(-max.max(0.), 0.);
    let off = handle.offset();
    match axis {
        Axis::Vertical => handle.set_offset(point(off.x, px(clamped))),
        Axis::Horizontal => handle.set_offset(point(px(clamped), off.y)),
    }
}

fn arrow_triangle(axis: Axis, dir: ArrowDir, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if color.a <= 0.001 {
                return;
            }
            let cx = f32::from(bounds.origin.x + bounds.size.width / 2.);
            let cy = f32::from(bounds.origin.y + bounds.size.height / 2.);
            // Crisp 7×4 px filled triangle matching WinUI's ScrollBarButtonArrow.
            let mut path = PathBuilder::fill();
            match (axis, dir) {
                (Axis::Vertical, ArrowDir::Dec) => {
                    path.move_to(point(px(cx), px(cy - 2.)));
                    path.line_to(point(px(cx + 3.5), px(cy + 2.)));
                    path.line_to(point(px(cx - 3.5), px(cy + 2.)));
                }
                (Axis::Vertical, ArrowDir::Inc) => {
                    path.move_to(point(px(cx - 3.5), px(cy - 2.)));
                    path.line_to(point(px(cx + 3.5), px(cy - 2.)));
                    path.line_to(point(px(cx), px(cy + 2.)));
                }
                (Axis::Horizontal, ArrowDir::Dec) => {
                    path.move_to(point(px(cx - 2.), px(cy)));
                    path.line_to(point(px(cx + 2.), px(cy - 3.5)));
                    path.line_to(point(px(cx + 2.), px(cy + 3.5)));
                }
                (Axis::Horizontal, ArrowDir::Inc) => {
                    path.move_to(point(px(cx - 2.), px(cy - 3.5)));
                    path.line_to(point(px(cx + 2.), px(cy)));
                    path.line_to(point(px(cx - 2.), px(cy + 3.5)));
                }
            }
            path.close();
            if let Ok(built) = path.build() {
                window.paint_path(built, color);
            }
        },
    )
    .size_full()
    .into_any_element()
}

fn schedule_wake(
    state: &Entity<ScrollBarState>,
    delay: Duration,
    window: &mut Window,
    cx: &mut App,
) {
    let epoch = state.update(cx, |s, _| {
        if s.scheduled_gen == s.wake_gen {
            return None;
        }
        s.scheduled_gen = s.wake_gen;
        Some(s.wake_gen)
    });
    let Some(epoch) = epoch else { return };
    let weak = state.downgrade();
    let timer = cx.background_executor().timer(delay);
    window
        .spawn(cx, async move |cx| {
            timer.await;
            weak.update(cx, |s, cx| {
                if s.wake_gen == epoch {
                    s.wake_gen = s.wake_gen.wrapping_add(1);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
}

fn start_arrow_repeat(
    state: Entity<ScrollBarState>,
    handle: ScrollHandle,
    axis: Axis,
    dir: ArrowDir,
    window: &mut Window,
    cx: &mut App,
) {
    let step = match dir {
        ArrowDir::Dec => LINE_STEP,
        ArrowDir::Inc => -LINE_STEP,
    };
    let now = cx.background_executor().now();
    scroll_by(&handle, axis, step);
    let token = state.update(cx, |s, _| {
        s.last_activity = Some(now);
        s.wake_gen = s.wake_gen.wrapping_add(1);
        let token = s.wake_gen;
        s.arrow_held = Some((dir, token));
        token
    });
    window.refresh();
    let weak = state.downgrade();
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(ARROW_REPEAT_INITIAL).await;
            loop {
                let keep = weak
                    .update(cx, |s, cx| {
                        if s.arrow_held != Some((dir, token)) {
                            return false;
                        }
                        s.last_activity = Some(cx.background_executor().now());
                        scroll_by(&handle, axis, step);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                cx.background_executor().timer(ARROW_REPEAT_INTERVAL).await;
            }
        })
        .detach();
}

impl RenderOnce for FluentScrollBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            axis,
            handle,
            pair,
        } = self;
        let max_offset = match axis {
            Axis::Vertical => f32::from(handle.max_offset().y),
            Axis::Horizontal => f32::from(handle.max_offset().x),
        };
        if max_offset <= 0.5 {
            return div().into_any_element();
        }
        let now = cx.background_executor().now();
        let reduce_motion = cx.reduce_motion();
        let state =
            window.use_keyed_state(SharedString::from(format!("{id}-state")), cx, |_, _| {
                ScrollBarState::default()
            });
        // Lock the junction corner while dragging so a contracting perpendicular
        // scrollbar cannot shift `track_span` mid-drag.
        let corner = if let Some(drag) = state.read(cx).dragging {
            drag.locked_corner
        } else {
            let other_overflow = match axis {
                Axis::Vertical => f32::from(handle.max_offset().x) > 0.5,
                Axis::Horizontal => f32::from(handle.max_offset().y) > 0.5,
            };
            // Only yield the 12 px junction corner when a perpendicular bar is
            // mounted, actually overflows, and is currently expanded; single-axis
            // viewers and auto-hidden/collapsed perpendicular bars take 0 px.
            let other_expanded = pair
                .as_ref()
                .filter(|_| other_overflow)
                .is_some_and(|pair_key| {
                    let other = window
                        .use_keyed_state(pair_key.clone(), cx, |_, _| ScrollBarState::default());
                    other.read(cx).current_visuals(now, reduce_motion).0 > 0.01
                });
            if other_expanded { SCROLL_BAR_SIZE } else { 0. }
        };
        let bounds = handle.bounds();
        let viewport = (axis_extent(bounds, axis) - corner).max(0.);
        if viewport <= 0. {
            return div().into_any_element();
        }
        let offset = axis_coord(handle.offset(), axis);
        let metrics = state.update(cx, |s, _| {
            s.observe_offset(px(offset), now);
            s.snapshot(now, reduce_motion)
        });
        if metrics.needs_frame {
            window.request_animation_frame();
        } else if let Some(delay) = metrics.next_wake {
            schedule_wake(&state, delay, window, cx);
        }

        // Thumb geometry along the bar's main axis: WinUI keeps the 12 px
        // arrow rows reserved at opacity 0 so thumb length and travel never
        // shift while the thumb widens.
        let margin = ARROW_EXTENT;
        let usable = (viewport - 2. * margin).max(0.);
        let content_len = viewport + max_offset;
        let thumb_len = if content_len > 0. {
            ((viewport / content_len) * usable).clamp(MIN_THUMB_LEN.min(usable), usable)
        } else {
            usable
        };
        let scroll_ratio = (-offset / max_offset).clamp(0., 1.);
        let travel = (usable - thumb_len).max(0.);
        let thumb_start = margin + scroll_ratio * travel;
        let thumb_thickness = metrics.thumb_thickness_px;
        let thumb_inset = 2. + 1. * metrics.thumb_expand;
        let thumb_radius = thumb_thickness / 2.;

        let base_thumb = scroll_thumb(cx);
        let thumb_color = base_thumb.opacity(base_thumb.a * metrics.bar_opacity);
        let track_alpha = metrics.track_opacity * metrics.bar_opacity;
        let bg_color = track_fill(cx).opacity(track_alpha);

        let hovered_arrow = state.read(cx).hovered_arrow;
        let arrow_color = |dir: ArrowDir| {
            let base = if hovered_arrow == Some(dir) {
                base_thumb.opacity((base_thumb.a * 1.25).min(1.))
            } else {
                base_thumb
            };
            base.opacity(base.a * track_alpha)
        };

        let track_interactive = metrics.track_opacity > 0.01 && metrics.bar_opacity > 0.001;
        let thumb_interactive = metrics.bar_opacity > 0.001;

        let make_arrow = |dir: ArrowDir, suffix: &'static str| {
            let st_down = state.clone();
            let st_hover = state.clone();
            let h_down = handle.clone();
            let mut el = div()
                .id(SharedString::from(format!("{id}-{suffix}")))
                .test_support()
                .flex_shrink_0()
                .child(arrow_triangle(axis, dir, arrow_color(dir)));
            if track_interactive {
                el = el
                    .on_hover(move |over: &bool, window, cx| {
                        st_hover.update(cx, |s, _| {
                            if *over {
                                s.hovered_arrow = Some(dir);
                            } else if s.hovered_arrow == Some(dir) {
                                s.hovered_arrow = None;
                            }
                        });
                        window.refresh();
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        start_arrow_repeat(st_down.clone(), h_down.clone(), axis, dir, window, cx);
                    });
            }
            match axis {
                Axis::Vertical => el.w(px(SCROLL_BAR_SIZE)).h(px(ARROW_EXTENT)),
                Axis::Horizontal => el.w(px(ARROW_EXTENT)).h(px(SCROLL_BAR_SIZE)),
            }
        };

        let st_hover = state.clone();
        let st_drag = state.clone();
        let h_drag = handle.clone();
        let st_track = state.clone();
        let h_track = handle.clone();
        let st_global = state.clone();
        let h_global = handle.clone();

        // Non-blocking hitbox (`HitboxBehavior::Normal`): tracks hover entry/exit
        // while respecting occluding dialogs/menus above the scrollbar, without
        // blocking clicks on underlying controls while auto-hidden/collapsed.
        let drag_listener = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let st_move = st_global.clone();
                let st_hover_move = st_hover.clone();
                let h_move = h_global.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let over = hitbox.is_hovered(window);
                    let was_hovered = st_hover_move.read(cx).hovered;
                    if over != was_hovered {
                        let now = cx.background_executor().now();
                        let rm = cx.reduce_motion();
                        st_hover_move.update(cx, |s, _| s.set_hovered(over, now, rm));
                        window.refresh();
                    }
                    let Some(drag) = st_move.read(cx).dragging else {
                        return;
                    };
                    if drag.track_span <= 0. {
                        return;
                    }
                    let delta = axis_coord(event.position, axis) - drag.pointer_origin;
                    let ratio = delta / drag.track_span;
                    set_axis_offset(&h_move, axis, drag.offset_origin - ratio * drag.max_offset);
                    let now = cx.background_executor().now();
                    st_move.update(cx, |s, _| s.last_activity = Some(now));
                    window.refresh();
                });
                let st_up = st_global.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let changed = st_up.update(cx, |s, cx| {
                        let had = s.dragging.take().is_some() || s.arrow_held.take().is_some();
                        if had && !s.hovered {
                            s.begin_contract(cx.background_executor().now(), cx.reduce_motion());
                        }
                        had
                    });
                    if changed {
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .inset_0();

        // Thumb element positioned inside the 12 px bar. When auto-hidden
        // (`bar_opacity == 0`) it does not intercept `MouseDown`, allowing
        // clicks on underlying edge controls to pass through cleanly.
        let thumb_el = {
            let mut base = div()
                .id(SharedString::from(format!("{id}-thumb")))
                .test_support()
                .absolute()
                .rounded(px(thumb_radius))
                .bg(thumb_color);
            if thumb_interactive {
                base = base.on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let cur_off = axis_coord(h_drag.offset(), axis);
                        let now = cx.background_executor().now();
                        st_drag.update(cx, |s, _| {
                            s.last_activity = Some(now);
                            s.dragging = Some(DragState {
                                pointer_origin: axis_coord(ev.position, axis),
                                offset_origin: cur_off,
                                track_span: travel,
                                max_offset,
                                locked_corner: corner,
                            });
                        });
                        window.refresh();
                    },
                );
            }
            match axis {
                Axis::Vertical => base
                    .right(px(thumb_inset))
                    .top(px(thumb_start))
                    .w(px(thumb_thickness))
                    .h(px(thumb_len)),
                Axis::Horizontal => base
                    .bottom(px(thumb_inset))
                    .left(px(thumb_start))
                    .h(px(thumb_thickness))
                    .w(px(thumb_len)),
            }
        };

        // Track click area between the two arrows: page up/down only while the
        // expanded track is visible, so auto-hidden/collapsed strips never
        // swallow clicks meant for controls near the 12 px edge.
        let bar_origin = axis_coord(bounds.origin, axis);
        let mut track_el = div().id(SharedString::from(format!("{id}-track"))).flex_1();
        if track_interactive {
            track_el = track_el.on_mouse_down(
                MouseButton::Left,
                move |ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let local = axis_coord(ev.position, axis) - bar_origin;
                    let page = (viewport * 0.9).max(LINE_STEP);
                    let delta = if local < thumb_start { page } else { -page };
                    scroll_by(&h_track, axis, delta);
                    let now = cx.background_executor().now();
                    st_track.update(cx, |s, _| s.last_activity = Some(now));
                    window.refresh();
                },
            );
        }

        let bar = div()
            .id(ElementId::Name(id.clone()))
            .test_support()
            .absolute()
            .rounded(px(SCROLL_BAR_SIZE / 2.))
            .bg(bg_color)
            .flex()
            .child(drag_listener)
            .child(make_arrow(ArrowDir::Dec, "dec"))
            .child(track_el)
            .child(make_arrow(ArrowDir::Inc, "inc"))
            .child(thumb_el);

        match axis {
            Axis::Vertical => bar
                .top_0()
                .bottom(px(corner))
                .right_0()
                .w(px(SCROLL_BAR_SIZE))
                .flex_col()
                .into_any_element(),
            Axis::Horizontal => bar
                .left_0()
                .right(px(corner))
                .bottom_0()
                .h(px(SCROLL_BAR_SIZE))
                .flex_row()
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::layout::{ScrollSize, scroll_viewer_area, scroll_viewer_horizontal};
    use gpui_kit::{
        AppContext as _, Bounds, Context, Render, TestAppContext, WindowBounds, WindowOptions,
        size, test::TestWindowExt as _,
    };

    /// WinUI `ScrollBar_themeresources.xaml` timings on a fake clock:
    /// nothing changes before 0.40 s, track and arrows reach full opacity by
    /// 0.483 s, thumb reaches 12 px container (6 px visible pill) by 0.567 s,
    /// contraction starts at 0.50 s, and auto-hide clears after 2 s idle.
    #[test]
    fn winui_scrollbar_timings_on_fake_clock() {
        let t0 = Instant::now();
        let mut bar = ScrollBarState::default();
        assert_eq!(bar.snapshot(t0, false).bar_opacity, 0.);

        bar.set_hovered(true, t0, false);
        // Nothing changes before 0.40 s.
        for ms in [0, 200, 399] {
            let m = bar.snapshot(t0 + Duration::from_millis(ms), false);
            assert_eq!(m.track_opacity, 0., "track at {ms} ms");
            assert_eq!(m.thumb_expand, 0., "thumb at {ms} ms");
            assert_eq!(m.thumb_thickness_px, 2., "thickness at {ms} ms");
        }
        // Track and arrows at full opacity by 0.483 s; thumb still widening.
        let m483 = bar.snapshot(t0 + Duration::from_millis(483), false);
        assert_eq!(m483.track_opacity, 1.);
        assert!(m483.thumb_expand > 0. && m483.thumb_expand < 1.);
        // Thumb fully expanded (12 px bar, 6 px pill) by 0.567 s.
        let m567 = bar.snapshot(t0 + Duration::from_millis(567), false);
        assert_eq!(m567.track_opacity, 1.);
        assert_eq!(m567.thumb_expand, 1.);
        assert_eq!(m567.container_thickness_px, 12.);
        assert_eq!(m567.thumb_thickness_px, 6.);

        // Leave: contraction waits 0.50 s before anything changes.
        let t1 = t0 + Duration::from_millis(1000);
        bar.set_hovered(false, t1, false);
        let m_wait = bar.snapshot(t1 + Duration::from_millis(499), false);
        assert_eq!(m_wait.track_opacity, 1.);
        assert_eq!(m_wait.thumb_expand, 1.);
        let m_c_track = bar.snapshot(t1 + Duration::from_millis(583), false);
        assert_eq!(m_c_track.track_opacity, 0.);
        assert!(m_c_track.thumb_expand > 0. && m_c_track.thumb_expand < 1.);
        let m_c_done = bar.snapshot(t1 + Duration::from_millis(667), false);
        assert_eq!(m_c_done.track_opacity, 0.);
        assert_eq!(m_c_done.thumb_expand, 0.);
        assert_eq!(m_c_done.thumb_thickness_px, 2.);

        // Auto-hide after 2 s idle (ContractDelay) + 250 ms fade.
        let t_idle = t1 + Duration::from_millis(667);
        assert_eq!(
            bar.snapshot(t_idle + Duration::from_millis(1999), false)
                .bar_opacity,
            1.
        );
        assert_eq!(
            bar.snapshot(t_idle + Duration::from_millis(2250), false)
                .bar_opacity,
            0.
        );
    }

    struct ScrollFixture {
        v: ScrollHandle,
        h: ScrollHandle,
    }

    impl Render for ScrollFixture {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    scroll_viewer_area(
                        "v-box",
                        ScrollSize::Height(180.),
                        &self.v,
                        div()
                            .flex()
                            .flex_col()
                            .children((0..30).map(|_| div().flex_shrink_0().h(px(30.)).w_full())),
                        cx,
                    )
                    .w(px(240.)),
                )
                .child(
                    scroll_viewer_horizontal(
                        "h-box",
                        &self.h,
                        div()
                            .flex()
                            .flex_row()
                            .children((0..20).map(|_| div().flex_shrink_0().w(px(80.)).h(px(40.)))),
                        cx,
                    )
                    .w(px(240.)),
                )
        }
    }

    #[gpui_kit::test]
    fn arrow_clicks_scroll_one_line_and_hover_expands_thumb(cx: &mut TestAppContext) {
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(false);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(360.), px(360.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|_| ScrollFixture {
                        v: ScrollHandle::new(),
                        h: ScrollHandle::new(),
                    })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();
        let rest_thumb = cx
            .update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                let bounds = w.find("v-box-bar-thumb").bounds();
                assert_eq!(bounds.size.width, px(2.));
                w.hover("v-box-bar", cx);
                w.render_frame(cx);
                bounds
            })
            .unwrap();
        // Still 2 px before 0.40 s.
        cx.executor().advance_clock(Duration::from_millis(350));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find("v-box-bar-thumb").bounds().size.width, px(2.));
        })
        .unwrap();
        // Expanded by 0.567 s; thumb length and top stay fixed while widening.
        cx.executor().advance_clock(Duration::from_millis(250));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let expanded = w.find("v-box-bar-thumb").bounds();
            assert_eq!(expanded.size.width, px(6.));
            assert_eq!(expanded.top(), rest_thumb.top());
            assert_eq!(expanded.size.height, rest_thumb.size.height);
            // Clicking inc arrow scrolls down one line; dec arrow scrolls back.
            w.click("v-box-bar-inc", cx);
            w.render_frame(cx);
        })
        .unwrap();
        assert_eq!(view.read_with(cx, |v, _| v.v.offset().y), px(-LINE_STEP));
        cx.update_window(handle, |_, w, cx| {
            w.click("v-box-bar-dec", cx);
            w.render_frame(cx);
            w.hover("h-box-bar", cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click("h-box-bar-inc", cx);
            w.render_frame(cx);
        })
        .unwrap();
        assert_eq!(view.read_with(cx, |v, _| v.v.offset().y), px(0.));
        assert_eq!(view.read_with(cx, |v, _| v.h.offset().x), px(-LINE_STEP));
    }

    #[gpui_kit::test]
    fn auto_hidden_scrollbar_does_not_swallow_edge_clicks(cx: &mut TestAppContext) {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        struct EdgeButtonView {
            scroll: ScrollHandle,
            clicks: Arc<AtomicUsize>,
        }

        impl Render for EdgeButtonView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let clicks = self.clicks.clone();
                scroll_viewer_area(
                    "edge-scroll",
                    ScrollSize::Height(180.),
                    &self.scroll,
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id("edge-target")
                                .test_support()
                                .flex_shrink_0()
                                .w_full()
                                .h(px(48.))
                                .on_click(move |_, _, _| {
                                    clicks.fetch_add(1, Ordering::SeqCst);
                                }),
                        )
                        .children((0..20).map(|_| div().flex_shrink_0().h(px(30.)).w_full())),
                    cx,
                )
                .w(px(240.))
            }
        }

        let clicks = Arc::new(AtomicUsize::new(0));
        let clicks_clone = clicks.clone();
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(false);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(300.), px(240.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|_| EdgeButtonView {
                        scroll: ScrollHandle::new(),
                        clicks: clicks_clone,
                    })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let bar = w.find("edge-scroll-bar").bounds();
            let target = w.find("edge-target").bounds();
            // Move to and click directly inside the 12 px right-edge strip
            // covered by the auto-hidden/unexpanded scrollbar over `edge-target`.
            let edge_pt = point(bar.center().x, target.center().y);
            use gpui_kit::test::TestEventExt as _;
            w.pointer_move(edge_pt, None, cx);
            w.render_frame(cx);
            w.pointer_down(edge_pt, MouseButton::Left, cx);
            w.pointer_up(edge_pt, MouseButton::Left, cx);
            w.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            clicks.load(Ordering::SeqCst),
            1,
            "auto-hidden scrollbar must not swallow MouseDown on edge controls"
        );
        assert_eq!(
            view.read_with(cx, |v, _| v.scroll.offset().y),
            px(0.),
            "auto-hidden scrollbar must not page-scroll on edge click"
        );
    }

    #[gpui_kit::test]
    fn paired_scrollbars_only_reserve_corner_when_perpendicular_bar_is_expanded(
        cx: &mut TestAppContext,
    ) {
        struct TwoAxisView {
            handle: ScrollHandle,
        }

        impl Render for TwoAxisView {
            fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let v_id = SharedString::from("pair-v");
                let h_id = SharedString::from("pair-h");
                div()
                    .id("pair-box")
                    .test_support()
                    .relative()
                    .w(px(240.))
                    .h(px(180.))
                    .child(
                        div()
                            .id("pair-area")
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.handle)
                            .child(div().w(px(600.)).h(px(600.))),
                    )
                    .child(FluentScrollBar {
                        id: SharedString::from("pair-v-bar"),
                        axis: Axis::Vertical,
                        handle: self.handle.clone(),
                        pair: Some(SharedString::from("pair-h-bar-state")),
                    })
                    .child(horizontal_paired(&h_id, &v_id, &self.handle))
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
                        size(px(300.), px(240.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|_| TwoAxisView {
                        handle: ScrollHandle::new(),
                    })
                },
            )
        });
        let (handle, _) = cx.foreground_executor().block_test(open).unwrap();
        // 1. Hover only horizontal bar -> spans full width (no 12 px right notch).
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.hover("pair-h-bar", cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let box_bounds = w.find("pair-box").bounds();
            let h_bounds = w.find("pair-h-bar").bounds();
            assert_eq!(
                h_bounds.right(),
                box_bounds.right(),
                "horizontal bar should reach right edge when vertical bar is not expanded"
            );
            // Move pointer directly to vertical bar while horizontal is still in 500 ms hold.
            w.hover("pair-v-bar", cx);
            w.render_frame(cx);
        })
        .unwrap();
        // 2. After 600 ms on vertical bar, horizontal has contracted? Wait 450 ms first:
        //    vertical just started expanding while horizontal is still holding -> both yield 12 px.
        cx.executor().advance_clock(Duration::from_millis(450));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let box_bounds = w.find("pair-box").bounds();
            let v_bounds = w.find("pair-v-bar").bounds();
            let h_bounds = w.find("pair-h-bar").bounds();
            assert_eq!(
                v_bounds.bottom(),
                box_bounds.bottom() - px(SCROLL_BAR_SIZE),
                "vertical bar yields 12 px while horizontal bar is still expanded"
            );
            assert_eq!(
                h_bounds.right(),
                box_bounds.right() - px(SCROLL_BAR_SIZE),
                "horizontal bar yields 12 px while vertical bar is expanding"
            );
        })
        .unwrap();
        // 3. After horizontal finishes contracting (+300 ms), vertical spans full height.
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let box_bounds = w.find("pair-box").bounds();
            let v_bounds = w.find("pair-v-bar").bounds();
            assert_eq!(
                v_bounds.bottom(),
                box_bounds.bottom(),
                "vertical bar should reach bottom edge once horizontal bar contracts"
            );
        })
        .unwrap();
    }
}
