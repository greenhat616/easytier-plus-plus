//! Small `#[inline(never)]` element constructors that isolate large GPUI component
//! builder temporaries (`Button`, `Input`, `Switch`) into short-lived stack frames
//! and return a 16-byte [`AnyElement`].
//!
//! Without this boundary, unoptimized debug builds (especially on Windows where the
//! main thread stack is 1 MiB) keep every chained component temporary alive for the
//! entire enclosing render function, causing stack frames of 500–700 KiB.

pub use super::infobar::{FluentInfoBar, InfoSeverity};
use crate::i18n::t;

use gpui_kit::gpui;
use gpui_kit::{
    AnyElement, App, BoxShadow, ClickEvent, ElementId, Entity, FocusHandle, Focusable as _, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    base::{
        Button as BaseButton, LayoutDirection, LogicalStyledExt as _, Switch as BaseSwitch,
        SwitchThumb, SwitchTrack,
    },
    component::{
        ActiveTheme as _, Disableable as _, FocusableExt as _, Icon, Selectable as _, Sizable as _,
        Size, StyledExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        input::{Input, InputContentType, InputState},
        progress::ProgressCircle,
    },
    div, point, px, rgb,
};

#[derive(Clone, Copy)]
pub struct BtnStyle {
    pub variant: ButtonVariant,
    pub size: Size,
    pub outline: bool,
    pub disabled: bool,
    pub loading: bool,
    pub icon: Option<&'static str>,
    selected: bool,
    icon_only: bool,
    full_width: bool,
}

impl BtnStyle {
    pub const fn new(variant: ButtonVariant, size: Size) -> Self {
        Self {
            variant,
            size,
            outline: false,
            disabled: false,
            loading: false,
            icon: None,
            selected: false,
            icon_only: false,
            full_width: false,
        }
    }

    /// Stretches the button across its container, as ContentDialog's
    /// equal-width buttons are.
    pub const fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    pub const fn icon(mut self, asset: &'static str) -> Self {
        self.icon = Some(asset);
        self
    }

    /// Icon-only controls retain their full accessible label.
    pub const fn icon_only(mut self) -> Self {
        self.icon_only = true;
        self
    }

