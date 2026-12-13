//! The "Avançado" ("高级设置") section: optional features, each behind its own
//! switch or entry (docs/LumaFiles-自动启动任务方案.md). Two today: the QuickMain
//! category menu (its editor is a separate window) and running the tasks listed
//! in `autorun.toml` once the window that opens them is ready. A future advanced
//! feature adds one field to `config::Advanced` and one group function here,
//! without touching this one.
//!
//! The task list itself follows the same two-phase dance
//! `quick_launch::ensure_inputs` uses for its own form: a click only records
//! *what* should happen (`pending_form`, no `Window` available from a click
//! handler); the next render's `ensure_inputs` — which does have a `Window` —
//! turns that into the actual `Form` with its text fields. Saving, deleting
//! and reordering rewrite the whole file through [`nohrs_services::fs::write_atomically`],
//! the same way `SettingsPage::write` rewrites `config.toml`: there is no
//! live effect to apply here (the tasks only run at the next launch), so
//! there is nothing to hot-reload.

use gpui::{
    AnyElement, Context, Div, ElementId, Entity, PathPromptOptions, SharedString, Stateful, Window,
    div, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputState};
use nohrs_core::config::{self, autorun};
use nohrs_core::telemetry::LogErr;
use nohrs_core::{t, tf};
use nohrs_ui::theme::theme;

use super::{Group, Pick, Row, SettingsPage, button};
use autorun::{Task, TaskKind, Warning};

/// What one click inside the autorun editor does.
#[derive(Clone)]
pub(super) enum Action {
    /// Flips a task's own `enabled` flag directly in the list; no form needed.
    ToggleTaskEnabled(String),
    /// Opens the form on a blank new task.
    NewTask,
    /// Opens the form on an existing task, by id.
    EditTask(String),
    /// Changes the kind chip of the task being added (never offered while
    /// editing an existing one — changing the kind would change what the
    /// task means, the same rule `quick_launch`'s own form follows).
    SetKind(&'static str),
    /// Flips one of the form's own switches.
    ToggleFormFlag(FormFlag),
    /// Writes the form into the task list and persists the file.
    SaveTask,
    /// Closes the form without saving.
    CancelForm,
    /// Asks to delete a task (first click), or deletes it (second click on
    /// the same task).
    DeleteTask(String),
    /// Moves a task one place up in the list.
    MoveTaskUp(String),
    /// Moves a task one place down in the list.
    MoveTaskDown(String),
    /// Opens a file picker and imports a Total Commander Autorun `autorun.cfg`.
    ImportTcCfg,
}

/// One switch of the task form.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FormFlag {
    /// The task's own `enabled`.
    Enabled,
    /// `continue_on_error`.
    ContinueOnError,
    /// `admin`, meaningful only for a `run` task.
    Admin,
}

/// The kinds the chips offer when adding a task. `load_plugin` and `action`
/// are deliberately absent: parsed and run (`nohrs_services::startup`), but
/// neither does anything yet (§6 of the design doc), so the editor does not
/// invite a user to create one — an existing one, from a hand-edited file,
/// still shows in the list and can be enabled/disabled/deleted/reordered,
/// just not opened in this form.
const OFFERED_KINDS: [(&str, &str); 4] = [
    ("delay", "Atraso"),
    ("set_env", "Variável de ambiente"),
    ("run", "Executar programa"),
    ("config_set", "Definir configuração"),
];

/// Whether a task's fields can be opened in the form. The two placeholder
/// kinds are structurally fine (parsed, kept, reordered, toggled) but have no
/// edit UI: a single string field each is not worth a dedicated form, and
/// surfacing them here would read as more supported than they are.
fn is_editable(kind: &TaskKind) -> bool {
    !matches!(kind, TaskKind::LoadPlugin { .. } | TaskKind::Action { .. })
}

/// Where the autorun file stands.
enum Load {
    /// Not asked for yet.
    Idle,
    /// A background read is in flight.
    Loading,
    /// The file's own `[autorun] enabled`, its tasks, and anything [`parse`]
    /// repaired along the way.
    Loaded {
        enabled: bool,
        tasks: Vec<Task>,
        warnings: Vec<Warning>,
    },
    /// The file exists but is not valid TOML, or declares a newer schema.
    ParseFailed(String),
}

impl Default for Load {
    fn default() -> Self {
        Self::Idle
    }
}

/// What the next render's `ensure_inputs` should turn into a [`Form`], once it
/// has a `Window` to build text fields with.
enum PendingForm {
    New,
    Edit(String),
}

