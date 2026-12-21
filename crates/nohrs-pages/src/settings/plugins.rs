//! The "Plugins" section of the settings page (design document §12).
//!
//! The visible entry point to plugins. Content (WDX), viewer (WLX), file
//! system (WFX) and native WASM plugins each have a card: one row per entry in
//! `plugins.toml`, with buttons to enable and remove it, and to read its
//! fields through the plugin host. The fields are read in a bridge process or
//! a WASM host, on a background thread — never on the UI thread (design §3).
//!
//! Saving plugins forgets the explorer's cached roots and WASM hosts and
//! redraws its windows, so the sidebar offers the new set of roots. Importing
//! from Total Commander and installing a plugin package belong to later stages
//! and are only named here.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, ElementId, PathPromptOptions, SharedString, Stateful, WeakEntity,
    div, px, rgb,
};
use nohrs_core::config::paths;
use nohrs_core::telemetry::LogErr;
use nohrs_core::{t, tf};
use nohrs_plugin_host::{WasmFieldDef, WasmFieldKind};
use nohrs_plugins::config::{
    self as plugins_file, ContentPlugin, FsPlugin, PluginsFile, ViewerPlugin, WasmPlugin,
};
use nohrs_plugins::content::{FieldDef, FieldKind};
use nohrs_plugins::host::ContentHost;
use nohrs_plugins::pe::{self, Machine};
use nohrs_plugins::tc::{FsField, FsFieldKind, TcFsPlugin, TcOptions, Timeouts};
use nohrs_ui::theme::theme;

use super::{Group, Row, SettingsPage};

/// What one click on this section does.
#[derive(Clone)]
pub(super) enum Action {
    /// Pick a `.wdx64` from disk and add it to `plugins.toml`.
    Add,
    /// Pick a `.wlx64` from disk and add it as a viewer plugin (F3's Lister).
    AddViewer,
    /// Pick a `.wfx64` from disk and add it as a file system plugin (`\\\` roots).
    AddFs,
    /// Pick a `.wasm` component or a native plugin's `plugin.toml` and add it.
    AddWasm,
    /// Read the fields of the plugin with this id in a bridge process.
    Read(String),
    /// Read the content fields of the file system plugin with this id.
    ReadFs(String),
    /// Read the fields of the native WASM plugin with this id.
    ReadWasm(String),
    /// Switch the plugin with this id on or off, and write `plugins.toml`.
    Toggle { id: String, enabled: bool },
    /// Switch the viewer plugin with this id on or off.
    ToggleViewer { id: String, enabled: bool },
    /// Switch the file system plugin with this id on or off.
    ToggleFs { id: String, enabled: bool },
    /// Switch the native WASM plugin with this id on or off.
    ToggleWasm { id: String, enabled: bool },
    /// Take the plugin with this id out of `plugins.toml`.
    Remove(String),
    /// Take the viewer plugin with this id out of `plugins.toml`.
    RemoveViewer(String),
    /// Take the file system plugin with this id out of `plugins.toml`.
    RemoveFs(String),
    /// Take the native WASM plugin with this id out of `plugins.toml`.
    RemoveWasm(String),
    /// Show or hide one field of the plugin as a file-list column.
    Column { plugin: String, field: String },
}

/// What the section shows. `RefCell` because the page's group builders take
/// `&SettingsPage` while opening the section and picking files need to change
/// this state; both run on the one UI thread.
#[derive(Default)]
pub(crate) struct Section {
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    /// Whether `plugins.toml` has been read since the section was entered.
    loaded: bool,
    /// Whether a read is on its way; there is one at a time.
    loading: bool,
    config: PluginsFile,
    /// Why the file could not be read or written, while that is so.
    trouble: Option<String>,
    /// Ids whose fields are being read right now.
    reading: Vec<String>,
    /// What reading the fields of a plugin came to, by id.
    readings: HashMap<String, Result<Arc<[FieldDef]>, String>>,
    /// Ids whose file system fields are being read right now.
    fs_reading: Vec<String>,
    /// What reading a file system plugin's content fields came to, by id.
    fs_readings: HashMap<String, Result<Vec<FsField>, String>>,
    /// Ids whose native WASM fields are being read right now.
    wasm_reading: Vec<String>,
    /// What reading a native WASM plugin's fields came to, by id.
    wasm_readings: HashMap<String, Result<Vec<WasmFieldDef>, String>>,
}

/// Entering the section: forget what was read and read `plugins.toml` again,
/// off the UI thread.
pub(super) fn enter(page: &mut SettingsPage, cx: &mut Context<SettingsPage>) {
    *page.plugins.state.get_mut() = State::default();
    load(page, cx);
}

/// Reads `plugins.toml` in the background and shows it when it arrives. The
/// file is small, but synchronous file I/O does not belong on the UI thread.
fn load(page: &SettingsPage, cx: &mut Context<SettingsPage>) {
    {
        let mut state = page.plugins.state.borrow_mut();
        if state.loading {
            return;
        }
        state.loading = true;
    }
    cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
        let outcome = cx
            .background_spawn(async { plugins_file::load(&paths::plugins_file()) })
            .await;
        this.update(cx, |page, cx| {
            let (ids, fs_ids): (Vec<String>, Vec<String>) = {
                let mut state = page.plugins.state.borrow_mut();
                state.loading = false;
                state.loaded = true;
                match outcome {
                    Ok(file) => {
                        let ids = file
                            .content
                            .iter()
                            .map(|plugin| plugin.id.clone())
                            .collect();
                        let fs_ids = file.fs.iter().map(|plugin| plugin.id.clone()).collect();
                        state.config = file;
                        state.trouble = None;
                        (ids, fs_ids)
                    }
                    Err(error) => {
                        state.config = PluginsFile::default();
                        state.trouble = Some(error.to_string());
                        (Vec::new(), Vec::new())
                    }
                }
            };
            cx.notify();
            // The columns the settings page offers need the field names, so
            // every listed plugin is asked for them once, off the UI thread.
            for id in ids {
                page.plugin_read(id, false, cx);
            }
            // A disabled file system plugin is not opened just to decorate
            // its row; "Ver campos" can still read it on request.
            let enabled: Vec<String> = page
                .plugins
                .state
                .borrow()
                .config
                .fs
                .iter()
                .filter(|plugin| plugin.enabled)
                .map(|plugin| plugin.id.clone())
                .collect();
            for id in fs_ids {
                if enabled.contains(&id) {
                    page.fs_read(id, false, cx);
                }
            }
            // Native WASM plugins follow the same rule: an enabled one is
            // opened once so its row can offer its fields as columns; a
            // disabled one is only opened by "Ver campos".
            let wasm_enabled: Vec<String> = page
                .plugins
                .state
                .borrow()
                .config
                .wasm
                .iter()
                .filter(|plugin| plugin.enabled)
                .map(|plugin| plugin.id.clone())
                .collect();
            for id in wasm_enabled {
                page.wasm_read(id, false, cx);
            }
        })
        .log_err();
    })
    .detach();
}