    pub const fn outline(mut self) -> Self {
        self.outline = true;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub const fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Builds a single `gpui_component::Button` in its own stack frame and immediately
/// boxes it into an [`AnyElement`].
pub fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    style: BtnStyle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    action_button_inner(id.into(), label.into(), style, None, Box::new(on_click))
}

/// [`action_button`] with a focus handle the caller owns, so the caller can
/// move keyboard focus back to it (a NavigationView's pane toggle).
pub(crate) fn action_button_focusable(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    style: BtnStyle,
    focus: &FocusHandle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    action_button_inner(
        id.into(),
        label.into(),
        style,
        Some(focus.clone()),
        Box::new(on_click),
    )
}

#[inline(never)]
fn action_button_inner(
    id: ElementId,
    label: SharedString,
    style: BtnStyle,
    focus: Option<FocusHandle>,
    on_click: ClickHandler,
) -> AnyElement {
    FluentButton {
        id,
        label,
        style,
        focus,
        on_click,
    }
    .into_any_element()
}

type FocusBuilder = Box<dyn FnOnce(&FocusHandle) -> AnyElement>;

/// Gives a control drawn from plain elements WinUI keyboard focus: a Tab
/// stop that `build` attaches with `track_focus` (Enter and Space then fire
/// the element's click handlers), and the focus visual around it while it
/// has keyboard focus. The handle is kept per `key`.
#[inline(never)]
pub fn keyboard_focus(
    key: impl Into<ElementId>,
    build: impl FnOnce(&FocusHandle) -> AnyElement + 'static,
) -> AnyElement {
    KeyboardFocus {
        key: key.into(),
        build: Box::new(build),
        fill: false,
        inset: false,
    }
    .into_any_element()
}

pub(crate) fn keyboard_focus_fill(
    key: impl Into<ElementId>,
    build: impl FnOnce(&FocusHandle) -> AnyElement + 'static,
) -> AnyElement {
    KeyboardFocus {
        key: key.into(),
        build: Box::new(build),
        fill: true,
        inset: false,
    }
    .into_any_element()
}

/// Like [`keyboard_focus`], but draws the WinUI 3 dual-polarity focus ring
/// *inside* the element's own bounds so scrollable containers (`overflow_x_scroll`)
/// never clip the focus ring on leading, trailing, or top edges.
pub(crate) fn keyboard_focus_inset(
    key: impl Into<ElementId>,
    build: impl FnOnce(&FocusHandle) -> AnyElement + 'static,
) -> AnyElement {
    KeyboardFocus {
        key: key.into(),
        build: Box::new(build),
        fill: false,
        inset: true,
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct KeyboardFocus {
    key: ElementId,
    build: FocusBuilder,
    fill: bool,
    inset: bool,
}

impl RenderOnce for KeyboardFocus {
    #[inline(never)]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window
            .use_keyed_state((self.key, "fluent-tab-focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let focused = focus.is_focused(window);
        let base = div().relative().max_w_full().min_w_0();
        let base = if self.fill {
            base.size_full().min_h_0()
        } else {
            base
        };
        let visual = if self.inset {
            focus_visual_inset(focused, window, cx)
        } else {
            focus_visual(focused, window, cx)
        };
        base.child((self.build)(&focus)).children(visual)
    }
}

/// App-owned, keyboard-only WinUI focus treatment. The outer 2px line
/// contrasts with the surface; the inner 1px reverses its polarity. Both
/// are overlays, so focus never changes layout or intercepts activation.
pub(crate) fn focus_visual(focused: bool, window: &Window, cx: &App) -> Option<AnyElement> {
    if !focused || !window.last_input_was_keyboard() {
        return None;
    }
    let (outer, inner) = focus_colors(cx.theme().is_dark());
    Some(
        div()
            .id("fluent-focus-visual")
            .test_support()
            .absolute()
            .top(-px(3.))
            .bottom(-px(3.))
            .left(-px(3.))
            .right(-px(3.))
            .rounded(px(7.))
            .border_2()
            .border_color(outer)
            .child(
                div()
                    .size_full()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(inner),
            )
            .into_any_element(),
    )
}

/// Inset variant of [`focus_visual`] drawn strictly within the control's
/// bounds so clipping scroll containers cannot slice off the focus ring.
pub(crate) fn focus_visual_inset(focused: bool, window: &Window, cx: &App) -> Option<AnyElement> {
    if !focused || !window.last_input_was_keyboard() {
        return None;
    }
    let (outer, inner) = focus_colors(cx.theme().is_dark());
    Some(
        div()
            .id("fluent-focus-visual")
            .test_support()
            .absolute()
            .inset(px(1.))
            .rounded(px(3.))
            .border_2()
            .border_color(outer)
            .child(
                div()
                    .size_full()
                    .rounded(px(1.))
                    .border_1()
                    .border_color(inner),
            )
            .into_any_element(),
    )
}

fn focus_colors(dark: bool) -> (Hsla, Hsla) {
    if dark {
        (rgb(0xFFFFFF).into(), rgb(0x000000).into())
    } else {
        (rgb(0x000000).into(), rgb(0xFFFFFF).into())
    }
}

#[derive(IntoElement)]
struct FluentButton {
    id: ElementId,
    label: SharedString,
    style: BtnStyle,
    /// The caller's focus handle; otherwise one kept per id.
    focus: Option<FocusHandle>,
    on_click: ClickHandler,
}

// The button is built by separate non-inlined steps: one render function
// holding every builder temporary reserved ~330 KiB of stack in debug builds,
// and it sits under every button in the app.
impl gpui::RenderOnce for FluentButton {
    #[inline(never)]
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = self.style;
        let focus = match self.focus.take() {
            Some(focus) => focus,
            None => focus_for(&self.id, window, cx),
        };
        let group = SharedString::from(format!("fluent-button:{:?}", self.id));
        let focused = focus.is_focused(window);
        let btn = self.button(&focus, group.clone(), cx);
        fluent_button_frame(btn, style, group, focused, window, cx)
    }
}

impl FluentButton {
    /// The Kit button with WinUI metrics, state colours, icon and label.
    #[inline(never)]
    fn button(self, focus: &FocusHandle, group: SharedString, cx: &App) -> Button {
        // The Kit button still owns disabled, loading and keyboard behavior,
        // variant contrast, and the existing hover/press fills.
        let id = self.id;
        let style = self.style;
        // WinUI standard control metrics in effective pixels, independent
        // of Kit's XSmall/Small density. Larger explicit sizes remain valid.
        let height = button_height(style.size);
        let mut btn = Button::new(id.clone())
            .with_size(Size::Medium)
            .h(height)
            .min_h(height)
            .px(px(11.))
            .pt(px(5.))
            .pb(px(6.))
            .rounded(px(4.))
            .with_variant(style.variant)
            .accessibility_label(if style.selected {
                t!("control.selected", label = self.label).into()
            } else {
                self.label.clone()
            })
            .selected(style.selected)
            .track_focus(focus)
            .focus_ring(false)
            .disabled(style.disabled || style.loading)
            .on_click(move |ev, window, cx| (self.on_click)(ev, window, cx));
        // WinUI standard buttons already have a subtle 1px stroke; Kit's
        // Default outline instead uses input-background, making them grey.
        if style.outline && style.variant != ButtonVariant::Default {
            btn = btn.outline();
        }
        if style.icon_only {
            btn = btn.w(height).min_w(height).px_0().py_0();
        }
        if style.full_width {
            btn = btn.w_full();
        }
        // WinUI AccentButtonBackgroundDisabled is AccentFillColorDisabled
        // (#37000000 / #28FFFFFF) with TextOnAccentFillColorDisabled, a
        // neutral fill, not the Kit's 15 % tint of the accent.
        if style.disabled && !style.loading && style.variant == ButtonVariant::Primary {
            btn = btn
                .bg(crate::theme::accent_fill(
                    crate::theme::ControlState::Disabled,
                    cx,
                ))
                .border_color(cx.theme().transparent)
                .text_color(crate::theme::text_on_accent_disabled(cx));
        }
        if style.selected && style.variant == ButtonVariant::Ghost {
            btn = btn.bg(crate::theme::subtle_fill_secondary(cx));
        }
        if style.loading {
            let (fill, ink) = loading_button_colors(style, cx);
            // Kit's disabled state normally fades the fill to 15%; a busy
            // button is non-activatable but should keep its readable fill.
            btn = btn
                .bg(fill)
                .border_color(if style.variant == ButtonVariant::Default {
                    cx.theme().input
                } else {
                    fill
                })
                .text_color(ink)
                .child(progress_ring_colored(
                    "button-progress",
                    t!("control.working"),
                    Size::Small,
                    ink,
                ));
        } else if let Some(path) = style.icon {
            btn = btn.icon(Icon::default().path(path));
        }
        // The content fades slightly during a pointer press; the toolkit's
        // own active color remains the background feedback. Don't scale
        // layout or make disabled targets respond.
        if !style.icon_only {
            btn = btn.child(fluent_button_label(self.label, style, group));
        }
        btn
    }
}

/// The label: the content fades slightly during a pointer press.
#[inline(never)]
fn fluent_button_label(label: SharedString, style: BtnStyle, group: SharedString) -> AnyElement {
    div()
        .id("fluent-button-label")
        .min_w_0()
        .truncate()
        .text_size(px(14.))
        .line_height(px(19.))
        .group_active(group, move |s| {
            s.opacity(if style.disabled || style.loading {
                1.
            } else {
                0.86
            })
        })
        .child(label)
        .into_any_element()
}

/// The frame around the button: elevation line and focus visual.
#[inline(never)]
fn fluent_button_frame(
    btn: Button,
    style: BtnStyle,
    group: SharedString,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let elevate = !style.disabled
        && !style.loading
        && !matches!(
            style.variant,
            ButtonVariant::Ghost | ButtonVariant::Link | ButtonVariant::Text
        );
    let mut frame = div().relative();
    if style.full_width {
        frame = frame.w_full();
    }
    frame
        .group(group)
        .child(btn)
        .children(elevate.then(|| button_elevation_line(cx)))
        .children(focus_visual(focused, window, cx))
        .into_any_element()
}

fn button_height(size: Size) -> gpui_kit::Pixels {
    match size {
        Size::Size(value) => value.max(px(32.)),
        Size::Large => px(36.),
        _ => px(32.),
    }
}

/// A one-pixel non-layout bevel: the bottom is darker in light mode,
/// while dark mode catches a subtle highlight along the top edge.
fn button_elevation_line(cx: &App) -> AnyElement {
    let dark = cx.theme().is_dark();
    let line = div()
        .absolute()
        .left(px(3.))
        .right(px(3.))
        .h(px(1.))
        .rounded_full()
        .bg(if dark {
            Hsla::from(rgb(0xFFFFFF)).opacity(0.10)
        } else {
            Hsla::from(rgb(0x000000)).opacity(0.16)
        });
    if dark {
        line.top_0().into_any_element()
    } else {
        line.bottom_0().into_any_element()
    }
}

fn loading_button_colors(style: BtnStyle, cx: &App) -> (Hsla, Hsla) {
    let t = cx.theme();
    if style.outline && style.variant != ButtonVariant::Default {
        let ink = match style.variant {
            ButtonVariant::Primary => t.primary,
            ButtonVariant::Danger => t.danger,
            ButtonVariant::Warning => t.warning,
            ButtonVariant::Success => t.success,
            ButtonVariant::Info => t.info,
            ButtonVariant::Secondary => t.secondary_foreground,
            _ => t.button_foreground,
        };
        return (t.popover, ink);
    }
    match style.variant {
        ButtonVariant::Primary => (t.button_primary, t.button_primary_foreground),
        ButtonVariant::Secondary => (t.button_secondary, t.button_secondary_foreground),
        ButtonVariant::Danger => (t.button_danger, t.button_danger_foreground),
        ButtonVariant::Warning => (t.button_warning, t.button_warning_foreground),
        ButtonVariant::Success => (t.button_success, t.button_success_foreground),
        ButtonVariant::Info => (t.button_info, t.button_info_foreground),
        ButtonVariant::Default => (t.button, t.button_foreground),
        // Hyperlink and subtle buttons rest on SubtleFillColorTransparent.
        ButtonVariant::Link => (t.transparent, t.link),
        _ => (t.transparent, t.foreground),
    }
}

fn focus_for(id: &ElementId, window: &mut Window, cx: &mut App) -> FocusHandle {
    window
        .use_keyed_state((id.clone(), "fluent-focus"), cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone()
}

/// An indeterminate Fluent progress ring. Reduced motion keeps a stationary
/// ring with the same dimensions, color and progress semantics.
#[inline(never)]
pub fn progress_ring(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    size: Size,
) -> AnyElement {
    ProgressRing {
        id: id.into(),
        label: label.into(),
        size,
        color: None,
    }
    .into_any_element()
}

#[inline(never)]
pub fn progress_ring_colored(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    size: Size,
    color: Hsla,
) -> AnyElement {
    ProgressRing {
        id: id.into(),
        label: label.into(),
        size,
        color: Some(color),
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct ProgressRing {
    id: ElementId,
    label: SharedString,
    size: Size,
    color: Option<Hsla>,
}

impl RenderOnce for ProgressRing {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.color.unwrap_or(cx.theme().progress_bar);
        if cx.reduce_motion() {
            let ring = gpui_kit::base::Progress::new(self.id)
                .indeterminate(true)
                .accessibility_label(self.label)
                .rounded_full()
                .border_2()
                .border_color(color);
            // Match the Size mapping in gpui-component's ProgressCircle.
            return match self.size {
                Size::XSmall => ring.size_2(),
                Size::Small => ring.size_3(),
                Size::Medium => ring.size_4(),
                Size::Large => ring.size_5(),
                Size::Size(size) => ring.size(size * 0.75),
            }
            .into_any_element();
        }
        ProgressCircle::new(self.id)
            .loading(true)
            .with_size(self.size)
            .color(color)
            .accessibility_label(self.label)
            .into_any_element()
    }
}

/// Appearance choices for the gallery or an unrestricted desktop.
/// A checked button represents the saved choice, not the effective OS mode.
#[inline(never)]
pub fn theme_menu(cx: &App) -> AnyElement {
    theme_menu_when(|_| true, cx)
}

/// The app theme as WinUI RadioButtons under an "Appearance" header:
/// Follow system, Light, Dark (ids `theme-0` to `theme-2`). Bare, like the
/// language RadioButtons it sits under in settings.
pub(crate) fn theme_menu_when(
    writable: impl Fn(&App) -> bool + Clone + 'static,
    cx: &App,
) -> AnyElement {
    use crate::{preferences::ThemePreference, theme};
    const CHOICES: [ThemePreference; 3] = [
        ThemePreference::FollowSystem,
        ThemePreference::Light,
        ThemePreference::Dark,
    ];
    let current = theme::preference(cx);
    let labels = CHOICES.map(crate::preferences::theme_label);
    let selected = CHOICES.iter().position(|c| *c == current).unwrap_or(0);
    let disabled = !writable(cx);
    crate::kit::controls::fluent_radio_group(
        "theme",
        t!("control.appearance"),
        &labels,
        selected,
        disabled,
        move |ix, window, cx| {
            if writable(cx) {
                crate::theme::set_preference(CHOICES[*ix], window, cx);
            }
        },
        cx,
    )
}

/// Start-aligned row button for clickable list entries. The containing card
/// owns the selection tint/border, so this does not add a second selected fill.
pub fn list_choice_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    FluentAlignedRow {
        id: id.into(),
        label: label.into(),
        selected,
        disabled: false,
        on_click: Box::new(on_click),
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct FluentAlignedRow {
    id: ElementId,
    label: SharedString,
    selected: bool,
    disabled: bool,
    on_click: ClickHandler,
}

impl RenderOnce for FluentAlignedRow {
    #[inline(never)]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = focus_for(&self.id, window, cx);
        let t = cx.theme();
        let subtle = crate::theme::subtle_fill_secondary(cx);
        let pressed = crate::theme::subtle_fill_tertiary(cx);
        let selected = self.selected;
        let aria_label = self.label.clone();
        // BodyTextBlockStyle 14/20: an explicit line box keeps descenders
        // of Segoe UI Variable inside truncate()'s overflow clip.
        let label = div()
            .min_w_0()
            .truncate()
            .text_size(px(14.))
            .line_height(px(20.))
            .child(self.label);
        let btn = BaseButton::new(self.id)
            .disabled(self.disabled)
            .track_focus(&focus)
            .selected(selected)
            .aria_selected(selected)
            .accessibility_label(aria_label)
            .w_full()
            .h(px(32.))
            .flex_row_dir(cx)
            .justify_start()
            .items_center()
            .gap_2()
            .px(px(8.))
            .rounded(px(4.))
            .text_color(if self.disabled {
                t.muted_foreground
            } else {
                t.foreground
            })
            .bg(t.transparent)
            .hover(|s| s.bg(subtle))
            .active(|s| s.bg(pressed))
            .child(if selected {
                label.font_semibold()
            } else {
                label
            })
            .on_click(move |e, window, cx| (self.on_click)(e, window, cx));
        let row = div()
            .relative()
            .w_full()
            .min_w_0()
            .child(btn)
            .children(focus_visual(focus.is_focused(window), window, cx));
        row.flex_1()
    }
}

/// Builds a labeled single-line [`Input`] in its own stack frame.
#[inline(never)]
pub fn text_field(
    label: &str,
    id: &'static str,
    aria_label: &'static str,
    state: &Entity<InputState>,
    disabled: bool,
    cx: &App,
) -> AnyElement {
    text_field_with_suffix(label, id, aria_label, state, disabled, None, cx)
}

/// [`text_field`] with `suffix` inside the box after the text; the text
/// stops before it.
#[inline(never)]
pub fn text_field_with_suffix(
    label: &str,
    id: impl Into<ElementId>,
    aria_label: impl Into<SharedString>,
    state: &Entity<InputState>,
    disabled: bool,
    suffix: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let mut input = FluentInput::new(id, aria_label, state).disabled(disabled);
    if let Some(suffix) = suffix {
        input = input.suffix(suffix);
    }
    let input = input.into_any_element();
    // TextBoxTopHeaderMargin 0,0,0,8; the header is BodyTextBlock 14/20.
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(20.))
                .text_color(fg)
                .child(label.to_owned()),
        )
        .child(input)
        .into_any_element()
}

/// WinUI PasswordBox with a Header (BodyTextBlock 14/20, 8 px above the box,
/// TextBoxTopHeaderMargin) and an optional Description under it in
/// `TextFillColorSecondary`; `description` is `(id, text)`.
#[inline(never)]
pub fn password_field(
    label: impl Into<SharedString>,
    id: &'static str,
    aria_label: &'static str,
    state: &Entity<InputState>,
    disabled: bool,
    description: Option<(&'static str, SharedString)>,
    cx: &App,
) -> AnyElement {
    let description = description.map(|(id, text)| {
        div()
            .id(id)
            .test_support()
            .aria_label(text.clone())
            .mt(px(-4.))
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(crate::theme::text_secondary(cx))
            .child(text)
            .into_any_element()
    });
    let content = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(password_input(id, aria_label, state, disabled))
        .children(description)
        .into_any_element();
    labeled(label, content, cx)
}

/// A control Header over custom content, as WinUI controls lay it out:
/// BodyTextBlock (14/20) in `TextFillColorPrimary`, 8 px above the content.
pub fn labeled(label: impl Into<SharedString>, content: AnyElement, cx: &App) -> AnyElement {
    let label: SharedString = label.into();
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(20.))
                .text_color(cx.theme().foreground)
                .child(label),
        )
        .child(content)
        .into_any_element()
}

/// Builds a masked password [`Input`] with its reveal button in its own stack frame.
#[inline(never)]
pub fn password_input(
    id: &'static str,
    aria_label: &'static str,
    state: &Entity<InputState>,
    disabled: bool,
) -> AnyElement {
    FluentInput::new(id, aria_label, state)
        .disabled(disabled)
        .password()
        .into_any_element()
}

/// A WinUI TextBox without a header, for page code that lays out its own
/// label. `readonly` keeps the text selectable but not editable.
#[inline(never)]
pub fn fluent_input(
    id: impl Into<ElementId>,
    aria_label: impl Into<SharedString>,
    state: &Entity<InputState>,
    readonly: bool,
) -> AnyElement {
    FluentInput::new(id, aria_label, state)
        .readonly(readonly)
        .into_any_element()
}

/// WinUI TextBox over a gpui-component [`InputState`]. Every text box in the
/// kit renders through this, so they share the frame, fill and focus line.
#[derive(IntoElement)]
pub(crate) struct FluentInput {
    id: ElementId,
    aria_label: SharedString,
    role: Option<gpui_kit::Role>,
    state: Entity<InputState>,
    disabled: bool,
    readonly: bool,
    invalid: bool,
    password: bool,
    cleanable: bool,
    /// Content inside the box before the text, such as a search glyph.
    prefix: Option<AnyElement>,
    /// Content inside the box after the text, such as NumberBox's spin buttons.
    suffix: Option<AnyElement>,
}

impl FluentInput {
    pub(crate) fn new(
        id: impl Into<ElementId>,
        aria_label: impl Into<SharedString>,
        state: &Entity<InputState>,
    ) -> Self {
        Self {
            id: id.into(),
            aria_label: aria_label.into(),
            role: None,
            state: state.clone(),
            disabled: false,
            readonly: false,
            invalid: false,
            password: false,
            cleanable: false,
            prefix: None,
            suffix: None,
        }
    }

    pub(crate) fn role(mut self, role: gpui_kit::Role) -> Self {
        self.role = Some(role);
        self
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn readonly(mut self, readonly: bool) -> Self {
        self.readonly = readonly;
        self
    }

    /// Paints the bottom line in the critical colour, as WinUI's validation
    /// templates do; the caller shows the message.
    pub(crate) fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    /// Masks the text and adds the reveal toggle.
    pub(crate) fn password(mut self) -> Self {
        self.password = true;
        self
    }

    pub(crate) fn cleanable(mut self) -> Self {
        self.cleanable = true;
        self
    }

    pub(crate) fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.prefix = Some(prefix.into_any_element());
        self
    }

    pub(crate) fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.suffix = Some(suffix.into_any_element());
        self
    }

    /// Builds the gpui-component [`Input`] in its own stack frame: each
    /// builder call moves the large `Input` value, which in debug builds
    /// costs a stack slot per call, and the editor renders deep trees of
    /// these on the Windows main-thread stack.
    #[inline(never)]
    fn input(
        self,
        fill: Hsla,
        hover: Option<Hsla>,
        edge: Option<(Pixels, Hsla)>,
        focused: bool,
        cx: &App,
    ) -> AnyElement {
        let id = self.id;
        let has_edge = edge.is_some();
        let mut input = Input::new(&self.state)
            .id(id.clone())
            .aria_label(self.aria_label)
            .disabled(self.disabled)
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .focus_ring(false)
            .h(px(if has_edge { 31. } else { 30. }))
            .bg(gpui_kit::transparent_black());
        if let Some(role) = self.role {
            input = input.role(role);
        }
        if self.readonly {
            input = input.readonly(true);
        }
        if self.password {
            input = input.content_type(InputContentType::Password);
            // WinUI shows the RevealButton only while the box has focus and
            // text (PasswordBox_themeresources.xaml ButtonStates: ButtonVisible).
            if focused && !self.state.read(cx).value().is_empty() {
                input = input.suffix(reveal_button(&self.state, self.disabled, cx));
            }
        } else if self.cleanable
            && !self.disabled
            && !self.readonly
            && !self.state.read(cx).value().is_empty()
        {
            input = input.suffix(clear_button(id, &self.state, cx));
        }
        if let Some(prefix) = self.prefix {
            input = input.prefix(prefix);
        }
        if let Some(suffix) = self.suffix {
            input = input.suffix(suffix);
        }
        // WinUI TextBox uses `BackgroundSizing="InnerBorderEdge"`: the 1 px
        // top/left/right stroke lives on the outer frame so it composites over
        // the card behind it rather than stacking on top of the input fill.
        let mut fill_box = div().w_full().bg(fill);
        fill_box = if has_edge {
            fill_box.rounded_t(px(3.)).rounded_b(px(4.))
        } else {
            fill_box.rounded(px(3.))
        };
        if let Some(hover) = hover {
            fill_box = fill_box.hover(move |s| s.bg(hover));
        }
        let mut frame = div()
            .relative()
            .w_full()
            .rounded(px(4.))
            .border_1()
            .border_color(if self.disabled {
                crate::theme::control_stroke(cx)
            } else {
                crate::theme::text_control_frame(cx)
            });
        if has_edge {
            frame = frame.border_b_0();
        }
        let bottom_edge = edge.map(|(height, color)| {
            div()
                .absolute()
                .top(px(-1.))
                .left(px(-1.))
                .right(px(-1.))
                .bottom_0()
                .rounded(px(4.))
                .shadow(vec![BoxShadow {
                    color,
                    offset: point(px(0.), -height),
                    blur_radius: px(0.),
                    spread_radius: px(0.),
                    inset: true,
                }])
        });
        frame
            .child(fill_box.child(input))
            .children(bottom_edge)
            .into_any_element()
    }
}

/// WinUI TextBox's DeleteButton (`TextBox_themeresources.xaml`): a subtle
/// 30×24 button with a 12 px `fluent/dismiss.svg` glyph shown when the input
/// has text. Replaces `gpui-component`'s raw Lucide clear button.
#[inline(never)]
fn clear_button(id: ElementId, state: &Entity<InputState>, cx: &App) -> AnyElement {
    let ink = crate::theme::text_secondary(cx);
    let hover = crate::theme::subtle_fill_secondary(cx);
    let pressed = crate::theme::subtle_fill_tertiary(cx);
    let clear = state.clone();
    div()
        .id((id, "clear"))
        .test_support()
        .role(gpui_kit::Role::Button)
        .aria_label(t!("kit.clear"))
        .w(px(28.))
        .h(px(24.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(pressed))
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| {
            clear.update(cx, |input, cx| {
                input.clean(window, cx);
                input.focus(window, cx);
            });
            cx.stop_propagation();
        })
        .child(super::navigation::glyph("fluent/dismiss.svg", 12., ink))
        .into_any_element()
}

/// WinUI PasswordBox's RevealButton (PasswordRevealMode Peek): an eye glyph
/// at the end of the box that shows the password while it is held down and
/// hides it again on release. Like WinUI's, it is not a Tab stop.
#[inline(never)]
fn reveal_button(state: &Entity<InputState>, disabled: bool, cx: &App) -> AnyElement {
    let ink = if disabled {
        crate::theme::text_disabled(cx)
    } else {
        crate::theme::text_secondary(cx)
    };
    let hover = crate::theme::subtle_fill_secondary(cx);
    let pressed = crate::theme::subtle_fill_tertiary(cx);
    let show = state.clone();
    let hide = state.clone();
    let hide_out = state.clone();
    let button = div()
        .id("password-reveal")
        .test_support()
        .role(gpui_kit::Role::Button)
        .aria_label(t!("kit.reveal_password"))
        .w(px(30.))
        .h(px(24.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .child(super::navigation::glyph("fluent/eye.svg", 14., ink));
    if disabled {
        return button.into_any_element();
    }
    button
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(pressed))
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            show.update(cx, |input, cx| input.set_masked(false, window, cx));
            cx.stop_propagation();
        })
        .on_mouse_up(gpui_kit::MouseButton::Left, move |_, window, cx| {
            hide.update(cx, |input, cx| input.set_masked(true, window, cx));
        })
        .on_mouse_up_out(gpui_kit::MouseButton::Left, move |_, window, cx| {
            hide_out.update(cx, |input, cx| input.set_masked(true, window, cx));
        })
        .into_any_element()
}

