//! The search section: the window the whole-computer search opens in, the
//! filters of its search box, and the index the search answers from — which
//! drives, which names it leaves out, and the index itself.
//!
//! The layout follows Everything's options dialog — a tab strip over a list
//! of drives or rules — but the settings apply as they are changed: they are
//! written to `search.toml` and the search filters its hits with them, so
//! nothing here waits for an Apply button and nothing is reindexed.

use gpui::{
    AnyElement, Context, Div, ElementId, Entity, SharedString, Subscription, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Icon, Sizable as _};
use nohrs_core::config::{IndexSource, SystemFolderSet};
use nohrs_core::shortcuts::{self, Action, Chord};
use nohrs_core::telemetry::LogErr;
use nohrs_core::{t, tf};
use nohrs_ui::theme::theme;

use super::{Group, Pick, Row, SettingsPage, ago, button, key_cap, key_cap_owned};
use crate::explorer::everything::{self, Source};
use crate::search_filters;

/// The tabs of the section, in the order the strip shows them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Tab {
    /// The search window: how it is called and what it lists.
    #[default]
    Window,
    /// The filters the search box is typed with.
    Filters,
    /// Which fixed drives are searched.
    Volumes,
    /// What the search leaves out.
    Exclude,
    /// The index itself: its source, its state and the instant indexing.
    Advanced,
}

impl Tab {
    pub(crate) const ALL: [Self; 5] = [
        Self::Window,
        Self::Filters,
        Self::Volumes,
        Self::Exclude,
        Self::Advanced,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Window => t!("A janela de busca"),
            Self::Filters => t!("Filtros"),
            Self::Volumes => t!("Unidades"),
            Self::Exclude => t!("Exclusões"),
            Self::Advanced => t!("Avançado"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Window => "icons/search.svg",
            Self::Filters => "icons/funnel.svg",
            Self::Volumes => "icons/aura-hard-drive.svg",
            Self::Exclude => "icons/circle-x.svg",
            Self::Advanced => "icons/settings.svg",
        }
    }
}

/// The section's own state: which tab is open and the fields being edited.
#[derive(Default)]
pub(crate) struct Section {
    pub(crate) tab: Tab,
    /// The pattern typed into "Adicionar filtro…", made on the first render.
    pub(crate) pattern: Option<Entity<InputState>>,
    /// File masks kept, semicolon-separated.
    pub(crate) include_only: Option<Entity<InputState>>,
    /// File masks left out, semicolon-separated.
    pub(crate) masks: Option<Entity<InputState>>,
    /// The suffix typed into "Adicionar sufixo…", made on the first render.
    pub(crate) priority_ext: Option<Entity<InputState>>,
    /// Whether the folders and filters of the user's own choice are unfolded
    /// under the system folders; `None` follows whether there are any.
    pub(crate) custom: Option<bool>,
    _subscriptions: Vec<Subscription>,
}

/// The fields need a window, so they are made on the first render of the
/// section and kept while they are being edited.
pub(crate) fn ensure_inputs(
    page: &mut SettingsPage,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) {
    if page.search_section.pattern.is_some()
        && page.search_section.include_only.is_some()
        && page.search_section.masks.is_some()
        && page.search_section.priority_ext.is_some()
    {
        return;
    }
    let pattern = cx.new(|cx| InputState::new(window, cx));
    pattern.update(cx, |state, cx| {
        state.set_placeholder(t!("Padrão para excluir, como *.tmp"), window, cx);
    });
    let include_only = cx.new(|cx| InputState::new(window, cx));
    include_only.update(cx, |state, cx| {
        state.set_placeholder(t!("*.pdf; *.docx"), window, cx);
        state.set_value(
            page.config.indexing.exclude.include_only.join("; "),
            window,
            cx,
        );
    });
    let masks = cx.new(|cx| InputState::new(window, cx));
    masks.update(cx, |state, cx| {
        state.set_placeholder(t!("*.tmp; *~"), window, cx);
        state.set_value(page.config.indexing.exclude.masks.join("; "), window, cx);
    });
    let priority_ext = cx.new(|cx| InputState::new(window, cx));
    priority_ext.update(cx, |state, cx| {
        state.set_placeholder(t!("Adicionar sufixo…"), window, cx);
    });
    let mut subscriptions = Vec::new();
    subscriptions.push(cx.subscribe_in(
        &include_only,
        window,
        |page, input, event: &InputEvent, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let masks = patterns_of(input.read(cx).value().as_ref());
                if masks != page.config.indexing.exclude.include_only {
                    page.write("indexing.exclude", "include_only", toml_array(&masks), cx);
                }
            }
        },
    ));
    subscriptions.push(cx.subscribe_in(
        &masks,
        window,
        |page, input, event: &InputEvent, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let patterns = patterns_of(input.read(cx).value().as_ref());
                if patterns != page.config.indexing.exclude.masks {
                    page.write("indexing.exclude", "masks", toml_array(&patterns), cx);
                }
            }
        },
    ));
    subscriptions.push(cx.subscribe_in(
        &pattern,
        window,
        |page, input, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                add_filter(page, input.clone(), window, cx);
            }
        },
    ));
    subscriptions.push(cx.subscribe_in(
        &priority_ext,
        window,
        |page, input, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                add_priority_extension(page, input.clone(), window, cx);
            }
        },
    ));
    page.search_section = Section {
        tab: page.search_section.tab,
        pattern: Some(pattern),
        include_only: Some(include_only),
        masks: Some(masks),
        priority_ext: Some(priority_ext),
        custom: page.search_section.custom,
        _subscriptions: subscriptions,
    };
}