/// The section's cards.
pub(super) fn groups(page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
    let state = page.plugins.state.borrow();
    // Only a search over every section can get here before the section was
    // entered; show the list once it has been read.
    if !state.loaded && !state.loading {
        drop(state);
        load(page, cx);
        cx.notify();
        return Vec::new();
    }

    let mut content_rows: Vec<Row> = Vec::new();
    let plugins = state.config.content.clone();
    if plugins.is_empty() {
        content_rows.push(
            Row::hint(
                t!("Nenhum plugin de conteúdo ainda."),
                t!("Use \"Adicionar plugin de conteúdo…\" para escolher um arquivo .wdx64. Ele é usado no lugar, sem cópia."),
                div(),
            )
            .wide(),
        );
    }
    for plugin in &plugins {
        let id = plugin.id.clone();
        let reading = state.reading.contains(&id);
        let status = if reading {
            t!("Lendo os campos…").to_string()
        } else if let Some(result) = state.readings.get(&id) {
            match result {
                Ok(fields) => fields_summary(fields),
                Err(error) => tf!("Não foi possível ler o plugin: {error}", error = error),
            }
        } else {
            String::new()
        };
        let hint = if status.is_empty() {
            plugin.path.display().to_string()
        } else {
            format!("{} · {status}", plugin.path.display())
        };
        let enabled = plugin.enabled;
        let mut buttons = div().flex().items_center().gap(px(8.0)).flex_wrap();
        buttons = buttons.child(url_button(
            format!("plugin-toggle-{id}"),
            if enabled {
                t!("Desativar")
            } else {
                t!("Ativar")
            },
            Action::Toggle {
                id: id.clone(),
                enabled: !enabled,
            },
            true,
            cx,
        ));
        buttons = buttons.child(url_button(
            format!("plugin-read-{id}"),
            if reading {
                t!("Lendo os campos…")
            } else {
                t!("Ver campos")
            },
            Action::Read(id.clone()),
            !reading,
            cx,
        ));
        buttons = buttons.child(url_button(
            format!("plugin-remove-{id}"),
            t!("Remover"),
            Action::Remove(id.clone()),
            !reading,
            cx,
        ));
        // The fields a plugin offers are also what its file-list columns can
        // show: each one is a chip that adds or takes away that column.
        let fields = state
            .readings
            .get(&id)
            .and_then(|result| result.as_ref().ok());
        let chips: Vec<AnyElement> = fields
            .map(|fields| {
                fields
                    .iter()
                    .filter(|field| {
                        field.kind != FieldKind::FullText
                            && !field.flags.search_page_only
                            && !field.name.trim().is_empty()
                    })
                    .enumerate()
                    .map(|(index, field)| {
                        let field_name = field.name.trim().to_string();
                        let selected =
                            column_selected(&page.config.ui.plugin_columns, &id, &field_name);
                        chip_button(
                            format!("plugin-column-{id}-{index}"),
                            field_name.clone(),
                            selected,
                            Action::Column {
                                plugin: id.clone(),
                                field: field_name,
                            },
                            !reading,
                            cx,
                        )
                        .into_any_element()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut control = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.0))
            .child(buttons);
        if !chips.is_empty() {
            control = control.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_wrap()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(theme::fg_secondary()))
                            .child(t!("Mostrar como colunas:")),
                    )
                    .children(chips),
            );
        }
        content_rows.push(Row::hint(plugin.id.clone(), hint, control.into_any_element()).wide());
    }
    content_rows.push(
        Row::hint(
            t!("Adicionar plugin de conteúdo…"),
            t!("Escolha um plugin de conteúdo de 64 bits (.wdx64 ou .wdx com cabeçalho PE x64)."),
            div().flex().items_center().gap(px(8.0)).child(url_button(
                "plugin-add".to_string(),
                t!("Adicionar plugin de conteúdo…"),
                Action::Add,
                true,
                cx,
            )),
        )
        .wide(),
    );
    let mut settings_hint = paths::plugins_file().display().to_string();
    if let Some(trouble) = &state.trouble {
        settings_hint.push_str(&format!(" · {trouble}"));
    }
    content_rows.push(Row::hint(
        t!("Arquivo de configuração"),
        settings_hint,
        div(),
    ));

    // Viewer plugins (WLX): what F3's Lister may hand the selected file to,
    // in the order they are listed here (that order is their priority).
    let mut viewer_rows: Vec<Row> = Vec::new();
    let viewers = state.config.viewer.clone();
    if viewers.is_empty() {
        viewer_rows.push(
            Row::hint(
                t!("Nenhum plugin de visualizador ainda."),
                t!("Use \"Adicionar plugin de visualizador…\" para escolher um arquivo .wlx64. Ele é usado no lugar, sem cópia."),
                div(),
            )
            .wide(),
        );
    }
    for plugin in &viewers {
        let id = plugin.id.clone();
        let enabled = plugin.enabled;
        let mut buttons = div().flex().items_center().gap(px(8.0)).flex_wrap();
        buttons = buttons.child(url_button(
            format!("viewer-toggle-{id}"),
            if enabled {
                t!("Desativar")
            } else {
                t!("Ativar")
            },
            Action::ToggleViewer {
                id: id.clone(),
                enabled: !enabled,
            },
            true,
            cx,
        ));
        buttons = buttons.child(url_button(
            format!("viewer-remove-{id}"),
            t!("Remover"),
            Action::RemoveViewer(id.clone()),
            true,
            cx,
        ));
        viewer_rows.push(
            Row::hint(
                plugin.id.clone(),
                plugin.path.display().to_string(),
                buttons.into_any_element(),
            )
            .wide(),
        );
    }
    viewer_rows.push(
        Row::hint(
            t!("Adicionar plugin de visualizador…"),
            t!("Escolha um plugin de visualizador de 64 bits (.wlx64 ou .wlx com cabeçalho PE x64)."),
            div().flex().items_center().gap(px(8.0)).child(url_button(
                "viewer-add".to_string(),
                t!("Adicionar plugin de visualizador…"),
                Action::AddViewer,
                true,
                cx,
            )),
        )
        .wide(),
    );

    // File system plugins (WFX): the roots the explorer offers under `\\\`,
    // in the order they are listed here. Saving a change to them forgets the
    // explorer's cached roots and redraws its windows (see `save_plugins`).
    let mut fs_rows: Vec<Row> = Vec::new();
    let fs_plugins = state.config.fs.clone();
    if fs_plugins.is_empty() {
        fs_rows.push(
            Row::hint(
                t!("Nenhum plugin de sistema de arquivos ainda."),
                t!("Use \"Adicionar plugin WFX…\" para escolher um arquivo .wfx64. Ele é usado no lugar, sem cópia."),
                div(),
            )
            .wide(),
        );
    }
    for plugin in &fs_plugins {
        let id = plugin.id.clone();
        let enabled = plugin.enabled;
        let reading = state.fs_reading.contains(&id);
        let status = if reading {
            t!("Lendo os campos…").to_string()
        } else if let Some(result) = state.fs_readings.get(&id) {
            match result {
                Ok(fields) if fs_column_fields(fields).next().is_some() => {
                    fs_fields_summary(fields)
                }
                Ok(_) => String::new(),
                Err(error) => tf!("Não foi possível ler o plugin: {error}", error = error),
            }
        } else {
            String::new()
        };
        let mut hint = fs_hint(plugin);
        if !status.is_empty() {
            hint.push_str(&format!(" · {status}"));
        }
        let mut buttons = div().flex().items_center().gap(px(8.0)).flex_wrap();
        buttons = buttons.child(url_button(
            format!("fs-toggle-{id}"),
            if enabled {
                t!("Desativar")
            } else {
                t!("Ativar")
            },
            Action::ToggleFs {
                id: id.clone(),
                enabled: !enabled,
            },
            true,
            cx,
        ));
        buttons = buttons.child(url_button(
            format!("fs-read-{id}"),
            if reading {
                t!("Lendo os campos…")
            } else {
                t!("Ver campos")
            },
            Action::ReadFs(id.clone()),
            !reading,
            cx,
        ));
        buttons = buttons.child(url_button(
            format!("fs-remove-{id}"),
            t!("Remover"),
            Action::RemoveFs(id.clone()),
            true,
            cx,
        ));
        // The fields a WFX plugin offers are the columns the explorer can
        // show for its files: each one is a chip that adds or takes away
        // that column, as for the content plugins.
        let fields = state
            .fs_readings
            .get(&id)
            .and_then(|result| result.as_ref().ok());
        let chips: Vec<AnyElement> = fields
            .map(|fields| {
                fs_column_fields(fields)
                    .enumerate()
                    .map(|(index, field)| {
                        let field_name = field.name.trim().to_string();
                        let selected =
                            column_selected(&page.config.ui.plugin_columns, &id, &field_name);
                        chip_button(
                            format!("fs-column-{id}-{index}"),
                            field_name.clone(),
                            selected,
                            Action::Column {
                                plugin: id.clone(),
                                field: field_name,
                            },
                            !reading,
                            cx,
                        )
                        .into_any_element()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut control = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.0))
            .child(buttons);
        if !chips.is_empty() {
            control = control.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_wrap()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(theme::fg_secondary()))
                            .child(t!("Mostrar como colunas:")),
                    )
                    .children(chips),
            );
        }
        fs_rows.push(Row::hint(plugin.id.clone(), hint, control.into_any_element()).wide());
    }
    fs_rows.push(
        Row::hint(
            t!("Adicionar plugin WFX…"),
            t!("Escolha um plugin de sistema de arquivos de 64 bits (.wfx64 ou .wfx com cabeçalho PE x64)."),
            div().flex().items_center().gap(px(8.0)).child(url_button(
                "fs-add".to_string(),
                t!("Adicionar plugin WFX…"),
                Action::AddFs,
                true,
                cx,
            )),
        )
        .wide(),
    );

    // Native WASM plugins (P4): components listed under `[[wasm]]`. Their
    // fields are read by the WASM host on a background thread; an enabled
    // plugin is opened once when the section loads, a disabled one only by
    // "Ver campos". Saving any change drops the cached hosts (see
    // `save_plugins`), so a rebuilt component is picked up.
    let mut wasm_rows: Vec<Row> = Vec::new();
    let wasm_plugins = state.config.wasm.clone();
    if wasm_plugins.is_empty() {
        wasm_rows.push(
            Row::hint(
                t!("Nenhum plugin WASM nativo ainda."),
                t!("Escolha um componente WASM (.wasm) ou plugin.toml de um plugin nativo."),
                div(),
            )
            .wide(),
        );
    }
    for plugin in &wasm_plugins {
        let id = plugin.id.clone();
        let enabled = plugin.enabled;
        let reading = state.wasm_reading.contains(&id);
        let status = if reading {
            t!("Lendo os campos…").to_string()
        } else if let Some(result) = state.wasm_readings.get(&id) {
            match result {
                Ok(fields) if wasm_column_fields(fields).next().is_some() => {
                    wasm_fields_summary(fields)
                }
                Ok(_) => String::new(),
                Err(error) => tf!("Não foi possível ler o plugin: {error}", error = error),
            }
        } else {
            String::new()
        };
        let hint = if status.is_empty() {
            plugin.path.display().to_string()
        } else {
            format!("{} · {status}", plugin.path.display())
        };
        let mut buttons = div().flex().items_center().gap(px(8.0)).flex_wrap();
        buttons = buttons.child(url_button(
            format!("wasm-toggle-{id}"),
            if enabled {
                t!("Desativar")
            } else {
                t!("Ativar")
            },
            Action::ToggleWasm {
                id: id.clone(),
                enabled: !enabled,
            },
            true,
            cx,
        ));
        buttons = buttons.child(url_button(
            format!("wasm-read-{id}"),
            if reading {
                t!("Lendo os campos…")
            } else {
                t!("Ver campos")
            },
            Action::ReadWasm(id.clone()),
            !reading,
            cx,
        ));
        buttons = buttons.child(url_button(
            format!("wasm-remove-{id}"),
            t!("Remover"),
            Action::RemoveWasm(id.clone()),
            true,
            cx,
        ));
        // The fields a WASM plugin offers are the columns the explorer can
        // show for its files: each one is a chip that adds or takes away that
        // column, as for the content and file system plugins.
        let fields = state
            .wasm_readings
            .get(&id)
            .and_then(|result| result.as_ref().ok());
        let chips: Vec<AnyElement> = fields
            .map(|fields| {
                wasm_column_fields(fields)
                    .enumerate()
                    .map(|(index, field)| {
                        let field_name = field.name.trim().to_string();
                        let selected =
                            column_selected(&page.config.ui.plugin_columns, &id, &field_name);
                        chip_button(
                            format!("wasm-column-{id}-{index}"),
                            field_name.clone(),
                            selected,
                            Action::Column {
                                plugin: id.clone(),
                                field: field_name,
                            },
                            !reading,
                            cx,
                        )
                        .into_any_element()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut control = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.0))
            .child(buttons);
        if !chips.is_empty() {
            control = control.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_wrap()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(theme::fg_secondary()))
                            .child(t!("Mostrar como colunas:")),
                    )
                    .children(chips),
            );
        }
        wasm_rows.push(Row::hint(plugin.id.clone(), hint, control.into_any_element()).wide());
    }
    wasm_rows.push(
        Row::hint(
            t!("Adicionar plugin WASM…"),
            t!("Escolha um componente WASM (.wasm) ou plugin.toml de um plugin nativo."),
            div().flex().items_center().gap(px(8.0)).child(url_button(
                "wasm-add".to_string(),
                t!("Adicionar plugin WASM…"),
                Action::AddWasm,
                true,
                cx,
            )),
        )
        .wide(),
    );
    drop(state);

    let soon = || {
        div()
            .text_xs()
            .text_color(rgb(theme::muted()))
            .child(t!("Em breve"))
    };
    vec![
        Group::titled(t!("Conteúdo (WDX)"), content_rows),
        Group::titled(t!("Visualizador (WLX)"), viewer_rows),
        Group::titled(t!("Sistema de arquivos (WFX)"), fs_rows),
        Group::titled(t!("Plugins nativos WASM"), wasm_rows),
        Group::new(vec![
            Row::hint(
                t!("Importar do Total Commander…"),
                t!("A importação do Total Commander e a instalação de pacotes de plugin chegam na etapa P1."),
                soon(),
            )
            .wide(),
        ]),
    ]
}

