//! WinUI ContentDialog, Flyout and TeachingTip, shown in the Fluent gallery.
//! Values come from ContentDialog_themeresources, FlyoutPresenter_themeresources
//! and TeachingTip_themeresources in microsoft-ui-xaml, cited where used.

use crate::i18n::t;

use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, BoxShadow, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, PathBuilder, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, anchored,
    base::{FocusTrapElement as _, LogicalStyledExt as _},
    canvas,
    component::{
        ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _, button::ButtonVariant,
    },
    deferred, div, point, px, rgba,
};

use crate::kit::controls::{
    DismissHandler, flyout_keys, flyout_surface, light_dismiss_layer, popup_focus,
};
use crate::kit::layout::{ScrollSize, scroll_handle, scroll_viewer_area};
use crate::kit::motion::{PopupKind, PopupMotion};
use crate::kit::ui::{BtnStyle, action_button, keyboard_focus};
use crate::theme;

/// Which ContentDialog button the user chose.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DialogResult {
    Primary,
    Secondary,
    /// The close button, Escape, or the dialog being dismissed.
    None,
}

pub type DialogHandler = Rc<dyn Fn(DialogResult, &mut Window, &mut App)>;

/// `SolidBackgroundFillColorBase` (#F3F3F3 / #202020): ContentDialogBackground.
pub(crate) fn solid_base(cx: &App) -> Hsla {
    theme::winui_brush(cx, 0xF3F3F3FF, 0x202020FF)
}

/// `SolidBackgroundFillColorTertiary` (#F9F9F9 / #282828): TeachingTipBackgroundBrush.
pub(crate) fn solid_tertiary(cx: &App) -> Hsla {
    theme::winui_brush(cx, 0xF9F9F9FF, 0x282828FF)
}

/// `LayerFillColorAlt` (#FFFFFF / #0DFFFFFF): ContentDialogTopOverlay.
pub(crate) fn layer_alt(cx: &App) -> Hsla {
    theme::winui_brush(cx, 0xFFFFFFFF, 0xFFFFFF0D)
}

/// `SurfaceStrokeColorDefault` (#66757575 in both themes): the border of
/// ContentDialog and TeachingTip.
fn surface_stroke() -> Hsla {
    rgba(0x75757566).into()
}

