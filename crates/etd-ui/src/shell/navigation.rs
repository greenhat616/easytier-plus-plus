//! Professional-mode destinations from the current host snapshot and local profiles.
use super::MainView;
use crate::{
    i18n::t,
    kit::{
        connected::{self, ConnectedConfig},
        feedback::{Status, status_badge},
        navigation::{
            InfoBadge, PaneItem, group_header, nav_selection_indicator, nav_view_item_content,
        },
        navigation_view::{DisplayMode, NavigationState, PaneFrame},
        ui::{BtnStyle, action_button},
    },
    model::{Section, UiModel},
    theme,
};
use etd_app::pro::vm::{NetworkRow, StatusDot, SystemPage};
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, TestSupportExt as _, WeakEntity, Window,
    component::{Size, button::ButtonVariant},
    div, px,
};

pub(super) struct Indicator {
    id: etd_contract::InstanceId,
    from: usize,
    to: usize,
}

impl Indicator {
    fn selected(previous: Option<&Self>, networks: &[NetworkRow], to: usize) -> Self {
        let id = networks[to].id.clone();
        let from = match previous {
            // Reordering the same selection moves its marker with the row.
            Some(prev) if prev.id == id && prev.to != to => to,
            Some(prev) if prev.id == id => prev.from,
            Some(prev) => networks
                .iter()
                .position(|row| row.id == prev.id)
                .unwrap_or(to),
            None => to,
        };
        Self { id, from, to }
    }
}

fn dot(meaning: StatusDot) -> Status {
    match meaning {
        StatusDot::Idle | StatusDot::Stale => Status::Neutral,
        StatusDot::Running => Status::Success,
        StatusDot::Busy => Status::Informational,
        StatusDot::Attention => Status::Caution,
        StatusDot::Error => Status::Critical,
    }
}

/// Where the pane's commands report: the shell and its NavigationView.
#[derive(Clone)]
struct Target {
    view: WeakEntity<MainView>,
    nav: Entity<NavigationState>,
}

impl Target {
    /// Invoking an item closes an overlay pane, as in WinUI.
    fn invoke(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut MainView, &mut gpui_kit::Context<MainView>),
    ) {
        self.nav.update(cx, |s, _| s.close_overlay());
        let _ = self.view.update(cx, f);
    }
}

fn network_item(
    network: NetworkRow,
    selected: bool,
    compact: bool,
    narrow: bool,
    target: Target,
    cx: &mut App,
) -> AnyElement {
    let name = &network.name;
    let source = !compact && (!selected || narrow);
    let title_key = crate::pages::pro::network::title_key(&network.id);
    let origin = title_key.clone();
    let state = if network.saved_only {
        t!("UI3-shell.local_only")
    } else if network.dot == StatusDot::Stale {
        t!("UI3-shell.last_known")
    } else {
        UiModel::condition_label(network.condition)
    };
    let mut accessible = t!(
        "UI3-detail.network.row_summary",
        display_name = name,
        cond_label = state
    );
    if network.simple {
        accessible.push_str(&format!(" · {}", t!("UI3-shell.simple_badge")));
    }
    let count = network
        .peer_count
        .map(|n| t!("UI3-shell.online_count", count = n));
    if let Some(count) = &count {
        accessible.push_str(&format!(" · {count}"));
    }
    let row_id = SharedString::from(format!("instance-row-{}", network.id.0));
    let key = network.id.0.clone();
    let button_id = SharedString::from(format!("btn-select-instance-{}", network.id.0));
    let badge = InfoBadge::Dot(dot(network.dot)).render(
        SharedString::from(format!("network-dot-{}", network.id.0)),
        state.into(),
        cx,
    );
    let muted = theme::text_secondary(cx);
    let tip: SharedString = accessible.into();
    let on_click = move |_: &mut Window, cx: &mut App| {
        target.invoke(cx, |view, cx| {
            if source {
                connected::prepare(origin.clone(), ConnectedConfig::Direct, cx);
            }
            view.controller
                .select_instance(Some(network.id.clone()), cx);
        });
    };
    let mut trailing = Vec::new();
    let label = (!compact).then(|| {
        let name = SharedString::from(network.name.clone());
        let label = if source {
            connected::connected(title_key, move |_, _| {
                div()
                    .truncate()
                    .text_sm()
                    .child(name.clone())
                    .into_any_element()
            })
        } else {
            div().truncate().text_sm().child(name).into_any_element()
        };
        if network.simple {
            trailing.push(status_badge(
                SharedString::from(format!("network-simple-{key}")),
                Status::Neutral,
                t!("UI3-shell.simple_badge"),
                cx,
            ));
        }
        if network.saved_only {
            trailing.push(status_badge(
                SharedString::from(format!("network-local-only-{key}")),
                Status::Neutral,
                state,
                cx,
            ));
        }
        if let Some(count) = count {
            trailing.push(status_badge(
                SharedString::from(format!("network-online-{key}")),
                Status::Neutral,
                count,
                cx,
            ));
        }
        let label = div().h(px(20.)).child(label);
        if network.saved_only {
            label.text_color(muted).into_any_element()
        } else {
            label.into_any_element()
        }
    });
    div()
        .id(row_id)
        .test_support()
        .child(nav_view_item_content(
            button_id, tip, badge, label, trailing, selected, on_click, cx,
        ))
        .into_any_element()
}