/// The rows of the section's open tab.
pub(crate) fn groups(page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
    page.search_section
        .groups_of(page.search_section.tab, page, cx)
}

impl Section {
    /// The rows of `tab`, open or not (the page's own search reads them all).
    pub(crate) fn groups_of(
        &self,
        tab: Tab,
        page: &SettingsPage,
        cx: &mut Context<SettingsPage>,
    ) -> Vec<Group> {
        match tab {
            Tab::Window => self.window(page, cx),
            Tab::Filters => self.filters(page, cx),
            Tab::Volumes => self.volumes(page, cx),
            Tab::Exclude => self.exclude(page, cx),
            Tab::Advanced => self.advanced(page, cx),
        }
    }

    /// The tab strip drawn above the section's rows.
    pub(crate) fn tabs(&self, cx: &mut Context<SettingsPage>) -> Div {
        div()
            .flex()
            .gap_1()
            .pb(px(2.0))
            .children(Tab::ALL.map(|tab| {
                let active = self.tab == tab;
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "search-tab-{tab:?}"
                    ))))
                    .h(px(32.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .text_sm()
                    .map(|this| {
                        if active {
                            this.bg(rgb(theme::accent_subtle()))
                                .text_color(rgb(theme::accent()))
                        } else {
                            this.text_color(rgb(theme::fg_secondary())).hover(|style| {
                                style
                                    .bg(rgb(theme::bg_hover()))
                                    .text_color(rgb(theme::fg()))
                            })
                        }
                    })
                    .on_click(cx.listener(move |page, _event, _window, cx| {
                        page.search_section.tab = tab;
                        cx.notify();
                    }))
                    .child(Icon::new(Icon::empty()).path(tab.icon()).size_4())
                    .child(tab.label())
            }))
    }

    // -----------------------------------------------------------------
    // A janela de busca

    /// How the search window is called and what it lists.
    fn window(&self, page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
        let search = &page.config.search;
        let suffixes = priority_suffix_control(page, self.priority_ext.clone(), cx);
        let window = vec![
            Row::hint(
                t!("Chamar com dois Ctrl"),
                t!("Pressione Ctrl duas vezes, rápido, em qualquer programa. Em jogos e apresentações em tela cheia, não responde."),
                page.switch(
                    "search-double-ctrl",
                    search.double_ctrl,
                    ("search", "double_ctrl"),
                    cx,
                ),
            )
            .reset(("search", "double_ctrl"), search.double_ctrl, "true"),
            Row::hint(
                t!("Intervalo entre os dois Ctrl"),
                t!("A pausa mais longa entre uma pressão e a outra."),
                page.config_choice(
                    "search-double-ctrl-interval",
                    &[
                        ("200 ms", search.double_ctrl_interval == 200, "200"),
                        ("300 ms", search.double_ctrl_interval == 300, "300"),
                        ("400 ms", search.double_ctrl_interval == 400, "400"),
                    ],
                    ("search", "double_ctrl_interval"),
                    cx,
                ),
            )
            .reset(
                ("search", "double_ctrl_interval"),
                search.double_ctrl_interval == 300,
                "300",
            ),
            Row::hint(
                t!("Mostrar aplicativos nos resultados"),
                t!("Os programas do menu Iniciar aparecem logo depois do melhor resultado."),
                page.switch("search-show-apps", search.show_apps, ("search", "show_apps"), cx),
            )
            .reset(("search", "show_apps"), search.show_apps, "true"),
            Row::hint(
                t!("Lembrar dos lugares frequentes"),
                t!("As pastas em que você mais entra vêm primeiro nos resultados. Fica só neste computador."),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(page.switch(
                        "search-remember-visits",
                        search.remember_visits,
                        ("search", "remember_visits"),
                        cx,
                    ))
                    .child(
                        button("search-clear-visits", t!("Limpar histórico"), false).on_click(
                            cx.listener(|page, _event, _window, cx| {
                                page.pick(Pick::ClearSearchVisits, cx)
                            }),
                        ),
                    ),
            )
            .reset(
                ("search", "remember_visits"),
                search.remember_visits,
                "true",
            ),
            Row::hint(
                t!("Histórico de buscas"),
                t!("Guarda as buscas recentes neste computador; o triângulo ao lado do campo abre a lista."),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(page.switch(
                        "search-history",
                        search.history,
                        ("search", "history"),
                        cx,
                    ))
                    .child(
                        button(
                            "search-clear-history",
                            t!("Limpar histórico de buscas"),
                            false,
                        )
                        .on_click(cx.listener(|page, _event, _window, cx| {
                            crate::search_window::clear_history(cx);
                            page.status = Some((
                                t!("Histórico de buscas apagado.").to_string(),
                                false,
                            ));
                            cx.notify();
                        })),
                    ),
            )
            .reset(("search", "history"), search.history, "true"),
            Row::hint(
                t!("Barra de filtros"),
                t!("A lista de filtros ao lado dos resultados. O funil ao lado do campo de busca traz a lista de volta quando ela está escondida."),
                page.switch(
                    "search-filters-bar",
                    search.filters_bar,
                    ("search", "filters_bar"),
                    cx,
                ),
            )
            .reset(("search", "filters_bar"), search.filters_bar, "true"),
            Row::hint(
                t!("Atalho da barra de filtros"),
                t!("Na janela de busca, Ctrl+B mostra ou esconde a barra de filtros. No explorador, Ctrl+B continua sendo a barra lateral."),
                key_cap("Ctrl+B"),
            ),
            Row::new(
                t!("Manter na frente"),
                None,
                page.switch("search-topmost", search.topmost, ("search", "topmost"), cx),
            )
            .reset(("search", "topmost"), search.topmost, "true"),
        ];
        let default_exts = ["exe", "max", "txt"];
        let at_default = search
            .priority_extensions
            .iter()
            .map(String::as_str)
            .eq(default_exts);
        let priority = Group::titled(
            t!("No topo"),
            vec![
                Row::hint(
                    t!("Aplicativos primeiro"),
                    t!("Programas do menu Iniciar vêm antes de tudo."),
                    page.switch(
                        "search-apps-first",
                        search.apps_first,
                        ("search", "apps_first"),
                        cx,
                    ),
                )
                .reset(("search", "apps_first"), !search.apps_first, "false"),
                Row::hint(
                    t!("Nomes em chinês"),
                    t!("Arquivos e pastas cujo nome tem caracteres chineses."),
                    page.switch(
                        "search-priority-chinese",
                        search.priority_chinese,
                        ("search", "priority_chinese"),
                        cx,
                    ),
                )
                .reset(
                    ("search", "priority_chinese"),
                    search.priority_chinese,
                    "true",
                ),
                Row::hint(
                    t!("Sufixos"),
                    t!("Arquivos com estes sufixos vêm primeiro. Enter adiciona; o × tira."),
                    suffixes,
                )
                .reset(
                    ("search", "priority_extensions"),
                    at_default,
                    "[\"exe\", \"max\", \"txt\"]",
                )
                .wide(),
            ],
        );
        let other = Group::titled(
            t!("Outras buscas"),
            vec![
                Row::hint(
                    t!("Filtrar a pasta"),
                    t!(
                        "Comece a digitar na lista: só os nomes da pasta aberta que combinam ficam."
                    ),
                    key_cap(t!("Qualquer letra")),
                ),
                Row::hint(
                    t!("Buscar nas subpastas"),
                    t!("Procura a partir da pasta aberta, lendo o disco na hora."),
                    key_cap_owned(
                        shortcuts::display(Action::SearchSubfolders)
                            .unwrap_or_else(|| t!("Nenhum").to_string()),
                    ),
                ),
            ],
        );
        vec![
            Group::new(vec![
                Row::hint(
                    t!("Buscar em todo o computador"),
                    t!(
                        "Clique na lupa da barra de baixo ou aperte Ctrl+Shift+F em qualquer programa e digite qualquer parte do nome. Vários termos filtram juntos, * e ? funcionam, um termo com \\ procura no caminho e regex:expressão usa uma expressão regular."
                    ),
                    div(),
                ),
                Row::hint(
                    t!("Filtros da busca"),
                    t!(
                        "Digite @ no campo de busca para escolher um filtro: ele aparece como um botão colorido, o × ao passar o mouse o tira e Backspace num campo vazio tira o último. Os filtros da aba Filtros podem ser mudados, criados e apagados."
                    ),
                    div(),
                ),
                Row::hint(
                    t!("O índice"),
                    t!(
                        "As unidades, as pastas e os nomes que a busca deixa de fora ficam nas abas Unidades, Exclusões e Avançado."
                    ),
                    div(),
                ),
            ]),
            Group::titled(t!("A janela de busca"), window),
            priority,
            other,
        ]
    }

    // -----------------------------------------------------------------
    // Filtros

    /// The filters the search box takes: one row each, saying what it searches
    /// with, and opening it for writing.
    fn filters(&self, _page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
        let filters = search_filters::all(cx);
        let mut rows = vec![Row::new(
            t!("Filtros"),
            None,
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(button("search-filter-new", t!("Novo…"), false).on_click(
                    cx.listener(|page, _event, window, cx| page.edit_filter(None, window, cx)),
                ))
                .child(
                    button("search-filter-organize", t!("Organizar…"), false).on_click(
                        cx.listener(|page, _event, window, cx| page.organize_filters(window, cx)),
                    ),
                ),
        )];
        if filters.is_empty() {
            rows.push(Row::new(t!("Nenhum filtro na lista."), None, div()));
        }
        for (position, filter) in filters.into_iter().enumerate() {
            rows.push(Row::hint(
                SharedString::from(filter.name.clone()),
                SharedString::from(described(&filter)),
                button(
                    ElementId::Name(SharedString::from(format!("search-filter-edit-{position}"))),
                    t!("Editar…"),
                    false,
                )
                .on_click(cx.listener(move |page, _event, window, cx| {
                    page.edit_filter(Some(position), window, cx)
                })),
            ));
        }
        vec![
            Group::new(vec![Row::hint(
                t!("Como se usa um filtro"),
                t!(
                    "Um filtro estreita a busca ao que ele aceita. Na janela de busca, @ no campo lista os filtros; na barra ao lado dos resultados, um clique liga e desliga um filtro e o botão direito oferece editar, copiar e apagar."
                ),
                div(),
            )]),
            Group::titled(t!("Filtros"), rows),
        ]
    }

    // -----------------------------------------------------------------
    // Unidades

    fn volumes(&self, page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
        let indexing = &page.config.indexing;
        let drives = everything::volumes(cx);
        let all: Vec<String> = drives
            .iter()
            .map(|volume| normal_volume(&volume.root))
            .collect();
        let selected = |root: &str| {
            indexing.volumes.is_empty()
                || indexing
                    .volumes
                    .iter()
                    .any(|chosen| normal_volume(chosen) == root)
        };
        let mut rows = vec![Row::hint(
            t!("Unidades fixas"),
            t!("A busca em todo o computador lê os nomes destas unidades. Uma unidade desmarcada sai dos resultados; o índice dela continua no disco."),
            div()
                .max_w(px(280.0))
                .text_xs()
                .text_right()
                .text_color(rgb(theme::fg_secondary()))
                .child(self.index_line(cx)),
        )
        .wide()];
        if drives.is_empty() {
            rows.push(Row::new(
                t!("Nenhuma unidade fixa encontrada."),
                None,
                div(),
            ));
        }
        for volume in &drives {
            let root = volume.root.clone();
            let id = normal_volume(&root);
            let on = selected(&id);
            let mut chosen: Vec<String> = if indexing.volumes.is_empty() {
                all.clone()
            } else {
                indexing
                    .volumes
                    .iter()
                    .map(|volume| normal_volume(volume))
                    .collect()
            };
            if on {
                chosen.retain(|entry| entry != &id);
                // Empty means "every drive": leaving the list empty would
                // turn the last unchecked drive back on.
                if chosen.is_empty() {
                    chosen.extend(all.iter().cloned());
                }
            } else if !chosen.iter().any(|entry| entry == &id) {
                chosen.push(id.clone());
            }
            let value = if chosen.len() == all.len() {
                "[]".to_string()
            } else {
                toml_array(&chosen)
            };
            let entries = match volume.entries {
                Some(entries) => tf!("{n} nomes neste índice", n = entries),
                None => t!("Índice do serviço de indexação").to_string(),
            };
            rows.push(Row::hint(
                SharedString::from(root),
                entries,
                page.switch_pick(
                    ElementId::Name(SharedString::from(format!("index-volume-{id}"))),
                    on,
                    Pick::Config("indexing", "volumes", SharedString::from(value)),
                    cx,
                ),
            ));
        }
        vec![Group::titled(t!("Unidades"), rows)]
    }

    /// What the index holds right now, as the volumes and advanced tabs show it.
    fn index_line(&self, cx: &mut Context<SettingsPage>) -> String {
        let status = everything::status(cx);
        if status.source == Source::Everything {
            return everything::external_text(status.external.as_ref());
        }
        if status.service {
            return match status.service_index_status.as_ref() {
                // Initial build: show how many names the service has read so
                // far; a zero count is still a plain "being read".
                Some(Ok(index)) if !index.ready && index.entries > 0 => {
                    tf!("{n} nomes, reconstruindo", n = index.entries)
                }
                Some(Ok(index)) if !index.ready => t!("O índice está sendo lido…").to_string(),
                Some(Ok(index)) if index.refreshing => {
                    tf!("{n} nomes, reconstruindo", n = index.entries)
                }
                Some(Ok(index)) => tf!("{n} nomes no índice", n = index.entries),
                None => t!("O índice está sendo lido…").to_string(),
                Some(Err(error)) => format!("{} {error}", t!("Sem resposta do índice:")),
            };
        }
        match (status.building, status.entries) {
            (Some(found), _) => tf!("Indexando… {n} itens até agora", n = found),
            (None, Some(entries)) => match status.built.and_then(|built| built.elapsed().ok()) {
                Some(age) => tf!("{n} itens, atualizado {ago}", n = entries, ago = ago(age)),
                None => tf!("{n} itens", n = entries),
            },
            (None, None) => t!("O índice é criado na primeira busca.").to_string(),
        }
    }

    // -----------------------------------------------------------------
    // Exclusões

    fn exclude(&self, page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
        let exclude = &page.config.indexing.exclude;
        let attributes = vec![
            Row::hint(
                t!("Arquivos e pastas ocultos"),
                t!("Deixa de fora o que o Windows marca como oculto, com tudo o que houver dentro das pastas ocultas."),
                page.switch(
                    "index-exclude-hidden",
                    exclude.hidden,
                    ("indexing.exclude", "hidden"),
                    cx,
                ),
            )
            .reset(("indexing.exclude", "hidden"), !exclude.hidden, "false"),
            Row::hint(
                t!("Arquivos e pastas de sistema"),
                t!("Deixa de fora o que o Windows marca como sistema, como as pastas e os arquivos protegidos."),
                page.switch(
                    "index-exclude-system",
                    exclude.system,
                    ("indexing.exclude", "system"),
                    cx,
                ),
            )
            .reset(("indexing.exclude", "system"), !exclude.system, "false"),
            Row::hint(
                t!("Ativar lista de exclusão"),
                t!("Liga as pastas, os filtros e as máscaras abaixo. Os arquivos ocultos e de sistema têm o seu próprio interruptor."),
                page.switch(
                    "index-exclude-enabled",
                    exclude.enabled,
                    ("indexing.exclude", "enabled"),
                    cx,
                ),
            )
            .reset(("indexing.exclude", "enabled"), exclude.enabled, "true"),
        ];

        let kinds = [
            (SystemFolderSet::Windows, t!("Pastas do Windows")),
            (SystemFolderSet::Temp, t!("Arquivos temporários e cache")),
            (SystemFolderSet::OldWindows, t!("Windows antigo")),
            (
                SystemFolderSet::Development,
                t!("Dependências de desenvolvimento"),
            ),
            (
                SystemFolderSet::Restore,
                t!("Lixeira e Restauração do Sistema"),
            ),
            (
                SystemFolderSet::ComponentStore,
                t!("Loja de componentes do sistema"),
            ),
        ];
        let mut choices: Vec<(&'static str, bool, Pick)> = kinds
            .into_iter()
            .map(|(kind, label)| {
                let chosen = exclude.system_sets.contains(&kind);
                let value = with_toggled(&exclude.system_sets, kind);
                (
                    label,
                    chosen,
                    Pick::Config("indexing.exclude", "system_sets", SharedString::from(value)),
                )
            })
            .collect();
        // The folders and filters of the user's own choice, folded away while there are none.
        let custom_count = exclude.paths.len() + exclude.globs.len();
        choices.push((
            t!("Personalizadas ▾"),
            custom_count > 0,
            Pick::SearchCustomFolders,
        ));
        let unfolded = self.custom.unwrap_or(custom_count > 0);
        let mut folders = vec![
            Row::hint(
                t!("Pastas do sistema"),
                t!("O Windows, os arquivos temporários, o Windows antigo e outras pastas do sistema ficam fora da busca em todo o computador."),
                page.switch(
                    "index-exclude-system-folders",
                    exclude.system_folders,
                    ("indexing.exclude", "system_folders"),
                    cx,
                ),
            )
            .reset(
                ("indexing.exclude", "system_folders"),
                !exclude.system_folders,
                "false",
            ),
            Row::hint(
                t!("Quais pastas"),
                t!("Só as marcadas. Personalizadas abre a lista das pastas e dos filtros de sua escolha, que tem o seu próprio interruptor acima."),
                page.chips("index-system-sets", &choices, true, cx),
            )
            .wide(),
        ];

        let mut list = Vec::new();
        if unfolded {
            if custom_count == 0 {
                list.push(Row::new(
                    t!("Nenhuma pasta ou filtro na lista."),
                    None,
                    div(),
                ));
            }
            for (ix, path) in exclude.paths.iter().enumerate() {
                let mut remaining = exclude.paths.clone();
                if ix < remaining.len() {
                    remaining.remove(ix);
                }
                list.push(Row::new(
                    SharedString::from(path.clone()),
                    None,
                    remove_button(
                        ElementId::Name(SharedString::from(format!("index-path-remove-{ix}"))),
                        "paths",
                        toml_array(&remaining),
                        cx,
                    ),
                ));
            }
            for (ix, pattern) in exclude.globs.iter().enumerate() {
                let mut remaining = exclude.globs.clone();
                if ix < remaining.len() {
                    remaining.remove(ix);
                }
                list.push(Row::new(
                    SharedString::from(pattern.clone()),
                    None,
                    remove_button(
                        ElementId::Name(SharedString::from(format!("index-glob-remove-{ix}"))),
                        "globs",
                        toml_array(&remaining),
                        cx,
                    ),
                ));
            }
            list.push(Row::new(
                t!("Adicionar pasta…"),
                None,
                button("index-add-folder", t!("Adicionar pasta…"), false)
                    .on_click(cx.listener(|page, _event, window, cx| add_folder(page, window, cx))),
            ));
            list.push({
                let mut control = div().flex().items_center().gap_2();
                if let Some(input) = self.pattern.clone() {
                    control = control
                        .child(div().w(px(260.0)).child(Input::new(&input)))
                        .child(
                            button("index-add-filter", t!("Adicionar filtro…"), false).on_click(
                                cx.listener(|page, _event, window, cx| {
                                    if let Some(input) = page.search_section.pattern.clone() {
                                        add_filter(page, input, window, cx);
                                    }
                                }),
                            ),
                        );
                }
                Row::hint(
                    t!("Adicionar filtro…"),
                    t!("Um nome de arquivo ou de pasta; a pasta sai com tudo o que há dentro. Vários separados por ponto e vírgula, como .git; .svn; temp; *.tmp."),
                    control,
                )
                .wide()
            });
        }
        folders.extend(list);

        let masks = Group::titled(
            t!("Máscaras de arquivo"),
            vec![
                Row::hint(
                    t!("Incluir somente estes arquivos"),
                    t!("Separe com ponto e vírgula, como *.docx; *.pdf. Vazio inclui todos os arquivos. Aperte Enter para salvar."),
                    mask_input(self.include_only.clone(), t!("*.pdf; *.docx")),
                )
                .wide(),
                Row::hint(
                    t!("Excluir estes arquivos"),
                    t!("Separe com ponto e vírgula, como *.tmp; *~. Aperte Enter para salvar."),
                    mask_input(self.masks.clone(), t!("*.tmp; *~")),
                )
                .wide(),
            ],
        );

        vec![
            Group::new(attributes),
            Group::titled(t!("Pastas e filtros"), folders),
            masks,
        ]
    }

    // -----------------------------------------------------------------
    // Avançado

    fn advanced(&self, page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
        let status = everything::status(cx);
        let source = status.source;
        let picked = page.config.indexing.source;
        // The app's request is in flight, or the service reports it is still
        // building its first index or rebuilding one; either way another
        // click would be coalesced away.
        let service_rebuilding = status.service_refreshing
            || matches!(
                status.service_index_status.as_ref(),
                Some(Ok(index)) if index.refreshing || !index.ready
            );
        let refresh_feedback = if status.service_refreshing {
            Some(t!("Pedindo para reconstruir o índice…").to_string())
        } else {
            status
                .service_refresh_result
                .as_ref()
                .map(|result| match result {
                    Ok(()) => t!("O serviço de indexação aceitou o pedido.").to_string(),
                    Err(error) => format!(
                        "{} {error}",
                        t!("Não foi possível pedir a reconstrução do índice:")
                    ),
                })
        };
        let building = status.building.is_some();
        let own_index = source != Source::Everything;
        let mut rows = vec![
            Row::hint(
                t!("Estado do índice"),
                t!(
                    "O que a busca em todo o computador tem agora. Mudar as listas acima não refaz o índice: os resultados são filtrados na hora."
                ),
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_2()
                    .child(
                        div()
                            .max_w(px(280.0))
                            .text_xs()
                            .text_right()
                            .text_color(rgb(theme::fg_secondary()))
                            .child(self.index_line(cx)),
                    )
                    .when_some(refresh_feedback, |this, feedback| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::fg_secondary()))
                                .child(feedback),
                        )
                    })
                    .when(own_index && !building, |this| {
                        this.child(
                            button(
                                "everything-rebuild",
                                if status.service_refreshing {
                                    t!("Pedindo para reconstruir o índice…")
                                } else {
                                    t!("Reindexar agora")
                                },
                                service_rebuilding,
                            )
                            .on_click(cx.listener(
                                |_page, _event, _window, cx| {
                                    crate::explorer::everything::rebuild(cx)
                                },
                            )),
                        )
                    }),
            ),
            Row::hint(
                t!("Índice do computador"),
                t!(
                    "De onde vêm os nomes da busca em todo o computador. Com o Everything aberto, o índice dele serve e nada é criado aqui; o automático decide isso na primeira busca."
                ),
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_2()
                    .child(page.config_choice(
                        "index-source",
                        &[
                            (t!("Automático"), picked == IndexSource::Auto, "\"auto\""),
                            (
                                t!("Neste programa"),
                                picked == IndexSource::PrimeFiles,
                                "\"prime-files\"",
                            ),
                            (
                                "Everything",
                                picked == IndexSource::Everything,
                                "\"everything\"",
                            ),
                        ],
                        ("indexing", "source"),
                        cx,
                    ))
                    .when(
                        picked == IndexSource::Auto && source == Source::Own,
                        |this| {
                            this.child(
                                div()
                                    .max_w(px(280.0))
                                    .text_xs()
                                    .text_right()
                                    .text_color(rgb(theme::fg_secondary()))
                                    .child(everything::auto_note(status.external.as_ref())),
                            )
                        },
                    ),
            ),
        ];
        if own_index {
            use crate::explorer::everything::mft;
            let mft_state = mft::state();
            let (mft_busy, mft_error) = cx
                .try_global::<crate::explorer::everything::Everything>()
                .map_or((false, None), |state| {
                    (state.mft_busy, state.mft_error.clone())
                });
            let mft_text = match (mft_busy, mft_error, mft_state) {
                (true, _, _) => t!("Aguardando a permissão do Windows…").to_string(),
                (false, Some(error), _) => tf!("Não deu certo: {error}", error = error),
                (false, None, mft::State::On) => t!("Ligada").to_string(),
                (false, None, mft::State::Stopped) => {
                    t!("O serviço está instalado mas parado.").to_string()
                }
                (false, None, mft::State::Off) => t!("Desligada").to_string(),
            };
            let mft_on = mft_state == mft::State::On;
            rows.push(Row::hint(
                t!("Indexação instantânea"),
                t!("Lê a tabela dos discos NTFS como o Everything: o índice do computador fica pronto em segundos, também depois de reiniciar. Instala um serviço do Windows, com permissão de administrador uma vez."),
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_2()
                    .child(
                        div()
                            .max_w(px(280.0))
                            .text_xs()
                            .text_right()
                            .text_color(rgb(theme::fg_secondary()))
                            .child(mft_text),
                    )
                    .when(!mft_busy, |this| {
                        this.child(
                            button(
                                "everything-mft",
                                if mft_on { t!("Desativar") } else { t!("Ativar") },
                                false,
                            )
                            .on_click(cx.listener(move |_page, _event, _window, cx| {
                                mft::set(!mft_on, cx)
                            })),
                        )
                    }),
            ));
        }
        vec![
            Group::titled(t!("Índice"), rows),
            Group::new(vec![Row::hint(
                t!("Como o índice é feito"),
                t!(
                    "Os nomes das unidades ficam guardados neste computador. Com o programa aberto, o que é criado ou renomeado entra na hora; com o serviço, ele guarda os nomes e os relê a cada 30 minutos, e sem o serviço o índice deste processo é refeito quando passa de 6 horas. Nada sai do computador."
                ),
                div(),
            )]),
        ]
    }
}