/// The task being added or edited.
struct Form {
    /// `None` for a new task; `Some(id)` names the task being replaced.
    editing: Option<String>,
    /// One of [`OFFERED_KINDS`], or the kind of the task being edited.
    kind: &'static str,
    enabled: bool,
    continue_on_error: bool,
    /// Meaningful only while `kind == "run"`.
    admin: bool,
    id: Entity<InputState>,
    name: Entity<InputState>,
    /// What this holds depends on `kind`: the delay's `ms`, the variable's
    /// `key`, the program's `path`, or the setting's `path` — the same
    /// general-purpose reuse `quick_launch`'s own form makes of its `path`
    /// field across several item kinds.
    primary: Entity<InputState>,
    /// The variable's `value`, the program's `args`, or the setting's
    /// `value`. Unused while `kind == "delay"`.
    secondary: Entity<InputState>,
    /// The program's `cwd`. Unused outside `kind == "run"`.
    tertiary: Entity<InputState>,
}

/// The section's own state, embedded in [`SettingsPage`].
#[derive(Default)]
pub(crate) struct Section {
    load: Load,
    pending_form: Option<PendingForm>,
    form: Option<Form>,
    /// The task whose deletion waits for a second click, by id.
    confirm_delete: Option<String>,
}

/// The rows of the "Avançado" section.
pub(crate) fn groups(page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
    let mut groups = vec![
        Group::titled(t!("Menu QuickMain"), quick_main_rows(page, cx)),
        Group::titled(t!("Tarefas de inicialização"), switch_rows(page, cx)),
    ];
    match &page.advanced.load {
        Load::Idle | Load::Loading => {
            groups.push(Group::new(vec![
                Row::new(
                    t!("Lista de tarefas"),
                    None,
                    status_line(t!("Carregando…"), false),
                )
                .wide(),
            ]));
        }
        Load::ParseFailed(message) => {
            groups.push(Group::new(vec![
                Row::new(
                    t!("O arquivo não pôde ser lido"),
                    None,
                    status_line(message.clone(), true),
                )
                .wide(),
            ]));
        }
        Load::Loaded {
            tasks, warnings, ..
        } => {
            if !warnings.is_empty() {
                groups.push(Group::titled(
                    t!("Avisos ao ler o arquivo"),
                    warning_rows(warnings),
                ));
            }
            groups.push(Group::titled(
                t!("Lista de tarefas"),
                task_rows(page, tasks, cx),
            ));
            if let Some(form) = &page.advanced.form {
                let title = if form.editing.is_some() {
                    t!("Editar tarefa")
                } else {
                    t!("Nova tarefa")
                };
                groups.push(Group::titled(title, form_rows(page, form, cx)));
            }
        }
    }
    groups
}

/// The QuickMain group: where its file is and the two ways in.
///
/// Both advanced features live here so a user looking for "the optional stuff"
/// finds the category menu and the start-up tasks in the same place; QuickMain's
/// editor is its own window, opened through the hook the binary installs
/// (`crate::quick_main`).
fn quick_main_rows(page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Row> {
    let path = config::paths::quick_main_file();
    let enabled = page.config.advanced.quickmenu_enabled;
    vec![
        Row::hint(
            t!("Menu QuickMain ativo"),
            t!("Desliga os atalhos do menu e a própria janela; o editor continua disponível."),
            page.switch(
                "advanced-quickmain-enabled",
                enabled,
                ("advanced", "quickmenu_enabled"),
                cx,
            ),
        )
        .reset(("advanced", "quickmenu_enabled"), !enabled, "true"),
        Row::hint(
            t!("Menu de atalhos"),
            t!("Um menu por teclado (Alt+G por omissão, só dentro do LumaFiles por padrão). Cada categoria pode ter o seu próprio atalho, como Alt+H; o editor abre numa janela própria."),
            div(),
        )
        .wide(),
        Row::new(
            t!("Arquivo quickmain.toml"),
            None,
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::fg_secondary()))
                        .child(path.display().to_string()),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button("advanced-quickmain-edit", t!("Editar menu"), false).on_click(
                                cx.listener(|page, _event, _window, cx| {
                                    page.open_quick_main_editor(cx)
                                }),
                            ),
                        )
                        .child(
                            button("advanced-quickmain-open", t!("Abrir quickmain.toml"), false)
                                .on_click(cx.listener(|page, _event, _window, cx| {
                                    page.open_quick_main_file(cx)
                                })),
                        ),
                ),
        )
        .wide(),
    ]
}