/// A button of this section: greyed and inert while `enabled` is false.
fn url_button(
    id: String,
    label: impl Into<SharedString>,
    action: Action,
    enabled: bool,
    cx: &mut Context<SettingsPage>,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(SharedString::from(id)))
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(6.0))
        .text_sm()
        .whitespace_nowrap()
        .border_1()
        .border_color(rgb(theme::border_hover()))
        .bg(rgb(theme::bg()))
        .text_color(rgb(theme::fg()))
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |page, _event, _window, cx| {
                    page.plugin_action(action.clone(), cx);
                }))
        })
        .when(!enabled, |this| this.opacity(0.45))
        .child(label.into())
}

/// A field chip of the column picker: highlighted while the field is one of
/// the listing's columns.
fn chip_button(
    id: String,
    label: impl Into<SharedString>,
    selected: bool,
    action: Action,
    enabled: bool,
    cx: &mut Context<SettingsPage>,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(SharedString::from(id)))
        .h(px(26.0))
        .px(px(10.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(6.0))
        .text_xs()
        .whitespace_nowrap()
        .border_1()
        .border_color(rgb(if selected {
            theme::accent()
        } else {
            theme::border_hover()
        }))
        .bg(rgb(if selected {
            theme::accent_subtle()
        } else {
            theme::bg()
        }))
        .text_color(rgb(if selected {
            theme::fg()
        } else {
            theme::fg_secondary()
        }))
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |page, _event, _window, cx| {
                    page.plugin_action(action.clone(), cx);
                }))
        })
        .when(!enabled, |this| this.opacity(0.45))
        .child(label.into())
}