/// What a filter searches with, and what else was set for it: its macro and
/// its keys.
fn described(filter: &nohrs_core::config::SearchFilter) -> String {
    let mut parts = vec![if filter.search.trim().is_empty() {
        t!("Não estreita nada").to_string()
    } else {
        filter.search.clone()
    }];
    if let Some(macro_name) = &filter.macro_name {
        parts.push(format!("({macro_name})"));
    }
    if let Some(chord) = Chord::parse(&filter.key) {
        parts.push(chord.display());
    }
    parts.join(" · ")
}

/// The kinds of system folders with `kind` switched the other way, as
/// `[indexing.exclude] system_sets` is written.
fn with_toggled(kinds: &[SystemFolderSet], kind: SystemFolderSet) -> String {
    let mut kinds = kinds.to_vec();
    if kinds.contains(&kind) {
        kinds.retain(|kept| *kept != kind);
    } else {
        kinds.push(kind);
    }
    toml_array(
        &kinds
            .iter()
            .map(|kind| kind.as_str().to_string())
            .collect::<Vec<_>>(),
    )
}

/// The masks field under its description.
fn mask_input(input: Option<Entity<InputState>>, placeholder: &'static str) -> AnyElement {
    match input {
        Some(input) => div()
            .w_full()
            .child(Input::new(&input).small())
            .into_any_element(),
        None => div()
            .text_xs()
            .text_color(rgb(theme::fg_secondary()))
            .child(placeholder)
            .into_any_element(),
    }
}