/// Fluent 2 shadow64 (0 0 8 and 0 32 64; 12 %/14 % black light, 24 %/28 %
/// dark), the depth WinUI gives dialogs.
fn shadow64(cx: &App) -> Vec<BoxShadow> {
    let dark = cx.theme().is_dark();
    let black = Hsla::from(gpui_kit::rgb(0));
    vec![
        BoxShadow {
            color: black.opacity(if dark { 0.24 } else { 0.12 }),
            offset: point(px(0.), px(0.)),
            blur_radius: px(8.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: black.opacity(if dark { 0.28 } else { 0.14 }),
            offset: point(px(0.), px(32.)),
            blur_radius: px(64.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

/// The buttons of a ContentDialog. `default` takes the accent style and
/// answers Enter (ContentDialog.DefaultButton); `None` means no button is
/// emphasized or activated by Enter. `primary_danger` styles the primary
/// button as destructive (`ButtonVariant::Danger`).
pub struct DialogButtons {
    pub primary: Option<&'static str>,
    pub secondary: Option<&'static str>,
    pub close: &'static str,
    pub default: Option<DialogResult>,
    pub primary_danger: bool,
}

/// WinUI ContentDialog (ContentDialog_themeresources.xaml) over a
/// `SmokeFillColorDefault` (#4D000000) layer that covers the window and
/// takes every press. The dialog is 320–548 px wide (ContentDialogMinWidth,
/// MaxWidth), at least 184 tall, with 8 px corners (OverlayCornerRadius)
/// and a 1 px `SurfaceStrokeColorDefault` border. Compact windows keep 16 px
/// side margins and stack the actions. The top part sits on
/// `LayerFillColorAlt` with 24 px padding (ContentDialogPadding) and a 1 px
/// `CardStrokeColorDefault` line below (ContentDialogSeparatorThickness);
/// the title is 20 px SemiBold, 12 px above the content
/// (ContentDialogTitleMargin). The button row has 24 px padding on
/// `SolidBackgroundFillColorBase` with equal-width buttons 8 px apart
/// (ContentDialogButtonSpacing). Tab stays inside the dialog, Escape
/// answers Close, Enter answers the default button, and focus goes back to
/// the opener when it closes.
#[inline(never)]
pub fn content_dialog(
    id: &'static str,
    open: bool,
    title: &'static str,
    body: AnyElement,
    buttons: DialogButtons,
    on_result: DialogHandler,
) -> AnyElement {
    let motion = PopupMotion::new(id, open, PopupKind::Dialog);
    motion.gate(
        ContentDialog {
            id,
            motion: motion.clone(),
            title,
            body,
            buttons,
            on_result,
        }
        .into_any_element(),
    )
}

#[derive(IntoElement)]
struct ContentDialog {
    id: &'static str,
    motion: PopupMotion,
    title: &'static str,
    body: AnyElement,
    buttons: DialogButtons,
    on_result: DialogHandler,
}

impl RenderOnce for ContentDialog {
    #[inline(never)]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let viewport = window.viewport_size();
        // The overlay is measured independently of the page that opened it.
        let width = (viewport.width - px(32.)).clamp(px(0.), px(548.));
        let compact = viewport.width <= px(480.);
        // A closing dialog has answered; it ignores further input.
        let on_result: DialogHandler = if self.motion.open() {
            self.on_result
        } else {
            Rc::new(|_, _, _| {})
        };
        let default = self.buttons.default;
        let primary_danger = self.buttons.primary_danger;
        let button = |bid: String, label: &'static str, result: DialogResult, cx: &App| {
            let on_result = on_result.clone();
            let variant = if result == DialogResult::Primary && primary_danger {
                ButtonVariant::Danger
            } else if Some(result) == default {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Default
            };
            let _ = cx;
            let cell = if compact {
                div().w_full()
            } else {
                div().flex_1()
            };
            cell.min_w_0().child(action_button(
                SharedString::from(bid),
                label,
                BtnStyle::new(variant, Size::Medium).full_width(),
                move |_, window, cx| on_result(result, window, cx),
            ))
        };
        let row = div().flex().gap(px(8.));
        let mut row = if compact {
            row.flex_col()
        } else {
            row.flex_row()
        };
        if let Some(label) = self.buttons.primary {
            row = row.child(button(
                format!("{id}-primary"),
                label,
                DialogResult::Primary,
                cx,
            ));
        }
        if let Some(label) = self.buttons.secondary {
            row = row.child(button(
                format!("{id}-secondary"),
                label,
                DialogResult::Secondary,
                cx,
            ));
        }
        row = row.child(button(
            format!("{id}-close"),
            self.buttons.close,
            DialogResult::None,
            cx,
        ));
        let keys = on_result.clone();
        let content_scroll = scroll_handle(format!("{id}-content"), window, cx);
        let surface = if compact {
            div().w(width)
        } else {
            div().min_w(px(320.))
        };
        let dialog = surface
            .id(SharedString::from(format!("{id}-surface")))
            .test_support()
            .role(Role::Dialog)
            .aria_label(SharedString::from(self.title))
            .max_w(width)
            .max_h((viewport.height - px(32.)).max(px(184.)))
            .min_h(px(184.))
            .rounded(px(8.))
            .border_1()
            .border_color(surface_stroke())
            .bg(solid_base(cx))
            .shadow(shadow64(cx))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(scroll_viewer_area(
                format!("{id}-content"),
                ScrollSize::Fit(None),
                &content_scroll,
                div()
                    .min_w_0()
                    .p(px(24.))
                    .bg(layer_alt(cx))
                    .border_b_1()
                    .border_color(theme::card_stroke(cx))
                    .text_color(cx.theme().foreground)
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}-title")))
                            .test_support()
                            .whitespace_normal()
                            .mb(px(12.))
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .font_semibold()
                            .child(self.title),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}-body")))
                            .test_support()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .child(self.body),
                    ),
                cx,
            ))
            .child(div().flex_shrink_0().p(px(24.)).child(row));
        let dialog = popup_focus(SharedString::from(format!("{id}-focus")), move |focus| {
            let own = focus.clone();
            let escape = keys.clone();
            div()
                // Escape answers Close wherever focus is in the dialog.
                .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        escape(DialogResult::None, window, cx);
                        cx.stop_propagation();
                    }
                })
                // Enter answers the default button unless a focused button
                // takes it itself; `default: None` leaves Enter inert.
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "enter"
                        && own.is_focused(window)
                        && let Some(target) = default
                    {
                        keys(target, window, cx);
                        cx.stop_propagation();
                    }
                })
                .child(dialog.focus_trap(id, focus))
                .into_any_element()
        });
        let smoke = div()
            .id(SharedString::from(format!("{id}-smoke")))
            .test_support()
            .w(viewport.width)
            .h(viewport.height)
            .bg(gpui_kit::rgba(0x0000004D))
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .child(dialog)
            .into_any_element();
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                self.motion
                    .animate(SharedString::from(format!("{id}-motion")), smoke),
            ),
        )
        .with_priority(crate::kit::controls::layer::DIALOG)
    }
}

