//! Professional-mode destinations from the current host snapshot and local profiles.
use super::{EditorLeaveTarget, MainView};
use crate::{
    i18n::t,
    kit::{
        connected::{self, ConnectedConfig},
        feedback::{Status, status_badge},
        navigation::{
            InfoBadge, NAV_ITEM_STRIDE, PaneParts, PaneSelection, PaneSlot, group_header,
            nav_command_item, nav_settings_item, nav_view_item_content,
        },
        navigation_view::{DisplayMode, NavigationState, PaneFrame},
    },
    model::{Section, UiModel},
    theme,
};
use etd_app::pro::vm::{NetworkRow, StatusDot, SystemPage};
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, TestSupportExt as _, WeakEntity, Window,
    base::LogicalStyledExt as _, div, px,
};

/// A selectable row of the pane.
#[derive(Clone, PartialEq)]
enum Pick {
    Network(etd_contract::InstanceId),
    NewNetwork,
    Page(SystemPage),
    /// AI Agents, the first footer item (directly above Settings).
    Agents,
    /// Settings, the last footer item (matching WinUI NavigationView).
    Settings,
}

/// The pane body's rows in order, each one [`NAV_ITEM_STRIDE`] slot:
/// the two group headers (which a compact pane collapses) and the items;
/// Settings heads the footer.
struct Layout {
    networks: Vec<etd_contract::InstanceId>,
    pages: Vec<SystemPage>,
}

impl Layout {
    /// Where `pick`'s row starts.
    fn slot(&self, pick: &Pick, compact: bool) -> Option<PaneSlot> {
        match pick {
            Pick::Agents => return Some(PaneSlot::Footer(0.)),
            Pick::Settings => return Some(PaneSlot::Footer(NAV_ITEM_STRIDE)),
            _ => {}
        }
        self.top(pick, compact).map(PaneSlot::Body)
    }

    /// Where a body `pick`'s slot starts, in px down the body.
    fn top(&self, pick: &Pick, compact: bool) -> Option<f32> {
        let header = if compact { 0. } else { NAV_ITEM_STRIDE };
        let n = self.networks.len() as f32;
        let slot = |items: f32, headers: f32| items * NAV_ITEM_STRIDE + headers * header;
        match pick {
            Pick::Network(id) => self
                .networks
                .iter()
                .position(|row| row == id)
                .map(|ix| slot(ix as f32, 1.)),
            Pick::NewNetwork => Some(slot(n, 1.)),
            Pick::Page(page) => self
                .pages
                .iter()
                .position(|p| p == page)
                .map(|ix| slot(n + 1. + ix as f32, 2.)),
            Pick::Agents | Pick::Settings => None,
        }
    }
}

/// The pane's selection and the one it moves from, so the indicator can
/// slide between any two rows, footer included, as NavigationView's does.
pub(super) struct Indicator {
    from: Pick,
    to: Pick,
    /// Where `to` sat in the open pane.
    top: PaneSlot,
}