/// "C:", "c:\" and "C:/" are the same drive.
fn normal_volume(root: &str) -> String {
    root.trim().trim_end_matches(['\\', '/']).to_uppercase()
}

/// The masks of a `;`-separated field, in the order typed, without blanks.
fn patterns_of(text: &str) -> Vec<String> {
    text.split([';', ','])
        .map(str::trim)
        .filter(|mask| !mask.is_empty())
        .map(str::to_string)
        .collect()
}

/// A TOML inline array for `[indexing]` / `[indexing.exclude]` writes.
fn toml_array(entries: &[String]) -> String {
    let values = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap_or_else(|_| "\"\"".to_string()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{values}]")
}

/// A small "Remover" button that writes `value` to `[indexing.exclude] key`.
fn remove_button(
    id: ElementId,
    key: &'static str,
    value: String,
    cx: &mut Context<SettingsPage>,
) -> AnyElement {
    button(id, t!("Remover"), true)
        .on_click(cx.listener(move |page, _event, _window, cx| {
            page.write("indexing.exclude", key, value.clone(), cx);
        }))
        .into_any_element()
}

/// Asks for a folder and appends it to `[indexing.exclude] paths`.
fn add_folder(_page: &mut SettingsPage, window: &mut Window, cx: &mut Context<SettingsPage>) {
    let prompt = crate::quick_launch::path_prompt_for(
        cx,
        crate::quick_launch::PathWant::Folders,
        false,
        t!("Escolher uma pasta"),
    );
    let receiver = cx.prompt_for_paths(prompt);
    cx.spawn_in(window, async move |this, cx| {
        let Ok(Ok(Some(picked))) = receiver.await else {
            return;
        };
        let Some(path) = picked.first() else {
            return;
        };
        let entry = path.to_string_lossy().to_string();
        this.update_in(cx, |page, _window, cx| {
            let mut paths = page.config.indexing.exclude.paths.clone();
            if paths
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&entry))
            {
                return;
            }
            paths.push(entry);
            page.write("indexing.exclude", "paths", toml_array(&paths), cx);
        })
        .log_err();
    })
    .detach();
}