/// The overall switch and the "open the file" row, unchanged by the task
/// list below them.
fn switch_rows(page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Row> {
    let enabled = page.config.advanced.autorun_enabled;
    vec![
        Row::hint(
            t!("Executar tarefas ao iniciar"),
            t!(
                "Ao abrir, executa em segundo plano a lista de tarefas de autorun.toml (atraso, variável de ambiente, abrir um programa...). Desligado não lê o arquivo."
            ),
            page.switch(
                "advanced-autorun-enabled",
                enabled,
                ("advanced", "autorun_enabled"),
                cx,
            ),
        )
        .reset(("advanced", "autorun_enabled"), !enabled, "false"),
        Row::new(
            t!("Arquivo autorun.toml"),
            None,
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(theme::fg_secondary()))
                        .child(config::paths::autorun_file().display().to_string()),
                )
                .child(
                    button("advanced-open-autorun", t!("Abrir autorun.toml"), false).on_click(
                        cx.listener(|page, _event, _window, cx| page.open_autorun_file(cx)),
                    ),
                ),
        )
        .wide(),
    ]
}

fn warning_rows(warnings: &[Warning]) -> Vec<Row> {
    warnings
        .iter()
        .map(|warning| Row::new(t!("Aviso"), None, status_line(warning.message(), false)).wide())
        .collect()
}

/// The task list, each row with its own switch, reorder, edit and delete
/// controls, plus the "add a task" row at the end.
fn task_rows(page: &SettingsPage, tasks: &[Task], cx: &mut Context<SettingsPage>) -> Vec<Row> {
    let mut rows = Vec::with_capacity(tasks.len() + 1);
    if tasks.is_empty() {
        rows.push(Row::new(t!("Nenhuma tarefa ainda."), None, div()).wide());
    }
    let total = tasks.len();
    for (index, task) in tasks.iter().enumerate() {
        rows.push(task_row(page, task, index, total, cx));
    }
    rows.push(
        Row::new(
            "",
            None,
            div()
                .flex()
                .gap_2()
                .child(
                    button("advanced-new-task", t!("+ Nova tarefa"), false).on_click(cx.listener(
                        |page, _event, _window, cx| page.pick(Pick::Advanced(Action::NewTask), cx),
                    )),
                )
                .child(
                    button(
                        "advanced-import-tc",
                        t!("Importar do autorun.cfg do TC"),
                        false,
                    )
                    .on_click(cx.listener(|page, _event, _window, cx| {
                        page.pick(Pick::Advanced(Action::ImportTcCfg), cx)
                    })),
                ),
        )
        .wide(),
    );
    rows
}

fn task_row(
    page: &SettingsPage,
    task: &Task,
    index: usize,
    total: usize,
    cx: &mut Context<SettingsPage>,
) -> Row {
    let id = task.id.clone();
    let label = task.name.clone().unwrap_or_else(|| task.id.clone());
    let editable = is_editable(&task.kind);
    let confirming = page.advanced.confirm_delete.as_deref() == Some(id.as_str());

    let mut control = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap_2()
        .child(page.switch_pick(
            dynamic_id("advanced-task-enabled", &id),
            task.enabled,
            Pick::Advanced(Action::ToggleTaskEnabled(id.clone())),
            cx,
        ))
        .child(
            div()
                .text_xs()
                .text_color(rgb(theme::fg_secondary()))
                .child(task.kind.name().to_string()),
        );
    if index > 0 {
        control = control.child(move_button(
            "advanced-task-up",
            &id,
            "↑",
            Action::MoveTaskUp,
            cx,
        ));
    }
    if index + 1 < total {
        control = control.child(move_button(
            "advanced-task-down",
            &id,
            "↓",
            Action::MoveTaskDown,
            cx,
        ));
    }
    if editable {
        let id_for_click = id.clone();
        control = control.child(
            button(dynamic_id("advanced-task-edit", &id), t!("Editar"), false).on_click(
                cx.listener(move |page, _event, _window, cx| {
                    page.pick(Pick::Advanced(Action::EditTask(id_for_click.clone())), cx)
                }),
            ),
        );
    }
    let delete_label = if confirming {
        t!("Confirmar?")
    } else {
        t!("Excluir")
    };
    let id_for_delete = id.clone();
    control = control.child(
        button(dynamic_id("advanced-task-delete", &id), delete_label, true).on_click(cx.listener(
            move |page, _event, _window, cx| {
                page.pick(
                    Pick::Advanced(Action::DeleteTask(id_for_delete.clone())),
                    cx,
                )
            },
        )),
    );

    Row::new(SharedString::from(label), None, control).wide()
}