/// WinUI Flyout (FlyoutPresenter_themeresources.xaml): the flyout surface
/// (Acrylic fallback, `SurfaceStrokeColorFlyout`, 8 px corners) with
/// FlyoutContentPadding 16,15,16,17, 96–456 px wide (FlyoutThemeMinWidth,
/// MaxWidth) and at least 40 tall. It light-dismisses, Escape closes it and
/// focus returns to the button that opened it.
#[inline(never)]
pub fn flyout_panel(
    id: &'static str,
    open: bool,
    content: AnyElement,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let on_dismiss: DismissHandler = Rc::new(on_dismiss);
    let layer = on_dismiss.clone();
    let motion = PopupMotion::new(id, open, PopupKind::Flyout);
    let animate = motion.clone();
    let surface = flyout_surface(cx)
        .id(id)
        .test_support()
        .role(Role::Dialog)
        .occlude()
        .mt(px(4.))
        .min_w(px(96.))
        .max_w(px(456.))
        .min_h(px(40.))
        .pt(px(15.))
        .pb(px(17.))
        .px(px(16.))
        .text_size(px(14.))
        .line_height(px(20.))
        .text_color(cx.theme().foreground)
        .child(content);
    motion.gate(
        div()
            .child(motion.interactive(light_dismiss_layer(move |window, cx| layer(window, cx))))
            .child(
                deferred(
                    anchored()
                        .snap_to_window_with_margin(px(8.))
                        .child(popup_focus(id, move |focus| {
                            animate.animate(
                                SharedString::from(format!("{id}-motion")),
                                flyout_keys(surface.track_focus(focus), on_dismiss)
                                    .into_any_element(),
                            )
                        })),
                )
                .with_priority(crate::kit::controls::layer::POPUP),
            )
            .into_any_element(),
    )
}

/// WinUI TeachingTip (TeachingTip_themeresources.xaml) placed below its
/// target: `SolidBackgroundFillColorTertiary` with a 1 px
/// `SurfaceStrokeColorDefault` border and 8 px corners, 320–336 px wide
/// (TeachingTipMinWidth/MaxWidth), 12 px content margin. The tail is a
/// 16×8 triangle (TeachingTipTailShortSideLength 8) overlapping the border
/// by 1 px (TeachingTipTailPolygonMarginTop 0,-1,0,0). The title is 14 px
/// SemiBold and the subtitle 14 px, kept 28 px clear of the 40×40 close
/// button (TeachingTipTitleStackPanelMarginWithHeaderCloseButton,
/// TeachingTipAlternateCloseButtonSize, 16 px glyph, SubtleFill
/// transparent / secondary / tertiary). The action button follows 12 px
/// below (TeachingTipButtonPanelMargin). A tip is not light-dismissed:
/// it stays until closed by its button or Escape.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn teaching_tip(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    action: Option<AnyElement>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let fill = solid_tertiary(cx);
    let stroke = surface_stroke();
    let on_close: DismissHandler = Rc::new(on_close);
    let close_click = on_close.clone();
    let subtle = theme::subtle_fill_secondary(cx);
    let pressed = theme::subtle_fill_tertiary(cx);
    let close_id = SharedString::from(format!("{id}-close"));
    let close = div()
        .id(close_id.clone())
        .test_support()
        .role(Role::Button)
        .aria_label(SharedString::from(t!("control.close")))
        .size(px(40.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(subtle))
        .active(move |s| s.bg(pressed))
        .on_click(move |_, window, cx| close_click(window, cx))
        .child(
            Icon::default()
                .path("fluent/dismiss.svg")
                .with_size(Size::Size(px(16.)))
                .text_color(cx.theme().foreground),
        );
    let tail = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let o = bounds.origin;
            // The fill reaches 1 px further down to cover the card's top
            // border under the tail; the stroked edges stop at the border.
            let mut fill_path = PathBuilder::fill();
            fill_path.move_to(point(o.x, o.y + px(10.)));
            fill_path.line_to(point(o.x, o.y + px(9.)));
            fill_path.line_to(point(o.x + px(8.), o.y + px(1.)));
            fill_path.line_to(point(o.x + px(16.), o.y + px(9.)));
            fill_path.line_to(point(o.x + px(16.), o.y + px(10.)));
            fill_path.close();
            if let Ok(path) = fill_path.build() {
                window.paint_path(path, fill);
            }
            let mut edge = PathBuilder::stroke(px(1.));
            edge.move_to(point(o.x, o.y + px(9.)));
            edge.line_to(point(o.x + px(8.), o.y + px(1.)));
            edge.line_to(point(o.x + px(16.), o.y + px(9.)));
            if let Ok(path) = edge.build() {
                window.paint_path(path, stroke);
            }
        },
    )
    .absolute()
    .top(px(-9.))
    .left(px(20.))
    .w(px(16.))
    .h(px(10.));
    let keys = on_close.clone();
    let tip = div()
        .id(id)
        .test_support()
        .role(Role::Dialog)
        .aria_label(SharedString::from(title))
        .relative()
        .mt(px(12.))
        .min_w(px(320.))
        .max_w(px(336.))
        .rounded(px(8.))
        .border_1()
        .border_color(stroke)
        .bg(fill)
        .shadow(shadow16(cx))
        .p(px(12.))
        .text_size(px(14.))
        .line_height(px(20.))
        .text_color(cx.theme().foreground)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                keys(window, cx);
                cx.stop_propagation();
            }
        })
        .child(tail)
        .child(
            div()
                .absolute()
                .top(px(0.))
                .right(px(0.))
                .child(keyboard_focus(close_id, move |focus| {
                    use gpui_kit::InteractiveElement as _;
                    close.track_focus(focus).into_any_element()
                })),
        )
        .child(
            div()
                .me(px(28.), cx)
                .flex()
                .flex_col()
                .child(div().font_semibold().child(title))
                .child(div().child(subtitle)),
        )
        .children(action.map(|a| div().mt(px(12.)).child(a)));
    // Wrapped like the flyouts so the popup anchors below its target.
    div()
        .child(
            deferred(anchored().snap_to_window_with_margin(px(8.)).child(tip))
                .with_priority(crate::kit::controls::layer::TEACHING_TIP),
        )
        .into_any_element()
}