/// The 4 px start/end and 2 px top/bottom item margin (NavigationViewItemButtonMargin
/// 4,2) that network rows apply themselves; the pane has no padding of its own.
fn inset(item: AnyElement) -> AnyElement {
    div().px_1().py(px(2.)).child(item).into_any_element()
}

fn system_item(
    page: SystemPage,
    active: Section,
    cleanup: usize,
    compact: bool,
    target: Target,
    cx: &mut App,
) -> AnyElement {
    let (id, label, icon) = match page {
        SystemPage::Logs => (
            "nav-host-logs",
            t!("UI3-shell.host_logs"),
            "fluent/document-text.svg",
        ),
        SystemPage::Cleanup => (
            "nav-reclaim",
            t!("shell.reclaim_report"),
            "fluent/shield.svg",
        ),
        SystemPage::Cores => ("nav-cores", t!("UI3-shell.cores"), "fluent/server.svg"),
        SystemPage::Access => (
            "nav-access",
            t!("UI3-shell.access"),
            "fluent/person-lock.svg",
        ),
        SystemPage::Settings => (
            "pro-settings",
            t!("UI2-settings.settings"),
            "fluent/settings.svg",
        ),
    };
    let section = Section::from(page);
    inset(
        PaneItem {
            label: label.into(),
            icon,
            selected: active == section,
            badge: (page == SystemPage::Cleanup && cleanup > 0).then(|| {
                (
                    InfoBadge::Count(cleanup),
                    t!("shell.reclaim_count", reclaim_count = cleanup).into(),
                )
            }),
        }
        .render(
            id,
            compact,
            move |_, cx| target.invoke(cx, |view, cx| view.controller.select_section(section, cx)),
            cx,
        ),
    )
}

/// The pane's items for the shell's NavigationView: networks, the new
/// network command and the system pages, with Settings in the footer.
pub(super) fn pane(
    view: &mut MainView,
    active: Section,
    cx: &mut gpui_kit::Context<MainView>,
) -> impl FnOnce(PaneFrame, &mut Window, &mut App) -> (Vec<AnyElement>, AnyElement) + use<> {
    let model = view.controller.model.read(cx);
    let vm = model.pro_vm();
    let selected = model.selected_instance.clone();
    let selected_index = vm
        .networks
        .iter()
        .position(|row| active == Section::Instances && Some(&row.id) == selected.as_ref());
    view.nav_indicator = selected_index
        .map(|index| Indicator::selected(view.nav_indicator.as_ref(), &vm.networks, index));
    let indicator = view
        .nav_indicator
        .as_ref()
        .map(|indicator| (indicator.from, indicator.to));
    let can_open = view.can_open_editor(cx);
    let target = Target {
        view: cx.entity().downgrade(),
        nav: view.nav.clone(),
    };
    move |frame: PaneFrame, _: &mut Window, cx: &mut App| {
        let compact = frame.compact;
        let narrow = frame.display == DisplayMode::Minimal;
        let mut list = div().relative().flex().flex_col();
        for (index, row) in vm.networks.into_iter().enumerate() {
            list = list.child(network_item(
                row,
                selected_index == Some(index),
                compact,
                narrow,
                target.clone(),
                cx,
            ));
        }
        if let Some((from, to)) = indicator {
            list = list.child(nav_selection_indicator(
                "pro-network-indicator",
                0.,
                if cx.reduce_motion() { to } else { from },
                to,
                cx,
            ));
        }
        let mut new_style = BtnStyle::new(ButtonVariant::Ghost, Size::Small)
            .icon("fluent/add.svg")
            .disabled(!can_open);
        if compact {
            new_style = new_style.icon_only();
        }
        // A row container keeps the command at its own width, starting where
        // the item labels start, instead of stretching it across the pane.
        let mut new_network = div().px_1().py(px(2.)).flex();
        if compact {
            new_network = new_network.justify_center();
        }
        let open = target.clone();
        let new_network = new_network
            .child(action_button(
                "btn-new-network",
                t!("shell.new_network"),
                new_style,
                move |_, window, cx| open.invoke(cx, |view, cx| view.open_new_editor(window, cx)),
            ))
            .into_any_element();
        let mut body = vec![
            inset(group_header(
                "nav-instances",
                t!("UI3-shell.networks"),
                compact,
                cx,
            )),
            list.into_any_element(),
            new_network,
        ];
        if vm.system_pages.iter().any(|p| *p != SystemPage::Settings) {
            body.push(inset(group_header(
                "nav-system",
                t!("UI3-shell.system"),
                compact,
                cx,
            )));
        }
        for page in vm
            .system_pages
            .into_iter()
            .filter(|p| *p != SystemPage::Settings)
        {
            body.push(system_item(
                page,
                active,
                vm.cleanup_count,
                compact,
                target.clone(),
                cx,
            ));
        }
        let footer = div()
            .pb_1()
            .child(system_item(
                SystemPage::Settings,
                active,
                0,
                compact,
                target,
                cx,
            ))
            .into_any_element();
        (body, footer)
    }
}