/// One of the up/down reorder buttons of [`task_row`].
fn move_button(
    prefix: &'static str,
    id: &str,
    glyph: &'static str,
    action: fn(String) -> Action,
    cx: &mut Context<SettingsPage>,
) -> Stateful<Div> {
    let id = id.to_string();
    button(dynamic_id(prefix, &id), glyph, false).on_click(cx.listener(
        move |page, _event, _window, cx| page.pick(Pick::Advanced(action(id.clone())), cx),
    ))
}

/// A stable per-task element id: the prefix plus the task's own id, which is
/// already restricted to `[A-Za-z0-9_-]` by the parser (§ autorun.rs), so it
/// never needs escaping.
fn dynamic_id(prefix: &'static str, id: &str) -> ElementId {
    ElementId::Name(SharedString::from(format!("{prefix}-{id}")))
}

/// The add/edit form, shown below the list while `page.advanced.form` is
/// `Some`.
fn form_rows(page: &SettingsPage, form: &Form, cx: &mut Context<SettingsPage>) -> Vec<Row> {
    let mut rows = Vec::new();
    if form.editing.is_none() {
        let options: Vec<(&'static str, bool, Pick)> = OFFERED_KINDS
            .iter()
            .map(|entry| {
                let kind = entry.0;
                (
                    kind_label(kind),
                    form.kind == kind,
                    Pick::Advanced(Action::SetKind(kind)),
                )
            })
            .collect();
        rows.push(
            Row::new(
                t!("Tipo"),
                None,
                page.chips_when("advanced-task-kind", &options, false, true, cx),
            )
            .wide(),
        );
    } else {
        rows.push(Row::new(t!("Tipo"), None, status_line(kind_label(form.kind), false)).wide());
    }

    rows.push(Row::new(t!("Id"), None, input_row(&form.id, form.editing.is_none())).wide());
    rows.push(Row::new(t!("Nome"), None, input_row(&form.name, true)).wide());

    match form.kind {
        "delay" => {
            rows.push(Row::new(t!("Milissegundos"), None, input_row(&form.primary, true)).wide());
        }
        "set_env" => {
            rows.push(Row::new(t!("Variável"), None, input_row(&form.primary, true)).wide());
            rows.push(Row::new(t!("Valor"), None, input_row(&form.secondary, true)).wide());
        }
        "run" => {
            rows.push(Row::new(t!("Caminho"), None, input_row(&form.primary, true)).wide());
            rows.push(Row::new(t!("Argumentos"), None, input_row(&form.secondary, true)).wide());
            rows.push(
                Row::new(
                    t!("Pasta de trabalho"),
                    None,
                    input_row(&form.tertiary, true),
                )
                .wide(),
            );
            rows.push(Row::hint(
                t!("Executar como administrador"),
                t!("Pede elevação (UAC) ao iniciar."),
                page.switch_pick(
                    "advanced-task-admin",
                    form.admin,
                    Pick::Advanced(Action::ToggleFormFlag(FormFlag::Admin)),
                    cx,
                ),
            ));
        }
        "config_set" => {
            rows.push(Row::hint(
                t!("Caminho"),
                t!("No formato \"seção.chave\", como ui.show_hidden."),
                input_row(&form.primary, true),
            ));
            rows.push(Row::hint(
                t!("Valor"),
                t!("Já em formato TOML, como true ou \"escuro\" com aspas."),
                input_row(&form.secondary, true),
            ));
        }
        _ => {}
    }

    rows.push(Row::hint(
        t!("Continuar se esta tarefa falhar"),
        t!("As tarefas seguintes ainda executam mesmo que esta falhe."),
        page.switch_pick(
            "advanced-task-continue",
            form.continue_on_error,
            Pick::Advanced(Action::ToggleFormFlag(FormFlag::ContinueOnError)),
            cx,
        ),
    ));
    rows.push(Row::hint(
        t!("Ativada"),
        t!("Desativada fica no arquivo, mas não executa."),
        page.switch_pick(
            "advanced-task-form-enabled",
            form.enabled,
            Pick::Advanced(Action::ToggleFormFlag(FormFlag::Enabled)),
            cx,
        ),
    ));

    rows.push(
        Row::new(
            "",
            None,
            div()
                .flex()
                .gap_2()
                .child(
                    button("advanced-task-save", t!("Salvar tarefa"), false).on_click(cx.listener(
                        |page, _event, _window, cx| page.pick(Pick::Advanced(Action::SaveTask), cx),
                    )),
                )
                .child(
                    button("advanced-task-cancel", t!("Cancelar"), false).on_click(cx.listener(
                        |page, _event, _window, cx| {
                            page.pick(Pick::Advanced(Action::CancelForm), cx)
                        },
                    )),
                ),
        )
        .wide(),
    );
    rows
}

fn kind_label(kind: &str) -> &'static str {
    match OFFERED_KINDS.iter().find(|entry| entry.0 == kind) {
        // The Portuguese key stored in `OFFERED_KINDS` is translated at
        // lookup time, same effect as `t!` but with a key that is not a
        // literal at this call site (`t!` only accepts one).
        Some(entry) => nohrs_core::i18n::tr(entry.1),
        None => t!("Tipo desconhecido"),
    }
}