impl SettingsPage {
    fn plugin_action(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Add => self.plugin_add(cx),
            Action::AddViewer => self.viewer_add(cx),
            Action::AddFs => self.fs_add(cx),
            Action::AddWasm => self.wasm_add(cx),
            Action::Read(id) => self.plugin_read(id, true, cx),
            Action::ReadFs(id) => self.fs_read(id, true, cx),
            Action::ReadWasm(id) => self.wasm_read(id, true, cx),
            Action::Toggle { id, enabled } => self.plugin_toggle(&id, enabled, cx),
            Action::ToggleViewer { id, enabled } => self.viewer_toggle(&id, enabled, cx),
            Action::ToggleFs { id, enabled } => self.fs_toggle(&id, enabled, cx),
            Action::ToggleWasm { id, enabled } => self.wasm_toggle(&id, enabled, cx),
            Action::Remove(id) => self.plugin_remove(&id, cx),
            Action::RemoveViewer(id) => self.viewer_remove(&id, cx),
            Action::RemoveFs(id) => self.fs_remove(&id, cx),
            Action::RemoveWasm(id) => self.wasm_remove(&id, cx),
            Action::Column { plugin, field } => self.plugin_column_toggle(&plugin, &field, cx),
        }
    }

    /// Adds or takes away the file-list column of one plugin field, by writing
    /// `[ui] plugin_columns`; the config watcher brings it into the listing
    /// and back here.
    fn plugin_column_toggle(&mut self, plugin: &str, field: &str, cx: &mut Context<Self>) {
        let key = format!("{plugin}:{field}");
        let next = toggle_plugin_column(&self.config.ui.plugin_columns, &key);
        self.write("ui", "plugin_columns", plugin_columns_value(&next), cx);
    }

    /// Picks a plugin file, checks its header off the UI thread and adds it to
    /// `plugins.toml`.
    fn plugin_add(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(t!("Adicionar plugin de conteúdo…"))),
        });
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let outcome = cx
                .background_spawn(async move { add_from_path(&path) })
                .await;
            this.update(cx, |page, cx| match outcome {
                Ok((file, id)) => {
                    {
                        let mut state = page.plugins.state.borrow_mut();
                        state.loaded = true;
                        state.config = file;
                        state.trouble = None;
                    }
                    cx.notify();
                    page.plugin_read(id, false, cx);
                }
                Err(message) => {
                    page.status = Some((message, true));
                    cx.notify();
                }
            })
            .log_err();
        })
        .detach();
    }

    /// Picks a viewer-plugin file, checks its header off the UI thread and
    /// appends it to the `[[viewer]]` list in `plugins.toml` (F3's candidates,
    /// in priority order).
    fn viewer_add(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(t!("Adicionar plugin de visualizador…"))),
        });
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let outcome = cx
                .background_spawn(async move { add_viewer_from_path(&path) })
                .await;
            this.update(cx, |page, cx| match outcome {
                Ok(file) => {
                    {
                        let mut state = page.plugins.state.borrow_mut();
                        state.loaded = true;
                        state.config = file;
                        state.trouble = None;
                    }
                    cx.notify();
                }
                Err(message) => {
                    page.status = Some((message, true));
                    cx.notify();
                }
            })
            .log_err();
        })
        .detach();
    }

    /// Picks a file-system-plugin file, checks its header off the UI thread and
    /// appends it to the `[[fs]]` list in `plugins.toml` (the explorer's roots,
    /// in the order they are offered).
    fn fs_add(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(t!("Adicionar plugin WFX…"))),
        });
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let outcome = cx
                .background_spawn(async move { add_fs_from_path(&path) })
                .await;
            this.update(cx, |page, cx| match outcome {
                Ok((file, id)) => {
                    {
                        let mut state = page.plugins.state.borrow_mut();
                        state.loaded = true;
                        state.config = file;
                        state.trouble = None;
                    }
                    // A new root is in `plugins.toml` now: the explorer's
                    // cached roots are stale and its windows redraw the
                    // sidebar with the new set.
                    crate::explorer::wfx::invalidate_roots();
                    cx.refresh_windows();
                    cx.notify();
                    // Ask the new plugin which columns it offers, off the UI
                    // thread, so its field chips appear without a reopen.
                    page.fs_read(id, false, cx);
                }
                Err(message) => {
                    page.status = Some((message, true));
                    cx.notify();
                }
            })
            .log_err();
        })
        .detach();
    }

    /// Picks a native WASM plugin (a `.wasm` component or a `plugin.toml`),
    /// checks off the UI thread that the host can open it and read its fields,
    /// then appends it to `[[wasm]]` in `plugins.toml` through the same save
    /// path as the other cards.
    fn wasm_add(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(t!("Adicionar plugin WASM…"))),
        });
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path = absolute(&path);
            // Settle the id before opening the host: a successful check then
            // warms the cache the row's first read under that id will use.
            let Ok(candidate) = this.update(cx, |page, _cx| {
                page.plugins.state.borrow().config.next_id(&path)
            }) else {
                return;
            };
            let probe_path = path.clone();
            let probe_id = candidate;
            let outcome = cx
                .background_spawn(async move {
                    match crate::explorer::wasm_content::fields(&probe_id, &probe_path) {
                        Ok(_) => Ok(probe_path),
                        Err(error) => Err(tf!(
                            "Não foi possível abrir {path}: {error}",
                            path = probe_path.display(),
                            error = error
                        )),
                    }
                })
                .await;
            let path = match outcome {
                Ok(path) => path,
                Err(message) => {
                    // A manifest or component that does not load is reported
                    // in the banner and never written to `plugins.toml`.
                    this.update(cx, |page, cx| {
                        page.status = Some((message, true));
                        cx.notify();
                    })
                    .log_err();
                    return;
                }
            };
            this.update(cx, |page, cx| {
                let (wanted, before, id) = {
                    let mut state = page.plugins.state.borrow_mut();
                    let before = state.config.clone();
                    let id = state.config.next_id(&path);
                    state.config.wasm.push(WasmPlugin {
                        id: id.clone(),
                        path: path.clone(),
                        enabled: true,
                    });
                    state.trouble = None;
                    (state.config.clone(), before, id)
                };
                cx.notify();
                // Saving invalidates the WASM hosts once `plugins.toml` is
                // written; the new enabled plugin's fields are then read off
                // the UI thread like any other.
                page.save_plugins(wanted, Some(before), cx);
                page.wasm_read(id, false, cx);
            })
            .log_err();
        })
        .detach();
    }

    fn viewer_toggle(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let wanted = {
            let mut state = self.plugins.state.borrow_mut();
            let Some(index) = state
                .config
                .viewer
                .iter()
                .position(|plugin| plugin.id == id)
            else {
                return;
            };
            if state.config.viewer[index].enabled == enabled {
                return;
            }
            state.config.viewer[index].enabled = enabled;
            state.trouble = None;
            state.config.clone()
        };
        cx.notify();
        self.save_plugins(wanted, None, cx);
    }

    fn viewer_remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let (wanted, before) = {
            let mut state = self.plugins.state.borrow_mut();
            let before = state.config.clone();
            state.config.viewer.retain(|plugin| plugin.id != id);
            state.trouble = None;
            (state.config.clone(), before)
        };
        cx.notify();
        self.save_plugins(wanted, Some(before), cx);
    }

    fn fs_toggle(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let wanted = {
            let mut state = self.plugins.state.borrow_mut();
            let Some(index) = state.config.fs.iter().position(|plugin| plugin.id == id) else {
                return;
            };
            if state.config.fs[index].enabled == enabled {
                return;
            }
            state.config.fs[index].enabled = enabled;
            state.trouble = None;
            state.config.clone()
        };
        cx.notify();
        self.save_plugins(wanted, None, cx);
        // A plugin whose fields could not be read earlier gets another try
        // when it is switched; one already read keeps its chips.
        self.fs_read(id.to_string(), false, cx);
    }

    fn fs_remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let (wanted, before) = {
            let mut state = self.plugins.state.borrow_mut();
            let before = state.config.clone();
            state.config.fs.retain(|plugin| plugin.id != id);
            state.fs_readings.remove(id);
            state.fs_reading.retain(|reading| reading != id);
            state.trouble = None;
            (state.config.clone(), before)
        };
        cx.notify();
        self.save_plugins(wanted, Some(before), cx);
    }

    /// Reads the content columns a file system plugin offers in a bridge
    /// process, on a background thread. The automatic first read leaves a
    /// plugin already read alone; `retry` (the "Ver campos" button) reads it
    /// again, and a plugin removed meanwhile stays gone.
    fn fs_read(&mut self, id: String, retry: bool, cx: &mut Context<Self>) {
        let plugin = match self.plugins.state.borrow().config.fs_plugin(&id) {
            Some(plugin) => plugin.clone(),
            None => return,
        };
        {
            let mut state = self.plugins.state.borrow_mut();
            if state.fs_reading.iter().any(|reading| reading == &id) {
                return;
            }
            if !retry && matches!(state.fs_readings.get(&id), Some(Ok(_))) {
                return;
            }
            if retry {
                state.fs_readings.remove(&id);
            }
            state.fs_reading.push(id.clone());
        }
        cx.notify();
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let asked = id.clone();
            let outcome = cx
                .background_spawn(async move { read_fs_fields(&plugin, &asked) })
                .await;
            this.update(cx, |page, cx| {
                let mut state = page.plugins.state.borrow_mut();
                state.fs_reading.retain(|reading| reading != &id);
                if state.config.fs_plugin(&id).is_some() {
                    state.fs_readings.insert(id, outcome);
                }
                drop(state);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn wasm_toggle(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let wanted = {
            let mut state = self.plugins.state.borrow_mut();
            let Some(index) = state.config.wasm.iter().position(|plugin| plugin.id == id) else {
                return;
            };
            if state.config.wasm[index].enabled == enabled {
                return;
            }
            state.config.wasm[index].enabled = enabled;
            state.trouble = None;
            state.config.clone()
        };
        cx.notify();
        self.save_plugins(wanted, None, cx);
        // Only an enabled plugin is opened to decorate its row; switching one
        // on gives a read that failed earlier another try.
        if enabled {
            self.wasm_read(id.to_string(), false, cx);
        }
    }

    fn wasm_remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let (wanted, before) = {
            let mut state = self.plugins.state.borrow_mut();
            let before = state.config.clone();
            state.config.wasm.retain(|plugin| plugin.id != id);
            state.wasm_readings.remove(id);
            state.wasm_reading.retain(|reading| reading != id);
            state.trouble = None;
            (state.config.clone(), before)
        };
        cx.notify();
        self.save_plugins(wanted, Some(before), cx);
    }

    /// Reads the fields a native WASM plugin offers through the shared WASM
    /// host, on a background thread. The automatic first read leaves a plugin
    /// already read alone; `retry` (the "Ver campos" button) reads it again,
    /// and a plugin removed meanwhile stays gone.
    fn wasm_read(&mut self, id: String, retry: bool, cx: &mut Context<Self>) {
        let plugin = match self.plugins.state.borrow().config.wasm_plugin(&id) {
            Some(plugin) => plugin.clone(),
            None => return,
        };
        {
            let mut state = self.plugins.state.borrow_mut();
            if state.wasm_reading.iter().any(|reading| reading == &id) {
                return;
            }
            if !retry && matches!(state.wasm_readings.get(&id), Some(Ok(_))) {
                return;
            }
            if retry {
                state.wasm_readings.remove(&id);
            }
            state.wasm_reading.push(id.clone());
        }
        cx.notify();
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let asked = id.clone();
            let outcome = cx
                .background_spawn(async move { read_wasm_fields(&plugin, &asked) })
                .await;
            this.update(cx, |page, cx| {
                let mut state = page.plugins.state.borrow_mut();
                state.wasm_reading.retain(|reading| reading != &id);
                if state.config.wasm_plugin(&id).is_some() {
                    state.wasm_readings.insert(id, outcome);
                }
                drop(state);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Reads a plugin's fields in a bridge process, on a background thread.
    /// `retry` clears a plugin left disabled after crashing too often, which
    /// is what the button does; the automatic first read leaves that state
    /// alone.
    fn plugin_read(&mut self, id: String, retry: bool, cx: &mut Context<Self>) {
        let plugin = match self.plugins.state.borrow().config.content_plugin(&id) {
            Some(plugin) => plugin.clone(),
            None => return,
        };
        {
            let mut state = self.plugins.state.borrow_mut();
            if state.reading.iter().any(|reading| reading == &id) {
                return;
            }
            state.reading.push(id.clone());
            state.readings.remove(&id);
        }
        cx.notify();
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let asked = id.clone();
            let outcome = cx
                .background_spawn(async move { read_fields(&plugin, &asked, retry) })
                .await;
            this.update(cx, |page, cx| {
                let mut state = page.plugins.state.borrow_mut();
                state.reading.retain(|reading| reading != &id);
                state.readings.insert(id, outcome);
                drop(state);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn plugin_toggle(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let wanted = {
            let mut state = self.plugins.state.borrow_mut();
            let Some(index) = state
                .config
                .content
                .iter()
                .position(|plugin| plugin.id == id)
            else {
                return;
            };
            if state.config.content[index].enabled == enabled {
                return;
            }
            state.config.content[index].enabled = enabled;
            state.trouble = None;
            state.config.clone()
        };
        cx.notify();
        self.save_plugins(wanted, None, cx);
    }

    fn plugin_remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let (wanted, before) = {
            let mut state = self.plugins.state.borrow_mut();
            let before = state.config.clone();
            state.config.content.retain(|plugin| plugin.id != id);
            state.readings.remove(id);
            state.reading.retain(|reading| reading != id);
            state.trouble = None;
            (state.config.clone(), before)
        };
        cx.notify();
        self.save_plugins(wanted, Some(before), cx);
    }

    /// Writes `plugins.toml` in the background. On failure the list goes back
    /// to `rollback` (when the change can be undone) and the banner says why.
    fn save_plugins(
        &mut self,
        wanted: PluginsFile,
        rollback: Option<PluginsFile>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let outcome = cx
                .background_spawn(
                    async move { plugins_file::save(&paths::plugins_file(), &wanted) },
                )
                .await;
            match outcome {
                Ok(()) => {
                    this.update(cx, |_page, cx| {
                        // `plugins.toml` is written: drop the open WASM hosts so
                        // a rebuilt or replaced component is reopened from disk.
                        crate::explorer::wasm_content::invalidate();
                        // Enabling, disabling or removing a WFX plugin changes
                        // what `\\\` lists: forget the explorer's cached roots
                        // and redraw its windows so the sidebar re-reads them.
                        crate::explorer::wfx::invalidate_roots();
                        cx.refresh_windows();
                        cx.notify();
                    })
                    .log_err();
                }
                Err(error) => {
                    let message = error.to_string();
                    this.update(cx, |page, cx| {
                        {
                            let mut state = page.plugins.state.borrow_mut();
                            if let Some(previous) = rollback {
                                state.config = previous;
                                // A WASM plugin that failed to save must not
                                // keep fields a read started for it produced.
                                let kept: Vec<String> = state
                                    .config
                                    .wasm
                                    .iter()
                                    .map(|plugin| plugin.id.clone())
                                    .collect();
                                state.wasm_readings.retain(|id, _| kept.contains(id));
                            }
                            state.trouble = Some(message.clone());
                        }
                        // The check before a failed add may have opened the
                        // component; what is on disk did not change.
                        crate::explorer::wasm_content::invalidate();
                        page.status = Some((
                            tf!(
                                "Não foi possível salvar plugins.toml: {error}",
                                error = message
                            ),
                            true,
                        ));
                        cx.notify();
                    })
                    .log_err();
                }
            }
        })
        .detach();
    }
}

/// Reads the header of the picked file, adds it to `plugins.toml` and writes
/// the file back. All of it is file I/O, so it runs off the UI thread.
fn add_from_path(path: &Path) -> Result<(PluginsFile, String), String> {
    let path = absolute(path);
    let machine = pe::machine(&path).map_err(|error| {
        tf!(
            "Não foi possível abrir {path}: {error}",
            path = path.display(),
            error = error
        )
    })?;
    if machine != Machine::X64 {
        return Err(tf!(
            "Só plugins de 64 bits podem ser adicionados: {path}",
            path = path.display()
        ));
    }
    let file_path = paths::plugins_file();
    let mut file = plugins_file::load(&file_path).map_err(|error| error.to_string())?;
    let id = file.next_id(&path);
    file.content.push(ContentPlugin {
        id: id.clone(),
        path,
        detect: String::new(),
        enabled: true,
    });
    plugins_file::save(&file_path, &file).map_err(|error| error.to_string())?;
    Ok((file, id))
}

/// The viewer-plugin twin of [`add_from_path`]: reads the header of the picked
/// file, appends it to `[[viewer]]` (after the plugins already listed, so the
/// order stays the user's priority) and writes `plugins.toml` back.
fn add_viewer_from_path(path: &Path) -> Result<PluginsFile, String> {
    let path = absolute(path);
    let machine = pe::machine(&path).map_err(|error| {
        tf!(
            "Não foi possível abrir {path}: {error}",
            path = path.display(),
            error = error
        )
    })?;
    if machine != Machine::X64 {
        return Err(tf!(
            "Só plugins de 64 bits podem ser adicionados: {path}",
            path = path.display()
        ));
    }
    let file_path = paths::plugins_file();
    let mut file = plugins_file::load(&file_path).map_err(|error| error.to_string())?;
    let id = file.next_id(&path);
    file.viewer.push(ViewerPlugin {
        id,
        path,
        detect: String::new(),
        enabled: true,
    });
    plugins_file::save(&file_path, &file).map_err(|error| error.to_string())?;
    Ok(file)
}

/// The file-system-plugin twin of [`add_from_path`]: reads the header of the
/// picked file, appends it to `[[fs]]` (after the plugins already listed, so
/// the roots keep the user's order) and writes `plugins.toml` back.
fn add_fs_from_path(path: &Path) -> Result<(PluginsFile, String), String> {
    let path = absolute(path);
    let machine = pe::machine(&path).map_err(|error| {
        tf!(
            "Não foi possível abrir {path}: {error}",
            path = path.display(),
            error = error
        )
    })?;
    if machine != Machine::X64 {
        return Err(tf!(
            "Só plugins de 64 bits podem ser adicionados: {path}",
            path = path.display()
        ));
    }
    let file_path = paths::plugins_file();
    let mut file = plugins_file::load(&file_path).map_err(|error| error.to_string())?;
    let id = file.next_id(&path);
    file.fs.push(FsPlugin {
        id: id.clone(),
        path,
        root_name: String::new(),
        enabled: true,
    });
    plugins_file::save(&file_path, &file).map_err(|error| error.to_string())?;
    Ok((file, id))
}

/// Reads the content fields a file system plugin offers through its own
/// bridge process, off the UI thread. The bridge is opened for this read
/// alone and unloaded when the wrapper drops.
fn read_fs_fields(plugin: &FsPlugin, id: &str) -> Result<Vec<FsField>, String> {
    let dll = absolute(&plugin.path);
    let options = TcOptions {
        // One ini name per plugin, beside the others in the isolated folder
        // (§5.6), as the explorer's own WFX sessions use it.
        ini_name: paths::tc_ini_dir().join(format!("{id}.ini")),
        bridge: None,
        timeouts: Timeouts::default(),
    };
    let opened = TcFsPlugin::open(dll, options).map_err(|error| error.to_string())?;
    opened.content_fields().map_err(|error| error.to_string())
}

/// The fields of a WFX plugin offered as file-list columns: every named
/// field except full-text ones, which no column can show (as for content
/// plugins).
fn fs_column_fields(fields: &[FsField]) -> impl Iterator<Item = &FsField> {
    fields
        .iter()
        .filter(|field| field.kind != FsFieldKind::FullText && !field.name.trim().is_empty())
}

/// The line under a file system plugin's path once its fields are known.
fn fs_fields_summary(fields: &[FsField]) -> String {
    let names: Vec<&str> = fs_column_fields(fields)
        .map(|field| field.name.trim())
        .collect();
    tf!(
        "Campos carregados ({count}): {names}",
        count = names.len(),
        names = names.join(", ")
    )
}

/// The line under a file system plugin's id: where it lives and what its
/// explorer root is called (`root_name`, or the plugin's own name when empty).
fn fs_hint(plugin: &FsPlugin) -> String {
    let root_name = plugin.root_name.trim();
    let root = if root_name.is_empty() {
        t!("Raiz: nome do plugin").to_string()
    } else {
        format!("{}: {root_name}", t!("Raiz"))
    };
    format!("{} · {root}", plugin.path.display())
}

/// The line under a plugin's path once its fields are known.
fn fields_summary(fields: &[FieldDef]) -> String {
    let names: Vec<&str> = fields.iter().map(|field| field.name.trim()).collect();
    tf!(
        "Campos carregados ({count}): {names}",
        count = fields.len(),
        names = names.join(", ")
    )
}

/// Reads the fields a native WASM plugin offers through the shared host, off
/// the UI thread. The plugin path is resolved against `plugins.toml`'s folder
/// as the explorer's columns resolve it.
fn read_wasm_fields(plugin: &WasmPlugin, id: &str) -> Result<Vec<WasmFieldDef>, String> {
    let plugins_path = paths::plugins_file();
    let path = crate::explorer::wasm_content::resolve_path(plugins_path.parent(), &plugin.path);
    crate::explorer::wasm_content::fields(id, &path)
}

/// The fields of a WASM plugin offered as file-list columns: every named field
/// except full-text ones, which no column can show (as for content plugins).
fn wasm_column_fields(fields: &[WasmFieldDef]) -> impl Iterator<Item = &WasmFieldDef> {
    fields
        .iter()
        .filter(|field| field.kind != WasmFieldKind::FullText && !field.name.trim().is_empty())
}

/// The line under a WASM plugin's path once its fields are known.
fn wasm_fields_summary(fields: &[WasmFieldDef]) -> String {
    let names: Vec<&str> = wasm_column_fields(fields)
        .map(|field| field.name.trim())
        .collect();
    tf!(
        "Campos carregados ({count}): {names}",
        count = names.len(),
        names = names.join(", ")
    )
}

/// Whether `plugin`'s `field` is one of the columns `[ui] plugin_columns`
/// lists, compared apart from spaces around the separator.
fn column_selected(columns: &[String], plugin: &str, field: &str) -> bool {
    columns.iter().any(|column| {
        column
            .trim()
            .split_once(':')
            .is_some_and(|(id, name)| id.trim() == plugin && name.trim() == field)
    })
}

/// Adds `key` (`"plugin-id:Field Name"`) to the columns, or takes it away.
fn toggle_plugin_column(current: &[String], key: &str) -> Vec<String> {
    let mut columns: Vec<String> = current
        .iter()
        .map(|column| column.trim().to_string())
        .filter(|column| !column.is_empty())
        .collect();
    if let Some(index) = columns.iter().position(|column| column == key) {
        columns.remove(index);
    } else {
        columns.push(key.to_string());
    }
    columns
}

/// A list of columns as the TOML array `[ui] plugin_columns` takes.
fn plugin_columns_value(columns: &[String]) -> String {
    let values = columns
        .iter()
        .map(|column| serde_json::to_string(column).unwrap_or_else(|_| "\"\"".into()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{values}]")
}

/// Reads the fields of the plugin through the shared host, off the UI thread.
fn read_fields(plugin: &ContentPlugin, id: &str, retry: bool) -> Result<Arc<[FieldDef]>, String> {
    let path = absolute(&plugin.path);
    let settings = paths::tc_ini_dir();
    // One ini name per plugin, beside the others in the isolated folder (§5.6).
    let ini = settings.join(format!("{id}.ini"));
    let host = ContentHost::shared();
    if retry {
        host.retry_fields(id, &path, &ini)
            .map_err(|error| error.to_string())
    } else {
        host.fields(id, &path, &ini)
            .map_err(|error| error.to_string())
    }
}

/// A plugin path made full: relative paths are relative to `plugins.toml`.
fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        paths::plugins_file()
            .parent()
            .map(|directory| directory.join(path))
            .unwrap_or_else(|| path.to_path_buf())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn wasm_field(name: &str, kind: WasmFieldKind) -> WasmFieldDef {
        WasmFieldDef {
            name: name.into(),
            kind,
            units: Vec::new(),
            choices: Vec::new(),
            flags: nohrs_plugin_host::WasmFieldFlags::default(),
            sort_descending: false,
        }
    }

    #[test]
    fn a_field_chip_adds_and_takes_away_its_column() {
        let mut columns = toggle_plugin_column(&[], "dirsizecalc:Size");
        assert_eq!(columns, ["dirsizecalc:Size"]);
        columns = toggle_plugin_column(&columns, "dirsizecalc:File Count");
        assert_eq!(columns, ["dirsizecalc:Size", "dirsizecalc:File Count"]);
        // A second click on the same field takes the column away again.
        columns = toggle_plugin_column(&columns, "dirsizecalc:Size");
        assert_eq!(columns, ["dirsizecalc:File Count"]);
        // Spaces around existing entries are tidied on the way.
        assert_eq!(
            toggle_plugin_column(&[" dirsizecalc:Size ".into(), "".into()], "other:Field"),
            ["dirsizecalc:Size", "other:Field"]
        );
    }

    #[test]
    fn columns_are_written_as_a_toml_array_and_matched_apart_from_spaces() {
        assert_eq!(
            plugin_columns_value(&["dirsizecalc:File Count".into(), "x:y".into()]),
            r#"["dirsizecalc:File Count", "x:y"]"#
        );
        assert_eq!(plugin_columns_value(&[]), "[]");
        let columns = [" dirsizecalc : Size ".to_string()];
        assert!(column_selected(&columns, "dirsizecalc", "Size"));
        assert!(!column_selected(&columns, "dirsizecalc", "File Count"));
        assert!(!column_selected(&columns, "other", "Size"));
    }

    #[test]
    fn a_file_system_row_names_its_path_and_root() {
        let mut plugin = FsPlugin {
            id: "webdav".into(),
            path: PathBuf::from(r"D:\TC\webdav\davplug.wfx64"),
            root_name: String::new(),
            enabled: true,
        };
        let hint = fs_hint(&plugin);
        assert!(hint.contains(r"D:\TC\webdav\davplug.wfx64"), "{hint}");
        assert!(hint.contains(t!("Raiz: nome do plugin")), "{hint}");
        plugin.root_name = "  Meu WebDAV  ".into();
        let hint = fs_hint(&plugin);
        assert!(hint.contains(t!("Raiz")), "{hint}");
        assert!(hint.contains("Meu WebDAV"), "{hint}");
    }

    #[test]
    fn file_system_fields_are_filtered_and_summarised_for_the_row() {
        let field = |index, name: &str, kind| FsField {
            index,
            name: name.into(),
            kind,
            units: Vec::new(),
            choices: Vec::new(),
        };
        let fields = vec![
            field(0, " Size ", FsFieldKind::Numeric64),
            field(1, "Full", FsFieldKind::FullText),
            field(2, "   ", FsFieldKind::Text),
            field(3, "Date", FsFieldKind::DateTime),
        ];
        let names: Vec<&str> = fs_column_fields(&fields)
            .map(|field| field.name.as_str())
            .collect();
        assert_eq!(names, [" Size ", "Date"]);
        let summary = fs_fields_summary(&fields);
        assert!(summary.contains("Size"), "{summary}");
        assert!(summary.contains("Date"), "{summary}");
        assert!(!summary.contains("Full"), "{summary}");
        assert!(summary.contains('2'), "{summary}");
    }

    /// A configured WFX plugin's row names its root and the fields loaded for
    /// it, so the chips have something to show once the background read lands.
    #[gpui::test]
    fn a_file_system_row_shows_its_loaded_fields(cx: &mut gpui::TestAppContext) {
        let page = cx.new(SettingsPage::new);
        page.update(cx, |page, cx| {
            page.show_section(crate::settings::SettingsSection::Plugins, cx);
            {
                let state = page.plugins.state.get_mut();
                state.loaded = true;
                state.loading = false;
                state.config.fs.push(FsPlugin {
                    id: "webdav".into(),
                    path: PathBuf::from(r"D:\TC\webdav\davplug.wfx64"),
                    root_name: "Meu WebDAV".into(),
                    enabled: true,
                });
                state.fs_readings.insert(
                    "webdav".into(),
                    Ok(vec![
                        FsField {
                            index: 0,
                            name: "Size".into(),
                            kind: FsFieldKind::Numeric64,
                            units: Vec::new(),
                            choices: Vec::new(),
                        },
                        FsField {
                            index: 1,
                            name: "Date".into(),
                            kind: FsFieldKind::DateTime,
                            units: Vec::new(),
                            choices: Vec::new(),
                        },
                    ]),
                );
            }
            let groups = page.groups(crate::settings::SettingsSection::Plugins, cx);
            let row = groups[2]
                .rows
                .iter()
                .find(|row| row.label == "webdav")
                .expect("the configured file system plugin has a row");
            let hint = row
                .hint
                .as_ref()
                .expect("the row names its root and fields");
            assert!(hint.contains("Meu WebDAV"), "{hint}");
            assert!(hint.contains("Size"), "{hint}");
            assert!(hint.contains("Date"), "{hint}");
        });
    }

    #[test]
    fn wasm_fields_are_filtered_and_summarised_for_the_row() {
        let fields = vec![
            wasm_field(" Size ", WasmFieldKind::Int64),
            wasm_field("Full", WasmFieldKind::FullText),
            wasm_field("   ", WasmFieldKind::Text),
            wasm_field("Date", WasmFieldKind::DateTime),
        ];
        let names: Vec<&str> = wasm_column_fields(&fields)
            .map(|field| field.name.as_str())
            .collect();
        assert_eq!(names, [" Size ", "Date"]);
        let summary = wasm_fields_summary(&fields);
        assert!(summary.contains("Size"), "{summary}");
        assert!(summary.contains("Date"), "{summary}");
        assert!(!summary.contains("Full"), "{summary}");
        assert!(summary.contains('2'), "{summary}");
    }

    /// A configured native WASM plugin's row names its path and the fields
    /// loaded for it, so its column chips have something to show once the
    /// background read lands; a row still reading or that failed says so.
    #[gpui::test]
    fn a_wasm_row_shows_its_loaded_fields(cx: &mut gpui::TestAppContext) {
        let page = cx.new(SettingsPage::new);
        page.update(cx, |page, cx| {
            page.show_section(crate::settings::SettingsSection::Plugins, cx);
            {
                let state = page.plugins.state.get_mut();
                state.loaded = true;
                state.loading = false;
                state.config.wasm.push(WasmPlugin {
                    id: "linecount".into(),
                    path: PathBuf::from(r"D:\plugins\linecount"),
                    enabled: true,
                });
                state.config.wasm.push(WasmPlugin {
                    id: "broken".into(),
                    path: PathBuf::from(r"D:\plugins\broken"),
                    enabled: true,
                });
                state.config.wasm.push(WasmPlugin {
                    id: "pending".into(),
                    path: PathBuf::from(r"D:\plugins\pending"),
                    enabled: true,
                });
                state.wasm_readings.insert(
                    "linecount".into(),
                    Ok(vec![
                        wasm_field("Lines", WasmFieldKind::Int64),
                        wasm_field("Full", WasmFieldKind::FullText),
                        wasm_field("Modified", WasmFieldKind::DateTime),
                    ]),
                );
                state
                    .wasm_readings
                    .insert("broken".into(), Err("bad component".into()));
                state.wasm_reading.push("pending".into());
            }
            page.config.ui.plugin_columns = vec!["linecount:Lines".into()];
            let groups = page.groups(crate::settings::SettingsSection::Plugins, cx);
            let card = groups
                .iter()
                .find(|group| group.title == Some(t!("Plugins nativos WASM")))
                .expect("native WASM plugins have their own card");
            let row = card
                .rows
                .iter()
                .find(|row| row.label == "linecount")
                .expect("the configured WASM plugin has a row");
            let hint = row
                .hint
                .as_ref()
                .expect("the row names its path and fields");
            assert!(hint.contains(r"D:\plugins\linecount"), "{hint}");
            assert!(hint.contains("Lines"), "{hint}");
            assert!(hint.contains("Modified"), "{hint}");
            assert!(!hint.contains("Full"), "{hint}");
            let fields = page
                .plugins
                .state
                .borrow()
                .wasm_readings
                .get("linecount")
                .cloned()
                .expect("the loaded fields are kept")
                .expect("the loaded fields were read");
            let names: Vec<&str> = wasm_column_fields(&fields)
                .map(|field| field.name.trim())
                .collect();
            assert_eq!(names, ["Lines", "Modified"]);
            assert!(column_selected(
                &page.config.ui.plugin_columns,
                "linecount",
                "Lines"
            ));
            assert!(!column_selected(
                &page.config.ui.plugin_columns,
                "linecount",
                "Modified"
            ));
            let broken = card
                .rows
                .iter()
                .find(|row| row.label == "broken")
                .and_then(|row| row.hint.as_ref())
                .expect("the failed plugin has a row");
            assert!(broken.contains("bad component"), "{broken}");
            let pending = card
                .rows
                .iter()
                .find(|row| row.label == "pending")
                .and_then(|row| row.hint.as_ref())
                .expect("the plugin being read has a row");
            assert!(pending.contains(t!("Lendo os campos…")), "{pending}");
        });
    }

    /// The section builds its cards before anything was loaded and names the
    /// plugin kinds the design document lists.
    #[gpui::test]
    fn the_section_builds_its_cards(cx: &mut gpui::TestAppContext) {
        let page = cx.new(SettingsPage::new);
        page.update(cx, |page, cx| {
            page.show_section(crate::settings::SettingsSection::Plugins, cx);
            // The list is read in the background; the cards are built from an
            // empty answer here.
            {
                let state = page.plugins.state.get_mut();
                state.loaded = true;
                state.loading = false;
            }
            let groups = page.groups(crate::settings::SettingsSection::Plugins, cx);
            assert_eq!(
                groups.len(),
                5,
                "content, viewer, file system, wasm, import"
            );
            assert!(
                groups[0]
                    .rows
                    .iter()
                    .any(|row| row.label == t!("Adicionar plugin de conteúdo…")),
                "the add row is always offered"
            );
            assert!(
                groups[1]
                    .rows
                    .iter()
                    .any(|row| row.label == t!("Adicionar plugin de visualizador…")),
                "the viewer add row is always offered"
            );
            assert!(
                groups[2].title == Some(t!("Sistema de arquivos (WFX)")),
                "the file system plugins have their own card"
            );
            assert!(
                groups[2]
                    .rows
                    .iter()
                    .any(|row| row.label == t!("Adicionar plugin WFX…")),
                "the file system add row is always offered"
            );
            assert!(
                groups[3].title == Some(t!("Plugins nativos WASM")),
                "the native WASM plugins have their own card"
            );
            assert!(
                groups[3]
                    .rows
                    .iter()
                    .any(|row| row.label == t!("Nenhum plugin WASM nativo ainda.")),
                "the WASM card explains when it is empty"
            );
            assert!(
                groups[3]
                    .rows
                    .iter()
                    .any(|row| row.label == t!("Adicionar plugin WASM…")),
                "the WASM add row is always offered"
            );
            assert!(
                groups[4].title.is_none(),
                "the import/install card stays last"
            );
        });
    }
}