/// A revealed password hides again once its box loses focus or the window
/// is deactivated: the release that would end the peek may never arrive
/// (Alt+Tab, a UAC prompt, the lock screen while the button is held).
#[inline(never)]
fn remask_when_left(state: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let input = state.read(cx);
    let shown = !input.presentation().is_masked();
    if shown && !(window.is_window_active() && input.focus_handle(cx).is_focused(window)) {
        let state = state.clone();
        window.defer(cx, move |window, cx| {
            state.update(cx, |input, cx| input.set_masked(true, window, cx));
        });
    }
}

impl RenderOnce for FluentInput {
    /// WinUI TextBox (`TextBox_themeresources.xaml`, `BackgroundSizing="InnerBorderEdge"`):
    /// 4 px corners, an outer 1 px `ControlStrokeColorDefault` top/left/right frame
    /// ([`crate::theme::text_control_frame`]) composited directly over the parent
    /// surface, an inner fill (`ControlFillColorDefault` / hover `Secondary` /
    /// focused `ControlFillColorInputActive`) inset inside the frame, and a full-width
    /// bottom inset shadow overlay (`1 px` `ControlStrongStrokeColorDefault` at rest,
    /// `2 px` accent line when focused, or critical when invalid). The underlying
    /// `gpui-component` `Input` renders with `appearance(false)`, `bordered(false)`
    /// and `focus_bordered(false)` so its default 4-sided focus ring never competes
    /// with the WinUI bottom accent bar.
    #[inline(never)]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.password {
            remask_when_left(&self.state, window, cx);
        }
        self.build(window, cx)
    }
}