/// A small line of text under a control, red when it is a reason the
/// setting cannot be applied. Mirrors `quick_launch`'s own private helper of
/// the same name and shape; kept local rather than shared since neither
/// module exports it.
fn status_line(text: impl Into<SharedString>, error: bool) -> Div {
    div()
        .text_xs()
        .text_color(rgb(if error {
            theme::danger()
        } else {
            theme::fg_secondary()
        }))
        .child(text.into())
}

/// One text field of the form. Mirrors `quick_launch`'s own private helper
/// of the same shape.
fn input_row(input: &Entity<InputState>, enabled: bool) -> AnyElement {
    div()
        .flex_1()
        .min_w(px(0.0))
        .when(!enabled, |this| this.opacity(0.45))
        .child(Input::new(input).small().w(px(360.0)))
        .into_any_element()
}

/// Makes the form's text fields when a pending open/edit has a `Window` to
/// build them with, and kicks off the background read of `autorun.toml` on
/// first use. Called every render while this section (or a search) is
/// showing, the same lifecycle `index::ensure_inputs` and
/// `quick_launch::ensure_inputs` follow.
pub(crate) fn ensure_inputs(
    page: &mut SettingsPage,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) {
    if matches!(page.advanced.load, Load::Idle) {
        start_load(page, cx);
    }
    let Some(pending) = page.advanced.pending_form.take() else {
        return;
    };
    let form = match (&pending, &page.advanced.load) {
        (PendingForm::New, Load::Loaded { .. }) => Some(blank_form(window, cx)),
        (PendingForm::Edit(id), Load::Loaded { tasks, .. }) => tasks
            .iter()
            .find(|task| &task.id == id)
            .filter(|task| is_editable(&task.kind))
            .cloned()
            .map(|task| form_of(&task, window, cx)),
        _ => None,
    };
    if form.is_some() {
        page.advanced.form = form;
    } else {
        // The file was not ready yet (still loading, or failed to parse);
        // keep the request so it is tried again once a usable load shows up.
        page.advanced.pending_form = Some(pending);
    }
}

fn start_load(page: &mut SettingsPage, cx: &mut Context<SettingsPage>) {
    page.advanced.load = Load::Loading;
    let path = config::paths::autorun_file();
    let read = cx.background_spawn(async move { load_from_disk(&path) });
    cx.spawn(async move |this: gpui::WeakEntity<SettingsPage>, cx| {
        let outcome = read.await;
        this.update(cx, |page, cx| {
            page.advanced.load = match outcome {
                Ok(parsed) => Load::Loaded {
                    enabled: parsed.enabled,
                    tasks: parsed.tasks,
                    warnings: parsed.warnings,
                },
                Err(message) => Load::ParseFailed(message),
            };
            cx.notify();
        })
        .log_err();
    })
    .detach();
}

/// Off the UI thread by construction: only called inside `cx.background_spawn`.
#[allow(clippy::disallowed_methods)]
fn load_from_disk(path: &std::path::Path) -> Result<autorun::Parsed, String> {
    autorun::ensure_exists(path).map_err(|error| error.to_string())?;
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    autorun::parse(&text).map_err(|error| error.to_string())
}

fn blank_form(window: &mut Window, cx: &mut Context<SettingsPage>) -> Form {
    Form {
        editing: None,
        kind: "delay",
        enabled: true,
        continue_on_error: true,
        admin: false,
        id: field(window, cx, t!("ex: minha-tarefa"), ""),
        name: field(window, cx, t!("Opcional"), ""),
        primary: field(window, cx, "", ""),
        secondary: field(window, cx, "", ""),
        tertiary: field(window, cx, "", ""),
    }
}

