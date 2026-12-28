use gpui::prelude::*;
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::input::Input;
use gpui_component::{Icon, IconName};
use nohrs_core::t;
use nohrs_ui::theme::theme;

use crate::explorer::ExplorerPane;
use crate::explorer::breadcrumb_nav::{
    BreadcrumbModel, HoverTarget, MAX_LEVEL_BADGES, sibling_source_dir,
};

pub(super) fn render_bar(
    page: &ExplorerPane,
    model: BreadcrumbModel,
    cx: &mut Context<ExplorerPane>,
) -> impl IntoElement + use<> {
    let BreadcrumbModel { items, levels } = model;
    let item_count = items.len();
    let switcher_open = page.breadcrumb.switcher_open;

    let crumbs = items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let is_last = index + 1 == item_count;
            let hover_open = item.hover.as_ref().is_some_and(|target| {
                page.breadcrumb
                    .hover
                    .as_ref()
                    .is_some_and(|open| &open.target == target)
            });
            let active = hover_open || (item.truncated && switcher_open);
            let label_color = if is_last || active {
                theme::fg()
            } else {
                theme::fg_secondary()
            };

            let mut crumb = div()
                .id(("breadcrumb-crumb-hit", index))
                .h_full()
                .px(px(6.0))
                .flex()
                .items_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .text_sm()
                .when(active, |this| {
                    this.bg(rgb(theme::bg_hover())).text_color(rgb(theme::fg()))
                })
                .when(!active, |this| {
                    this.hover(|style| {
                        style
                            .bg(rgb(theme::bg_hover()))
                            .text_color(rgb(theme::fg()))
                    })
                })
                .child(
                    div()
                        .max_w(px(240.0))
                        .truncate()
                        .text_color(rgb(label_color))
                        .child(item.label.clone()),
                );

            if item.truncated {
                let switch_levels = levels.clone();
                crumb = crumb
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new(t!("Trocar de nível rapidamente"))
                            .build(window, cx)
                    })
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.toggle_breadcrumb_switcher(switch_levels.clone(), window, cx);
                    }));
            } else if let Some(target) = item.target.clone() {
                crumb = crumb.on_click(cx.listener(move |page, _, window, cx| {
                    if page.clear_breadcrumb_popups() {
                        cx.notify();
                    }
                    page.change_dir(target.clone(), window, cx);
                }));
            }

            if let Some(hover_target) = item.hover.clone() {
                crumb = crumb.on_hover(cx.listener(move |page, hovered: &bool, window, cx| {
                    page.set_breadcrumb_anchor_hovered(&hover_target, *hovered, window, cx);
                }));
            }

            let dropdown = hover_open.then(|| render_hover_dropdown(page, cx).into_any_element());

            div()
                .id(("breadcrumb-crumb", index))
                .relative()
                .h(px(28.0))
                .flex()
                .flex_shrink_0()
                .items_center()
                .when(index > 0, |this| {
                    this.child(
                        Icon::new(IconName::ChevronRight)
                            .size_3p5()
                            .flex_shrink_0()
                            .mx(px(2.0))
                            .text_color(rgb(theme::muted())),
                    )
                })
                .child(crumb)
                .when_some(dropdown, |this, dropdown| this.child(deferred(dropdown)))
        })
        .collect::<Vec<_>>();

    let switch_levels = levels;
    div()
        .id("breadcrumb-crumbs")
        .flex()
        .flex_1()
        .items_center()
        .min_w(px(0.0))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .overflow_hidden()
                .children(crumbs),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(2.0))
                .when(page.address_bar_hovered, |this| {
                    this.child(render_copy_path_button(cx))
                })
                .when(!switch_levels.is_empty(), |this| {
                    this.child(render_switcher_button(page, switch_levels, cx))
                }),
        )
}

fn render_copy_path_button(cx: &mut Context<ExplorerPane>) -> impl IntoElement + use<> {
    let tooltip = nohrs_core::shortcuts::with_keys(
        t!("Copiar caminho da pasta"),
        nohrs_core::shortcuts::Action::CopyPath,
    );
    div()
        .id("copy-folder-path")
        .debug_selector(|| "copy-folder-path".to_string())
        .w(px(26.0))
        .h(px(26.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .cursor_pointer()
        .text_color(rgb(theme::muted()))
        .hover(|style| {
            style
                .bg(rgb(theme::bg_hover()))
                .text_color(rgb(theme::fg()))
        })
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .on_click(cx.listener(|page, _, _, cx| {
            let path = page.location_address().unwrap_or_else(|| page.cwd.clone());
            if !path.is_empty() {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(path));
            }
            cx.stop_propagation();
        }))
        .child(Icon::new(IconName::Copy).size_4())
}

fn render_switcher_button(
    page: &ExplorerPane,
    levels: Vec<crate::explorer::breadcrumb_nav::BreadcrumbLevel>,
    cx: &mut Context<ExplorerPane>,
) -> AnyElement {
    let open = page.breadcrumb.switcher_open;
    let tooltip = format!("{} (Alt+L)", t!("Trocar de nível rapidamente"));
    div()
        .relative()
        .flex_shrink_0()
        .child(div().when(page.address_bar_hovered || open, |this| {
            this.child(
                div()
                    .id("breadcrumb-level-switcher")
                    .debug_selector(|| "breadcrumb-level-switcher".to_string())
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .when(open, |this| {
                        this.bg(rgb(theme::bg_hover()))
                            .text_color(rgb(theme::accent()))
                    })
                    .when(!open, |this| {
                        this.text_color(rgb(theme::muted())).hover(|style| {
                            style
                                .bg(rgb(theme::bg_hover()))
                                .text_color(rgb(theme::fg()))
                        })
                    })
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.toggle_breadcrumb_switcher(levels.clone(), window, cx);
                    }))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size_3p5()
                            .text_color(rgb(if open {
                                theme::accent()
                            } else {
                                theme::muted()
                            })),
                    ),
            )
        }))
        .when(open, |this| {
            this.child(deferred(render_switcher_menu(page, cx)))
        })
        .into_any_element()
}

