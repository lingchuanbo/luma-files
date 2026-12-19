//! The "Plugins" section of the settings page (design document §12).
//!
//! The visible entry point to plugins. So far only content plugins (WDX) can be
//! used: one row per `[[content]]` entry in `plugins.toml`, with buttons to
//! enable it, read its fields through the plugin host, and remove it. The
//! fields are read in a bridge process, on a background thread — never on the
//! UI thread (design §3).
//!
//! Viewer and filesystem plugins, importing from Total Commander and
//! installing a plugin package belong to later stages and are only named here.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{
    Context, Div, ElementId, PathPromptOptions, SharedString, Stateful, WeakEntity, div, px, rgb,
};
use nohrs_core::config::paths;
use nohrs_core::telemetry::LogErr;
use nohrs_core::{t, tf};
use nohrs_plugins::config::{self as plugins_file, ContentPlugin, PluginsFile};
use nohrs_plugins::content::ContentProvider;
use nohrs_plugins::pe::{self, Machine};
use nohrs_plugins::tc::{TcContentPlugin, TcOptions};
use nohrs_ui::theme::theme;

use super::{Group, Row, SettingsPage};

/// What one click on this section does.
#[derive(Clone)]
pub(super) enum Action {
    /// Pick a `.wdx64` from disk and add it to `plugins.toml`.
    Add,
    /// Read the fields of the plugin with this id in a bridge process.
    Read(String),
    /// Switch the plugin with this id on or off, and write `plugins.toml`.
    Toggle { id: String, enabled: bool },
    /// Take the plugin with this id out of `plugins.toml`.
    Remove(String),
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
    readings: HashMap<String, Result<String, String>>,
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
            let mut state = page.plugins.state.borrow_mut();
            state.loading = false;
            state.loaded = true;
            match outcome {
                Ok(file) => {
                    state.config = file;
                    state.trouble = None;
                }
                Err(error) => {
                    state.config = PluginsFile::default();
                    state.trouble = Some(error.to_string());
                }
            }
            cx.notify();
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
        let status = if state.reading.contains(&id) {
            t!("Lendo os campos…").to_string()
        } else if let Some(result) = state.readings.get(&id) {
            match result {
                Ok(summary) => summary.clone(),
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
        let reading = state.reading.contains(&id);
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
        content_rows.push(Row::hint(plugin.id.clone(), hint, buttons.into_any_element()).wide());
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
    drop(state);

    let soon = || {
        div()
            .text_xs()
            .text_color(rgb(theme::muted()))
            .child(t!("Em breve"))
    };
    vec![
        Group::titled(t!("Conteúdo (WDX)"), content_rows),
        Group::titled(
            t!("Outros tipos de plugin"),
            vec![
                Row::hint(
                    t!("Visualizador (WLX)"),
                    t!("Para ver imagens, planilhas, bancos de dados e outros formatos; chega na etapa do visualizador (P2)."),
                    soon(),
                ),
                Row::hint(
                    t!("Sistema de arquivos (WFX)"),
                    t!("Para acessar discos, dispositivos e serviços de rede especiais; chega na etapa do sistema de arquivos (P3)."),
                    soon(),
                ),
            ],
        ),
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

impl SettingsPage {
    fn plugin_action(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Add => self.plugin_add(cx),
            Action::Read(id) => self.plugin_read(id, cx),
            Action::Toggle { id, enabled } => self.plugin_toggle(&id, enabled, cx),
            Action::Remove(id) => self.plugin_remove(&id, cx),
        }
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
                    page.plugin_read(id, cx);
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

    /// Reads a plugin's fields in a bridge process, on a background thread.
    fn plugin_read(&mut self, id: String, cx: &mut Context<Self>) {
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
                .background_spawn(async move { read_fields(&plugin, &asked) })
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
            let Err(error) = outcome else {
                return;
            };
            let message = error.to_string();
            this.update(cx, |page, cx| {
                {
                    let mut state = page.plugins.state.borrow_mut();
                    if let Some(previous) = rollback {
                        state.config = previous;
                    }
                    state.trouble = Some(message.clone());
                }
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

/// Loads the plugin in a bridge process and asks it for its fields.
fn read_fields(plugin: &ContentPlugin, id: &str) -> Result<String, String> {
    let path = absolute(&plugin.path);
    let settings = paths::tc_ini_dir();
    std::fs::create_dir_all(&settings).map_err(|error| error.to_string())?;
    // One ini name per plugin, beside the others in the isolated folder (§5.6).
    let options = TcOptions::new(settings.join(format!("{id}.ini")));
    let opened = TcContentPlugin::open(&path, options).map_err(|error| error.to_string())?;
    let fields = opened.fields().map_err(|error| error.to_string())?;
    let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
    // Dropping `opened` asks the bridge to unload the plugin and leave; that
    // waits a moment on this background thread, which is where it belongs.
    drop(opened);
    Ok(tf!(
        "Campos carregados ({count}): {names}",
        count = fields.len(),
        names = names.join(", ")
    ))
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
            assert_eq!(groups.len(), 3, "content, other kinds, import");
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
                    .any(|row| row.label == t!("Visualizador (WLX)"))
                    && groups[1]
                        .rows
                        .iter()
                        .any(|row| row.label == t!("Sistema de arquivos (WFX)")),
                "the kinds that come later are named"
            );
        });
    }
}