impl Indicator {
    fn selected(previous: Option<&Self>, to: Pick, layout: &Layout) -> Option<Self> {
        let top = layout.slot(&to, false)?;
        let from = match previous {
            // Rows inserted above the selection move its marker with the row.
            Some(prev) if prev.to == to && prev.top != top => to.clone(),
            Some(prev) if prev.to == to => prev.from.clone(),
            Some(prev) => prev.to.clone(),
            None => to.clone(),
        };
        Some(Self { from, to, top })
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
    let on_click = move |window: &mut Window, cx: &mut App| {
        target.invoke(cx, |view, cx| {
            if view.editor_is_current(cx) {
                view.request_leave_editor(
                    EditorLeaveTarget::Instance(network.id.clone()),
                    window,
                    cx,
                );
                return;
            }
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
                div().truncate().child(name.clone()).into_any_element()
            })
        } else {
            div().truncate().child(name).into_any_element()
        };
        // The open pane is too narrow for the name and several badges: one
        // badge stays, the most telling one, and the rest are in the
        // tooltip and on the network's page.
        let badge = if network.saved_only {
            Some(("network-local-only", state.to_owned()))
        } else if let Some(count) = count {
            Some(("network-online", count))
        } else {
            network
                .simple
                .then(|| ("network-simple", t!("UI3-shell.simple_badge").to_owned()))
        };
        if let Some((id, text)) = badge {
            trailing.push(
                div()
                    .flex_shrink_0()
                    .max_w(px(96.))
                    .child(status_badge(
                        SharedString::from(format!("{id}-{key}")),
                        Status::Neutral,
                        text,
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        let label = div().h(px(20.)).min_w(px(72.)).child(label);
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
        SystemPage::Agents => ("nav-agents", t!("agents.nav_title"), "fluent/bot.svg"),
        SystemPage::Settings => (
            "pro-settings",
            t!("UI2-settings.settings"),
            "fluent/settings.svg",
        ),
    };
    let section = Section::from(page);
    let selected = active == section;
    let on_click = move |window: &mut Window, cx: &mut App| {
        target.invoke(cx, |view, cx| {
            if view.editor_is_current(cx) {
                view.request_leave_editor(EditorLeaveTarget::Section(section), window, cx);
            } else {
                view.controller.select_section(section, cx);
            }
        })
    };
    // The cleanup count is an InfoBadge at the item's end; the compact
    // pane shows it on the icon.
    if page == SystemPage::Cleanup && cleanup > 0 {
        let badge = InfoBadge::Count(cleanup).render(
            (gpui_kit::ElementId::from(id), "badge"),
            t!("shell.reclaim_count", reclaim_count = cleanup).into(),
            cx,
        );
        let fg = gpui_kit::component::ActiveTheme::theme(cx).foreground;
        let glyph = crate::kit::navigation::glyph(icon, 16., fg);
        let (icon, trailing) = if compact {
            (
                div()
                    .relative()
                    .child(glyph)
                    .child(
                        div()
                            .absolute()
                            .top(px(-8.))
                            .inset_s(px(8.), cx)
                            .child(badge),
                    )
                    .into_any_element(),
                vec![],
            )
        } else {
            (glyph.into_any_element(), vec![badge])
        };
        return nav_view_item_content(
            id,
            label,
            icon,
            (!compact).then(|| div().truncate().child(label).into_any_element()),
            trailing,
            selected,
            on_click,
            cx,
        );
    }
    if page == SystemPage::Settings {
        return nav_settings_item(id, icon, label, selected, compact, on_click);
    }
    nav_command_item(id, icon, label, selected, true, compact, on_click, cx)
}

/// The pane's items for the shell's NavigationView: networks, the new
/// network command and the system pages, with Settings in the footer. One
/// selection indicator moves across the body's rows.
pub(super) fn pane(
    view: &mut MainView,
    active: Section,
    cx: &mut gpui_kit::Context<MainView>,
) -> impl FnOnce(PaneFrame, &mut Window, &mut App) -> PaneParts + use<> {
    let model = view.controller.model.read(cx);
    let vm = model.pro_vm();
    let selected = model.selected_instance.clone();
    let editing = view.editor.editing_instance.clone();
    let pick = match active {
        Section::Instances => selected.map(Pick::Network),
        Section::Editor => Some(editing.map_or(Pick::NewNetwork, Pick::Network)),
        Section::Agents => Some(Pick::Agents),
        Section::Settings => Some(Pick::Settings),
        section => vm
            .system_pages
            .iter()
            .copied()
            .find(|page| Section::from(*page) == section)
            .map(Pick::Page),
    };
    let layout = Layout {
        networks: vm.networks.iter().map(|row| row.id.clone()).collect(),
        pages: vm
            .system_pages
            .iter()
            .copied()
            .filter(|p| !matches!(p, SystemPage::Agents | SystemPage::Settings))
            .collect(),
    };
    view.nav_indicator =
        pick.and_then(|to| Indicator::selected(view.nav_indicator.as_ref(), to, &layout));
    let indicator = view
        .nav_indicator
        .as_ref()
        .map(|indicator| (indicator.from.clone(), indicator.to.clone()));
    let can_open = view.can_open_editor(cx);
    let target = Target {
        view: cx.entity().downgrade(),
        nav: view.nav.clone(),
    };
    move |frame: PaneFrame, _: &mut Window, cx: &mut App| {
        let compact = frame.compact;
        let narrow = frame.display == DisplayMode::Minimal;
        let mut body = div().relative().flex().flex_col().child(group_header(
            "nav-instances",
            t!("UI3-shell.networks"),
            compact,
            cx,
        ));
        for row in vm.networks {
            let selected =
                indicator.as_ref().map(|(_, to)| to) == Some(&Pick::Network(row.id.clone()));
            body = body.child(network_item(
                row,
                selected,
                compact,
                narrow,
                target.clone(),
                cx,
            ));
        }
        let open = target.clone();
        body = body.child(nav_command_item(
            "btn-new-network",
            "fluent/add.svg",
            t!("shell.new_network"),
            indicator.as_ref().map(|(_, to)| to) == Some(&Pick::NewNetwork),
            can_open,
            compact,
            move |window, cx| {
                open.invoke(cx, |view, cx| {
                    if view.editor_is_current(cx) {
                        view.request_leave_editor(EditorLeaveTarget::NewNetwork, window, cx);
                    } else {
                        view.open_new_editor(window, cx);
                    }
                })
            },
            cx,
        ));
        if !layout.pages.is_empty() {
            body = body.child(group_header(
                "nav-system",
                t!("UI3-shell.system"),
                compact,
                cx,
            ));
        }
        for page in layout.pages.iter().copied() {
            body = body.child(system_item(
                page,
                active,
                vm.cleanup_count,
                compact,
                target.clone(),
                cx,
            ));
        }
        let selection = indicator.as_ref().and_then(|(from, to)| {
            let to = layout.slot(to, compact)?;
            Some(PaneSelection {
                id: "pro-nav-indicator",
                from: layout.slot(from, compact).unwrap_or(to),
                to,
                from_level: 0,
                to_level: 0,
            })
        });
        let footer = div()
            .relative()
            .flex()
            .flex_col()
            .pb_1()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(12.))
                    .right(px(12.))
                    .h(px(1.))
                    .bg(theme::divider_stroke(cx)),
            )
            .child(system_item(
                SystemPage::Agents,
                active,
                0,
                compact,
                target.clone(),
                cx,
            ))
            .child(system_item(
                SystemPage::Settings,
                active,
                0,
                compact,
                target,
                cx,
            ))
            .into_any_element();
        PaneParts {
            body: vec![body.into_any_element()],
            footer,
            selection,
        }
    }
}