/// Adds the pattern typed into "Adicionar filtro…" to `[indexing.exclude] globs`.
fn add_filter(
    page: &mut SettingsPage,
    input: Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) {
    let typed = patterns_of(input.read(cx).value().as_ref());
    if typed.is_empty() {
        return;
    }
    let mut globs = page.config.indexing.exclude.globs.clone();
    let mut added = false;
    for pattern in typed {
        if !globs
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&pattern))
        {
            globs.push(pattern);
            added = true;
        }
    }
    if added {
        page.write("indexing.exclude", "globs", toml_array(&globs), cx);
    }
    input.update(cx, |state, cx| state.set_value("", window, cx));
}

/// The suffixes that put files first: one removable chip each, then the field
/// that adds another.
fn priority_suffix_control(
    page: &SettingsPage,
    input: Option<Entity<InputState>>,
    cx: &mut Context<SettingsPage>,
) -> AnyElement {
    let extensions = &page.config.search.priority_extensions;
    let mut chips = div().flex().flex_wrap().items_center().gap_1();
    for (index, extension) in extensions.iter().enumerate() {
        let mut remaining = extensions.clone();
        if index < remaining.len() {
            remaining.remove(index);
        }
        let value = toml_array(&remaining);
        chips = chips.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "search-priority-ext-{index}"
                ))))
                .h(px(26.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(5.0))
                .bg(rgb(theme::accent_subtle()))
                .text_sm()
                .child(extension.clone())
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "search-priority-ext-remove-{index}"
                        ))))
                        .size(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(theme::bg_hover())))
                        .on_click(cx.listener(move |page, _event, _window, cx| {
                            page.write("search", "priority_extensions", value.clone(), cx);
                        }))
                        .child("×"),
                ),
        );
    }
    let mut add = div().flex().items_center().gap_2();
    if let Some(input) = input {
        add = add
            .child(div().w(px(190.0)).child(Input::new(&input).small()))
            .child(
                button("search-priority-ext-add", t!("Adicionar"), false).on_click(cx.listener(
                    |page, _event, window, cx| {
                        if let Some(input) = page.search_section.priority_ext.clone() {
                            add_priority_extension(page, input, window, cx);
                        }
                    },
                )),
            );
    }
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(chips)
        .child(add)
        .into_any_element()
}