fn form_of(task: &Task, window: &mut Window, cx: &mut Context<SettingsPage>) -> Form {
    let (primary, secondary, tertiary, admin) = match &task.kind {
        TaskKind::Delay { ms } => (ms.to_string(), String::new(), String::new(), false),
        TaskKind::SetEnv { key, value } => (key.clone(), value.clone(), String::new(), false),
        TaskKind::Run {
            path,
            args,
            cwd,
            admin,
            ..
        } => (path.clone(), args.clone(), cwd.clone(), *admin),
        TaskKind::ConfigSet { path, value } => (path.clone(), value.clone(), String::new(), false),
        // `is_editable` keeps these two out of `ensure_inputs`'s `Edit` arm.
        TaskKind::LoadPlugin { .. } | TaskKind::Action { .. } => {
            (String::new(), String::new(), String::new(), false)
        }
    };
    Form {
        editing: Some(task.id.clone()),
        kind: task.kind.name(),
        enabled: task.enabled,
        continue_on_error: task.continue_on_error,
        admin,
        id: field(window, cx, t!("ex: minha-tarefa"), &task.id),
        name: field(
            window,
            cx,
            t!("Opcional"),
            task.name.as_deref().unwrap_or(""),
        ),
        primary: field(window, cx, "", &primary),
        secondary: field(window, cx, "", &secondary),
        tertiary: field(window, cx, "", &tertiary),
    }
}

/// One text field of the form, made with its value already in it. Mirrors
/// `quick_launch`'s own private helper of the same shape.
fn field(
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
    placeholder: &'static str,
    value: &str,
) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(window, cx));
    input.update(cx, |state, cx| {
        state.set_placeholder(placeholder, window, cx);
        state.set_value(value.to_string(), window, cx);
    });
    input
}

/// The dispatcher for every [`Action`] of this section.
pub(super) fn apply(page: &mut SettingsPage, action: Action, cx: &mut Context<SettingsPage>) {
    match action {
        Action::ToggleTaskEnabled(id) => {
            if let Load::Loaded { tasks, .. } = &mut page.advanced.load {
                if let Some(task) = tasks.iter_mut().find(|task| task.id == id) {
                    task.enabled = !task.enabled;
                }
            }
            persist(page, cx);
        }
        Action::NewTask => {
            page.advanced.pending_form = Some(PendingForm::New);
            cx.notify();
        }
        Action::EditTask(id) => {
            page.advanced.pending_form = Some(PendingForm::Edit(id));
            cx.notify();
        }
        Action::SetKind(kind) => {
            if let Some(form) = page.advanced.form.as_mut() {
                form.kind = kind;
            }
            cx.notify();
        }
        Action::ToggleFormFlag(flag) => {
            if let Some(form) = page.advanced.form.as_mut() {
                match flag {
                    FormFlag::Enabled => form.enabled = !form.enabled,
                    FormFlag::ContinueOnError => form.continue_on_error = !form.continue_on_error,
                    FormFlag::Admin => form.admin = !form.admin,
                }
            }
            cx.notify();
        }
        Action::SaveTask => save_task(page, cx),
        Action::CancelForm => {
            page.advanced.form = None;
            page.advanced.pending_form = None;
            cx.notify();
        }
        Action::DeleteTask(id) => delete_task(page, id, cx),
        Action::MoveTaskUp(id) => move_task(page, &id, -1, cx),
        Action::MoveTaskDown(id) => move_task(page, &id, 1, cx),
        Action::ImportTcCfg => start_tc_import(cx),
    }
}

/// Opens a file picker for a Total Commander `autorun.cfg`, reads and
/// converts it off the UI thread, merges the result into the task list, and
/// reports what happened — the same picker-then-background-read shape
/// `quick_launch`'s own folder-group picker uses for its own file dialog.
fn start_tc_import(cx: &mut Context<SettingsPage>) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(SharedString::from(t!("Escolher o autorun.cfg do TC"))),
    });
    cx.spawn(async move |this: gpui::WeakEntity<SettingsPage>, cx| {
        let Ok(Ok(Some(paths))) = receiver.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };
        let read = cx.background_spawn(async move { read_tc_cfg(&path) });
        let outcome = read.await;
        this.update(cx, |page, cx| apply_tc_import(page, outcome, cx))
            .log_err();
    })
    .detach();
}

/// Off the UI thread by construction: only called inside `cx.background_spawn`.
#[allow(clippy::disallowed_methods)]
fn read_tc_cfg(path: &std::path::Path) -> Result<autorun::TcImportOutcome, String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    Ok(autorun::import_tc_cfg(&text))
}