/// Fluent 2 shadow16, as on menus and flyouts.
pub(crate) fn shadow16(cx: &App) -> Vec<BoxShadow> {
    let dark = cx.theme().is_dark();
    let black = Hsla::from(gpui_kit::rgb(0));
    vec![
        BoxShadow {
            color: black.opacity(if dark { 0.24 } else { 0.12 }),
            offset: point(px(0.), px(0.)),
            blur_radius: px(2.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: black.opacity(if dark { 0.28 } else { 0.14 }),
            offset: point(px(0.), px(8.)),
            blur_radius: px(16.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        AppContext as _, Bounds, Context, Render, WindowBounds, WindowOptions, size,
        test::TestWindowExt as _,
    };

    #[gpui_kit::test]
    fn dialog_default_none_keeps_enter_inert_and_escape_closes(cx: &mut gpui_kit::TestAppContext) {
        struct Host {
            open: bool,
            default: Option<DialogResult>,
            danger: bool,
            results: Vec<DialogResult>,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let weak = cx.entity().downgrade();
                div().size_full().child(content_dialog(
                    "dlg",
                    self.open,
                    "Confirm action",
                    div().child("Body").into_any_element(),
                    DialogButtons {
                        primary: Some("Delete"),
                        secondary: None,
                        close: "Cancel",
                        default: self.default,
                        primary_danger: self.danger,
                    },
                    Rc::new(move |res, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.results.push(res);
                            this.open = false;
                            cx.notify();
                        });
                    }),
                ))
            }
        }

        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(true);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(640.), px(480.)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|_| Host {
                        open: true,
                        default: None,
                        danger: true,
                        results: Vec::new(),
                    })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();

        // 1. With `default: None` (destructive confirmation), Enter must not fire
        // either Primary or Close, and focus must not start on the primary button.
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.render_frame(cx);
            assert_ne!(w.find("dlg-primary").focused(), Some(true));
            w.press("enter", cx);
            w.render_frame(cx);
            assert!(w.find("dlg-primary").visible());
        })
        .unwrap();
        assert!(view.read_with(cx, |h, _| h.results.is_empty()));

        // Escape still dismisses with DialogResult::None.
        cx.update_window(handle, |_, w, cx| {
            w.press("escape", cx);
            w.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            view.read_with(cx, |h, _| h.results.clone()),
            vec![DialogResult::None]
        );

        // 2. With `default: Some(DialogResult::Primary)`, Enter activates Primary.
        view.update(cx, |h, cx| {
            h.open = true;
            h.default = Some(DialogResult::Primary);
            h.danger = false;
            h.results.clear();
            cx.notify();
        });
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.render_frame(cx);
            w.press("enter", cx);
            w.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            view.read_with(cx, |h, _| h.results.clone()),
            vec![DialogResult::Primary]
        );
    }
}