/// Adds the suffixes typed into "Adicionar sufixo…" to
/// `[search] priority_extensions`.
fn add_priority_extension(
    page: &mut SettingsPage,
    input: Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) {
    let typed = input.read(cx).value().to_string();
    let mut extensions = page.config.search.priority_extensions.clone();
    let mut added = false;
    for raw in typed.split([';', ',', ' ', '\n', '\t']) {
        let extension = raw
            .trim()
            .trim_start_matches('*')
            .trim_start_matches('.')
            .to_lowercase();
        if extension.is_empty() || extension.chars().any(char::is_whitespace) {
            continue;
        }
        if !extensions
            .iter()
            .any(|known| known.eq_ignore_ascii_case(&extension))
        {
            extensions.push(extension);
            added = true;
        }
    }
    if added {
        page.write("search", "priority_extensions", toml_array(&extensions), cx);
    }
    input.update(cx, |state, cx| state.set_value("", window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_names_compare_without_case_or_trailing_slash() {
        assert_eq!(normal_volume("c:"), "C:");
        assert_eq!(normal_volume("C:\\"), "C:");
        assert_eq!(normal_volume(" d:/ "), "D:");
    }

    #[test]
    fn masks_split_on_semicolons_and_commas_without_blanks() {
        assert_eq!(
            patterns_of(" *.pdf ; *.docx ,, "),
            vec!["*.pdf".to_string(), "*.docx".to_string()]
        );
        assert!(patterns_of("   ").is_empty());
    }

    #[test]
    fn arrays_are_written_as_toml_inline_arrays() {
        assert_eq!(toml_array(&[]), "[]");
        assert_eq!(
            toml_array(&["a".to_string(), "b\"c".to_string()]),
            "[\"a\", \"b\\\"c\"]"
        );
    }

    #[test]
    fn a_kind_of_system_folder_is_switched_the_other_way() {
        let all = SystemFolderSet::ALL.to_vec();
        let without = with_toggled(&all, SystemFolderSet::Temp);
        assert!(!without.contains("temp"));
        assert!(without.contains("windows"));
        // Back in, at the end of the list.
        let kinds: Vec<SystemFolderSet> = vec![SystemFolderSet::Windows];
        assert_eq!(
            with_toggled(&kinds, SystemFolderSet::Temp),
            "[\"windows\", \"temp\"]"
        );
    }

    #[test]
    fn a_filter_is_described_by_its_search_its_macro_and_its_keys() {
        let mut filter = nohrs_core::config::SearchFilter {
            name: "视频".to_string(),
            search: "ext:mp4".to_string(),
            macro_name: Some("video".to_string()),
            ..nohrs_core::config::SearchFilter::default()
        };
        assert_eq!(described(&filter), "ext:mp4 · (video)");
        filter.key = "ctrl-alt-v".to_string();
        assert_eq!(described(&filter), "ext:mp4 · (video) · Ctrl+Alt+V");
        filter.search = String::new();
        assert!(described(&filter).ends_with("Ctrl+Alt+V"));
    }
}