/// Merges an import's tasks into the current list with fresh, collision-free
/// ids — a second import, or an id the hand-written file already uses, must
/// not silently replace an existing task — and reports what happened.
fn apply_tc_import(
    page: &mut SettingsPage,
    outcome: Result<autorun::TcImportOutcome, String>,
    cx: &mut Context<SettingsPage>,
) {
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            page.status = Some((
                tf!("Não foi possível ler o arquivo: {error}", error = error),
                true,
            ));
            cx.notify();
            return;
        }
    };
    let imported = outcome.tasks.len();
    let skipped = outcome.warnings.len();
    let Load::Loaded { tasks, .. } = &mut page.advanced.load else {
        // The picker only opens once the list has already loaded once
        // (`task_rows` needs `Load::Loaded` to draw its button), so this is
        // reached only on an unlucky double click right at startup.
        page.status = Some((
            t!("A lista de tarefas ainda não carregou; tente novamente.").to_string(),
            true,
        ));
        cx.notify();
        return;
    };
    let mut existing_ids: std::collections::HashSet<String> =
        tasks.iter().map(|task| task.id.clone()).collect();
    for mut task in outcome.tasks {
        task.id = unique_id(&task.id, &existing_ids);
        existing_ids.insert(task.id.clone());
        tasks.push(task);
    }
    page.status = Some((
        if skipped == 0 {
            tf!(
                "{imported} tarefas importadas do autorun.cfg do TC.",
                imported = imported
            )
        } else {
            tf!(
                "{imported} tarefas importadas, {skipped} linhas não puderam ser convertidas (veja o log).",
                imported = imported,
                skipped = skipped
            )
        },
        false,
    ));
    for warning in &outcome.warnings {
        tracing::warn!(
            "tc autorun.cfg import, line {}: {} ({})",
            warning.line,
            warning.reason,
            warning.text
        );
    }
    persist(page, cx);
}

/// `candidate` if it is not already taken, otherwise `candidate-2`,
/// `candidate-3`, ... until one is free.
fn unique_id(candidate: &str, existing: &std::collections::HashSet<String>) -> String {
    if !existing.contains(candidate) {
        return candidate.to_string();
    }
    let mut attempt = 2u32;
    loop {
        let next = format!("{candidate}-{attempt}");
        if !existing.contains(&next) {
            return next;
        }
        attempt += 1;
    }
}

fn save_task(page: &mut SettingsPage, cx: &mut Context<SettingsPage>) {
    let Some(form) = page.advanced.form.take() else {
        return;
    };
    let id = form.id.read(cx).value().trim().to_string();
    if id.is_empty() {
        page.status = Some((t!("A tarefa precisa de um id.").to_string(), true));
        page.advanced.form = Some(form);
        cx.notify();
        return;
    }
    if id.chars().count() > autorun::MAX_ID_CHARS
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        page.status = Some((
            t!("O id só pode ter letras, números, \"_\" ou \"-\", até 64 caracteres.").to_string(),
            true,
        ));
        page.advanced.form = Some(form);
        cx.notify();
        return;
    }
    // A short-lived immutable read, kept well apart from the mutable one at
    // the very end that actually inserts the task: holding a `&mut` borrow
    // of `page.advanced.load` across this whole function (which also writes
    // `page.status` and `page.advanced.form` on every validation failure)
    // would ask more of the borrow checker than this function needs to.
    let existing_ids: Vec<String> = match &page.advanced.load {
        Load::Loaded { tasks, .. } => tasks.iter().map(|task| task.id.clone()).collect(),
        Load::Idle | Load::Loading | Load::ParseFailed(_) => {
            page.advanced.form = Some(form);
            return;
        }
    };
    if existing_ids
        .iter()
        .any(|existing| *existing == id && Some(existing.as_str()) != form.editing.as_deref())
    {
        page.status = Some((
            tf!("Já existe uma tarefa com o id {id}", id = id.clone()),
            true,
        ));
        page.advanced.form = Some(form);
        cx.notify();
        return;
    }

    let primary = form.primary.read(cx).value().trim().to_string();
    let secondary = form.secondary.read(cx).value().trim().to_string();
    let tertiary = form.tertiary.read(cx).value().trim().to_string();
    let kind = match form.kind {
        "delay" => match primary.parse::<u64>() {
            Ok(ms) => TaskKind::Delay { ms },
            Err(_) => {
                page.status = Some((t!("Milissegundos precisa ser um número.").to_string(), true));
                page.advanced.form = Some(form);
                cx.notify();
                return;
            }
        },
        "set_env" => {
            if primary.is_empty() {
                page.status = Some((
                    t!("A variável de ambiente precisa de um nome.").to_string(),
                    true,
                ));
                page.advanced.form = Some(form);
                cx.notify();
                return;
            }
            TaskKind::SetEnv {
                key: primary,
                value: secondary,
            }
        }
        "run" => {
            if primary.is_empty() {
                page.status = Some((t!("O caminho não pode ficar vazio.").to_string(), true));
                page.advanced.form = Some(form);
                cx.notify();
                return;
            }
            TaskKind::Run {
                path: primary,
                args: secondary,
                cwd: tertiary,
                admin: form.admin,
                hidden: false,
                wait: false,
                timeout_ms: 5_000,
            }
        }
        "config_set" => {
            if !primary.contains('.') {
                page.status = Some((
                    t!("O caminho precisa ser \"seção.chave\", como ui.show_hidden.").to_string(),
                    true,
                ));
                page.advanced.form = Some(form);
                cx.notify();
                return;
            }
            TaskKind::ConfigSet {
                path: primary,
                value: secondary,
            }
        }
        other => {
            // Not reached: the chips only ever offer `OFFERED_KINDS`, and an
            // existing task of a different kind cannot reach this form
            // (`is_editable`).
            tracing::warn!("unexpected autorun task kind in the form: {other:?}");
            page.advanced.form = Some(form);
            cx.notify();
            return;
        }
    };

    let name = form.name.read(cx).value().trim().to_string();
    let task = Task {
        id: id.clone(),
        name: (!name.is_empty()).then_some(name),
        enabled: form.enabled,
        continue_on_error: form.continue_on_error,
        kind,
    };
    // The one and only mutable borrow of `page.advanced.load` in this
    // function, acquired fresh here and never held across a sibling-field
    // write: every validation above has already returned by this point.
    if let Load::Loaded { tasks, .. } = &mut page.advanced.load {
        match tasks
            .iter()
            .position(|existing| Some(existing.id.as_str()) == form.editing.as_deref())
        {
            Some(index) => tasks[index] = task,
            None => tasks.push(task),
        }
    }
    page.advanced.pending_form = None;
    persist(page, cx);
}