impl FluentInput {
    /// The text box element itself. A caller that has the window builds it
    /// directly: that skips the component level, and the editor nests text
    /// boxes within the Windows main-thread stack budget.
    #[inline(never)]
    pub(crate) fn build(self, window: &Window, cx: &App) -> AnyElement {
        let focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        let fill = crate::theme::text_control_fill(focused, false, self.disabled, cx);
        let hover = (!focused && !self.disabled)
            .then(|| crate::theme::text_control_fill(false, true, false, cx));
        let edge = (!self.disabled).then(|| {
            if self.invalid {
                let critical =
                    crate::kit::feedback::status_colors(crate::kit::feedback::Status::Critical, cx)
                        .0;
                (px(if focused { 2. } else { 1. }), critical)
            } else if focused && !self.readonly {
                (px(2.), cx.theme().primary)
            } else {
                (px(1.), crate::theme::control_strong_stroke(cx))
            }
        });
        self.input(fill, hover, edge, focused, cx)
    }
}

/// Controlled Fluent switch: gpui-base retains keyboard activation, focus,
/// ARIA checked state and disabled behavior. The 40×20 track uses a spring
/// for thumb travel and renders from logical start to end in RTL.
#[inline(never)]
pub fn switch_control(
    id: &'static str,
    label: impl Into<SharedString>,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    fluent_switch(id, label, checked, false, on_change)
}