fn render_switcher_menu(
    page: &ExplorerPane,
    cx: &mut Context<ExplorerPane>,
) -> impl IntoElement + use<> {
    let levels = page.breadcrumb.switcher_levels.clone();
    let selected = page.breadcrumb.switcher_selected;
    let current_key = page.cwd.trim_end_matches(['\\', '/']).to_lowercase();

    let rows = levels
        .into_iter()
        .enumerate()
        .map(|(index, level)| {
            let chosen = index == selected;
            let is_current =
                level.target.trim_end_matches(['\\', '/']).to_lowercase() == current_key;
            let target = level.target.clone();
            div()
                .id(ElementId::NamedInteger(
                    "breadcrumb-switcher-row".into(),
                    index as u64,
                ))
                .h(px(30.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(5.0))
                .cursor_pointer()
                .text_sm()
                .when(chosen || is_current, |this| {
                    this.bg(rgb(theme::accent_subtle()))
                })
                .when(!chosen && !is_current, |this| {
                    this.hover(|style| style.bg(rgb(theme::bg_hover())))
                })
                .on_click(cx.listener(move |page, _, window, cx| {
                    let _ = page.clear_breadcrumb_popups();
                    cx.focus_self(window);
                    page.change_dir(target.clone(), window, cx);
                }))
                .child(
                    div()
                        .w(px(32.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(if is_current {
                            theme::accent()
                        } else {
                            theme::muted()
                        }))
                        .child(if index < MAX_LEVEL_BADGES {
                            format!("{}", index + 1)
                        } else {
                            String::from("·")
                        }),
                )
                .child(
                    Icon::new(IconName::Folder)
                        .size_3p5()
                        .flex_shrink_0()
                        .text_color(rgb(if is_current {
                            theme::accent()
                        } else {
                            theme::muted()
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_color(rgb(if is_current {
                            theme::accent()
                        } else {
                            theme::fg()
                        }))
                        .child(level.label),
                )
                .child(
                    div()
                        .w(px(150.0))
                        .flex_shrink_0()
                        .truncate()
                        .text_right()
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(level.target),
                )
        })
        .collect::<Vec<_>>();

    div()
        .id("breadcrumb-switcher-menu")
        .debug_selector(|| "breadcrumb-switcher-menu".to_string())
        .absolute()
        .top(px(30.0))
        .right_0()
        .w(px(440.0))
        .max_w(px(560.0))
        .p(px(6.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(rgb(theme::border()))
        .bg(rgb(theme::bg_secondary()))
        .shadow_xl()
        .occlude()
        .on_mouse_down_out(cx.listener(|page, _, window, cx| {
            page.close_breadcrumb_popups(window, cx);
        }))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(8.0))
                .pt(px(2.0))
                .pb(px(4.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(t!("Trocar de nível rapidamente")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child("Alt+L  ·  1–9"),
                ),
        )
        .child(
            div()
                .id("breadcrumb-switcher-list")
                .max_h(px(320.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(rows),
        )
        .into_any_element()
}

fn render_hover_dropdown(page: &ExplorerPane, cx: &mut Context<ExplorerPane>) -> AnyElement {
    let Some(hover) = page.breadcrumb.hover.as_ref() else {
        return div().into_any_element();
    };
    let input = hover.input.clone();
    let query = hover.query.clone();
    let selected = hover.selected;
    let load_failed = hover.load_failed;
    let siblings = hover.siblings;
    let is_folder = matches!(hover.target, HoverTarget::Folder { .. });
    let is_drives = matches!(hover.target, HoverTarget::Drives);
    let folder_path = match &hover.target {
        HoverTarget::Folder { path } => Some(path.clone()),
        HoverTarget::Choices { .. } | HoverTarget::Drives => None,
    };
    let can_siblings = folder_path
        .as_deref()
        .and_then(sibling_source_dir)
        .is_some();
    let choices = page.breadcrumb_visible_choices();
    let loading = if is_drives {
        page.sidebar.places.is_none()
    } else {
        hover.loading
    };

    let rows = choices
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            let chosen = index == selected;
            let path = choice.path.clone();
            let icon = if is_drives {
                super::navigation_icons::path(&choice.path)
            } else {
                Icon::new(IconName::Folder)
                    .size_4()
                    .flex_shrink_0()
                    .text_color(rgb(theme::accent()))
                    .into_any_element()
            };
            let space = if is_drives {
                crate::explorer::drives::space(&choice.path, cx)
            } else {
                None
            };
            div()
                .id(ElementId::NamedInteger(
                    "breadcrumb-folder-row".into(),
                    index as u64,
                ))
                .h(px(30.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(5.0))
                .cursor_pointer()
                .text_sm()
                .when(chosen, |this| this.bg(rgb(theme::accent_subtle())))
                .when(!chosen, |this| {
                    this.hover(|style| style.bg(rgb(theme::bg_hover())))
                })
                .on_hover(cx.listener(move |page, hovered: &bool, _, cx| {
                    if *hovered
                        && let Some(hover) = page.breadcrumb.hover.as_mut()
                        && hover.selected != index
                    {
                        hover.selected = index;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |page, _, window, cx| {
                    let _ = page.clear_breadcrumb_popups();
                    page.change_dir(path.clone(), window, cx);
                }))
                .child(icon)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_color(rgb(theme::fg()))
                        .child(super::highlighted_name(&choice.name, &query)),
                )
                .when_some(space, |this, space| {
                    this.child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(rgb(theme::muted()))
                            .child(space.describe()),
                    )
                })
        })
        .collect::<Vec<_>>();

    div()
        .id("breadcrumb-hover-dropdown")
        .debug_selector(|| "breadcrumb-hover-dropdown".to_string())
        .absolute()
        .top(px(27.0))
        .left_0()
        .w(px(if is_drives { 340.0 } else { 300.0 }))
        .p(px(4.0))
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgb(theme::accent()))
        .bg(rgb(theme::bg_secondary()))
        .shadow_xl()
        .occlude()
        .on_mouse_down_out(cx.listener(|page, _, window, cx| {
            page.close_breadcrumb_popups(window, cx);
        }))
        .on_hover(cx.listener(|page, hovered: &bool, window, cx| {
            page.set_breadcrumb_panel_hovered(*hovered, window, cx);
        }))
        .when(is_folder && can_siblings, |this| {
            this.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(4.0))
                    .pt(px(2.0))
                    .child(
                        scope_tab("breadcrumb-scope-children", t!("Subpastas"), !siblings)
                            .on_click(cx.listener(move |page, _, window, cx| {
                                page.set_breadcrumb_hover_scope(false, window, cx);
                            })),
                    )
                    .child(
                        scope_tab("breadcrumb-scope-siblings", t!("Pastas irmãs"), siblings)
                            .on_click(cx.listener(move |page, _, window, cx| {
                                page.set_breadcrumb_hover_scope(true, window, cx);
                            })),
                    ),
            )
        })
        .child(
            div()
                .px(px(4.0))
                .py(px(6.0))
                .child(Input::new(&input).small().cleanable(true)),
        )
        .child(
            div()
                .id("breadcrumb-hover-list")
                .max_h(px(290.0))
                .overflow_y_scroll()
                .px(px(2.0))
                .pb(px(2.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .when(choices.is_empty(), |this| {
                    this.child(
                        div()
                            .px(px(8.0))
                            .py(px(10.0))
                            .text_xs()
                            .text_color(rgb(theme::muted()))
                            .child(if loading {
                                String::from("…")
                            } else if load_failed || query.is_empty() {
                                t!("Pasta vazia").to_string()
                            } else {
                                t!("Nenhuma pasta encontrada").to_string()
                            }),
                    )
                })
                .children(rows),
        )
        .when(is_folder, |this| {
            this.child(
                div()
                    .border_t_1()
                    .border_color(rgb(theme::border()))
                    .mt(px(2.0))
                    .pt(px(4.0))
                    .px(px(2.0))
                    .pb(px(1.0))
                    .child(
                        div()
                            .id("breadcrumb-quick-search")
                            .debug_selector(|| "breadcrumb-quick-search".to_string())
                            .h(px(30.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(theme::bg_hover())))
                            .tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(t!(
                                    "Pesquisa rápida nesta pasta e subpastas"
                                ))
                                .build(window, cx)
                            })
                            .on_click(cx.listener(|page, _, window, cx| {
                                page.run_breadcrumb_quick_search(window, cx);
                            }))
                            .child(
                                Icon::new(IconName::Search)
                                    .size_3p5()
                                    .flex_shrink_0()
                                    .text_color(rgb(theme::accent())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(theme::fg_secondary()))
                                    .child(t!("Pesquisa rápida nesta pasta e subpastas")),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(rgb(theme::muted()))
                                    .child("Ctrl+Enter"),
                            ),
                    ),
            )
        })
        .into_any_element()
}

fn scope_tab(id: &'static str, label: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .text_xs()
        .when(active, |this| {
            this.bg(rgb(theme::accent_subtle()))
                .text_color(rgb(theme::accent()))
        })
        .when(!active, |this| {
            this.text_color(rgb(theme::muted()))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
        })
        .child(label)
}