fn delete_task(page: &mut SettingsPage, id: String, cx: &mut Context<SettingsPage>) {
    if page.advanced.confirm_delete.as_deref() != Some(id.as_str()) {
        page.advanced.confirm_delete = Some(id);
        cx.notify();
        return;
    }
    page.advanced.confirm_delete = None;
    if let Load::Loaded { tasks, .. } = &mut page.advanced.load {
        tasks.retain(|task| task.id != id);
    }
    if page
        .advanced
        .form
        .as_ref()
        .is_some_and(|form| form.editing.as_deref() == Some(id.as_str()))
    {
        page.advanced.form = None;
    }
    persist(page, cx);
}

fn move_task(page: &mut SettingsPage, id: &str, delta: isize, cx: &mut Context<SettingsPage>) {
    if let Load::Loaded { tasks, .. } = &mut page.advanced.load {
        if let Some(index) = tasks.iter().position(|task| task.id == id) {
            let new_index = index as isize + delta;
            if new_index >= 0 && (new_index as usize) < tasks.len() {
                tasks.swap(index, new_index as usize);
            }
        }
    }
    persist(page, cx);
}

/// Rewrites the whole file from the in-memory list. There is nothing to
/// hot-reload here (the tasks only run at the next launch), so a background
/// write plus a status line on failure is the whole story — the same shape
/// `SettingsPage::write` uses for `config.toml`.
fn persist(page: &mut SettingsPage, cx: &mut Context<SettingsPage>) {
    let Load::Loaded { enabled, tasks, .. } = &page.advanced.load else {
        cx.notify();
        return;
    };
    let enabled = *enabled;
    let tasks = tasks.clone();
    let text = match autorun::to_toml(enabled, &tasks) {
        Ok(text) => text,
        Err(error) => {
            page.status = Some((
                tf!(
                    "Não foi possível preparar autorun.toml: {error}",
                    error = error
                ),
                true,
            ));
            cx.notify();
            return;
        }
    };
    let path = config::paths::autorun_file();
    let write =
        cx.background_spawn(async move { nohrs_services::fs::write_atomically(&path, &text) });
    cx.spawn(async move |this: gpui::WeakEntity<SettingsPage>, cx| {
        if let Err(error) = write.await {
            this.update(cx, |page, cx| {
                page.status = Some((
                    tf!(
                        "Não foi possível salvar autorun.toml: {error}",
                        error = error
                    ),
                    true,
                ));
                cx.notify();
            })
            .log_err();
        }
    })
    .detach();
    page.advanced.form = None;
    cx.notify();
}