#[inline(never)]
pub fn fluent_switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    FluentSwitch {
        id: id.into(),
        label: label.into(),
        checked,
        disabled,
        content_first: false,
        show_label: true,
        on_change: Box::new(on_change),
    }
    .into_any_element()
}

/// ToggleSwitch as the Community Toolkit's SettingsCard shows it
/// (RightAlignedCompactToggleSwitchStyle): the On/Off content sits before
/// the switch, 12 px from it, and the whole control aligns to the end.
#[inline(never)]
pub fn settings_switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    FluentSwitch {
        id: id.into(),
        label: label.into(),
        checked,
        disabled,
        content_first: true,
        show_label: true,
        on_change: Box::new(on_change),
    }
    .into_any_element()
}

/// A compact SettingsCard already displays the setting title and description.
/// Keep that title as the switch's accessible name without drawing it twice.
#[inline(never)]
pub fn settings_card_switch(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    FluentSwitch {
        id: id.into(),
        label: title.into(),
        checked,
        disabled,
        content_first: true,
        show_label: false,
        on_change: Box::new(on_change),
    }
    .into_any_element()
}

type SwitchHandler = Box<dyn Fn(&bool, &mut Window, &mut App)>;

#[derive(IntoElement)]
struct FluentSwitch {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    /// Content before the switch, as in a SettingsCard.
    content_first: bool,
    show_label: bool,
    on_change: SwitchHandler,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SwitchPaint {
    track: Hsla,
    track_hover: Hsla,
    track_pressed: Hsla,
    border: Hsla,
    border_hover: Hsla,
    border_pressed: Hsla,
    thumb: Hsla,
}

/// WinUI 3 `ToggleSwitch_themeresources.xaml` state ramp: distinct hover and
/// pressed track colors when enabled, and distinct filled-vs-outlined disabled
/// treatments for On vs Off.
fn switch_paint(checked: bool, disabled: bool, cx: &App) -> SwitchPaint {
    use crate::theme::{self, ControlState};
    let t = cx.theme();
    if disabled {
        if checked {
            let track = theme::accent_fill(ControlState::Disabled, cx);
            return SwitchPaint {
                track,
                track_hover: track,
                track_pressed: track,
                border: t.transparent,
                border_hover: t.transparent,
                border_pressed: t.transparent,
                thumb: theme::text_on_accent_disabled(cx),
            };
        }
        let border = theme::control_strong_stroke_disabled(cx);
        return SwitchPaint {
            track: t.transparent,
            track_hover: t.transparent,
            track_pressed: t.transparent,
            border,
            border_hover: border,
            border_pressed: border,
            thumb: theme::text_disabled(cx),
        };
    }
    if checked {
        let rest = theme::accent_fill(ControlState::Rest, cx);
        let hover = theme::accent_fill(ControlState::Hover, cx);
        let pressed = theme::accent_fill(ControlState::Pressed, cx);
        SwitchPaint {
            track: rest,
            track_hover: hover,
            track_pressed: pressed,
            border: rest,
            border_hover: hover,
            border_pressed: pressed,
            thumb: t.primary_foreground,
        }
    } else {
        let border = theme::control_strong_stroke(cx);
        SwitchPaint {
            track: theme::control_alt_fill(ControlState::Rest, cx),
            track_hover: theme::control_alt_fill(ControlState::Hover, cx),
            track_pressed: theme::control_alt_fill(ControlState::Pressed, cx),
            border,
            border_hover: border,
            border_pressed: border,
            thumb: theme::text_secondary(cx),
        }
    }
}

impl RenderOnce for FluentSwitch {
    #[inline(never)]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let checked = self.checked;
        let disabled = self.disabled;
        let focus = focus_for(&id, window, cx);
        let paint = switch_paint(checked, disabled, cx);
        let thumb_size = px(12.);
        // WinUI slides the knob with RepositionThemeAnimation, whose timing
        // comes from Windows' animation tables rather than the WinUI source;
        // ControlNormalAnimationDuration on ControlFastOutSlowInKeySpline
        // stands in for it. Reduced motion moves the knob at once.
        let thumb_x = px(gpui_kit::base::transition(
            SharedString::from(format!("{id:?}-fluent-thumb")),
            if checked { 40. - 12. - 6. } else { 0. },
            gpui_kit::base::Transition::new(crate::kit::motion::NORMAL)
                .ease(crate::kit::motion::fast_out_slow_in),
            window,
            cx,
        ));
        let group = SharedString::from(format!("fluent-switch:{id:?}"));
        let rtl = LayoutDirection::global(cx).is_rtl();
        let mut thumb = div()
            .id("fluent-switch-thumb")
            .test_support()
            .relative()
            .rounded_full()
            .size(thumb_size)
            .bg(paint.thumb);
        if !disabled {
            thumb = thumb
                .group_hover(group.clone(), move |s| {
                    let s = s.size(thumb_size + px(2.));
                    if checked {
                        if rtl {
                            s.right(-px(2.))
                        } else {
                            s.left(-px(2.))
                        }
                    } else {
                        s
                    }
                })
                .group_active(group.clone(), move |s| {
                    let s = s.w(px(17.)).h(px(14.));
                    if checked {
                        if rtl {
                            s.right(-px(5.))
                        } else {
                            s.left(-px(5.))
                        }
                    } else {
                        s
                    }
                });
        }
        let mut track = SwitchTrack::new((id.clone(), "track"))
            .checked(checked)
            .disabled(disabled)
            .w(px(40.))
            .h(px(20.))
            .flex_shrink_0()
            .rounded_full()
            .border_1()
            .border_color(paint.border)
            .bg(paint.track)
            .p(px(2.))
            .flex_row_dir(cx)
            .items_center()
            .child(
                SwitchThumb::new(checked)
                    .disabled(disabled)
                    .inset_s(thumb_x, cx)
                    .child(thumb),
            );
        if !disabled {
            track = track
                .group_hover(group.clone(), move |s| {
                    s.bg(paint.track_hover).border_color(paint.border_hover)
                })
                .group_active(group.clone(), move |s| {
                    s.bg(paint.track_pressed).border_color(paint.border_pressed)
                });
        }
        let label = self.label;
        let mut switch = BaseSwitch::new(id)
            .track_focus(&focus)
            .checked(checked)
            .disabled(disabled)
            .accessibility_label(label.clone())
            .group(group)
            .on_change(move |next, _, window, cx| (self.on_change)(&next, window, cx))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(if self.content_first { 12. } else { 8. }))
            .text_sm();
        if rtl != self.content_first {
            switch = switch.flex_row_reverse();
        }
        switch
            .child(
                div()
                    .id("fluent-switch-track")
                    .test_support()
                    .relative()
                    .flex_shrink_0()
                    .child(track)
                    .children(focus_visual(focus.is_focused(window), window, cx)),
            )
            .children(self.show_label.then(|| {
                div()
                    .text_color(if disabled {
                        cx.theme().muted_foreground
                    } else {
                        cx.theme().foreground
                    })
                    .child(label)
            }))
    }
}

