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
//! from Total Commander belongs to a later stage; a `.lfp` package can be
//! installed from the WASM card into `<config>/plugins/wasm/<id>/`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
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
use nohrs_plugin_package::{
    InstalledPlugin, InstalledRegistry, InstalledSignature, RollbackOutcome, TrustStatus,
    TrustStore, UpdateOutcome, backup_dir, ensure_recorded_dir, installed_registry_path,
    now_unix_seconds, remove_managed_dirs, rollback_installed, same_location, sha256_file,
    short_fingerprint, trusted_keys_path, unpack_package, update_installed, verify_rollback_backup,
};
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
    /// Pick an `.lfp` package, unpack it into `<config>/plugins/wasm/<id>/`
    /// and register its directory in `plugins.toml`.
    InstallWasmPackage,
    /// Uninstall the managed plugin with this id, after a second confirming click.
    UninstallWasm(String),
    /// Roll the managed plugin with this id back to its `<id>.prev` backup.
    RollbackWasm(String),
    /// Pick a newer `.lfp` package to update the managed plugin with this id.
    UpdateWasm(String),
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
    /// Bumped when a WASM plugin's component changes on disk (a package is
    /// installed or the plugin is removed), so a read started for the old
    /// component does not land on the new one.
    wasm_generation: HashMap<String, u64>,
    /// Metadata of managed `.lfp` plugins, from `<install root>/installed.toml`.
    managed: InstalledRegistry,
    /// Why `installed.toml` could not be read, while that is so. Unmanaged
    /// plugins still show, but uninstall/update/rollback are not offered.
    managed_trouble: Option<String>,
    /// Managed ids whose `<id>.prev` backup is present and valid right now.
    rollback_ready: HashSet<String>,
    /// Ids whose uninstall, rollback or update is running in the background.
    managed_busy: Vec<String>,
    /// Id whose uninstall waits for a second, confirming click.
    confirm_uninstall: Option<String>,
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
        let config_dir = paths::active_config_dir();
        let outcome = cx
            .background_spawn(async move {
                let (install_root, plugins_path) = managed_paths(&config_dir);
                let plugins = plugins_file::load(&plugins_path);
                let managed = InstalledRegistry::load(&install_root);
                let rollback_ready = match &managed {
                    Ok(registry) => rollback_ready_ids(&install_root, registry),
                    Err(_) => HashSet::new(),
                };
                (plugins, managed, rollback_ready)
            })
            .await;
        this.update(cx, |page, cx| {
            let (plugins_outcome, managed_outcome, rollback_ready) = outcome;
            let (ids, fs_ids): (Vec<String>, Vec<String>) = {
                let mut state = page.plugins.state.borrow_mut();
                state.loading = false;
                state.loaded = true;
                match managed_outcome {
                    Ok(registry) => {
                        state.managed = registry;
                        state.managed_trouble = None;
                        state.rollback_ready = rollback_ready;
                    }
                    Err(error) => {
                        state.managed = InstalledRegistry::default();
                        state.managed_trouble = Some(error.to_string());
                        state.rollback_ready.clear();
                    }
                }
                match plugins_outcome {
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
    //
    // Plugins recorded in `<config>/plugins/wasm/installed.toml` are managed:
    // their row adds version, origin, signature state and any rollback point
    // under the path, plus update/rollback/uninstall buttons. Registry records
    // whose id is no longer in `plugins.toml` still get a row so leftovers can
    // be uninstalled; entries without matching metadata are dev/unmanaged.
    let mut wasm_rows: Vec<Row> = Vec::new();
    let wasm_plugins = state.config.wasm.clone();
    let install_root = wasm_install_root();
    let plugins_path = paths::plugins_file();
    let managed = state.managed.clone();
    let rollback_ready = state.rollback_ready.clone();
    let busy_ids = state.managed_busy.clone();
    // One managed operation at a time: it rewrites `plugins.toml`,
    // `installed.toml` and directories together, so all WASM rows stay inert
    // until it finishes.
    let managed_busy = !busy_ids.is_empty();
    let confirming_id = state.confirm_uninstall.clone();
    if wasm_plugins.is_empty() && managed.is_empty() && state.managed_trouble.is_none() {
        wasm_rows.push(
            Row::hint(
                t!("Nenhum plugin WASM nativo ainda."),
                t!("Escolha um componente WASM (.wasm) ou plugin.toml de um plugin nativo."),
                div(),
            )
            .wide(),
        );
    }
    if let Some(trouble) = &state.managed_trouble {
        wasm_rows.push(
            Row::hint(
                t!("Registro de plugins instalados"),
                tf!(
                    "Não foi possível ler o registro de plugins instalados: {error}",
                    error = trouble
                ),
                div(),
            )
            .wide(),
        );
    }
    for plugin in &wasm_plugins {
        let id = plugin.id.clone();
        let enabled = plugin.enabled;
        let reading = state.wasm_reading.contains(&id);
        let busy = busy_ids.contains(&id) || managed_busy;
        let managed_record = managed
            .get(&id)
            .filter(|record| is_managed_entry(plugin, record, &install_root, &plugins_path));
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
        let base_hint = if status.is_empty() {
            plugin.path.display().to_string()
        } else {
            format!("{} · {status}", plugin.path.display())
        };
        let detail = match managed_record {
            Some(record) => managed_metadata_line(record, rollback_ready.contains(&id)),
            None => t!("Não gerenciado (dev)").to_string(),
        };
        let hint = format!("{base_hint}\n{detail}");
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
            !busy,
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
            !reading && !busy,
            cx,
        ));
        buttons = buttons.child(url_button(
            format!("wasm-remove-{id}"),
            t!("Remover"),
            Action::RemoveWasm(id.clone()),
            !busy,
            cx,
        ));
        if managed_record.is_some() {
            buttons = buttons.child(managed_buttons(
                &id,
                rollback_ready.contains(&id),
                confirming_id.as_deref() == Some(id.as_str()),
                managed_busy,
                cx,
            ));
        }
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
    // Registry records whose `[[wasm]]` entry was removed (or never written)
    // remain managed installations: show them so the files can still be
    // uninstalled. They have no enable/read/remove controls because there is
    // no `plugins.toml` entry to toggle or remove.
    for record in managed.plugins() {
        if wasm_plugins.iter().any(|plugin| plugin.id == record.id) {
            continue;
        }
        let id = record.id.clone();
        let path = record
            .install_dir
            .clone()
            .unwrap_or_else(|| install_root.join(&id));
        let hint = format!(
            "{} · {}\n{}",
            path.display(),
            t!("Não registrado em plugins.toml"),
            managed_metadata_line(record, rollback_ready.contains(&id))
        );
        let buttons = managed_buttons(
            &id,
            rollback_ready.contains(&id),
            confirming_id.as_deref() == Some(id.as_str()),
            managed_busy,
            cx,
        );
        wasm_rows.push(Row::hint(id, hint, buttons.into_any_element()).wide());
    }
    wasm_rows.push(
        Row::hint(
            t!("Adicionar plugin WASM…"),
            t!("Escolha um componente WASM (.wasm) ou plugin.toml de um plugin nativo."),
            div().flex().items_center().gap(px(8.0)).child(url_button(
                "wasm-add".to_string(),
                t!("Adicionar plugin WASM…"),
                Action::AddWasm,
                !managed_busy,
                cx,
            )),
        )
        .wide(),
    );
    wasm_rows.push(
        Row::hint(
            t!("Instalar pacote (.lfp)…"),
            t!("Instale um pacote .lfp empacotado por noh plugin pack."),
            div().flex().items_center().gap(px(8.0)).child(url_button(
                "wasm-install-package".to_string(),
                t!("Instalar pacote (.lfp)…"),
                Action::InstallWasmPackage,
                !managed_busy,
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

/// The managed-package buttons of a WASM row: update from a newer `.lfp`,
/// rollback when a valid backup exists, and uninstall (which asks for a second
/// click through the row label `Confirmar?`). All are inert while the same
/// plugin has a managed operation in flight.
fn managed_buttons(
    id: &str,
    rollback_ready: bool,
    confirm_uninstall: bool,
    busy: bool,
    cx: &mut Context<SettingsPage>,
) -> Div {
    let mut buttons = div().flex().items_center().gap(px(8.0)).flex_wrap();
    buttons = buttons.child(url_button(
        format!("wasm-update-{id}"),
        t!("Atualizar…"),
        Action::UpdateWasm(id.to_string()),
        !busy,
        cx,
    ));
    if rollback_ready {
        buttons = buttons.child(url_button(
            format!("wasm-rollback-{id}"),
            t!("Reverter"),
            Action::RollbackWasm(id.to_string()),
            !busy,
            cx,
        ));
    }
    buttons = buttons.child(url_button(
        format!("wasm-uninstall-{id}"),
        if confirm_uninstall {
            t!("Confirmar?")
        } else {
            t!("Desinstalar")
        },
        Action::UninstallWasm(id.to_string()),
        !busy,
        cx,
    ));
    buttons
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
            Action::InstallWasmPackage => self.wasm_install_package(cx),
            Action::UninstallWasm(id) => self.wasm_uninstall_requested(&id, cx),
            Action::RollbackWasm(id) => self.wasm_rollback(&id, cx),
            Action::UpdateWasm(id) => self.wasm_update(&id, cx),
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
        if !self.plugins.state.borrow().managed_busy.is_empty() {
            return;
        }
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

    /// Picks an `.lfp` package, unpacks it into the plugins folder off the UI
    /// thread and registers its directory in `[[wasm]]`. Nothing is changed in
    /// `plugins.toml` unless the package was unpacked and put in place; a
    /// failed install leaves the previous plugin and the list as they were.
    fn wasm_install_package(&mut self, cx: &mut Context<Self>) {
        if !self.plugins.state.borrow().managed_busy.is_empty() {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(t!("Instalar pacote (.lfp)…"))),
        });
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let package = absolute(&path);
            let config_dir = paths::active_config_dir();
            let outcome = cx
                .background_spawn(async move {
                    // Trusted publisher keys live beside `plugins.toml`; the
                    // CLI (`noh plugin trust`) writes the same file. A broken
                    // store is an error, never silently "no keys".
                    let trust = TrustStore::load(&trusted_keys_path(&config_dir))
                        .map_err(|error| format!("trusted keys could not be read: {error}"))?;
                    install_managed_package(&package, &config_dir, &trust)
                })
                .await;
            let ManagedInstallOutcome {
                package: installed,
                registry,
            } = match outcome {
                Ok(installed) => installed,
                Err(error) => {
                    this.update(cx, |page, cx| {
                        page.status = Some((
                            tf!("Não foi possível instalar o pacote: {error}", error = error),
                            true,
                        ));
                        cx.notify();
                    })
                    .log_err();
                    return;
                }
            };
            this.update(cx, |page, cx| {
                let (wanted, before, id, status) = {
                    let mut state = page.plugins.state.borrow_mut();
                    let before = state.config.clone();
                    let id = installed.id.clone();
                    let status = installed.status.clone();
                    register_installed(&mut state.config, &installed);
                    state.managed = registry.clone();
                    state.managed_trouble = None;
                    state.rollback_ready.remove(&id);
                    state.confirm_uninstall = None;
                    // The package may have replaced a plugin that was
                    // already open: its old fields and any read still on its
                    // way belong to the previous component, not this one.
                    invalidate_wasm_reads(&mut state, &id);
                    state.trouble = None;
                    (state.config.clone(), before, id, status)
                };
                // Trusted signatures are good news; unsigned and untrusted
                // packages still install, but the status line must warn.
                let warning = !status.is_trusted();
                page.status = Some((install_status_message(&id, &status), warning));
                // The installed component is on disk already; drop cached
                // hosts before the read so it opens this component, not an
                // older one cached under the same id.
                crate::explorer::wasm_content::invalidate();
                cx.notify();
                // Saving writes `[[wasm]]`, invalidates the WASM hosts again
                // and redraws explorer windows; the new enabled plugin's
                // fields are read off the UI thread like any other.
                page.save_plugins(wanted, Some(before), cx);
                page.wasm_read(id, false, cx);
            })
            .log_err();
        })
        .detach();
    }

    /// First click arms the uninstall and shows `Confirmar?`; the second
    /// click starts the background uninstall. Only managed plugins can be
    /// uninstalled this way; unmanaged entries keep using "Remover".
    fn wasm_uninstall_requested(&mut self, id: &str, cx: &mut Context<Self>) {
        let start = {
            let mut state = self.plugins.state.borrow_mut();
            if !state.managed_busy.is_empty() || state.managed.get(id).is_none() {
                return;
            }
            if state.confirm_uninstall.as_deref() == Some(id) {
                state.confirm_uninstall = None;
                state.managed_busy.push(id.to_string());
                true
            } else {
                state.confirm_uninstall = Some(id.to_string());
                false
            }
        };
        if !start {
            self.status = Some((t!("Clique de novo para confirmar").to_string(), false));
            cx.notify();
            return;
        }
        cx.notify();
        let config_dir = paths::active_config_dir();
        let task_id = id.to_string();
        let shown_id = id.to_string();
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let outcome = cx
                .background_spawn(async move { uninstall_managed_plugin(&config_dir, &task_id) })
                .await;
            this.update(cx, |page, cx| match outcome {
                Ok(outcome) => page.wasm_uninstalled(outcome, cx),
                Err(error) => page.fail_managed(
                    &shown_id,
                    tf!(
                        "Não foi possível desinstalar {id}: {error}",
                        id = shown_id,
                        error = error
                    ),
                    cx,
                ),
            })
            .log_err();
        })
        .detach();
    }

    /// Starts rolling the managed plugin `id` back to its `<id>.prev` backup
    /// off the UI thread. The card is refreshed and the plugin re-read on
    /// success; failures only show the status line.
    fn wasm_rollback(&mut self, id: &str, cx: &mut Context<Self>) {
        {
            let mut state = self.plugins.state.borrow_mut();
            if !state.managed_busy.is_empty() || state.managed.get(id).is_none() {
                return;
            }
            state.managed_busy.push(id.to_string());
            state.confirm_uninstall = None;
        }
        cx.notify();
        let config_dir = paths::active_config_dir();
        let task_id = id.to_string();
        let shown_id = id.to_string();
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let outcome = cx
                .background_spawn(async move { rollback_managed_plugin(&config_dir, &task_id) })
                .await;
            this.update(cx, |page, cx| match outcome {
                Ok(outcome) => page.wasm_rolled_back(outcome, cx),
                Err(error) => page.fail_managed(
                    &shown_id,
                    tf!(
                        "Não foi possível reverter {id}: {error}",
                        id = shown_id,
                        error = error
                    ),
                    cx,
                ),
            })
            .log_err();
        })
        .detach();
    }

    /// Picks a newer `.lfp` for the managed plugin `id` and updates it off the
    /// UI thread. The chosen package goes through the same trust store and
    /// verification as an install, and must carry the same id and a strictly
    /// newer dot-numeric version. The replaced version stays in `<id>.prev`.
    fn wasm_update(&mut self, id: &str, cx: &mut Context<Self>) {
        {
            let state = self.plugins.state.borrow();
            if !state.managed_busy.is_empty() || state.managed.get(id).is_none() {
                return;
            }
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(tf!(
                "Escolher pacote .lfp para atualizar {id}…",
                id = id
            ))),
        });
        let id = id.to_string();
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let package = absolute(&path);
            let marked = this.update(cx, |page, _cx| {
                let mut state = page.plugins.state.borrow_mut();
                if !state.managed_busy.is_empty() {
                    return false;
                }
                state.managed_busy.push(id.clone());
                state.confirm_uninstall = None;
                true
            });
            if !matches!(marked, Ok(true)) {
                return;
            }
            let config_dir = paths::active_config_dir();
            let task_id = id.clone();
            let outcome = cx
                .background_spawn(async move {
                    update_managed_from_package(&config_dir, &task_id, &package)
                })
                .await;
            this.update(cx, |page, cx| match outcome {
                Ok(outcome) => page.wasm_updated(outcome, cx),
                Err(error) => page.fail_managed(
                    &id,
                    tf!(
                        "Não foi possível atualizar {id}: {error}",
                        id = id,
                        error = error
                    ),
                    cx,
                ),
            })
            .log_err();
        })
        .detach();
    }

    fn wasm_uninstalled(&mut self, outcome: UninstallOutcome, cx: &mut Context<Self>) {
        let id = outcome.id.clone();
        let version = outcome.version.clone();
        {
            let mut state = self.plugins.state.borrow_mut();
            apply_uninstall_outcome(&mut state, &outcome);
        }
        let mut message = tf!(
            "Plugin desinstalado: {id} {version}",
            id = id,
            version = version
        );
        append_warnings(&mut message, &outcome.warnings);
        self.status = Some((message, false));
        finish_managed_refresh(cx);
    }

    fn wasm_updated(&mut self, outcome: UpdateOutcome, cx: &mut Context<Self>) {
        let id = outcome.record.id.clone();
        let old = outcome.previous_version.clone();
        let new = outcome.new_version.clone();
        {
            let mut state = self.plugins.state.borrow_mut();
            apply_update_outcome(&mut state, &outcome);
        }
        let mut message = tf!(
            "Plugin atualizado: {id} {old} → {new}",
            id = id,
            old = old,
            new = new
        );
        append_warnings(&mut message, &outcome.warnings);
        self.status = Some((message, false));
        finish_managed_refresh(cx);
        let enabled = self
            .plugins
            .state
            .borrow()
            .config
            .wasm_plugin(&id)
            .is_some_and(|plugin| plugin.enabled);
        if enabled {
            self.wasm_read(id, false, cx);
        }
    }

    fn wasm_rolled_back(&mut self, outcome: RollbackOutcome, cx: &mut Context<Self>) {
        let id = outcome.record.id.clone();
        let from = outcome.from_version.clone();
        let to = outcome.to_version.clone();
        {
            let mut state = self.plugins.state.borrow_mut();
            apply_rollback_outcome(&mut state, &outcome);
        }
        let mut message = tf!(
            "Plugin revertido: {id} {from} → {to}",
            id = id,
            from = from,
            to = to
        );
        append_warnings(&mut message, &outcome.warnings);
        self.status = Some((message, false));
        finish_managed_refresh(cx);
        let enabled = self
            .plugins
            .state
            .borrow()
            .config
            .wasm_plugin(&id)
            .is_some_and(|plugin| plugin.enabled);
        if enabled {
            self.wasm_read(id, false, cx);
        }
    }

    /// Shows why a managed operation failed and makes the row's buttons
    /// usable again; nothing in the list or on disk was changed.
    fn fail_managed(&mut self, id: &str, message: String, cx: &mut Context<Self>) {
        self.clear_managed_busy(id);
        self.status = Some((message, true));
        cx.notify();
    }

    fn clear_managed_busy(&mut self, id: &str) {
        let mut state = self.plugins.state.borrow_mut();
        state.managed_busy.retain(|busy| busy != id);
        if state.confirm_uninstall.as_deref() == Some(id) {
            state.confirm_uninstall = None;
        }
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
            *state.wasm_generation.entry(id.to_string()).or_insert(0) += 1;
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
        let generation = {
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
            state.wasm_generation.get(&id).copied().unwrap_or(0)
        };
        cx.notify();
        cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
            let asked = id.clone();
            let outcome = cx
                .background_spawn(async move { read_wasm_fields(&plugin, &asked) })
                .await;
            this.update(cx, |page, cx| {
                let mut state = page.plugins.state.borrow_mut();
                state.wasm_reading.retain(|reading| reading != &id);
                // A component replaced or removed while this read was on its
                // way must not receive fields read from the old one.
                let current = state.wasm_generation.get(&id).copied().unwrap_or(0);
                if current == generation && state.config.wasm_plugin(&id).is_some() {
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

/// What installing an `.lfp` package put on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InstalledPackage {
    /// The id in the package's `plugin.toml`.
    id: String,
    /// The version in the package's `plugin.toml`.
    version: String,
    /// The directory the package was unpacked into.
    final_dir: PathBuf,
    /// How the package's checksums and publisher signature verified.
    status: TrustStatus,
}

/// What a Settings install produced: the unpacked package and the registry
/// snapshot saved to disk, so the card can show the new managed metadata
/// without reading the file again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ManagedInstallOutcome {
    package: InstalledPackage,
    registry: InstalledRegistry,
}

/// The status line shown after a package was installed: a valid signature
/// names the trusted publisher, an untrusted one shows the fingerprint to
/// compare, and an unsigned package says the publisher cannot be verified.
/// The UI draws anything that is not trusted with the warning colour.
fn install_status_message(id: &str, status: &TrustStatus) -> String {
    match status {
        TrustStatus::SignedTrusted { name, fingerprint } => tf!(
            "Pacote instalado: {id}. Assinatura válida: {name} ({fingerprint}).",
            id = id,
            name = name,
            fingerprint = short_fingerprint(fingerprint)
        ),
        TrustStatus::SignedUntrusted { fingerprint } => tf!(
            "Pacote instalado: {id}. Assinado, mas o publicador não é confiável (impressão digital {fingerprint}).",
            id = id,
            fingerprint = short_fingerprint(fingerprint)
        ),
        TrustStatus::Unsigned | TrustStatus::ChecksumsOnly => tf!(
            "Pacote instalado: {id}. O pacote não é assinado: o publicador não pode ser verificado.",
            id = id
        ),
    }
}

/// Adds the installed package's directory to `[[wasm]]`, or points an entry
/// with the same id at it and enables it, as the CLI installer does.
fn register_installed(file: &mut PluginsFile, installed: &InstalledPackage) {
    if let Some(existing) = file
        .wasm
        .iter_mut()
        .find(|plugin| plugin.id == installed.id)
    {
        existing.path = installed.final_dir.clone();
        existing.enabled = true;
    } else {
        file.wasm.push(WasmPlugin {
            id: installed.id.clone(),
            path: installed.final_dir.clone(),
            enabled: true,
        });
    }
}

/// Installs the `.lfp` package at `package` into `install_root/<id>/`.
///
/// The shared package crate verifies the archive first (safe names, required
/// files, manifest, SHA-256 checksums and, when present, the Ed25519
/// publisher signature against `trust`), then unpacks the verified bytes into
/// a staging directory beside the destination and swaps it into place with
/// the previous plugin kept in a backup until the swap has succeeded. On any
/// failure the staging directory is removed and an existing plugin is left as
/// it was. `META-INF/` files are not installed: only verified payload files
/// land under `install_root/<id>/`, with the component at `dist/<id>.wasm`.
fn install_package(
    package: &Path,
    install_root: &Path,
    trust: &TrustStore,
) -> Result<InstalledPackage, String> {
    let installed =
        unpack_package(package, install_root, trust).map_err(|error| error.to_string())?;
    Ok(InstalledPackage {
        id: installed.summary.manifest.id,
        version: installed.summary.manifest.version,
        final_dir: installed.final_dir,
        status: installed.summary.status,
    })
}

/// Installs a package for the Settings page and records its metadata in
/// `<config_dir>/plugins/wasm/installed.toml`, so packages installed here are
/// managed by `noh plugin list`, `update`, `rollback` and `uninstall` too.
///
/// The source is recorded as `settings:<absolute package path>`. The registry
/// is loaded (and validated) before unpacking, so a corrupt registry refuses
/// the install before anything on disk changes; the package is then unpacked
/// with [`install_package`] and the metadata is saved before this returns
/// (a registry write failure is reported as an install error). A fresh
/// install/reinstall clears any rollback point from an earlier update and
/// removes its `<id>.prev` backup, like `noh plugin install`.
///
/// `config_dir` is a parameter so tests can point it at a scratch config and
/// never touch the active profile; `wasm_install_package` passes
/// `paths::active_config_dir()`.
fn install_managed_package(
    package: &Path,
    config_dir: &Path,
    trust: &TrustStore,
) -> Result<ManagedInstallOutcome, String> {
    let install_root = config_dir.join("plugins").join("wasm");
    let mut registry = InstalledRegistry::load(&install_root).map_err(|error| error.to_string())?;
    let package = std::path::absolute(package).unwrap_or_else(|_| package.to_path_buf());
    let package_sha256 = sha256_file(&package).map_err(|error| error.to_string())?;
    let installed = install_package(&package, &install_root, trust)?;
    let source = format!("settings:{}", package.display());
    let stale_backup = registry
        .get(&installed.id)
        .and_then(|old| old.previous.as_ref())
        .and_then(|_| backup_dir(&install_root, &installed.id));
    let record = InstalledPlugin::from_verified(
        &installed.id,
        &installed.version,
        &installed.status,
        &installed.final_dir,
        source,
        package_sha256,
        now_unix_seconds(),
    );
    registry.upsert(record);
    registry.save(&install_root).map_err(|error| {
        format!(
            "the package was unpacked, but its installed metadata could not be recorded in {}: {error}",
            installed_registry_path(&install_root).display(),
        )
    })?;
    if let Some(path) = stale_backup {
        let _ = std::fs::remove_dir_all(path);
    }
    Ok(ManagedInstallOutcome {
        package: installed,
        registry,
    })
}

/// Where the Settings page keeps managed plugins and their registry inside a
/// config directory: `<config>/plugins/wasm` and `<config>/plugins.toml`.
fn managed_paths(config_dir: &Path) -> (PathBuf, PathBuf) {
    (
        config_dir.join("plugins").join("wasm"),
        config_dir.join("plugins.toml"),
    )
}

/// The active profile's WASM install root, where managed plugins live.
fn wasm_install_root() -> PathBuf {
    paths::active_config_dir().join("plugins").join("wasm")
}

/// The origin shown for a managed plugin. Settings installs record
/// `settings:<absolute path>` so the CLI can reuse it; the user-facing source
/// is the path itself, while `https://` URLs and plain paths stay as recorded.
fn managed_source_display(source: &str) -> &str {
    source.strip_prefix("settings:").unwrap_or(source)
}

fn short_fingerprint_or_unknown(fingerprint: Option<&str>) -> &str {
    fingerprint.map(short_fingerprint).unwrap_or("?")
}

/// Signature state of a managed plugin in the user's language: trusted
/// publishers by name and short fingerprint, untrusted signers by short
/// fingerprint, and a visible warning for unsigned / checksums-only packages.
fn managed_signature_label(record: &InstalledPlugin) -> String {
    match record.signature {
        InstalledSignature::Trusted => tf!(
            "Assinatura confiável: {name} ({fingerprint})",
            name = record.signer.as_deref().unwrap_or("?"),
            fingerprint = short_fingerprint_or_unknown(record.fingerprint.as_deref())
        ),
        InstalledSignature::Untrusted => format!(
            "⚠ {}",
            tf!(
                "Assinatura não confiável: {fingerprint}",
                fingerprint = short_fingerprint_or_unknown(record.fingerprint.as_deref())
            )
        ),
        InstalledSignature::ChecksumsOnly => {
            format!("⚠ {}", t!("Sem assinatura (somente checksums)"))
        }
        InstalledSignature::Unsigned => format!("⚠ {}", t!("Sem assinatura (pacote legado)")),
    }
}

/// The compact metadata line shown under a managed plugin's path: version,
/// origin, signature state and — when an update kept one — the rollback
/// version, shown only while the `<id>.prev` backup is actually usable.
/// Unmanaged plugins show a short dev notice instead.
fn managed_metadata_line(record: &InstalledPlugin, rollback_ready: bool) -> String {
    let mut parts = vec![
        format!("{} {}", t!("Versão"), record.version),
        tf!(
            "Origem: {source}",
            source = managed_source_display(&record.source)
        ),
        managed_signature_label(record),
    ];
    if rollback_ready && let Some(previous) = &record.previous {
        parts.push(tf!(
            "Versão anterior: {version}",
            version = previous.version
        ));
    }
    parts.join(" · ")
}

/// An entry path made absolute: relative paths in `plugins.toml` are relative
/// to that file's folder, as the explorer resolves them.
fn plugin_entry_path(plugin: &WasmPlugin, plugins_path: &Path) -> PathBuf {
    let path = if plugin.path.is_absolute() {
        plugin.path.clone()
    } else {
        match plugins_path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(&plugin.path),
            _ => plugin.path.clone(),
        }
    };
    std::path::absolute(&path).unwrap_or(path)
}

/// A display-side path comparison that does no filesystem I/O (the row is
/// rebuilt on the UI thread). Managed actions re-check with the
/// canonicalising [`same_location`] before touching anything.
fn same_text_location(left: &Path, right: &Path) -> bool {
    let left = std::path::absolute(left).unwrap_or_else(|_| left.to_path_buf());
    let right = std::path::absolute(right).unwrap_or_else(|_| right.to_path_buf());
    let left = left.to_string_lossy().replace('\\', "/");
    let right = right.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

/// Whether a `[[wasm]]` entry is the managed install of `record`: the entry
/// must point at `<install root>/<id>`, and the metadata's recorded directory
/// (when present) must name that same managed folder. An entry pointing at a
/// dev build elsewhere stays unmanaged even if an old record reuses its id.
fn is_managed_entry(
    plugin: &WasmPlugin,
    record: &InstalledPlugin,
    install_root: &Path,
    plugins_path: &Path,
) -> bool {
    let expected = install_root.join(&plugin.id);
    let entry = plugin_entry_path(plugin, plugins_path);
    let recorded = record.install_dir.as_deref().unwrap_or(&expected);
    same_text_location(&entry, &expected) && same_text_location(recorded, &expected)
}

/// Refuses to change `[[wasm]]` entries for `id` when any of them points
/// somewhere other than the managed folder `<install root>/<id>` (for example
/// a dev build that reused the id).
fn ensure_plugins_entry_matches(
    plugins: &PluginsFile,
    plugins_path: &Path,
    id: &str,
    expected_dir: &Path,
) -> Result<(), String> {
    for entry in plugins.wasm.iter().filter(|plugin| plugin.id == id) {
        let entry_path = plugin_entry_path(entry, plugins_path);
        if !same_location(&entry_path, expected_dir) {
            return Err(format!(
                "the plugins.toml entry for {id} points to {}, not the managed install directory {}; refusing to change it",
                entry.path.display(),
                expected_dir.display()
            ));
        }
    }
    Ok(())
}

/// Managed ids whose `<id>.prev` backup is present and is the recorded
/// previous version. Reads the backup manifest on a background thread.
fn rollback_ready_ids(install_root: &Path, registry: &InstalledRegistry) -> HashSet<String> {
    registry
        .plugins()
        .iter()
        .filter(|record| verify_rollback_backup(install_root, record).is_ok())
        .map(|record| record.id.clone())
        .collect()
}

/// What uninstalling a managed plugin through Settings changed. `plugins` and
/// `registry` are the snapshots written to disk; `config_dir/plugins.toml` and
/// `installed.toml` already hold them when this is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UninstallOutcome {
    id: String,
    version: String,
    plugins: PluginsFile,
    registry: InstalledRegistry,
    /// Whether the plugin directory was moved aside and removed.
    removed_dir: bool,
    /// Whether an `<id>.prev` rollback backup was removed too.
    removed_backup: bool,
    /// Non-fatal cleanup problems; the uninstall itself succeeded.
    warnings: Vec<String>,
}

/// Updates the managed plugin `id` in `config_dir/plugins/wasm` from `package`.
///
/// Trust comes from `<config_dir>/trusted-keys.toml`, exactly as for an
/// install. Any `[[wasm]]` entry for `id` must point at the managed folder (or
/// be absent, for an unregistered managed leftover). The package is verified,
/// required to carry the same id and a strictly newer dot-numeric version, and
/// swapped in by [`update_installed`]; `plugins.toml` is unchanged because the
/// managed path stays the same.
fn update_managed_from_package(
    config_dir: &Path,
    id: &str,
    package: &Path,
) -> Result<UpdateOutcome, String> {
    let trust = TrustStore::load(&trusted_keys_path(config_dir))
        .map_err(|error| format!("trusted keys could not be read: {error}"))?;
    let (install_root, plugins_path) = managed_paths(config_dir);
    let plugins = plugins_file::load(&plugins_path)
        .map_err(|error| format!("cannot read {}: {error}", plugins_path.display()))?;
    ensure_plugins_entry_matches(&plugins, &plugins_path, id, &install_root.join(id))?;
    let package = std::path::absolute(package).unwrap_or_else(|_| package.to_path_buf());
    let source = format!("settings:{}", package.display());
    update_installed(&install_root, id, &package, &trust, source)
}

/// Rolls the managed plugin `id` in `config_dir/plugins/wasm` back to its
/// `<id>.prev` backup. `plugins.toml` is only read: any entry for `id` must
/// point at the managed folder, and the entry itself is unchanged.
fn rollback_managed_plugin(config_dir: &Path, id: &str) -> Result<RollbackOutcome, String> {
    let (install_root, plugins_path) = managed_paths(config_dir);
    let plugins = plugins_file::load(&plugins_path)
        .map_err(|error| format!("cannot read {}: {error}", plugins_path.display()))?;
    ensure_plugins_entry_matches(&plugins, &plugins_path, id, &install_root.join(id))?;
    rollback_installed(&install_root, id)
}

/// Uninstalls the managed plugin `id` from `config_dir/plugins/wasm`:
/// removes its `[[wasm]]` entry from `plugins.toml` (other entries are kept),
/// deletes its install directory and `<id>.prev` backup, and removes its
/// metadata from `installed.toml`. `data/<id>` and `cache/<id>` are kept.
///
/// Only a plugin recorded in `installed.toml`, whose recorded directory is
/// `<install root>/<id>` and whose `[[wasm]]` entries all point there, can be
/// uninstalled. The directories are first moved to hidden trash names inside
/// the install root; if writing `plugins.toml` or `installed.toml` fails they
/// are moved back (and a saved `plugins.toml` is restored), so a failed
/// uninstall leaves the plugin installed.
fn uninstall_managed_plugin(config_dir: &Path, id: &str) -> Result<UninstallOutcome, String> {
    let (install_root, plugins_path) = managed_paths(config_dir);
    let mut registry = InstalledRegistry::load(&install_root).map_err(|error| error.to_string())?;
    let Some(metadata) = registry.get(id).cloned() else {
        return Err(format!(
            "{id} is not a managed plugin installed from a .lfp; refusing to uninstall it (dev/unmanaged entries and their files are left alone)"
        ));
    };
    let expected_dir = install_root.join(id);
    ensure_recorded_dir(&metadata, &expected_dir)?;
    let mut plugins = plugins_file::load(&plugins_path)
        .map_err(|error| format!("cannot read {}: {error}", plugins_path.display()))?;
    ensure_plugins_entry_matches(&plugins, &plugins_path, id, &expected_dir)?;

    let removed = remove_managed_dirs(&install_root, id)?;
    let removed_dir = removed.plugin_removed();
    let removed_backup = removed.backup_removed();
    let before = plugins.clone();
    let had_entry = {
        let count = plugins.wasm.len();
        plugins.wasm.retain(|plugin| plugin.id != id);
        count != plugins.wasm.len()
    };
    if had_entry && let Err(error) = plugins_file::save(&plugins_path, &plugins) {
        return Err(match removed.restore() {
            Ok(()) => format!(
                "cannot write {}: {error}; the plugin was left installed",
                plugins_path.display()
            ),
            Err(restore_error) => format!(
                "cannot write {}: {error}; restoring the plugin directories also failed: {restore_error}",
                plugins_path.display()
            ),
        });
    }
    registry.remove(id);
    if let Err(error) = registry.save(&install_root) {
        let plugins_error = if had_entry {
            plugins_file::save(&plugins_path, &before).err()
        } else {
            None
        };
        let dirs_error = removed.restore().err();
        let mut detail = String::new();
        if let Some(plugins_error) = plugins_error {
            detail.push_str(&format!(
                "; restoring {} also failed: {plugins_error}",
                plugins_path.display()
            ));
        }
        if let Some(dirs_error) = dirs_error {
            detail.push_str(&format!(
                "; restoring the plugin directories also failed: {dirs_error}"
            ));
        }
        return Err(format!(
            "cannot write {}: {error}; the plugin was left installed{detail}",
            installed_registry_path(&install_root).display()
        ));
    }
    let warnings = removed.finish();
    Ok(UninstallOutcome {
        id: id.to_owned(),
        version: metadata.version,
        plugins,
        registry,
        removed_dir,
        removed_backup,
        warnings,
    })
}

/// Appends non-fatal warnings to a success status line.
fn append_warnings(message: &mut String, warnings: &[String]) {
    for warning in warnings {
        message.push_str(&format!(" · {warning}"));
    }
}

/// Forgets cached fields and invalidates reads in flight for a WASM plugin
/// whose component changed on disk.
fn invalidate_wasm_reads(state: &mut State, id: &str) {
    *state.wasm_generation.entry(id.to_owned()).or_insert(0) += 1;
    state.wasm_readings.remove(id);
    state.wasm_reading.retain(|reading| reading != id);
}

fn apply_uninstall_outcome(state: &mut State, outcome: &UninstallOutcome) {
    state.config = outcome.plugins.clone();
    state.managed = outcome.registry.clone();
    state.managed_trouble = None;
    state.rollback_ready.remove(&outcome.id);
    state.managed_busy.retain(|busy| busy != &outcome.id);
    if state.confirm_uninstall.as_deref() == Some(outcome.id.as_str()) {
        state.confirm_uninstall = None;
    }
    invalidate_wasm_reads(state, &outcome.id);
    state.trouble = None;
}

fn apply_update_outcome(state: &mut State, outcome: &UpdateOutcome) {
    let id = outcome.record.id.clone();
    state.managed = outcome.registry.clone();
    state.managed_trouble = None;
    if outcome.record.previous.is_some() {
        state.rollback_ready.insert(id.clone());
    } else {
        state.rollback_ready.remove(&id);
    }
    state.managed_busy.retain(|busy| busy != &id);
    if state.confirm_uninstall.as_deref() == Some(id.as_str()) {
        state.confirm_uninstall = None;
    }
    invalidate_wasm_reads(state, &id);
    state.trouble = None;
}

fn apply_rollback_outcome(state: &mut State, outcome: &RollbackOutcome) {
    let id = outcome.record.id.clone();
    state.managed = outcome.registry.clone();
    state.managed_trouble = None;
    state.rollback_ready.remove(&id);
    state.managed_busy.retain(|busy| busy != &id);
    if state.confirm_uninstall.as_deref() == Some(id.as_str()) {
        state.confirm_uninstall = None;
    }
    invalidate_wasm_reads(state, &id);
    state.trouble = None;
}

/// Drops every cache that could still hold the replaced/removed component:
/// WASM content hosts, both TC and WASM file-system roots, and the explorer's
/// windows. The next listing/column read opens the plugin from disk again.
fn finish_managed_refresh(cx: &mut Context<SettingsPage>) {
    crate::explorer::wasm_content::invalidate();
    crate::explorer::wfx::invalidate_roots();
    cx.refresh_windows();
    cx.notify();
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
    use nohrs_plugin_host::PluginManifest;
    use nohrs_plugin_package::{PackageEntry, PreviousInstall, SigningKey, write_package};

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

    fn lfp_manifest(id: &str, kinds: &str) -> String {
        format!(
            "[plugin]\nid = \"{id}\"\nname = \"Test plugin\"\nversion = \"1.0.0\"\napi = \"0.2\"\nkinds = [{kinds}]\n"
        )
    }

    fn lfp_scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("nohrs-pages-lfp-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// Calls the installer with an empty trust store, for the packages that
    /// are unsigned or whose trust is not what the test is about.
    fn install(package: &Path, install_root: &Path) -> Result<InstalledPackage, String> {
        install_package(package, install_root, &TrustStore::default())
    }

    /// Writes a package through the shared writer: always checksummed, signed
    /// when `signing` is given.
    fn write_sealed_lfp(path: &Path, id: &str, component: &[u8], signing: Option<&SigningKey>) {
        write_sealed_lfp_version(path, id, "1.0.0", component, signing);
    }

    fn write_sealed_lfp_version(
        path: &Path,
        id: &str,
        version: &str,
        component: &[u8],
        signing: Option<&SigningKey>,
    ) {
        let manifest = format!(
            "[plugin]\nid = \"{id}\"\nname = \"Test plugin\"\nversion = \"{version}\"\napi = \"0.2\"\nkinds = [\"content\"]\n"
        );
        let entries = [
            PackageEntry::new("plugin.toml", manifest.into_bytes()),
            PackageEntry::new("component.wasm", component.to_vec()),
            PackageEntry::new("README.md", b"read me".to_vec()),
        ];
        write_package(path, &entries, signing).unwrap();
    }

    /// Saves a trust store holding `key` as `BoBO` at
    /// `<config>/trusted-keys.toml`, where Settings installs and updates load
    /// it from.
    fn store_trusted_key(config: &Path, key: &SigningKey) -> TrustStore {
        let mut store = TrustStore::default();
        store.trust("BoBO", &key.public_key());
        std::fs::create_dir_all(config).unwrap();
        store.save(&trusted_keys_path(config)).unwrap();
        store
    }

    /// Adds `package`'s directory to `<config>/plugins.toml` (creating the
    /// file if needed) through the same registration the card uses.
    fn register_in_plugins(config: &Path, package: &InstalledPackage) {
        let plugins_path = config.join("plugins.toml");
        let mut file = plugins_file::load(&plugins_path).unwrap();
        register_installed(&mut file, package);
        std::fs::create_dir_all(config).unwrap();
        plugins_file::save(&plugins_path, &file).unwrap();
    }

    /// A metadata record for display tests; `previous` is added by callers.
    fn test_record(
        id: &str,
        version: &str,
        signature: InstalledSignature,
        fingerprint: Option<&str>,
        signer: Option<&str>,
        install_dir: &Path,
        source: &str,
    ) -> InstalledPlugin {
        InstalledPlugin {
            id: id.into(),
            version: version.into(),
            source: source.into(),
            sha256: "a".repeat(64),
            signature,
            fingerprint: fingerprint.map(str::to_owned),
            signer: signer.map(str::to_owned),
            installed_at: 1_767_000_000,
            install_dir: Some(install_dir.to_path_buf()),
            previous: None,
        }
    }

    /// Writes a zip (`.lfp`) with these entries, in order, under the raw names
    /// given: the writer is deliberately not asked to sanitise them.
    fn write_lfp(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write as _;
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    /// Reads a package, lets `edit` change its zip entries and writes it back
    /// under the same path, to build tampered variants of a valid package.
    fn rewrite_lfp(path: &Path, edit: impl FnOnce(&mut Vec<(String, Vec<u8>)>)) {
        use std::io::Read as _;
        let file = std::fs::File::open(path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            entries.push((entry.name().to_owned(), bytes));
        }
        edit(&mut entries);
        let borrowed: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect();
        write_lfp(path, &borrowed);
    }

    /// The entries directly under `directory` whose names begin with a dot:
    /// staging and backup directories are never left behind.
    fn dotted_entries(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.starts_with('.'))
            .collect();
        names.sort();
        names
    }

    /// An installed package lands in `<root>/<id>/` with its component under
    /// `dist/<id>.wasm`, beside the manifest and optional files, and replaces
    /// the plugin already installed under that id without leaving staging or
    /// backup directories behind.
    #[test]
    fn installing_a_package_replaces_the_plugin_installed_under_the_same_id() {
        let scratch = lfp_scratch("replace");
        let install_root = scratch.join("wasm");
        let package = scratch.join("linecount-1.0.0.lfp");
        let manifest = lfp_manifest("linecount", "\"content\"");
        write_lfp(
            &package,
            &[
                ("plugin.toml", manifest.as_bytes()),
                ("component.wasm", b"new-component"),
                ("README.md", b"read me"),
                ("LICENSE", b"MIT"),
                ("icon.png", b"png"),
                ("i18n/pt.toml", b"name = \"Line count\""),
                ("assets/", b""),
            ],
        );
        // The plugin already installed under the same id, with a file the new
        // package does not ship.
        let previous = install_root.join("linecount");
        std::fs::create_dir_all(previous.join("dist")).unwrap();
        std::fs::write(
            previous.join("dist").join("linecount.wasm"),
            b"old-component",
        )
        .unwrap();
        std::fs::write(
            previous.join("plugin.toml"),
            lfp_manifest("linecount", "\"content\""),
        )
        .unwrap();
        std::fs::write(previous.join("old-only.txt"), b"old").unwrap();

        let installed = install(&package, &install_root).unwrap();
        assert_eq!(installed.id, "linecount");
        let final_dir = &installed.final_dir;
        assert_eq!(
            final_dir,
            &std::path::absolute(&install_root)
                .unwrap()
                .join("linecount")
        );
        assert_eq!(
            std::fs::read(final_dir.join("dist").join("linecount.wasm")).unwrap(),
            b"new-component"
        );
        assert!(
            !final_dir.join("component.wasm").exists(),
            "the component lives under dist/<id>.wasm"
        );
        assert!(
            !final_dir.join("old-only.txt").exists(),
            "files of the previous install are gone"
        );
        assert_eq!(
            std::fs::read_to_string(final_dir.join("plugin.toml")).unwrap(),
            manifest
        );
        assert_eq!(
            std::fs::read(final_dir.join("README.md")).unwrap(),
            b"read me"
        );
        assert_eq!(std::fs::read(final_dir.join("LICENSE")).unwrap(), b"MIT");
        assert_eq!(std::fs::read(final_dir.join("icon.png")).unwrap(), b"png");
        assert_eq!(
            std::fs::read_to_string(final_dir.join("i18n").join("pt.toml")).unwrap(),
            "name = \"Line count\""
        );
        assert_eq!(
            PluginManifest::load(final_dir).unwrap().id,
            "linecount",
            "the installed directory is a plugin the host can load"
        );
        assert_eq!(
            dotted_entries(&install_root),
            Vec::<String>::new(),
            "staging and backup directories are removed"
        );

        // The same package also installs into a root where nothing is there
        // yet (the first install of a plugin).
        std::fs::remove_dir_all(final_dir).unwrap();
        let installed = install(&package, &install_root).unwrap();
        assert_eq!(
            std::fs::read(installed.final_dir.join("dist").join("linecount.wasm")).unwrap(),
            b"new-component"
        );
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// Content, viewer and file system packages, alone or combined, are all
    /// accepted and get their component under `dist/<id>.wasm`.
    #[test]
    fn packages_of_every_supported_kind_are_installed() {
        let scratch = lfp_scratch("kinds");
        let install_root = scratch.join("wasm");
        for (id, kinds) in [
            ("content_demo", "\"content\""),
            ("viewer_demo", "\"viewer\""),
            ("fs_demo", "\"fs\""),
            ("multi_demo", "\"content\", \"viewer\", \"fs\""),
        ] {
            let package = scratch.join(format!("{id}.lfp"));
            let manifest = lfp_manifest(id, kinds);
            write_lfp(
                &package,
                &[
                    ("plugin.toml", manifest.as_bytes()),
                    ("component.wasm", b"component"),
                ],
            );
            let installed =
                install(&package, &install_root).unwrap_or_else(|error| panic!("{id}: {error}"));
            assert_eq!(installed.id, id);
            assert_eq!(
                std::fs::read(installed.final_dir.join("dist").join(format!("{id}.wasm"))).unwrap(),
                b"component"
            );
        }
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// A package with a traversal, absolute, drive-letter or otherwise unsafe
    /// entry name is refused before the existing plugin is touched, and the
    /// staging directory is cleaned up.
    #[test]
    fn an_unsafe_package_entry_is_refused_and_keeps_the_installed_plugin() {
        let scratch = lfp_scratch("unsafe");
        let install_root = scratch.join("wasm");
        let existing = install_root.join("demo");
        std::fs::create_dir_all(existing.join("dist")).unwrap();
        std::fs::write(existing.join("dist").join("demo.wasm"), b"old-component").unwrap();
        std::fs::write(
            existing.join("plugin.toml"),
            lfp_manifest("demo", "\"content\""),
        )
        .unwrap();
        let manifest = lfp_manifest("demo", "\"content\"");
        let unsafe_names = [
            "../evil.txt",
            "../../evil.txt",
            "/absolute.txt",
            "\\absolute.txt",
            "dir\\evil.txt",
            "C:evil.txt",
            "a/../evil.txt",
            "a/./evil.txt",
            "a//evil.txt",
            "./evil.txt",
            "..",
            ".",
            "../evil/",
            "./",
        ];
        for (index, bad) in unsafe_names.iter().enumerate() {
            let package = scratch.join(format!("unsafe-{index}.lfp"));
            write_lfp(
                &package,
                &[
                    ("plugin.toml", manifest.as_bytes()),
                    ("component.wasm", b"new-component"),
                    (bad, b"evil"),
                ],
            );
            let error =
                install(&package, &install_root).expect_err("an unsafe entry name is refused");
            assert!(error.contains("unsafe path"), "{bad:?}: {error}");
            assert_eq!(
                std::fs::read(existing.join("dist").join("demo.wasm")).unwrap(),
                b"old-component",
                "the installed plugin is untouched after {bad:?}"
            );
            assert!(
                !scratch.join("evil.txt").exists() && !scratch.join("evil").exists(),
                "nothing was written outside the staging directory for {bad:?}"
            );
            assert_eq!(
                dotted_entries(&install_root),
                Vec::<String>::new(),
                "staging is cleaned up after {bad:?}"
            );
        }
        assert!(!nohrs_plugin_package::safe_archive_name(""));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// A package missing its manifest or component, not a zip at all, or with
    /// a manifest the host would not accept is refused, and an existing
    /// plugin is left exactly as it was.
    #[test]
    fn a_broken_package_is_refused_and_keeps_the_installed_plugin() {
        let scratch = lfp_scratch("broken");
        let install_root = scratch.join("wasm");
        let existing = install_root.join("demo");
        std::fs::create_dir_all(existing.join("dist")).unwrap();
        std::fs::write(existing.join("dist").join("demo.wasm"), b"old-component").unwrap();
        std::fs::write(
            existing.join("plugin.toml"),
            lfp_manifest("demo", "\"content\""),
        )
        .unwrap();
        let manifest = lfp_manifest("demo", "\"content\"");

        let cases: Vec<(&str, Vec<(&str, Vec<u8>)>, &str)> = vec![
            (
                "missing-component.lfp",
                vec![
                    ("plugin.toml", manifest.clone().into_bytes()),
                    ("README.md", b"read me".to_vec()),
                ],
                "component.wasm",
            ),
            (
                "missing-manifest.lfp",
                vec![("component.wasm", b"new-component".to_vec())],
                "plugin.toml",
            ),
            (
                "invalid-manifest.lfp",
                vec![
                    ("plugin.toml", b"this is not toml = = =".to_vec()),
                    ("component.wasm", b"new-component".to_vec()),
                ],
                "plugin.toml",
            ),
            (
                "unsupported-kind.lfp",
                vec![
                    (
                        "plugin.toml",
                        lfp_manifest("demo", "\"widget\"").into_bytes(),
                    ),
                    ("component.wasm", b"new-component".to_vec()),
                ],
                "plugin.toml",
            ),
        ];
        for (file_name, entries, expected) in cases {
            let package = scratch.join(file_name);
            let borrowed: Vec<(&str, &[u8])> = entries
                .iter()
                .map(|(name, bytes)| (*name, bytes.as_slice()))
                .collect();
            write_lfp(&package, &borrowed);
            let error = install(&package, &install_root).expect_err("a broken package is refused");
            assert!(error.contains(expected), "{file_name}: {error}");
            assert_eq!(
                std::fs::read(existing.join("dist").join("demo.wasm")).unwrap(),
                b"old-component",
                "{file_name} leaves the installed plugin untouched"
            );
            assert_eq!(
                dotted_entries(&install_root),
                Vec::<String>::new(),
                "{file_name} leaves no staging directory"
            );
        }

        // Not a zip at all.
        let not_a_zip = scratch.join("not-a-zip.lfp");
        std::fs::write(&not_a_zip, b"plain text").unwrap();
        let error = install(&not_a_zip, &install_root).expect_err("not a zip");
        assert!(error.contains("not an .lfp (zip) package"), "{error}");
        assert_eq!(
            std::fs::read(existing.join("dist").join("demo.wasm")).unwrap(),
            b"old-component"
        );
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // A missing package file is an error, not a panic.
        let error = install(&scratch.join("absent.lfp"), &install_root).unwrap_err();
        assert!(error.contains("cannot open"), "{error}");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// Registering an installed package points a new `[[wasm]]` entry at its
    /// directory, and re-points and re-enables an existing entry with the
    /// same id instead of adding a duplicate.
    #[test]
    fn an_installed_package_is_registered_in_plugins_toml() {
        let mut file = PluginsFile::default();
        let first = InstalledPackage {
            id: "demo".into(),
            version: "1.0.0".into(),
            final_dir: PathBuf::from(r"D:\cfg\plugins\wasm\demo"),
            status: TrustStatus::Unsigned,
        };
        register_installed(&mut file, &first);
        assert_eq!(
            file.wasm,
            [WasmPlugin {
                id: "demo".into(),
                path: PathBuf::from(r"D:\cfg\plugins\wasm\demo"),
                enabled: true,
            }]
        );

        file.wasm.push(WasmPlugin {
            id: "other".into(),
            path: PathBuf::from(r"D:\dev\other"),
            enabled: false,
        });
        file.wasm[0].enabled = false;
        file.wasm[0].path = PathBuf::from(r"D:\dev\demo");
        register_installed(&mut file, &first);
        assert_eq!(file.wasm.len(), 2, "no duplicate entry for the same id");
        assert_eq!(file.wasm[0].path, first.final_dir);
        assert!(file.wasm[0].enabled, "installing enables the plugin");
        assert_eq!(
            file.wasm[1],
            WasmPlugin {
                id: "other".into(),
                path: PathBuf::from(r"D:\dev\other"),
                enabled: false,
            },
            "other entries are left alone"
        );
    }

    /// Packages installed through the Settings path
    /// (`install_managed_package`, which `wasm_install_package` calls) record
    /// their metadata in `<config>/plugins/wasm/installed.toml` with a
    /// `settings:` source, so the CLI can list, update, roll back and
    /// uninstall them too. A corrupt registry refuses the install before the
    /// package is unpacked. The scratch config is never the active profile.
    #[test]
    fn settings_install_records_managed_metadata_for_the_cli() {
        let scratch = lfp_scratch("settings-record");
        let config = scratch.join("config");
        let install_root = config.join("plugins").join("wasm");
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        let package = scratch.join("demo-1.0.0.lfp");
        write_sealed_lfp(&package, "demo", b"component", Some(&key));
        let mut store = TrustStore::default();
        store.trust("BoBO", &public);

        let outcome = install_managed_package(&package, &config, &store).unwrap();
        assert_eq!(
            outcome
                .registry
                .get("demo")
                .map(|record| record.version.as_str()),
            Some("1.0.0"),
            "the returned registry is the one saved to disk"
        );
        let installed = outcome.package;
        assert_eq!(installed.id, "demo");
        assert_eq!(installed.version, "1.0.0");
        let package_abs = std::path::absolute(&package).unwrap();
        let registry = InstalledRegistry::load(&install_root).unwrap();
        let record = registry.get("demo").unwrap();
        assert_eq!(record.version, "1.0.0");
        assert_eq!(record.source, format!("settings:{}", package_abs.display()));
        assert_eq!(
            record.sha256,
            nohrs_plugin_package::sha256_file(&package).unwrap()
        );
        assert_eq!(
            record.signature,
            nohrs_plugin_package::InstalledSignature::Trusted
        );
        assert_eq!(record.fingerprint.as_deref(), Some(public.fingerprint()));
        assert_eq!(record.signer.as_deref(), Some("BoBO"));
        assert_eq!(
            record.install_dir.as_deref(),
            Some(installed.final_dir.as_path())
        );
        assert!(record.previous.is_none());
        assert!(installed.final_dir.join("dist").join("demo.wasm").is_file());
        assert!(installed_registry_path(&install_root).is_file());
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // Reinstalling is a fresh install: one metadata entry, still managed.
        let again = install_managed_package(&package, &config, &store).unwrap();
        assert_eq!(again.package.final_dir, installed.final_dir);
        let registry = InstalledRegistry::load(&install_root).unwrap();
        assert_eq!(registry.len(), 1);
        assert_eq!(
            registry.get("demo").unwrap().source,
            format!("settings:{}", package_abs.display())
        );

        // A corrupt registry refuses the install before anything is unpacked.
        let bad_config = scratch.join("bad-config");
        let bad_root = bad_config.join("plugins").join("wasm");
        std::fs::create_dir_all(&bad_root).unwrap();
        std::fs::write(bad_root.join("installed.toml"), b"not toml = =").unwrap();
        let error = install_managed_package(&package, &bad_config, &store).unwrap_err();
        assert!(error.contains("installed registry"), "{error}");
        assert!(!bad_root.join("demo").exists());
        assert_eq!(dotted_entries(&bad_root), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// A signed package's status follows the trust store: untrusted by
    /// default, trusted once the publisher key is in `trusted-keys.toml` (the
    /// store the CLI writes and the app reads). Unsigned packages — with
    /// checksums only, or a legacy zip without `META-INF/` — still install and
    /// are reported as unsigned so the status line warns.
    #[test]
    fn signed_packages_report_trusted_or_untrusted_status_and_unsigned_ones_warn() {
        let scratch = lfp_scratch("trust-status");
        let install_root = scratch.join("wasm");
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        let signed = scratch.join("signed.lfp");
        write_sealed_lfp(&signed, "signed_demo", b"component", Some(&key));

        // Nothing trusted yet: the signature is valid but the publisher is not.
        let empty = TrustStore::default();
        let installed = install_package(&signed, &install_root, &empty).unwrap();
        assert_eq!(installed.id, "signed_demo");
        assert_eq!(
            installed.status,
            TrustStatus::SignedUntrusted {
                fingerprint: public.fingerprint().to_owned()
            }
        );
        let message = install_status_message(&installed.id, &installed.status);
        assert_eq!(
            message,
            tf!(
                "Pacote instalado: {id}. Assinado, mas o publicador não é confiável (impressão digital {fingerprint}).",
                id = "signed_demo",
                fingerprint = public.short_fingerprint()
            )
        );
        assert!(message.contains("signed_demo"), "{message}");
        assert!(message.contains(public.short_fingerprint()), "{message}");
        assert!(
            !message.contains(public.fingerprint()),
            "the toast shows the short fingerprint, not the full one: {message}"
        );

        // A trust store loaded from disk, exactly as `wasm_install_package`
        // does with `<config>/trusted-keys.toml`, makes the publisher trusted.
        let mut store = TrustStore::default();
        store.trust("BoBO", &public);
        let store_path = scratch.join("config").join("trusted-keys.toml");
        store.save(&store_path).unwrap();
        let loaded = TrustStore::load(&store_path).unwrap();
        let installed = install_package(&signed, &install_root, &loaded).unwrap();
        assert_eq!(
            installed.status,
            TrustStatus::SignedTrusted {
                name: "BoBO".into(),
                fingerprint: public.fingerprint().to_owned()
            }
        );
        let message = install_status_message(&installed.id, &installed.status);
        assert_eq!(
            message,
            tf!(
                "Pacote instalado: {id}. Assinatura válida: {name} ({fingerprint}).",
                id = "signed_demo",
                name = "BoBO",
                fingerprint = public.short_fingerprint()
            )
        );
        assert!(message.contains("BoBO"), "{message}");
        assert!(message.contains(public.short_fingerprint()), "{message}");
        assert!(!message.contains(public.fingerprint()), "{message}");
        assert_eq!(
            std::fs::read(installed.final_dir.join("dist/signed_demo.wasm")).unwrap(),
            b"component"
        );

        // Checksums but no signature: installs, reported as checksums-only and
        // warned about as unsigned.
        let checksummed = scratch.join("checksummed.lfp");
        write_sealed_lfp(&checksummed, "checksummed_demo", b"component", None);
        let installed = install_package(&checksummed, &install_root, &loaded).unwrap();
        assert_eq!(installed.status, TrustStatus::ChecksumsOnly);
        let message = install_status_message(&installed.id, &installed.status);
        assert_eq!(
            message,
            tf!(
                "Pacote instalado: {id}. O pacote não é assinado: o publicador não pode ser verificado.",
                id = "checksummed_demo"
            )
        );
        assert!(message.contains("checksummed_demo"), "{message}");
        assert!(message.contains("não é assinado"), "{message}");

        // A legacy zip with no META-INF at all: still installs, flagged as
        // unsigned (not "signed" and not "invalid").
        let legacy = scratch.join("legacy.lfp");
        write_lfp(
            &legacy,
            &[
                (
                    "plugin.toml",
                    lfp_manifest("legacy_demo", "\"content\"").as_bytes(),
                ),
                ("component.wasm", b"legacy component"),
            ],
        );
        let installed = install_package(&legacy, &install_root, &loaded).unwrap();
        assert_eq!(installed.status, TrustStatus::Unsigned);
        assert_eq!(
            install_status_message(&installed.id, &installed.status),
            tf!(
                "Pacote instalado: {id}. O pacote não é assinado: o publicador não pode ser verificado.",
                id = "legacy_demo"
            )
        );
        assert_eq!(
            std::fs::read(installed.final_dir.join("dist/legacy_demo.wasm")).unwrap(),
            b"legacy component"
        );
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// A tampered package is refused before anything is written, leaving the
    /// plugin installed under the same id exactly as it was; a package signed
    /// by a key that is not trusted still installs, but is reported untrusted.
    #[test]
    fn a_tampered_package_is_refused_and_keeps_the_installed_plugin() {
        let scratch = lfp_scratch("tampered-install");
        let install_root = scratch.join("wasm");
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        let mut store = TrustStore::default();
        store.trust("BoBO", &public);

        let good = scratch.join("good.lfp");
        write_sealed_lfp(&good, "demo", b"component v1", Some(&key));
        let installed = install_package(&good, &install_root, &store).unwrap();
        assert!(matches!(
            installed.status,
            TrustStatus::SignedTrusted { .. }
        ));
        let final_dir = installed.final_dir.clone();
        let wasm = final_dir.join("dist").join("demo.wasm");
        assert_eq!(std::fs::read(&wasm).unwrap(), b"component v1");

        // Flip a byte of the component; the checksum no longer matches.
        let tampered = scratch.join("tampered.lfp");
        std::fs::copy(&good, &tampered).unwrap();
        rewrite_lfp(&tampered, |entries| {
            let component = &mut entries
                .iter_mut()
                .find(|(name, _)| name == "component.wasm")
                .unwrap()
                .1;
            let last = component.len() - 1;
            component[last] ^= 0x01;
        });
        let error = install_package(&tampered, &install_root, &store)
            .expect_err("a tampered component is refused");
        assert!(
            error.contains("checksum mismatch for component.wasm"),
            "{error}"
        );
        assert_eq!(std::fs::read(&wasm).unwrap(), b"component v1");
        assert_eq!(
            dotted_entries(&install_root),
            Vec::<String>::new(),
            "nothing is staged for a tampered package"
        );

        // A changed checksum hash breaks the signature over the checksum file.
        let bad_checksum = scratch.join("bad-checksum.lfp");
        std::fs::copy(&good, &bad_checksum).unwrap();
        rewrite_lfp(&bad_checksum, |entries| {
            let checksums = &mut entries
                .iter_mut()
                .find(|(name, _)| name == "META-INF/checksums.sha256")
                .unwrap()
                .1;
            checksums[0] = if checksums[0] == b'0' { b'1' } else { b'0' };
        });
        let error = install_package(&bad_checksum, &install_root, &store)
            .expect_err("a tampered checksum file is refused");
        assert!(error.contains("signature is invalid"), "{error}");
        assert_eq!(std::fs::read(&wasm).unwrap(), b"component v1");
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // An extra payload file is not covered by the checksum listing.
        let extra = scratch.join("extra.lfp");
        std::fs::copy(&good, &extra).unwrap();
        rewrite_lfp(&extra, |entries| {
            entries.push(("evil.txt".into(), b"extra".to_vec()));
        });
        let error = install_package(&extra, &install_root, &store)
            .expect_err("an unlisted file is refused");
        assert!(
            error.contains("evil.txt") && error.contains("not listed"),
            "{error}"
        );
        assert_eq!(std::fs::read(&wasm).unwrap(), b"component v1");
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // Signed by a key the store does not trust: installs, flagged untrusted.
        let other_key = SigningKey::generate().unwrap();
        let untrusted = scratch.join("untrusted.lfp");
        write_sealed_lfp(&untrusted, "demo", b"component v2", Some(&other_key));
        let installed = install_package(&untrusted, &install_root, &store).unwrap();
        assert_eq!(
            installed.status,
            TrustStatus::SignedUntrusted {
                fingerprint: other_key.public_key().fingerprint().to_owned()
            }
        );
        assert_eq!(std::fs::read(&wasm).unwrap(), b"component v2");
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&scratch);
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
            let add_row = groups[3]
                .rows
                .iter()
                .position(|row| row.label == t!("Adicionar plugin WASM…"))
                .expect("the WASM add row is always offered");
            let install_row = groups[3]
                .rows
                .iter()
                .position(|row| row.label == t!("Instalar pacote (.lfp)…"))
                .expect("the WASM package install row is always offered");
            assert!(
                install_row > add_row,
                "the package install row comes after the add row"
            );
            assert_eq!(
                groups[3].rows[install_row].hint,
                Some(SharedString::from(t!(
                    "Instale um pacote .lfp empacotado por noh plugin pack."
                ))),
                "the package install row explains what to pick"
            );
            assert!(
                groups[4].title.is_none(),
                "the import/install card stays last"
            );
        });
    }

    /// Managed metadata names the installed version, origin, signature state
    /// (trusted publisher + short fingerprint, untrusted fingerprint, or an
    /// unsigned warning), and the rollback version when one exists.
    #[test]
    fn managed_metadata_names_version_source_signature_and_previous() {
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        let full = public.fingerprint().to_owned();
        let short = public.short_fingerprint().to_owned();
        let dir = PathBuf::from(r"D:\cfg\plugins\wasm\demo");
        let mut trusted = test_record(
            "demo",
            "1.2.0",
            InstalledSignature::Trusted,
            Some(&full),
            Some("BoBO"),
            &dir,
            r"settings:D:\pkgs\demo-1.2.0.lfp",
        );
        trusted.previous = Some(PreviousInstall {
            version: "1.1.0".into(),
            sha256: "b".repeat(64),
            source: r"https://example.invalid/demo-1.1.0.lfp".into(),
            backup_dir: "demo.prev".into(),
            signature: Some(InstalledSignature::Trusted),
            fingerprint: Some(full.clone()),
            signer: Some("BoBO".into()),
        });
        let line = managed_metadata_line(&trusted, true);
        assert!(line.contains(&format!("{} 1.2.0", t!("Versão"))), "{line}");
        assert!(
            line.contains(&tf!("Origem: {source}", source = r"D:\pkgs\demo-1.2.0.lfp")),
            "{line}"
        );
        assert!(
            !line.contains("settings:"),
            "the internal settings: prefix is not shown: {line}"
        );
        assert!(
            line.contains(&tf!(
                "Assinatura confiável: {name} ({fingerprint})",
                name = "BoBO",
                fingerprint = short
            )),
            "{line}"
        );
        assert!(
            !line.contains(&full),
            "only the short fingerprint is shown: {line}"
        );
        assert!(
            line.contains(&tf!("Versão anterior: {version}", version = "1.1.0")),
            "{line}"
        );
        assert!(
            !line.contains('⚠'),
            "trusted signatures are not warnings: {line}"
        );

        // The previous version is shown only while the rollback backup is
        // usable, and without a previous version there is no previous part.
        let line = managed_metadata_line(&trusted, false);
        assert!(!line.contains("1.1.0"), "{line}");
        assert!(line.contains("1.2.0"), "{line}");
        trusted.previous = None;
        let line = managed_metadata_line(&trusted, true);
        assert!(!line.contains("1.1.0"), "{line}");

        let untrusted = test_record(
            "demo",
            "2.0.0",
            InstalledSignature::Untrusted,
            Some(&full),
            None,
            &dir,
            "https://example.invalid/demo-2.0.0.lfp",
        );
        let line = managed_metadata_line(&untrusted, false);
        assert!(
            line.contains("https://example.invalid/demo-2.0.0.lfp"),
            "URL sources stay whole: {line}"
        );
        assert!(
            line.contains(&format!(
                "⚠ {}",
                tf!(
                    "Assinatura não confiável: {fingerprint}",
                    fingerprint = short
                )
            )),
            "{line}"
        );
        assert!(!line.contains(&full), "{line}");

        let checksums = test_record(
            "demo",
            "3.0.0",
            InstalledSignature::ChecksumsOnly,
            None,
            None,
            &dir,
            r"D:\pkgs\demo-3.0.0.lfp",
        );
        assert!(
            managed_metadata_line(&checksums, false)
                .contains(&format!("⚠ {}", t!("Sem assinatura (somente checksums)"))),
            "{}",
            managed_metadata_line(&checksums, false)
        );
        let legacy = test_record(
            "demo",
            "0.9.0",
            InstalledSignature::Unsigned,
            None,
            None,
            &dir,
            r"D:\pkgs\demo-0.9.0.lfp",
        );
        assert!(
            managed_metadata_line(&legacy, false)
                .contains(&format!("⚠ {}", t!("Sem assinatura (pacote legado)"))),
            "{}",
            managed_metadata_line(&legacy, false)
        );
        assert_eq!(
            managed_source_display(r"settings:D:\pkgs\demo.lfp"),
            r"D:\pkgs\demo.lfp"
        );
        assert_eq!(
            managed_source_display("https://example.invalid/demo.lfp"),
            "https://example.invalid/demo.lfp"
        );
    }

    /// A `[[wasm]]` entry counts as managed only when both it and the
    /// metadata's recorded directory point at `<install root>/<id>`; relative
    /// entries resolve against `plugins.toml`'s folder.
    #[test]
    fn managed_entries_are_recognized_by_their_managed_directory() {
        let root = PathBuf::from(r"D:\cfg\plugins\wasm");
        let plugins_path = PathBuf::from(r"D:\cfg\plugins.toml");
        let record = test_record(
            "demo",
            "1.0.0",
            InstalledSignature::Unsigned,
            None,
            None,
            &root.join("demo"),
            r"D:\pkgs\demo.lfp",
        );
        let managed = WasmPlugin {
            id: "demo".into(),
            path: root.join("demo"),
            enabled: true,
        };
        assert!(is_managed_entry(&managed, &record, &root, &plugins_path));
        let relative = WasmPlugin {
            id: "demo".into(),
            path: PathBuf::from("plugins/wasm/demo"),
            enabled: true,
        };
        assert!(
            is_managed_entry(&relative, &record, &root, &plugins_path),
            "a relative entry resolves against plugins.toml's folder"
        );
        let dev = WasmPlugin {
            id: "demo".into(),
            path: PathBuf::from(r"D:\dev\demo"),
            enabled: true,
        };
        assert!(
            !is_managed_entry(&dev, &record, &root, &plugins_path),
            "a dev build elsewhere is not managed even if an old record reuses the id"
        );
        let elsewhere = test_record(
            "demo",
            "1.0.0",
            InstalledSignature::Unsigned,
            None,
            None,
            Path::new(r"D:\dev\demo"),
            r"D:\pkgs\demo.lfp",
        );
        assert!(
            !is_managed_entry(&managed, &elsewhere, &root, &plugins_path),
            "metadata recorded for another directory does not make the entry managed"
        );
        let other_id = WasmPlugin {
            id: "other".into(),
            path: root.join("other"),
            enabled: true,
        };
        assert!(!is_managed_entry(&other_id, &record, &root, &plugins_path));
    }

    /// Uninstalling a managed plugin removes its `[[wasm]]` entry, install
    /// directory, rollback backup and registry entry while keeping other
    /// entries, `data/` and `cache/`. Unmanaged ids, entries pointing at a
    /// dev directory and metadata naming another directory are refused.
    #[test]
    fn uninstalling_a_managed_plugin_removes_only_its_managed_files() {
        let scratch = lfp_scratch("managed-uninstall");
        let config = scratch.join("config");
        let package = scratch.join("demo-1.0.0.lfp");
        write_sealed_lfp(&package, "demo", b"component", None);
        let first = install_managed_package(&package, &config, &TrustStore::default()).unwrap();
        let installed = first.package;
        let (install_root, plugins_path) = managed_paths(&config);

        // Register it beside an unrelated dev entry.
        let dev_dir = scratch.join("dev-demo");
        std::fs::create_dir_all(dev_dir.join("dist")).unwrap();
        std::fs::write(dev_dir.join("dist").join("dev.wasm"), b"dev").unwrap();
        let mut file = PluginsFile::default();
        register_installed(&mut file, &installed);
        file.wasm.push(WasmPlugin {
            id: "other".into(),
            path: dev_dir.clone(),
            enabled: false,
        });
        plugins_file::save(&plugins_path, &file).unwrap();
        // User data and cache live beside the plugin and are kept.
        std::fs::create_dir_all(install_root.join("data").join("demo")).unwrap();
        std::fs::write(install_root.join("data").join("demo").join("kv"), b"keep").unwrap();
        std::fs::create_dir_all(install_root.join("cache").join("demo")).unwrap();
        std::fs::write(install_root.join("cache").join("demo").join("c"), b"cache").unwrap();

        let outcome = uninstall_managed_plugin(&config, "demo").unwrap();
        assert_eq!(outcome.id, "demo");
        assert_eq!(outcome.version, "1.0.0");
        assert!(outcome.removed_dir);
        assert!(!outcome.removed_backup);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert_eq!(
            outcome.plugins.wasm,
            [WasmPlugin {
                id: "other".into(),
                path: dev_dir.clone(),
                enabled: false,
            }]
        );
        assert!(outcome.registry.get("demo").is_none(), "metadata removed");
        assert_eq!(plugins_file::load(&plugins_path).unwrap(), outcome.plugins);
        assert!(InstalledRegistry::load(&install_root).unwrap().is_empty());
        assert!(!install_root.join("demo").exists());
        assert!(
            dev_dir.join("dist").join("dev.wasm").is_file(),
            "another entry's files stay"
        );
        assert!(install_root.join("data").join("demo").join("kv").is_file());
        assert!(install_root.join("cache").join("demo").join("c").is_file());
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // Applying the outcome to the card's state replaces the config and
        // registry snapshots, clears busy/confirm, bumps the read generation
        // and drops cached fields, while leaving other busy ids alone.
        let mut state = State::default();
        state.managed_busy = vec!["demo".into(), "other".into()];
        state.confirm_uninstall = Some("demo".into());
        state.wasm_readings.insert("demo".into(), Ok(Vec::new()));
        state.wasm_reading.push("demo".into());
        state.wasm_generation.insert("demo".into(), 4);
        apply_uninstall_outcome(&mut state, &outcome);
        assert_eq!(state.config, outcome.plugins);
        assert_eq!(state.managed, outcome.registry);
        assert_eq!(state.managed_busy, vec!["other".to_string()]);
        assert!(state.confirm_uninstall.is_none());
        assert_eq!(state.wasm_generation.get("demo"), Some(&5));
        assert!(!state.wasm_readings.contains_key("demo"));
        assert!(state.wasm_reading.is_empty());

        // Unmanaged dev entries are refused and left untouched.
        let error = uninstall_managed_plugin(&config, "other").unwrap_err();
        assert!(error.contains("not a managed plugin"), "{error}");
        assert!(dev_dir.join("dist").join("dev.wasm").is_file());

        // An unregistered managed leftover (metadata but no `[[wasm]]` entry)
        // can still be uninstalled; the other entry is preserved.
        let again = install_managed_package(&package, &config, &TrustStore::default())
            .unwrap()
            .package;
        assert_eq!(again.id, "demo");
        let outcome = uninstall_managed_plugin(&config, "demo").unwrap();
        assert!(outcome.removed_dir);
        assert_eq!(outcome.plugins.wasm.len(), 1);
        assert_eq!(outcome.plugins.wasm[0].id, "other");
        assert!(!install_root.join("demo").exists());
        assert!(InstalledRegistry::load(&install_root).unwrap().is_empty());

        // A `[[wasm]]` entry pointing at a dev folder instead of the managed
        // one is refused; the managed install and metadata remain.
        let third = install_managed_package(&package, &config, &TrustStore::default())
            .unwrap()
            .package;
        let mut file = plugins_file::load(&plugins_path).unwrap();
        file.wasm.push(WasmPlugin {
            id: "demo".into(),
            path: dev_dir.clone(),
            enabled: true,
        });
        plugins_file::save(&plugins_path, &file).unwrap();
        let error = uninstall_managed_plugin(&config, "demo").unwrap_err();
        assert!(error.contains("points to"), "{error}");
        assert!(
            install_root
                .join("demo")
                .join("dist")
                .join("demo.wasm")
                .is_file()
        );
        assert!(
            InstalledRegistry::load(&install_root)
                .unwrap()
                .get("demo")
                .is_some()
        );

        // Metadata naming another install directory is refused too.
        file.wasm.retain(|plugin| plugin.id != "demo");
        register_installed(&mut file, &third);
        plugins_file::save(&plugins_path, &file).unwrap();
        let mut registry = InstalledRegistry::load(&install_root).unwrap();
        let mut record = registry.get("demo").unwrap().clone();
        record.install_dir = Some(scratch.join("elsewhere"));
        registry.upsert(record);
        registry.save(&install_root).unwrap();
        let error = uninstall_managed_plugin(&config, "demo").unwrap_err();
        assert!(error.contains("records the install directory"), "{error}");
        assert!(
            install_root
                .join("demo")
                .join("dist")
                .join("demo.wasm")
                .is_file()
        );
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// Updating from Settings verifies the chosen package with the trust
    /// store, requires the same id and a newer version, swaps it in and keeps
    /// the replaced version for rollback; refusals change nothing on disk.
    #[test]
    fn updating_and_rolling_back_a_managed_plugin_keeps_a_verified_backup() {
        let scratch = lfp_scratch("managed-update");
        let config = scratch.join("config");
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        let store = store_trusted_key(&config, &key);
        let v1 = scratch.join("demo-1.0.0.lfp");
        write_sealed_lfp_version(&v1, "demo", "1.0.0", b"component v1", Some(&key));
        let first = install_managed_package(&v1, &config, &store).unwrap();
        register_in_plugins(&config, &first.package);
        let (install_root, plugins_path) = managed_paths(&config);
        assert!(rollback_ready_ids(&install_root, &first.registry).is_empty());

        let v2 = scratch.join("demo-2.0.0.lfp");
        write_sealed_lfp_version(&v2, "demo", "2.0.0", b"component v2", Some(&key));
        let updated = update_managed_from_package(&config, "demo", &v2).unwrap();
        assert_eq!(updated.previous_version, "1.0.0");
        assert_eq!(updated.new_version, "2.0.0");
        assert!(updated.warnings.is_empty(), "{:?}", updated.warnings);
        assert_eq!(
            std::fs::read(install_root.join("demo/dist/demo.wasm")).unwrap(),
            b"component v2"
        );
        assert_eq!(
            std::fs::read(install_root.join("demo.prev/dist/demo.wasm")).unwrap(),
            b"component v1"
        );
        let record = updated.registry.get("demo").unwrap();
        assert_eq!(record.version, "2.0.0");
        assert_eq!(
            record.source,
            format!("settings:{}", std::path::absolute(&v2).unwrap().display())
        );
        assert_eq!(record.signature, InstalledSignature::Trusted);
        assert_eq!(record.signer.as_deref(), Some("BoBO"));
        let previous = record.previous.as_ref().unwrap();
        assert_eq!(previous.version, "1.0.0");
        assert_eq!(previous.signature, Some(InstalledSignature::Trusted));
        assert_eq!(previous.signer.as_deref(), Some("BoBO"));
        assert_eq!(previous.fingerprint.as_deref(), Some(public.fingerprint()));
        assert_eq!(
            InstalledRegistry::load(&install_root).unwrap(),
            updated.registry
        );
        let on_disk_plugins = plugins_file::load(&plugins_path).unwrap();
        assert_eq!(on_disk_plugins.wasm.len(), 1);
        assert_eq!(on_disk_plugins.wasm[0].path, install_root.join("demo"));
        assert_eq!(
            rollback_ready_ids(&install_root, &updated.registry),
            HashSet::from(["demo".to_string()])
        );
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        // Updating refreshes the card state: new metadata, rollback point
        // available, cached fields dropped, busy cleared.
        let mut state = State::default();
        state.managed_busy.push("demo".into());
        state.wasm_readings.insert("demo".into(), Ok(Vec::new()));
        state.wasm_reading.push("demo".into());
        state.wasm_generation.insert("demo".into(), 3);
        apply_update_outcome(&mut state, &updated);
        assert_eq!(state.managed, updated.registry);
        assert!(state.rollback_ready.contains("demo"));
        assert!(state.managed_busy.is_empty());
        assert_eq!(state.wasm_generation.get("demo"), Some(&4));
        assert!(!state.wasm_readings.contains_key("demo"));
        assert!(state.wasm_reading.is_empty());

        let registry_before = updated.registry.clone();
        let check_refused = |package: &Path, expected: &[&str]| {
            let error = update_managed_from_package(&config, "demo", package).unwrap_err();
            for needle in expected {
                assert!(error.contains(needle), "{needle:?} missing from {error}");
            }
            assert_eq!(
                std::fs::read(install_root.join("demo/dist/demo.wasm")).unwrap(),
                b"component v2"
            );
            assert_eq!(
                std::fs::read(install_root.join("demo.prev/dist/demo.wasm")).unwrap(),
                b"component v1"
            );
            assert_eq!(
                InstalledRegistry::load(&install_root).unwrap(),
                registry_before
            );
            assert_eq!(dotted_entries(&install_root), Vec::<String>::new());
        };

        let wrong_id = scratch.join("other-3.0.0.lfp");
        write_sealed_lfp_version(&wrong_id, "other", "3.0.0", b"other", Some(&key));
        check_refused(&wrong_id, &["for plugin", "other"]);

        let equal = scratch.join("demo-2.0.0-repack.lfp");
        write_sealed_lfp_version(&equal, "demo", "2.0.0", b"different v2", Some(&key));
        check_refused(&equal, &["already up to date", "2.0.0"]);

        let older = scratch.join("demo-1.5.0.lfp");
        write_sealed_lfp_version(&older, "demo", "1.5.0", b"component v1.5", Some(&key));
        check_refused(&older, &["not newer", "2.0.0"]);

        let tampered = scratch.join("demo-3.0.0.lfp");
        write_sealed_lfp_version(&tampered, "demo", "3.0.0", b"component v3", Some(&key));
        rewrite_lfp(&tampered, |entries| {
            let component = &mut entries
                .iter_mut()
                .find(|(name, _)| name == "component.wasm")
                .unwrap()
                .1;
            component[0] ^= 0x01;
        });
        check_refused(&tampered, &["checksum mismatch for component.wasm"]);

        // A `[[wasm]]` entry pointing at a dev folder is not touched by update.
        let mut file = plugins_file::load(&plugins_path).unwrap();
        let managed_path = file.wasm[0].path.clone();
        file.wasm[0].path = scratch.join("dev-demo");
        plugins_file::save(&plugins_path, &file).unwrap();
        let v3 = scratch.join("demo-3.0.0-good.lfp");
        write_sealed_lfp_version(&v3, "demo", "3.0.0", b"component v3", Some(&key));
        let error = update_managed_from_package(&config, "demo", &v3).unwrap_err();
        assert!(error.contains("points to"), "{error}");
        assert_eq!(
            std::fs::read(install_root.join("demo/dist/demo.wasm")).unwrap(),
            b"component v2"
        );
        assert_eq!(
            std::fs::read(install_root.join("demo.prev/dist/demo.wasm")).unwrap(),
            b"component v1"
        );
        assert_eq!(
            InstalledRegistry::load(&install_root).unwrap(),
            registry_before
        );
        // Put the managed entry back for the rollback.
        file.wasm[0].path = managed_path;
        plugins_file::save(&plugins_path, &file).unwrap();
        let plugins_before_rollback = plugins_file::load(&plugins_path).unwrap();

        let rolled = rollback_managed_plugin(&config, "demo").unwrap();
        assert_eq!(rolled.from_version, "2.0.0");
        assert_eq!(rolled.to_version, "1.0.0");
        assert_eq!(
            std::fs::read(install_root.join("demo/dist/demo.wasm")).unwrap(),
            b"component v1"
        );
        assert!(
            !install_root.join("demo.prev").exists(),
            "the backup is consumed"
        );
        let record = rolled.registry.get("demo").unwrap();
        assert_eq!(record.version, "1.0.0");
        assert!(record.previous.is_none());
        assert_eq!(record.signature, InstalledSignature::Trusted);
        assert_eq!(record.signer.as_deref(), Some("BoBO"));
        assert_eq!(
            InstalledRegistry::load(&install_root).unwrap(),
            rolled.registry
        );
        assert_eq!(
            plugins_file::load(&plugins_path).unwrap(),
            plugins_before_rollback
        );
        assert!(rollback_ready_ids(&install_root, &rolled.registry).is_empty());
        assert_eq!(dotted_entries(&install_root), Vec::<String>::new());

        let mut state = State::default();
        state.rollback_ready.insert("demo".into());
        state.managed_busy.push("demo".into());
        state.wasm_readings.insert("demo".into(), Ok(Vec::new()));
        state.wasm_generation.insert("demo".into(), 8);
        apply_rollback_outcome(&mut state, &rolled);
        assert_eq!(state.managed, rolled.registry);
        assert!(state.rollback_ready.is_empty());
        assert!(state.managed_busy.is_empty());
        assert_eq!(state.wasm_generation.get("demo"), Some(&9));
        assert!(!state.wasm_readings.contains_key("demo"));

        // Nothing left to roll back to; the restored install stays.
        let error = rollback_managed_plugin(&config, "demo").unwrap_err();
        assert!(error.contains("no previous version"), "{error}");
        assert_eq!(
            std::fs::read(install_root.join("demo/dist/demo.wasm")).unwrap(),
            b"component v1"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// The native WASM card shows managed metadata under a managed plugin's
    /// path, marks dev entries as unmanaged, and lists unregistered managed
    /// leftovers so they can be uninstalled; a broken registry is reported
    /// without hiding the dev entries.
    #[gpui::test]
    fn managed_wasm_rows_show_metadata_and_unregistered_leftovers(cx: &mut gpui::TestAppContext) {
        // The card classifies entries written by this profile against the
        // active install root; no file is read or written by this test.
        let install_root = wasm_install_root();
        let key = SigningKey::generate().unwrap();
        let public = key.public_key();
        let full = public.fingerprint().to_owned();
        let short = public.short_fingerprint().to_owned();
        let mut managed = test_record(
            "managed_demo",
            "1.2.3",
            InstalledSignature::Trusted,
            Some(&full),
            Some("BoBO"),
            &install_root.join("managed_demo"),
            r"settings:D:\pkgs\managed_demo-1.2.3.lfp",
        );
        managed.previous = Some(PreviousInstall {
            version: "1.2.2".into(),
            sha256: "b".repeat(64),
            source: r"D:\pkgs\managed_demo-1.2.2.lfp".into(),
            backup_dir: "managed_demo.prev".into(),
            signature: Some(InstalledSignature::Trusted),
            fingerprint: Some(full.clone()),
            signer: Some("BoBO".into()),
        });
        let leftover = test_record(
            "leftover",
            "0.5.0",
            InstalledSignature::ChecksumsOnly,
            None,
            None,
            &install_root.join("leftover"),
            "https://example.invalid/leftover-0.5.0.lfp",
        );

        let page = cx.new(SettingsPage::new);
        page.update(cx, |page, cx| {
            page.show_section(crate::settings::SettingsSection::Plugins, cx);
            {
                let state = page.plugins.state.get_mut();
                state.loaded = true;
                state.loading = false;
                state.config.wasm.push(WasmPlugin {
                    id: "managed_demo".into(),
                    path: install_root.join("managed_demo"),
                    enabled: true,
                });
                state.config.wasm.push(WasmPlugin {
                    id: "dev_demo".into(),
                    path: PathBuf::from(r"D:\dev\dev_demo"),
                    enabled: false,
                });
                state.managed.upsert(managed.clone());
                state.managed.upsert(leftover.clone());
                state.rollback_ready.insert("managed_demo".into());
            }
            let groups = page.groups(crate::settings::SettingsSection::Plugins, cx);
            let card = groups
                .iter()
                .find(|group| group.title == Some(t!("Plugins nativos WASM")))
                .expect("native WASM plugins have their own card");
            let managed_row = card
                .rows
                .iter()
                .find(|row| row.label == "managed_demo")
                .expect("the registered managed plugin has a row");
            let hint = managed_row
                .hint
                .as_ref()
                .expect("the managed row names its path and metadata");
            assert!(
                hint.contains(&install_root.join("managed_demo").display().to_string()),
                "{hint}"
            );
            assert!(hint.contains(&format!("{} 1.2.3", t!("Versão"))), "{hint}");
            assert!(
                hint.contains(&tf!(
                    "Origem: {source}",
                    source = r"D:\pkgs\managed_demo-1.2.3.lfp"
                )),
                "{hint}"
            );
            assert!(!hint.contains("settings:"), "{hint}");
            assert!(
                hint.contains(&tf!(
                    "Assinatura confiável: {name} ({fingerprint})",
                    name = "BoBO",
                    fingerprint = short
                )),
                "{hint}"
            );
            assert!(!hint.contains(&full), "{hint}");
            assert!(
                hint.contains(&tf!("Versão anterior: {version}", version = "1.2.2")),
                "{hint}"
            );

            let dev_hint = card
                .rows
                .iter()
                .find(|row| row.label == "dev_demo")
                .and_then(|row| row.hint.as_ref())
                .expect("the dev plugin has a row");
            assert!(dev_hint.contains(t!("Não gerenciado (dev)")), "{dev_hint}");
            assert!(!dev_hint.contains("Origem:"), "{dev_hint}");
            assert!(!dev_hint.contains("Assinatura"), "{dev_hint}");

            let leftover_hint = card
                .rows
                .iter()
                .find(|row| row.label == "leftover")
                .and_then(|row| row.hint.as_ref())
                .expect("the unregistered managed plugin has a row");
            assert!(
                leftover_hint.contains(t!("Não registrado em plugins.toml")),
                "{leftover_hint}"
            );
            assert!(
                leftover_hint.contains("Origem: https://example.invalid/leftover-0.5.0.lfp"),
                "{leftover_hint}"
            );
            assert!(
                leftover_hint.contains(&format!("⚠ {}", t!("Sem assinatura (somente checksums)"))),
                "{leftover_hint}"
            );
            assert!(
                !card
                    .rows
                    .iter()
                    .any(|row| row.label == t!("Nenhum plugin WASM nativo ainda.")),
                "the card is not empty while managed plugins exist"
            );

            // A broken registry is shown as a trouble row; dev entries remain.
            {
                let state = page.plugins.state.get_mut();
                state.managed = InstalledRegistry::default();
                state.managed_trouble = Some("installed registry is malformed".into());
                state.rollback_ready.clear();
                state
                    .config
                    .wasm
                    .retain(|plugin| plugin.id != "managed_demo");
            }
            let groups = page.groups(crate::settings::SettingsSection::Plugins, cx);
            let card = groups
                .iter()
                .find(|group| group.title == Some(t!("Plugins nativos WASM")))
                .expect("native WASM plugins have their own card");
            let trouble = card
                .rows
                .iter()
                .find(|row| row.label == t!("Registro de plugins instalados"))
                .expect("the registry trouble row is shown");
            let hint = trouble.hint.as_ref().expect("the trouble row says why");
            assert!(hint.contains("installed registry is malformed"), "{hint}");
            assert!(
                hint.contains(&tf!(
                    "Não foi possível ler o registro de plugins instalados: {error}",
                    error = "installed registry is malformed"
                )),
                "{hint}"
            );
            assert!(
                card.rows.iter().any(|row| row.label == "dev_demo"),
                "dev rows still show with a broken registry"
            );
        });
    }

    /// The uninstall button waits for a second click: the first arms the
    /// confirmation and shows the existing "click again" status without
    /// starting any background work.
    #[gpui::test]
    fn uninstalling_asks_for_a_second_click_before_touching_anything(
        cx: &mut gpui::TestAppContext,
    ) {
        let scratch = lfp_scratch("uninstall-confirm");
        let install_root = scratch.join("wasm");
        let record = test_record(
            "demo",
            "1.0.0",
            InstalledSignature::Unsigned,
            None,
            None,
            &install_root.join("demo"),
            r"C:\pkgs\demo.lfp",
        );
        let page = cx.new(SettingsPage::new);
        page.update(cx, |page, cx| {
            page.show_section(crate::settings::SettingsSection::Plugins, cx);
            {
                let state = page.plugins.state.get_mut();
                state.loaded = true;
                state.loading = false;
                state.managed.upsert(record.clone());
                state.managed_busy.push("other".into());
            }
            // While another managed operation is running the whole card waits,
            // so the click neither arms nor starts anything.
            page.wasm_uninstall_requested("demo", cx);
            {
                let state = page.plugins.state.borrow();
                assert!(state.confirm_uninstall.is_none());
                assert_eq!(state.managed_busy, vec!["other".to_string()]);
            }
            {
                let state = page.plugins.state.get_mut();
                state.managed_busy.clear();
            }
            page.wasm_uninstall_requested("demo", cx);
            {
                let state = page.plugins.state.borrow();
                assert_eq!(state.confirm_uninstall.as_deref(), Some("demo"));
                assert!(
                    state.managed_busy.is_empty(),
                    "the first click only arms the confirmation"
                );
            }
            assert_eq!(
                page.status,
                Some((t!("Clique de novo para confirmar").to_string(), false))
            );
            // An unmanaged id cannot even be armed.
            page.wasm_uninstall_requested("ghost", cx);
            let state = page.plugins.state.borrow();
            assert_eq!(state.confirm_uninstall.as_deref(), Some("demo"));
        });
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