/// The product's instance-card selection surface, also used in the gallery.
pub fn list_selection_surface(selected: bool, cx: &App) -> (Hsla, Hsla) {
    let t = cx.theme();
    if selected {
        // Still a card: the accent tint goes over the card fill, not the layer.
        let card = crate::theme::content_layer(cx)
            .to_rgb()
            .blend(crate::theme::card_fill(cx).to_rgb());
        (
            Hsla::from(card.blend(t.primary.opacity(0.08).to_rgb())),
            t.primary,
        )
    } else {
        (crate::theme::card_fill(cx), crate::theme::card_stroke(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::infobar::info_colors;
    use gpui_kit::Role;
    use gpui_kit::{
        AppContext as _, Context, Render, TestAppContext, WindowOptions, size,
        test::{TestEventExt as _, TestWindowExt as _},
    };

    #[gpui_kit::test]
    fn progress_rings_keep_their_size_label_and_color_under_reduced_motion(
        cx: &mut TestAppContext,
    ) {
        struct Rings;
        impl Render for Rings {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .items_start()
                    .child(progress_ring("ring", "Connecting", Size::Medium))
                    .child(progress_ring_colored(
                        "colored-ring",
                        "Saving",
                        Size::Small,
                        rgb(0xe7363a).into(),
                    ))
            }
        }
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Rings))
        });
        let (handle, _) = cx.foreground_executor().block_test(open).unwrap();
        let mut normal_size = None;
        for reduced in [false, true, false] {
            cx.update_window(handle, |_, window, cx| {
                cx.set_reduce_motion(reduced);
                window.render_frame(cx);
                let plain = window.find("ring");
                let colored = window.find("colored-ring");
                assert_eq!(plain.role(), Some(Role::ProgressIndicator));
                assert_eq!(colored.role(), Some(Role::ProgressIndicator));
                assert_eq!(plain.label(), Some("Connecting"));
                assert_eq!(colored.label(), Some("Saving"));
                let sizes = (plain.bounds().size, colored.bounds().size);
                assert_eq!(sizes, *normal_size.get_or_insert(sizes));
                for color in [cx.theme().progress_bar, rgb(0xe7363a).into()] {
                    assert_eq!(
                        window
                            .painted_quads()
                            .iter()
                            .any(|q| q.border_color == color),
                        reduced
                    );
                }
            })
            .unwrap();
        }
    }

    struct ControlDemo {
        checked: bool,
        activated: usize,
        closed: bool,
    }

    impl Render for ControlDemo {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let button = action_button(
                "demo-button",
                "Activate",
                BtnStyle::new(ButtonVariant::Primary, Size::Small),
                cx.listener(|this, _, _, cx| {
                    this.activated += 1;
                    cx.notify();
                }),
            );
            let switch = fluent_switch(
                "demo-switch",
                "Toggle",
                self.checked,
                false,
                cx.listener(|this, next, _, cx| {
                    this.checked = *next;
                    cx.notify();
                }),
            );
            let disabled = fluent_switch("demo-disabled", "Disabled", false, true, |_, _, _| {
                panic!("disabled switch activated")
            });
            let loading = action_button(
                "demo-loading",
                "Busy",
                BtnStyle::new(ButtonVariant::Primary, Size::Small).loading(true),
                |_, _, _| panic!("loading button activated"),
            );
            let close = action_button(
                "demo-close",
                "Dismiss",
                BtnStyle::new(ButtonVariant::Ghost, Size::Small),
                cx.listener(|this, _, _, cx| {
                    this.closed = true;
                    cx.notify();
                }),
            );
            div()
                .size_full()
                .tab_group()
                .flex()
                .flex_col()
                .items_start()
                .gap_3()
                .p_4()
                .child(button)
                .child(switch)
                .child(disabled)
                .child(loading)
                .children((!self.closed).then(|| {
                    FluentInfoBar::new("demo-info", InfoSeverity::Warning, "Warning body")
                        .close(close)
                        .render(cx)
                }))
        }
    }

    #[gpui_kit::test]
    fn fluent_controls_preserve_click_checked_focus_loading_and_close(cx: &mut TestAppContext) {
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| ControlDemo {
                    checked: false,
                    activated: 0,
                    closed: false,
                })
            })
        });
        let (window, view) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("demo-switch").role(), Some(Role::Switch));
            assert_eq!(window.find("demo-switch").checked(), Some(false));
            assert_eq!(
                window
                    .within("demo-switch")
                    .find("fluent-switch-track")
                    .bounds()
                    .size,
                size(px(40.), px(20.))
            );
            assert_eq!(window.find("demo-disabled").disabled(), Some(true));
            assert_eq!(window.find("demo-loading").disabled(), Some(true));
            let progress = window.find("button-progress");
            assert_eq!(progress.role(), Some(Role::ProgressIndicator));
            assert_eq!(progress.label(), Some("Working"));
            // Indeterminate progress omits aria_numeric_value; indeterminate() is checkbox metadata.
            assert!(progress.value().is_none());
            assert_eq!(progress.bounds().size.width, progress.bounds().size.height);
            assert!(progress.bounds().size.width >= px(10.));
            assert!(window.try_find("fluent-focus-visual").is_none());
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(window.find("fluent-focus-visual").visible());
            window.click("demo-button", cx);
            assert_eq!(view.read(cx).activated, 1);
            assert!(window.try_find("fluent-focus-visual").is_none());
            let center = window
                .within("demo-switch")
                .find("fluent-switch-track")
                .bounds()
                .center();
            for expected in [true, false] {
                window.pointer_move(center, None, cx);
                let hovered = window
                    .within("demo-switch")
                    .find("fluent-switch-thumb")
                    .bounds()
                    .size;
                assert_eq!(hovered, size(px(14.), px(14.)));
                window.pointer_down(center, gpui_kit::MouseButton::Left, cx);
                let pressed = window
                    .within("demo-switch")
                    .find("fluent-switch-thumb")
                    .bounds()
                    .size;
                assert_eq!(pressed, size(px(17.), px(14.)));
                window.pointer_up(center, gpui_kit::MouseButton::Left, cx);
                assert_eq!(window.find("demo-switch").checked(), Some(expected));
            }
            window.click("demo-disabled", cx);
            assert_eq!(window.find("demo-disabled").checked(), Some(false));
            window.click("demo-loading", cx);
            assert_eq!(window.find("demo-info").role(), Some(Role::Alert));
            assert!(
                window
                    .within("demo-info")
                    .find("infobar-severity")
                    .visible()
            );
            window.click("demo-close", cx);
            assert!(window.try_find("demo-info").is_none());
        })
        .unwrap();
    }

    fn rgb24(color: Hsla) -> u32 {
        let c = color.to_rgb();
        let b = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
        b(c.r) << 16 | b(c.g) << 8 | b(c.b)
    }

    #[gpui_kit::test]
    fn info_bar_and_switch_colors_are_readable_in_both_themes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            for mode in [
                gpui_kit::component::ThemeMode::Light,
                gpui_kit::component::ThemeMode::Dark,
            ] {
                gpui_kit::component::Theme::change(mode, None, cx);
                let t = cx.theme();
                let contrast = |a, b| crate::theme::contrast(rgb24(a), rgb24(b));
                for severity in [
                    InfoSeverity::Informational,
                    InfoSeverity::Success,
                    InfoSeverity::Warning,
                    InfoSeverity::Error,
                ] {
                    let (bg, badge, border) = info_colors(severity, cx);
                    assert_ne!(bg, border);
                    assert!(
                        contrast(t.foreground, bg) >= 4.5,
                        "InfoBar body {mode:?} {severity:?}"
                    );
                    assert!(
                        contrast(badge, bg) >= 3.,
                        "InfoBar badge {mode:?} {severity:?}"
                    );
                }
                for checked in [false, true] {
                    let paint = switch_paint(checked, false, cx);
                    assert!(
                        contrast(if checked { paint.track } else { t.popover }, paint.thumb) >= 3.,
                        "switch thumb {mode:?} {checked}"
                    );
                    assert_ne!(
                        paint.track, paint.track_hover,
                        "enabled switch hover track should differ from rest ({mode:?} {checked})"
                    );
                    assert_ne!(
                        paint.track_hover, paint.track_pressed,
                        "enabled switch pressed track should differ from hover ({mode:?} {checked})"
                    );
                }
                assert_ne!(
                    switch_paint(true, true, cx),
                    switch_paint(false, true, cx),
                    "disabled switch must distinguish On vs Off ({mode:?})"
                );
                for outline in [false, true] {
                    let mut style =
                        BtnStyle::new(ButtonVariant::Primary, Size::Small).loading(true);
                    style.outline = outline;
                    let (fill, ink) = loading_button_colors(style, cx);
                    assert!(
                        contrast(fill, ink) >= 4.5,
                        "loading ring {mode:?} outline={outline}"
                    );
                }
                let (outer, inner) = focus_colors(t.is_dark());
                assert!(contrast(outer, inner) >= 4.5);
                assert!(contrast(outer, t.background) >= 3.);
            }
        });
    }

    #[gpui_kit::test]
    fn fluent_input_uses_inner_border_edge_and_accent_bottom_on_focus(cx: &mut TestAppContext) {
        struct InputDemo {
            state: Entity<InputState>,
        }
        impl Render for InputDemo {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(320.))
                    .p_4()
                    .bg(crate::theme::card_fill(cx))
                    .child(FluentInput::new(
                        "demo-textbox",
                        "Display name",
                        &self.state,
                    ))
            }
        }
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init_gallery(crate::preferences::ThemePreference::Dark, cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let state = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
                cx.new(|_| InputDemo { state })
            })
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let frame_color = crate::theme::text_control_frame(cx);
            let rest_fill = crate::theme::text_control_fill(false, false, false, cx);
            let quads = window.painted_quads();
            let zero = gpui_kit::ScaledPixels::from(0.0);
            // Outer border quad paints 3 sides with transparent fill (InnerBorderEdge),
            // never stacking over the fill quad.
            assert!(
                quads.iter().any(|q| {
                    q.border_color == frame_color
                        && q.border_widths.top > zero
                        && q.border_widths.left > zero
                        && q.border_widths.right > zero
                        && q.border_widths.bottom == zero
                }),
                "resting FluentInput should paint 3-sided ControlStrokeColorDefault frame"
            );
            assert!(
                quads
                    .iter()
                    .any(|q| q.background == rest_fill.into() && q.border_widths.top == zero),
                "resting FluentInput fill should sit inside the frame without its own border"
            );
            assert!(
                !quads.iter().any(|q| q.border_color == cx.theme().ring),
                "resting FluentInput must not paint gpui-component's ring border"
            );
            let scale = window.scale_factor();
            let rest_edge_color = crate::theme::control_strong_stroke(cx);
            assert!(
                window.painted_scene().shadows.iter().any(|s| {
                    s.inset.as_bool()
                        && s.color == rest_edge_color
                        && ((s.bounds.bottom() - s.shape_bounds.bottom()).0 - scale).abs() <= 0.5
                }),
                "resting FluentInput should paint a 1px ControlStrongStrokeColorDefault bottom inset shadow"
            );

            // Click and focus: input switches to ControlFillColorInputActive,
            // paints a 2px Accent bottom inset shadow, and keeps gpui-component's
            // 4-sided focus ring suppressed.
            window.click("demo-textbox", cx);
            window.render_frame(cx);
            let focused = view
                .read(cx)
                .state
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            assert!(focused, "clicking FluentInput should focus the editor");
            let focused_fill = crate::theme::text_control_fill(true, false, false, cx);
            let focused_quads = window.painted_quads();
            assert!(
                focused_quads
                    .iter()
                    .any(|q| q.background == focused_fill.into()),
                "focused FluentInput should paint ControlFillColorInputActive fill"
            );
            assert!(
                !focused_quads
                    .iter()
                    .any(|q| q.border_color == cx.theme().ring),
                "focused FluentInput must not paint a 4-sided ring border"
            );
            let accent = cx.theme().primary;
            assert!(
                window.painted_scene().shadows.iter().any(|s| {
                    s.inset.as_bool()
                        && s.color == accent
                        && ((s.bounds.bottom() - s.shape_bounds.bottom()).0 - 2.0 * scale).abs()
                            <= 0.5
                }),
                "focused FluentInput should paint a 2px Accent bottom inset shadow"
            );
        })
        .unwrap();
    }
}
