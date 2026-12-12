//! The "Abrir com" ("打开方式") section: the `[explorer.open_with]` rules of
//! docs/内链外链程序打开方式-设计文档.md §9, edited as a list of rules plus a
//! modal dialog for the one being changed.
//!
//! The list is drawn from `page.config.explorer.open_with`, which the config
//! watcher keeps current: every change here rewrites the section into
//! `config.toml` through [`config::open_with::write_to`] and the watcher applies
//! it the same way a hand edit would, so the file stays the single source of
//! truth (the settings page's rule, §9 of `docs/config.md`).
//!
//! The form is its own view ([`RuleDialog`]) rather than rows of the settings
//! page, because a dialog's content is built once per window frame: keeping the
//! fields, the fixture of a failed save and the preview inside an entity lets
//! them redraw themselves while the dialog stays open. Opening it needs a
//! `Window`, and a click handler has none, so a click only records which rule to
//! edit (`pending_dialog`); [`ensure_inputs`] — which has the window — builds the
//! fields and opens the dialog on the next frame.

use std::path::Path;

use gpui::{
    AnyElement, App, Context, Div, ElementId, Entity, PathPromptOptions, Render, SharedString,
    Stateful, WeakEntity, Window, div, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::WindowExt as _;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputEvent, InputState};
use nohrs_core::config::{self, AssociationRule, ForceExternalModifier, OpenWith, OpenWithRunMode};
use nohrs_core::telemetry::LogErr;
use nohrs_core::{t, tf};
use nohrs_ui::theme::theme;

use super::{Group, Pick, Row, SettingsPage, button};

/// The id prefix every element of this section's rows carries.
const ID: &str = "open-with";

/// What one click inside the open-with section does.
#[derive(Clone)]
pub(super) enum Action {
    /// Changes the key that forces the system default.
    SetModifier(ForceExternalModifier),
    /// Opens the dialog on a blank new rule.
    NewRule,
    /// Opens the dialog on an existing rule, by id.
    EditRule(String),
    /// Adds a copy of a rule, with a fresh id.
    DuplicateRule(String),
    /// Asks to delete a rule (first click), or deletes it (second click on the
    /// same rule).
    DeleteRule(String),
    /// Flips a rule's own `enabled` flag in the list, without the dialog.
    ToggleEnabled(String),
    /// Opens a picker for a rules file and reads it.
    Import,
    /// Opens a picker for where to write the rules out.
    Export,
    /// Completes an import read from `Import`: `true` replaces the rules whose
    /// extensions clash, `false` keeps them and drops the imported ones.
    ResolveImport(bool),
    /// Drops a rules file that was read but not yet applied.
    CancelImport,
}

/// One of the dialog's path fields, for [`RuleDialog::browse`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    /// The program path.
    Program,
    /// The working directory.
    Cwd,
    /// The example file the preview and the test run use.
    Sample,
}

/// A rule being edited, before it is checked and written back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RuleDraft {
    /// The id of the rule being edited; `None` for a new one.
    pub(crate) editing: Option<String>,
    /// What the extensions field holds, as typed.
    pub(crate) extensions: String,
    /// What the program field holds, as typed.
    pub(crate) program: String,
    /// What the arguments field holds; empty means `%S`.
    pub(crate) args: String,
    /// What the working-directory field holds.
    pub(crate) cwd: String,
    /// What the note field holds.
    pub(crate) note: String,
    /// Whether the rule is enabled.
    pub(crate) enabled: bool,
    /// Whether the program starts elevated.
    pub(crate) elevated: bool,
    /// How much of a window the program gets.
    pub(crate) run_mode: OpenWithRunMode,
}

/// Why a draft cannot become a rule, in a form the UI translates and the tests
/// match on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RuleProblem {
    /// The extensions field is empty.
    NoExtensions,
    /// One of the extensions is written with a dot or other punctuation.
    BadExtension(String),
    /// The program field is empty.
    NoProgram,
    /// The program does not exist once its variables are expanded.
    ProgramMissing(String),
    /// Another enabled rule already covers one of the extensions.
    DuplicateExtension {
        /// The extension both rules cover.
        extension: String,
        /// The other rule, as the list shows it.
        owner: String,
    },
}

impl RuleProblem {
    /// The message the dialog shows under its fields.
    fn text(&self) -> String {
        match self {
            Self::NoExtensions => t!("Informe pelo menos uma extensão.").to_string(),
            Self::BadExtension(extension) => tf!(
                "A extensão {extension} deve ser escrita sem ponto nem espaço.",
                extension = extension
            ),
            Self::NoProgram => t!("Escolha o programa da regra.").to_string(),
            Self::ProgramMissing(path) => tf!(
                "O caminho {path} não existe; verifique as variáveis e o caminho do programa.",
                path = path
            ),
            Self::DuplicateExtension { extension, owner } => tf!(
                "A extensão {extension} já é usada pela regra {owner}.",
                extension = extension,
                owner = owner
            ),
        }
    }
}

/// What an import turned out to be, once read.
pub(crate) struct PendingImport {
    /// The rules the file held.
    rules: Vec<AssociationRule>,
    /// Where they came from, for the message.
    source: String,
    /// The extensions that already belong to a current rule.
    conflicts: Vec<String>,
}

/// What merging an import did, for the status line and the tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportSummary {
    /// How many imported rules were added.
    pub(crate) added: usize,
    /// How many were left out because a current rule covers one of their
    /// extensions, and the user chose to keep it.
    pub(crate) skipped: usize,
    /// The extensions that clashed.
    pub(crate) conflicts: Vec<String>,
}

/// Which rule the dialog should open on, once a `Window` is available.
#[derive(Clone)]
enum PendingDialog {
    /// A blank rule.
    New,
    /// An existing rule, by id.
    Edit(String),
}

/// The section's own state, embedded in [`SettingsPage`].
#[derive(Default)]
pub(crate) struct Section {
    /// A dialog that should be opened on the next frame.
    pending_dialog: Option<PendingDialog>,
    /// The rule whose deletion waits for a second click, by id.
    confirm_delete: Option<String>,
    /// A rules file read by an import, waiting for the user to say what to do
    /// with its conflicts.
    pending_import: Option<PendingImport>,
    /// The extension/program filter above the list.
    filter: Option<Entity<InputState>>,
    /// Keeps the filter's typing redrawing the list.
    filter_subscription: Option<gpui::Subscription>,
}

/// The rows of the "Abrir com" section.
pub(crate) fn groups(page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Vec<Group> {
    let open_with = &page.config.explorer.open_with;
    let mut groups = vec![Group::new(vec![
        Row::new(
            t!("Abrir com"),
            None,
            status_line(
                tf!(
                    "Arquivos com uma regra ativa abrem no programa dela; segure {key} enquanto dá dois cliques para usar o programa padrão do Windows.",
                    key = modifier_label(open_with.force_external_modifier)
                ),
                false,
            ),
        )
        .wide(),
        Row::hint(
            t!("Forçar o programa do sistema"),
            t!("Segure esta tecla enquanto dá dois cliques para abrir no programa padrão do Windows."),
            modifier_chips(page, open_with.force_external_modifier, cx),
        )
        .wide(),
        Row::new("", None, toolbar(page, cx)).wide(),
    ])];

    if let Some(pending) = &page.open_with.pending_import {
        groups.push(Group::titled(t!("Importar"), import_rows(pending, cx)));
    }

    groups.push(Group::titled(t!("Regras"), rule_rows(page, open_with, cx)));
    groups
}

/// The chips that pick the force-external key.
fn modifier_chips(
    page: &SettingsPage,
    chosen: ForceExternalModifier,
    cx: &mut Context<SettingsPage>,
) -> Div {
    let options: Vec<(&'static str, bool, Pick)> = [
        ("Ctrl", ForceExternalModifier::Ctrl),
        ("Shift", ForceExternalModifier::Shift),
        ("Alt", ForceExternalModifier::Alt),
    ]
    .iter()
    .map(|(label, value)| {
        (
            *label,
            chosen == *value,
            Pick::OpenWith(Action::SetModifier(*value)),
        )
    })
    .collect();
    page.chips("open-with-modifier", &options, false, cx)
}

/// The label of the force-external key, for the hint line.
fn modifier_label(modifier: ForceExternalModifier) -> &'static str {
    match modifier {
        ForceExternalModifier::Ctrl => "Ctrl",
        ForceExternalModifier::Shift => "Shift",
        ForceExternalModifier::Alt => "Alt",
    }
}

/// The list's filter field and the three buttons above it.
fn toolbar(page: &SettingsPage, cx: &mut Context<SettingsPage>) -> Div {
    let filter = page.open_with.filter.as_ref();
    let mut bar = div().flex().items_center().gap_2().flex_wrap();
    if let Some(filter) = filter {
        bar = bar.child(
            div()
                .w(px(260.0))
                .child(Input::new(filter).small().w(px(260.0))),
        );
    }
    bar.child(
        button(
            ElementId::Name(SharedString::from(format!("{ID}-new"))),
            format!("+ {}", t!("Nova regra")),
            false,
        )
        .on_click(
            cx.listener(|page, _event, _window, cx| page.pick(Pick::OpenWith(Action::NewRule), cx)),
        ),
    )
    .child(
        button(
            ElementId::Name(SharedString::from(format!("{ID}-import"))),
            t!("Importar"),
            false,
        )
        .on_click(
            cx.listener(|page, _event, _window, cx| page.pick(Pick::OpenWith(Action::Import), cx)),
        ),
    )
    .child(
        button(
            ElementId::Name(SharedString::from(format!("{ID}-export"))),
            t!("Exportar"),
            false,
        )
        .on_click(
            cx.listener(|page, _event, _window, cx| page.pick(Pick::OpenWith(Action::Export), cx)),
        ),
    )
}

/// One row per rule: its extensions, its program, and the controls that edit it.
fn rule_rows(
    page: &SettingsPage,
    open_with: &OpenWith,
    cx: &mut Context<SettingsPage>,
) -> Vec<Row> {
    let filter = page
        .open_with
        .filter
        .as_ref()
        .map(|input| input.read(cx).value().to_string())
        .unwrap_or_default();
    let filter = filter.trim().to_lowercase();
    let rules: Vec<&AssociationRule> = open_with
        .rule
        .iter()
        .filter(|rule| matches_filter(rule, &filter))
        .collect();
    if rules.is_empty() {
        let message = if open_with.rule.is_empty() {
            t!("Nenhuma regra ainda.")
        } else {
            t!("Nenhum")
        };
        return vec![Row::new(message, None, div().into_any_element()).wide()];
    }
    rules
        .into_iter()
        .map(|rule| {
            let edit_id = rule.id.clone();
            let copy_id = rule.id.clone();
            let remove_id = rule.id.clone();
            let label = extensions_label(rule);
            let hint = if rule.program.trim().is_empty() {
                t!("Nenhum").to_string()
            } else {
                rule.program.clone()
            };
            let confirm = page.open_with.confirm_delete.as_deref() == Some(rule.id.as_str());
            let mut controls = div().flex().items_center().gap_2();
            controls = controls.child(page.switch_pick(
                ElementId::Name(SharedString::from(format!("{ID}-enabled-{}", rule.id))),
                rule.enabled,
                Pick::OpenWith(Action::ToggleEnabled(rule.id.clone())),
                cx,
            ));
            controls = controls.child(
                button(
                    ElementId::Name(SharedString::from(format!("{ID}-edit-{}", rule.id))),
                    t!("Editar"),
                    false,
                )
                .on_click(cx.listener(move |page, _event, _window, cx| {
                    page.pick(Pick::OpenWith(Action::EditRule(edit_id.clone())), cx)
                })),
            );
            controls = controls.child(
                button(
                    ElementId::Name(SharedString::from(format!("{ID}-copy-{}", rule.id))),
                    t!("Copiar"),
                    false,
                )
                .on_click(cx.listener(move |page, _event, _window, cx| {
                    page.pick(Pick::OpenWith(Action::DuplicateRule(copy_id.clone())), cx)
                })),
            );
            let delete_label = if confirm {
                t!("Confirmar")
            } else {
                t!("Remover")
            };
            controls = controls.child(
                button(
                    ElementId::Name(SharedString::from(format!("{ID}-delete-{}", rule.id))),
                    delete_label,
                    true,
                )
                .on_click(cx.listener(move |page, _event, _window, cx| {
                    page.pick(Pick::OpenWith(Action::DeleteRule(remove_id.clone())), cx)
                })),
            );
            Row::hint(label, hint, controls).wide()
        })
        .collect()
}

/// The extensions of a rule, as the list shows them: `psd, psb`, or `*` for
/// the rule that covers files with no extension.
fn extensions_label(rule: &AssociationRule) -> String {
    let extensions: Vec<String> = rule
        .extensions
        .iter()
        .map(|extension| {
            if extension.trim().is_empty() {
                "*".to_string()
            } else {
                extension.trim().trim_start_matches('.').to_lowercase()
            }
        })
        .collect();
    if extensions.is_empty() {
        t!("Nenhum").to_string()
    } else {
        extensions.join(", ")
    }
}

/// The pending import's conflicts and the two ways to settle them.
fn import_rows(pending: &PendingImport, cx: &mut Context<SettingsPage>) -> Vec<Row> {
    let mut rows = vec![
        Row::new(
            format!("{} {}", t!("Importar"), pending.source),
            None,
            status_line(
                tf!(
                    "Conflitos com as regras atuais: {extensions}",
                    extensions = if pending.conflicts.is_empty() {
                        t!("Nenhum").to_string()
                    } else {
                        pending.conflicts.join(", ")
                    }
                ),
                !pending.conflicts.is_empty(),
            ),
        )
        .wide(),
    ];
    rows.push(
        Row::new(
            "",
            None,
            div()
                .flex()
                .gap_2()
                .child(
                    button(
                        ElementId::Name(SharedString::from(format!("{ID}-import-replace"))),
                        t!("Substituir"),
                        true,
                    )
                    .on_click(cx.listener(|page, _event, _window, cx| {
                        page.pick(Pick::OpenWith(Action::ResolveImport(true)), cx)
                    })),
                )
                .child(
                    button(
                        ElementId::Name(SharedString::from(format!("{ID}-import-skip"))),
                        t!("Pular"),
                        false,
                    )
                    .on_click(cx.listener(|page, _event, _window, cx| {
                        page.pick(Pick::OpenWith(Action::ResolveImport(false)), cx)
                    })),
                )
                .child(
                    button(
                        ElementId::Name(SharedString::from(format!("{ID}-import-cancel"))),
                        t!("Cancelar"),
                        false,
                    )
                    .on_click(cx.listener(|page, _event, _window, cx| {
                        page.pick(Pick::OpenWith(Action::CancelImport), cx)
                    })),
                ),
        )
        .wide(),
    );
    rows
}

// ---------------------------------------------------------------------------
// The dialog: one rule's fields, its preview and the two ways it ends

/// The form for one rule, as a view of its own so a failed save or a picked
/// path redraws it while the dialog stays open.
struct RuleDialog {
    /// The settings page this rule will be written through.
    page: WeakEntity<SettingsPage>,
    /// The rule being edited; `None` for a new one.
    editing: Option<String>,
    extensions: Entity<InputState>,
    program: Entity<InputState>,
    args: Entity<InputState>,
    cwd: Entity<InputState>,
    note: Entity<InputState>,
    sample: Entity<InputState>,
    enabled: bool,
    elevated: bool,
    run_mode: OpenWithRunMode,
    /// Why the last save or test run was refused.
    error: Option<SharedString>,
}

impl RuleDialog {
    /// Builds the fields (which need a window) and the view around them.
    fn build(
        page: WeakEntity<SettingsPage>,
        editing: Option<String>,
        rule: Option<&AssociationRule>,
        window: &mut Window,
        cx: &mut Context<SettingsPage>,
    ) -> Entity<Self> {
        let extensions = field(
            window,
            cx,
            "psd, psb",
            &rule
                .map(|rule| rule.extensions.join(", "))
                .unwrap_or_default(),
        );
        let program = field(
            window,
            cx,
            "%LumaFiles%\\tools\\programa.exe",
            rule.map_or("", |rule| rule.program.as_str()),
        );
        let args = field(
            window,
            cx,
            "%S",
            rule.and_then(|rule| rule.args.as_deref()).unwrap_or(""),
        );
        let cwd = field(
            window,
            cx,
            t!("Opcional"),
            rule.and_then(|rule| rule.cwd.as_deref()).unwrap_or(""),
        );
        let note = field(
            window,
            cx,
            t!("Opcional"),
            rule.and_then(|rule| rule.note.as_deref()).unwrap_or(""),
        );
        let sample = field(window, cx, "", "");
        cx.new(|_cx| Self {
            page,
            editing,
            extensions,
            program,
            args,
            cwd,
            note,
            sample,
            enabled: rule.is_none_or(|rule| rule.enabled),
            elevated: rule.is_some_and(|rule| rule.elevated),
            run_mode: rule.map_or(OpenWithRunMode::Normal, |rule| rule.run_mode),
            error: None,
        })
    }

    /// The form's fields as a draft, without validating anything.
    fn draft(&self, cx: &App) -> RuleDraft {
        RuleDraft {
            editing: self.editing.clone(),
            extensions: self.extensions.read(cx).value().to_string(),
            program: self.program.read(cx).value().to_string(),
            args: self.args.read(cx).value().to_string(),
            cwd: self.cwd.read(cx).value().to_string(),
            note: self.note.read(cx).value().to_string(),
            enabled: self.enabled,
            elevated: self.elevated,
            run_mode: self.run_mode,
        }
    }

    /// Checks the form and writes the rule, keeping the dialog open on failure
    /// (`Err` is the message to show).
    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let draft = self.draft(cx);
        let Some(page) = self.page.upgrade() else {
            return true;
        };
        match page.update(cx, |page, cx| save_draft(page, draft, cx)) {
            Ok(()) => true,
            Err(message) => {
                self.error = Some(message.into());
                cx.notify();
                false
            }
        }
    }

    /// Opens a picker for one of the dialog's paths and puts the choice in
    /// its field.
    fn browse(&mut self, target: Field, window: &mut Window, cx: &mut Context<Self>) {
        let directories = target == Field::Cwd;
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple: false,
            prompt: Some(SharedString::from(t!("Procurar…"))),
        });
        let input = match target {
            Field::Program => self.program.clone(),
            Field::Cwd => self.cwd.clone(),
            Field::Sample => self.sample.clone(),
        };
        cx.spawn_in(window, async move |_this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            cx.update(|window, cx| {
                input.update(cx, |state, cx| {
                    state.set_value(SharedString::from(path.display().to_string()), window, cx);
                });
            })
            .log_err();
        })
        .detach();
    }

    /// Appends one of `%P`/`%N`/`%S`/`%E` to the arguments field.
    fn insert_placeholder(
        &mut self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.args.read(cx).value().to_string();
        let separator = if current.is_empty() || current.ends_with(' ') {
            ""
        } else {
            " "
        };
        self.args.update(cx, |state, cx| {
            state.set_value(
                SharedString::from(format!("{current}{separator}{placeholder}")),
                window,
                cx,
            );
        });
    }

    /// Runs the form's rule once against a real file, before it is saved (§9.6).
    fn test_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.draft(cx);
        if draft.program.trim().is_empty() {
            self.error = Some(RuleProblem::NoProgram.text().into());
            cx.notify();
            return;
        }
        let rule = loose_rule(&draft);
        let sample = self.sample.read(cx).value().to_string();
        let sample = sample.trim().to_string();
        if sample.is_empty() {
            let receiver = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(SharedString::from(t!("Abrir"))),
            });
            let rule_for_run = rule.clone();
            let sample_input = self.sample.clone();
            let weak = cx.entity().downgrade();
            cx.spawn_in(window, async move |_this, cx| {
                let Ok(Ok(Some(paths))) = receiver.await else {
                    return;
                };
                let Some(path) = paths.into_iter().next() else {
                    return;
                };
                let sample = path.display().to_string();
                cx.update(|window, cx| {
                    sample_input.update(cx, |state, cx| {
                        state.set_value(SharedString::from(sample.clone()), window, cx);
                    });
                    weak.update(cx, |this, cx| this.run_test_open(rule_for_run, sample, cx))
                        .log_err();
                })
                .log_err();
            })
            .detach();
            return;
        }
        self.run_test_open(rule, sample, cx);
    }

    /// Runs `rule` against `sample` and reports what it did (§9.6).
    ///
    /// A rule with `elevated` starts through `ShellExecuteExW`'s "runas" verb,
    /// which pumps the caller's message queue while the elevation prompt
    /// settles; on the foreground thread that re-enters GPUI's window procedure
    /// while the window update holds the app borrow, and the second borrow
    /// aborts the process — the crash `explorer::navigation` keeps off the
    /// double click. The elevated test run gets its own thread for the same
    /// reason; a plain one is a `Command::spawn` and stays synchronous.
    fn run_test_open(&mut self, rule: AssociationRule, sample: String, cx: &mut Context<Self>) {
        if !rule.elevated {
            let outcome = crate::explorer::open_with::start_internal(&rule, &sample);
            self.report(outcome, &sample);
            cx.notify();
            return;
        }
        let started = cx.background_spawn({
            let sample = sample.clone();
            async move { crate::explorer::open_with::start_internal(&rule, &sample) }
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let outcome = started.await;
            this.update(cx, |this, cx| {
                this.report(outcome, &sample);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Shows what the "test open" did.
    fn report(&mut self, outcome: Result<(), String>, sample: &str) {
        self.error = outcome.err().map(|error| {
            SharedString::from(tf!(
                "Não foi possível abrir {path}: {error}",
                path = sample,
                error = error
            ))
        });
    }

    /// The command line the form would run, for the preview row.
    fn preview(&self, cx: &App) -> Option<String> {
        let draft = self.draft(cx);
        let sample = self.sample.read(cx).value().to_string();
        if draft.program.trim().is_empty() || sample.trim().is_empty() {
            return None;
        }
        let rule = loose_rule(&draft);
        Some(crate::explorer::open_with::preview(&rule, sample.trim()))
    }

    /// One labelled row of the dialog.
    fn row(
        &self,
        label: impl Into<SharedString>,
        hint: Option<SharedString>,
        control: impl IntoElement,
    ) -> Div {
        dialog_row(label, hint, control)
    }

    /// The chips that pick the run mode.
    fn run_mode_chips(&self, cx: &mut Context<Self>) -> Div {
        let options: [(&'static str, OpenWithRunMode); 3] = [
            (t!("Normal"), OpenWithRunMode::Normal),
            (t!("Oculto"), OpenWithRunMode::Hidden),
            (t!("Minimizado"), OpenWithRunMode::Minimized),
        ];
        let mut row = div()
            .flex()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(7.0))
            .bg(rgb(theme::bg()))
            .border_1()
            .border_color(rgb(theme::border()));
        for (index, (label, mode)) in options.into_iter().enumerate() {
            let selected = self.run_mode == mode;
            row = row.child(
                div()
                    .id(ElementId::NamedInteger(
                        SharedString::from(format!("{ID}-run-mode")),
                        index as u64,
                    ))
                    .h(px(26.0))
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_sm()
                    .whitespace_nowrap()
                    .map(|this| {
                        if selected {
                            this.bg(rgb(theme::accent()))
                                .text_color(rgb(theme::accent_fg()))
                        } else {
                            this.text_color(rgb(theme::fg_secondary())).hover(|style| {
                                style
                                    .bg(rgb(theme::bg_hover()))
                                    .text_color(rgb(theme::fg()))
                            })
                        }
                    })
                    .when(!selected, |this| {
                        this.on_click(cx.listener(move |this, _event, _window, cx| {
                            this.run_mode = mode;
                            cx.notify();
                        }))
                    })
                    .child(label),
            );
        }
        row
    }
}

impl Render for RuleDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Two columns: what runs on the left, how and with what to check it on
        // the right. The fields that matter most (extensions and program) read
        // top-down like the file they become. A window too narrow for both puts
        // them one under the other instead of squeezing the right column away.
        let narrow = window.viewport_size().width < px(820.0);
        let mut left = div().flex().flex_col().gap_3();
        if !narrow {
            left = left.w(px(460.0)).flex_shrink_0();
        }
        left = left.child(
            self.row(
                t!("Extensões"),
                Some(
                    t!("Vários valores separados por vírgula; use * para arquivos sem extensão.")
                        .into(),
                ),
                text_field(&self.extensions),
            ),
        );
        left = left.child(self.row(
            t!("Programa"),
            None,
            path_field(&self.program, Field::Program, cx),
        ));
        left = left.child(
            self.row(
                t!("Argumentos"),
                None,
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(text_field(&self.args))
                    .child(placeholder_chips(cx)),
            ),
        );
        left = left.child(self.row(
            t!("Pasta de trabalho"),
            None,
            path_field(&self.cwd, Field::Cwd, cx),
        ));
        left = left.child(self.row(t!("Observação (opcional)"), None, text_field(&self.note)));

        let mut right = div().flex().flex_col().gap_3().flex_1().min_w(px(0.0));
        right = right.child(self.row(
            t!("Modo de execução"),
            Some(t!("Como a janela do programa aparece.").into()),
            self.run_mode_chips(cx),
        ));
        right = right.child(self.row(
            t!("Ativada"),
            Some(t!("Desativada fica no arquivo, mas não decide nada.").into()),
            switch(
                ElementId::Name(SharedString::from(format!("{ID}-form-enabled"))),
                self.enabled,
                |this| this.enabled = !this.enabled,
                cx,
            ),
        ));
        right = right.child(self.row(
            t!("Executar como administrador"),
            Some(t!("Pede elevação (UAC) ao abrir o arquivo.").into()),
            switch(
                ElementId::Name(SharedString::from(format!("{ID}-form-admin"))),
                self.elevated,
                |this| this.elevated = !this.elevated,
                cx,
            ),
        ));
        right = right.child(
            self.row(
                t!("Arquivo"),
                Some(t!("Use um arquivo real para ver a prévia e testar a abertura.").into()),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(text_field(&self.sample))
                    .child(browse_button(Field::Sample, cx)),
            ),
        );
        let preview = self.preview(cx);
        right = right.child(
            self.row(
                t!("Prévia"),
                None,
                match preview {
                    Some(text) => div()
                        .w_full()
                        .text_xs()
                        .text_color(rgb(theme::fg_secondary()))
                        .child(text)
                        .into_any_element(),
                    None => status_line(t!("Escolha o programa e um arquivo de exemplo."), false)
                        .into_any_element(),
                },
            ),
        );
        right = right.child(
            div().flex().gap_2().child(
                button(
                    ElementId::Name(SharedString::from(format!("{ID}-form-test"))),
                    t!("Testar abertura"),
                    false,
                )
                .on_click(cx.listener(|this, _event, window, cx| this.test_open(window, cx))),
            ),
        );

        let columns = if narrow {
            div().flex().flex_col().gap_4().child(left).child(right)
        } else {
            div().flex().items_start().gap_5().child(left).child(right)
        };
        let mut body = div().flex().flex_col().gap_3().w_full().child(columns);
        if let Some(error) = self.error.clone() {
            body = body.child(status_line(error, true));
        }
        body
    }
}

/// Opens the rule dialog for `pending`, once a window is available.
fn open_rule_dialog(
    page: &mut SettingsPage,
    pending: PendingDialog,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) {
    let (editing, rule) = match &pending {
        PendingDialog::New => (None, None),
        PendingDialog::Edit(id) => (
            Some(id.clone()),
            page.config
                .explorer
                .open_with
                .rule
                .iter()
                .find(|rule| rule.id == *id)
                .cloned(),
        ),
    };
    if matches!(pending, PendingDialog::Edit(_)) && rule.is_none() {
        // The rule went away between the click and the render (a config reload
        // deleted it): nothing to edit.
        return;
    }
    let view = RuleDialog::build(
        cx.entity().downgrade(),
        editing.clone(),
        rule.as_ref(),
        window,
        cx,
    );
    let title = if editing.is_some() {
        t!("Editar regra")
    } else {
        t!("Nova regra")
    };
    window.open_dialog(cx, move |dialog, window, _cx| {
        let view = view.clone();
        let ok = view.clone();
        // Two columns of fields need more room than the default 480, but the
        // dialog must still fit a window somebody has made narrow.
        let width = window.viewport_size().width.min(px(880.0)) - px(32.0);
        dialog
            .title(title)
            .w(width)
            .confirm()
            .button_props(
                DialogButtonProps::default()
                    .ok_text(t!("Salvar"))
                    .cancel_text(t!("Cancelar")),
            )
            .child(view)
            .on_ok(move |_, _window, cx| ok.update(cx, |view, cx| view.save(cx)))
    });
}

/// Makes the section's filter and opens a dialog a click asked for.
pub(crate) fn ensure_inputs(
    page: &mut SettingsPage,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) {
    if page.open_with.filter.is_none() {
        let filter = field(window, cx, t!("Filtrar"), "");
        page.open_with.filter_subscription = Some(cx.subscribe(
            &filter,
            |_page, _input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));
        page.open_with.filter = Some(filter);
    }
    if let Some(pending) = page.open_with.pending_dialog.take() {
        // Opening a dialog writes to the window's dialog layer, which must not
        // happen while the page is being rendered: the next task does it.
        cx.spawn_in(window, async move |this, cx| {
            this.update_in(cx, |page, window, cx| {
                open_rule_dialog(page, pending, window, cx)
            })
            .log_err();
        })
        .detach();
    }
}

/// Validates a draft and writes it into the list and the file.
///
/// The dialog's save button is the only caller; `Err` is the message it shows.
fn save_draft(
    page: &mut SettingsPage,
    draft: RuleDraft,
    cx: &mut Context<SettingsPage>,
) -> Result<(), String> {
    let rules = page.config.explorer.open_with.rule.clone();
    let rule = rule_from(draft, &rules).map_err(|problem| problem.text())?;
    // §9.8: a program that does not resolve is the last thing the form checks,
    // so a rule cannot be saved pointing nowhere.
    if let Err(expanded) = crate::explorer::open_with::program_path(&rule.program) {
        return Err(RuleProblem::ProgramMissing(expanded.to_string_lossy().into_owned()).text());
    }
    let mut open_with = page.config.explorer.open_with.clone();
    match open_with
        .rule
        .iter_mut()
        .find(|existing| existing.id == rule.id)
    {
        Some(existing) => *existing = rule,
        None => open_with.rule.push(rule),
    }
    persist(page, open_with, cx);
    Ok(())
}

/// One text field of the dialog, made with its placeholder and value in it.
fn field(
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
    placeholder: impl Into<SharedString>,
    value: &str,
) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(window, cx));
    input.update(cx, |state, cx| {
        state.set_placeholder(placeholder, window, cx);
        state.set_value(value.to_string(), window, cx);
    });
    input
}

/// One text field of the dialog.
fn text_field(input: &Entity<InputState>) -> AnyElement {
    div()
        .flex_1()
        .min_w(px(0.0))
        .child(Input::new(input).small().w_full())
        .into_any_element()
}

/// A text field with its "browse" button.
fn path_field(
    input: &Entity<InputState>,
    target: Field,
    cx: &mut Context<RuleDialog>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(text_field(input))
        .child(browse_button(target, cx))
        .into_any_element()
}

/// The "browse" button beside a path field.
fn browse_button(target: Field, cx: &mut Context<RuleDialog>) -> Stateful<Div> {
    button(
        ElementId::Name(SharedString::from(format!("{ID}-browse-{target:?}"))),
        t!("Procurar…"),
        false,
    )
    .on_click(cx.listener(move |this, _event, window, cx| this.browse(target, window, cx)))
}

/// The `%P %N %S %E %P%S` buttons under the arguments field.
fn placeholder_chips(cx: &mut Context<RuleDialog>) -> Div {
    let mut chips = div().flex().items_center().gap_1();
    for placeholder in ["%P", "%N", "%S", "%E", "%P%S"] {
        chips = chips.child(
            button(
                ElementId::Name(SharedString::from(format!(
                    "{ID}-placeholder-{placeholder}"
                ))),
                placeholder,
                false,
            )
            .on_click(cx.listener(move |this, _event, window, cx| {
                this.insert_placeholder(placeholder, window, cx)
            })),
        );
    }
    chips
}

/// An on/off switch of the dialog. Mirrors `SettingsPage::switch_pick`'s look;
/// it lives here because the dialog has its own context.
fn switch(
    id: impl Into<ElementId>,
    on: bool,
    flip: impl Fn(&mut RuleDialog) + 'static,
    cx: &mut Context<RuleDialog>,
) -> Stateful<Div> {
    const WIDTH: f32 = 38.0;
    const HEIGHT: f32 = 22.0;
    const KNOB: f32 = 16.0;
    let inset = (HEIGHT - KNOB) / 2.0;
    div()
        .id(id)
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .on_click(cx.listener(move |this, _event, _window, cx| {
            flip(this);
            cx.notify();
        }))
        .child(
            div()
                .text_xs()
                .text_color(rgb(if on {
                    theme::fg()
                } else {
                    theme::fg_secondary()
                }))
                .child(if on { t!("Ligado") } else { t!("Desligado") }),
        )
        .child(
            div()
                .relative()
                .w(px(WIDTH))
                .h(px(HEIGHT))
                .rounded_full()
                .border_1()
                .map(|track| {
                    if on {
                        track
                            .bg(rgb(theme::accent()))
                            .border_color(rgb(theme::accent()))
                    } else {
                        track
                            .bg(rgb(theme::bg()))
                            .border_color(rgb(theme::border_hover()))
                    }
                })
                .child(
                    div()
                        .absolute()
                        .top(px(inset - 1.0))
                        .left(px(if on {
                            WIDTH - KNOB - inset - 1.0
                        } else {
                            inset - 1.0
                        }))
                        .size(px(KNOB))
                        .rounded_full()
                        .bg(rgb(if on {
                            theme::accent_fg()
                        } else {
                            theme::fg_secondary()
                        })),
                ),
        )
}

/// A labelled row of the dialog.
fn dialog_row(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(theme::fg()))
                .child(label.into()),
        )
        .when_some(hint, |this, hint| {
            this.child(
                div()
                    .text_xs()
                    .text_color(rgb(theme::fg_secondary()))
                    .child(hint),
            )
        })
        .child(control)
}

/// A small line of text under a field, red when it is a reason something cannot
/// be done.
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

// ---------------------------------------------------------------------------
// Validation and the rules text

/// `text` trimmed, or `None` when it is empty (so the file keeps its defaults).
fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// The extensions a typed field names: comma, semicolon or space separated,
/// without the dot, in lower case, without repeats. `*` is the rule for files
/// with no extension and becomes the empty string, the same spelling the file
/// uses.
#[must_use]
pub(crate) fn parse_extensions(text: &str) -> Vec<String> {
    let mut extensions: Vec<String> = Vec::new();
    for token in text.split([',', ';', ' ', '\n', '\t']) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let extension = if token == "*" {
            String::new()
        } else {
            config::open_with::normalized_extension(token)
        };
        if !extensions.contains(&extension) {
            extensions.push(extension);
        }
    }
    extensions
}

/// The rule a draft describes, or the first reason it cannot be one.
pub(crate) fn rule_from(
    draft: RuleDraft,
    rules: &[AssociationRule],
) -> Result<AssociationRule, RuleProblem> {
    let extensions = parse_extensions(&draft.extensions);
    if extensions.is_empty() {
        return Err(RuleProblem::NoExtensions);
    }
    for token in draft.extensions.split([',', ';', ' ', '\n', '\t']) {
        let token = token.trim();
        if token.is_empty() || token == "*" {
            continue;
        }
        if token.contains('.') {
            return Err(RuleProblem::BadExtension(token.to_string()));
        }
    }
    if draft.program.trim().is_empty() {
        return Err(RuleProblem::NoProgram);
    }
    for extension in &extensions {
        if let Some(owner) = rules.iter().find(|rule| {
            rule.enabled
                && Some(rule.id.as_str()) != draft.editing.as_deref()
                && rule.matches_extension(extension)
        }) {
            return Err(RuleProblem::DuplicateExtension {
                extension: if extension.is_empty() {
                    "*".to_string()
                } else {
                    extension.clone()
                },
                owner: rule_label(owner),
            });
        }
    }
    let mut rule = loose_rule(&draft);
    if rule.id.trim().is_empty() {
        rule.id = unique_id(
            &format!("rule-{}", extensions.first().cloned().unwrap_or_default()),
            rules.iter().map(|rule| rule.id.as_str()),
        );
    }
    Ok(rule)
}

/// The draft as a rule, without the checks [`rule_from`] makes: what the
/// preview and "test open" run, so a half-filled form can still show its
/// command line.
fn loose_rule(draft: &RuleDraft) -> AssociationRule {
    AssociationRule {
        id: draft.editing.clone().unwrap_or_default(),
        extensions: parse_extensions(&draft.extensions),
        enabled: draft.enabled,
        program: draft.program.trim().to_string(),
        args: non_empty(&draft.args),
        cwd: non_empty(&draft.cwd),
        run_mode: draft.run_mode,
        elevated: draft.elevated,
        note: non_empty(&draft.note),
    }
}

/// How a message names a rule: its id, else its program, else its extensions.
fn rule_label(rule: &AssociationRule) -> String {
    if !rule.id.trim().is_empty() {
        return rule.id.trim().to_string();
    }
    if !rule.program.trim().is_empty() {
        return rule.program.trim().to_string();
    }
    extensions_label(rule)
}

/// `candidate` if no rule uses it, otherwise `candidate-2`, `candidate-3`, ...
fn unique_id<'a>(candidate: &str, taken: impl Iterator<Item = &'a str>) -> String {
    let taken: Vec<&str> = taken.collect();
    if !taken.contains(&candidate) {
        return candidate.to_string();
    }
    let mut attempt = 2u32;
    loop {
        let next = format!("{candidate}-{attempt}");
        if !taken.contains(&next.as_str()) {
            return next;
        }
        attempt += 1;
    }
}

/// Whether a rule matches the list's filter: an extension, the program or the
/// note contains it, case-insensitively.
#[must_use]
pub(crate) fn matches_filter(rule: &AssociationRule, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    rule.extensions
        .iter()
        .any(|extension| extension.to_lowercase().contains(filter))
        || rule.program.to_lowercase().contains(filter)
        || rule
            .note
            .as_deref()
            .is_some_and(|note| note.to_lowercase().contains(filter))
}

/// The extensions of `imported` that a rule of `current` already covers.
#[must_use]
pub(crate) fn conflicting_extensions(
    current: &[AssociationRule],
    imported: &AssociationRule,
) -> Vec<String> {
    imported
        .extensions
        .iter()
        .filter(|extension| {
            current
                .iter()
                .any(|rule| rule.enabled && rule.matches_extension(&normalized(extension)))
        })
        .map(|extension| {
            let normalized = normalized(extension);
            if normalized.is_empty() {
                "*".to_string()
            } else {
                normalized
            }
        })
        .collect()
}

/// One extension as matching reads it.
fn normalized(extension: &str) -> String {
    let extension = extension.trim();
    if extension == "*" {
        return String::new();
    }
    config::open_with::normalized_extension(extension)
}

/// Merges `imported` into `current` (§9.7).
///
/// `replace` removes the current rules whose extensions clash with an imported
/// one before adding it; otherwise a clashing imported rule is left out. Every
/// added rule gets a fresh id where needed, so an import can never silently
/// replace a rule the user wrote.
pub(crate) fn merge_import(
    current: &mut Vec<AssociationRule>,
    imported: Vec<AssociationRule>,
    replace: bool,
) -> ImportSummary {
    let mut summary = ImportSummary {
        added: 0,
        skipped: 0,
        conflicts: Vec::new(),
    };
    for mut rule in imported {
        let conflicts = conflicting_extensions(current, &rule);
        if !conflicts.is_empty() {
            for extension in &conflicts {
                if !summary.conflicts.contains(extension) {
                    summary.conflicts.push(extension.clone());
                }
            }
            if !replace {
                summary.skipped += 1;
                continue;
            }
            current.retain(|existing| {
                !existing.enabled
                    || !rule
                        .extensions
                        .iter()
                        .any(|extension| existing.matches_extension(&normalized(extension)))
            });
        }
        rule.id = unique_id(
            &if rule.id.trim().is_empty() {
                format!(
                    "rule-{}",
                    normalized(rule.extensions.first().map_or("", String::as_str))
                )
            } else {
                rule.id.clone()
            },
            current.iter().map(|existing| existing.id.as_str()),
        );
        current.push(rule);
        summary.added += 1;
    }
    summary
}

/// Reads the rules of an exported file, for [`Action::Import`].
///
/// Off the UI thread by construction: only called inside `cx.background_spawn`.
#[allow(clippy::disallowed_methods)]
fn read_import(path: &Path) -> Result<(Vec<AssociationRule>, String), String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let (config, diagnostics) = config::Config::from_toml_str(&text);
    let rules = config.explorer.open_with.rule;
    if rules.is_empty() {
        let reason = diagnostics
            .first()
            .map(|diagnostic| diagnostic.message.clone())
            .unwrap_or_else(|| t!("Nenhuma regra para importar.").to_string());
        return Err(reason);
    }
    Ok((rules, path.display().to_string()))
}

/// Writes `open_with` into `config.toml` (§3.1) and shows it at once.
///
/// The write only replaces the `[explorer.open_with]` region, so the rest of
/// the file keeps its comments; the watcher then applies the new rules to the
/// open windows the same way a hand edit would.
fn persist(page: &mut SettingsPage, open_with: OpenWith, cx: &mut Context<SettingsPage>) {
    page.config.explorer.open_with = open_with.clone();
    page.open_with.confirm_delete = None;
    let path = config::paths::config_file();
    let write = cx.background_spawn(async move { config::open_with::write_to(&path, &open_with) });
    cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
        if let Err(error) = write.await {
            this.update(cx, |page, cx| {
                page.status = Some((
                    tf!(
                        "Não foi possível salvar a configuração: {error}",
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
    cx.notify();
}

// ---------------------------------------------------------------------------
// The other actions of the section

/// The dispatcher for every [`Action`] of this section.
pub(super) fn apply(page: &mut SettingsPage, action: Action, cx: &mut Context<SettingsPage>) {
    match action {
        Action::SetModifier(modifier) => {
            let mut open_with = page.config.explorer.open_with.clone();
            open_with.force_external_modifier = modifier;
            persist(page, open_with, cx);
        }
        Action::NewRule => {
            page.open_with.pending_dialog = Some(PendingDialog::New);
            cx.notify();
        }
        Action::EditRule(id) => {
            page.open_with.pending_dialog = Some(PendingDialog::Edit(id));
            cx.notify();
        }
        Action::DuplicateRule(id) => {
            let mut open_with = page.config.explorer.open_with.clone();
            if let Some(rule) = open_with.rule.iter().find(|rule| rule.id == id).cloned() {
                let mut copy = rule;
                copy.id = unique_id(
                    &format!("{}-copy", copy.id),
                    open_with.rule.iter().map(|rule| rule.id.as_str()),
                );
                open_with.rule.push(copy);
                persist(page, open_with, cx);
            }
        }
        Action::DeleteRule(id) => {
            if page.open_with.confirm_delete.as_deref() == Some(id.as_str()) {
                page.open_with.confirm_delete = None;
                let mut open_with = page.config.explorer.open_with.clone();
                open_with.rule.retain(|rule| rule.id != id);
                persist(page, open_with, cx);
            } else {
                page.open_with.confirm_delete = Some(id);
                cx.notify();
            }
        }
        Action::ToggleEnabled(id) => {
            let mut open_with = page.config.explorer.open_with.clone();
            if let Some(rule) = open_with.rule.iter_mut().find(|rule| rule.id == id) {
                rule.enabled = !rule.enabled;
            }
            persist(page, open_with, cx);
        }
        Action::CancelImport => {
            page.open_with.pending_import = None;
            cx.notify();
        }
        Action::ResolveImport(replace) => resolve_import(page, replace, cx),
        Action::Import => start_import(cx),
        Action::Export => start_export(page, cx),
    }
}

/// Opens a picker for a rules file and reads it off the UI thread.
fn start_import(cx: &mut Context<SettingsPage>) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(SharedString::from(t!("Importar"))),
    });
    cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
        let Ok(Ok(Some(paths))) = receiver.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };
        let read = cx.background_spawn(async move { read_import(&path) });
        let outcome = read.await;
        this.update(cx, |page, cx| match outcome {
            Ok((rules, source)) => {
                let conflicts: Vec<String> = {
                    let current = &page.config.explorer.open_with.rule;
                    let mut conflicts = Vec::new();
                    for rule in &rules {
                        for extension in conflicting_extensions(current, rule) {
                            if !conflicts.contains(&extension) {
                                conflicts.push(extension);
                            }
                        }
                    }
                    conflicts
                };
                page.open_with.pending_import = Some(PendingImport {
                    rules,
                    source,
                    conflicts,
                });
                cx.notify();
            }
            Err(error) => {
                page.status = Some((
                    tf!("Não foi possível ler o arquivo: {error}", error = error),
                    true,
                ));
                cx.notify();
            }
        })
        .log_err();
    })
    .detach();
}

/// Applies the pending import, replacing the clashing rules or keeping them.
fn resolve_import(page: &mut SettingsPage, replace: bool, cx: &mut Context<SettingsPage>) {
    let Some(pending) = page.open_with.pending_import.take() else {
        return;
    };
    let mut open_with = page.config.explorer.open_with.clone();
    let summary = merge_import(&mut open_with.rule, pending.rules, replace);
    page.status = Some((
        tf!(
            "Regras importadas: {count}; ignoradas: {skipped}.",
            count = summary.added,
            skipped = summary.skipped
        ),
        false,
    ));
    persist(page, open_with, cx);
}

/// Writes the rules to a file the user picks, as the same `[explorer.open_with]`
/// section `config.toml` holds, so it can be shared and imported back.
fn start_export(page: &mut SettingsPage, cx: &mut Context<SettingsPage>) {
    let open_with = page.config.explorer.open_with.clone();
    let directory = config::paths::config_file()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let receiver = cx.prompt_for_new_path(&directory, Some("open-with.toml"));
    cx.spawn(async move |this: WeakEntity<SettingsPage>, cx| {
        let Ok(Ok(Some(path))) = receiver.await else {
            return;
        };
        let write = cx.background_spawn(async move {
            let text = config::open_with::to_section_toml(&open_with)
                .map_err(|error| error.to_string())?;
            nohrs_services::fs::write_atomically(&path, &text).map_err(|error| error.to_string())
        });
        let outcome = write.await;
        this.update(cx, |page, cx| {
            page.status = Some(match outcome {
                Ok(_) => (t!("Regras exportadas.").to_string(), false),
                Err(error) => (
                    tf!("Não foi possível exportar: {error}", error = error),
                    true,
                ),
            });
            cx.notify();
        })
        .log_err();
    })
    .detach();
}

#[cfg(test)]
// Tests build drafts and rules by hand; a panic is the failure a test wants.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::settings::{SettingsPage, SettingsSection};
    use gpui::{IntoElement, Render, TestAppContext};

    fn rule(id: &str, extensions: &[&str], program: &str) -> AssociationRule {
        AssociationRule {
            id: id.to_string(),
            extensions: extensions.iter().map(|e| (*e).to_string()).collect(),
            program: program.to_string(),
            ..AssociationRule::default()
        }
    }

    fn draft(extensions: &str, program: &str) -> RuleDraft {
        RuleDraft {
            editing: None,
            extensions: extensions.to_string(),
            program: program.to_string(),
            args: String::new(),
            cwd: String::new(),
            note: String::new(),
            enabled: true,
            elevated: false,
            run_mode: OpenWithRunMode::Normal,
        }
    }

    #[test]
    fn typed_extensions_lose_their_dots_and_repeats() {
        assert_eq!(
            parse_extensions("PSD, .psb; txt txt"),
            vec!["psd", "psb", "txt"]
        );
        assert_eq!(parse_extensions(""), Vec::<String>::new());
        assert_eq!(parse_extensions(" * "), vec![String::new()]);
    }

    #[test]
    fn a_rule_needs_extensions_and_a_program() {
        assert_eq!(
            rule_from(draft("", "e.exe"), &[]),
            Err(RuleProblem::NoExtensions)
        );
        assert_eq!(
            rule_from(draft("psd", "  "), &[]),
            Err(RuleProblem::NoProgram)
        );
        let made = rule_from(draft("psd, psb", "photo.exe"), &[]).expect("the draft is valid");
        assert_eq!(made.extensions, vec!["psd", "psb"]);
        assert_eq!(
            made.id, "rule-psd",
            "a new rule names itself after its first extension"
        );
        assert!(made.enabled);
        assert_eq!(made.args, None);
    }

    #[test]
    fn a_dotted_extension_is_refused_with_the_token() {
        assert_eq!(
            rule_from(draft(".psd", "photo.exe"), &[]),
            Err(RuleProblem::BadExtension(".psd".to_string()))
        );
    }

    #[test]
    fn an_extension_another_rule_covers_is_a_conflict() {
        let existing = vec![rule("photos", &["psd"], "photo.exe")];
        match rule_from(draft("psd, png", "other.exe"), &existing) {
            Err(RuleProblem::DuplicateExtension { extension, owner }) => {
                assert_eq!(extension, "psd");
                assert_eq!(owner, "photos");
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn editing_a_rule_does_not_conflict_with_itself() {
        let mut edit = draft("psd", "photo.exe");
        edit.editing = Some("photos".to_string());
        assert!(rule_from(edit, &[rule("photos", &["psd"], "photo.exe")]).is_ok());
    }

    #[test]
    fn a_disabled_rule_does_not_block_another_one() {
        let mut disabled = rule("old", &["psd"], "old.exe");
        disabled.enabled = false;
        assert!(rule_from(draft("psd", "photo.exe"), &[disabled]).is_ok());
    }

    #[test]
    fn the_filter_matches_extensions_programs_and_notes() {
        let mut ruled = rule("photos", &["psd"], "C:\\tools\\photo.exe");
        ruled.note = Some("imagens".to_string());
        assert!(matches_filter(&ruled, ""));
        assert!(matches_filter(&ruled, "ps"));
        assert!(matches_filter(&ruled, "photo"));
        assert!(matches_filter(&ruled, "imag"));
        assert!(!matches_filter(&ruled, "video"));
    }

    #[test]
    fn an_import_with_no_conflicts_adds_every_rule() {
        let mut current = vec![rule("txt", &["txt"], "editor.exe")];
        let summary = merge_import(
            &mut current,
            vec![rule("psd", &["psd"], "photo.exe")],
            false,
        );
        assert_eq!(summary.added, 1);
        assert_eq!(summary.skipped, 0);
        assert!(summary.conflicts.is_empty());
        assert_eq!(current.len(), 2);
    }

    #[test]
    fn an_import_that_skips_conflicts_keeps_the_current_rule() {
        let mut current = vec![rule("txt", &["txt"], "editor.exe")];
        let summary = merge_import(
            &mut current,
            vec![rule("other", &["TXT"], "other.exe")],
            false,
        );
        assert_eq!(summary.added, 0);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.conflicts, vec!["txt"]);
        assert_eq!(current[0].program, "editor.exe");
    }

    #[test]
    fn an_import_that_replaces_conflicts_takes_over_their_extensions() {
        let mut current = vec![
            rule("txt", &["txt", "log"], "editor.exe"),
            rule("png", &["png"], "view.exe"),
        ];
        let summary = merge_import(
            &mut current,
            vec![rule("texts", &["txt", "md"], "better.exe")],
            true,
        );
        assert_eq!(summary.added, 1);
        assert_eq!(summary.conflicts, vec!["txt"]);
        assert_eq!(
            current
                .iter()
                .map(|rule| rule.id.as_str())
                .collect::<Vec<_>>(),
            vec!["png", "texts"],
            "the clashing rule is gone, the unrelated one stays"
        );
    }

    #[test]
    fn an_imported_rule_never_takes_an_id_that_is_already_used() {
        let mut current = vec![rule("txt", &["txt"], "editor.exe")];
        let summary = merge_import(&mut current, vec![rule("txt", &["md"], "md.exe")], false);
        assert_eq!(summary.added, 1);
        assert_eq!(current[1].id, "txt-2");
    }

    #[test]
    fn a_rule_written_with_an_extension_that_needs_no_dot_is_read_back() {
        // The exported section is what an import reads: the round trip has to
        // keep the rule as the dialog showed it.
        let open_with = OpenWith {
            force_external_modifier: ForceExternalModifier::Alt,
            rule: vec![AssociationRule {
                id: "rule-psd".to_string(),
                extensions: vec!["psd".to_string(), String::new()],
                program: "%LumaFiles%\\tools\\photo.exe".to_string(),
                args: Some("%S".to_string()),
                run_mode: OpenWithRunMode::Hidden,
                elevated: true,
                ..AssociationRule::default()
            }],
        };
        let text = config::open_with::to_section_toml(&open_with).expect("it serializes");
        let (config, diagnostics) = config::Config::from_toml_str(&text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.explorer.open_with, open_with);
    }

    /// The list the section draws: one row per rule, under its own heading.
    #[gpui::test]
    fn the_section_lists_one_row_per_rule(cx: &mut TestAppContext) {
        let page = cx.new(SettingsPage::new);
        page.update(cx, |page, cx| {
            assert!(SettingsSection::ALL.contains(&SettingsSection::OpenWith));
            page.config.explorer.open_with.rule = vec![
                rule("photos", &["psd", "psb"], "C:\\tools\\photo.exe"),
                rule("texts", &["txt"], "C:\\tools\\editor.exe"),
            ];
            let groups = super::groups(page, cx);
            let group = groups
                .iter()
                .find(|group| group.title == Some(t!("Regras")))
                .expect("the rules group");
            assert_eq!(group.rows.len(), 2);
            assert_eq!(group.rows[0].label, "psd, psb");
            assert_eq!(
                group.rows[0].hint.as_ref().map(ToString::to_string),
                Some("C:\\tools\\photo.exe".to_string()),
                "the row names the program under the extensions"
            );
            // The form lives in a dialog now, not in the section.
            assert!(
                !groups
                    .iter()
                    .any(|group| group.title == Some(t!("Nova regra")))
            );
        });
    }

    /// A bare view for the window the settings page is built in; neither the
    /// page nor the dialog is drawn, so the test does not need the component
    /// theme.
    struct Preview<T>(T);

    impl<T: 'static> Render for Preview<T> {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    #[gpui::test]
    fn the_new_rule_button_opens_the_dialog(cx: &mut TestAppContext) {
        use gpui_component::WindowExt as _;

        /// The window's root, with the dialog layer the real window mounts.
        struct Host(Entity<SettingsPage>);

        impl Render for Host {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .child(self.0.clone())
                    .children(gpui_component::Root::render_dialog_layer(window, cx))
            }
        }

        cx.update(gpui_component::init);
        let window = cx.add_window(|window, cx| {
            let page = cx.new(SettingsPage::new);
            page.update(cx, |page, cx| {
                apply(page, Action::NewRule, cx);
                ensure_inputs(page, window, cx);
            });
            let host = cx.new(|_cx| Host(page));
            gpui_component::Root::new(host, window, cx)
        });
        // The dialog is opened on the next task, so the settings page is not
        // written to while it is being rendered.
        cx.run_until_parked();
        window
            .update(cx, |_root, window, cx| {
                // `has_active_dialog` reads Root, which is being updated right
                // now, so the check waits for the next effect.
                window.defer(cx, |window, cx| {
                    assert!(
                        window.has_active_dialog(cx),
                        "the new rule button opens the form as a dialog"
                    );
                });
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn an_empty_form_is_refused_by_the_dialog(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let page = cx.new(SettingsPage::new);
            let dialog = page.update(cx, |_page, cx| {
                RuleDialog::build(cx.entity().downgrade(), None, None, window, cx)
            });
            // The page has to outlive the dialog: saving goes through it.
            Preview((page, dialog))
        });
        let (page, dialog) = view.read_with(cx, |view, _| view.0.clone());
        let saved = dialog.update(cx, |dialog, cx| dialog.save(cx));
        assert!(!saved, "an empty form keeps the dialog open");
        dialog.read_with(cx, |dialog, _| {
            assert_eq!(
                dialog.error.as_ref().map(ToString::to_string),
                Some(t!("Informe pelo menos uma extensão.").to_string()),
                "the dialog says what is missing"
            );
        });
        page.read_with(cx, |page, _| {
            assert!(
                page.config.explorer.open_with.rule.is_empty(),
                "nothing was written"
            );
        });
    }

    #[gpui::test]
    fn the_dialog_draws_with_a_rule(cx: &mut TestAppContext) {
        // The component library's globals (theme, inputs, dialogs) are what the
        // real window set up at start-up; the drawing test needs them too.
        cx.update(gpui_component::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let page = cx.new(SettingsPage::new);
            let dialog = page.update(cx, |page, cx| {
                let rule = rule("photos", &["psd", "psb"], "C:\\tools\\photo.exe");
                page.config.explorer.open_with.rule = vec![rule.clone()];
                RuleDialog::build(
                    cx.entity().downgrade(),
                    Some(rule.id.clone()),
                    Some(&rule),
                    window,
                    cx,
                )
            });
            Preview(dialog)
        });
        let dialog = view.read_with(cx, |view, _| view.0.clone());
        // The fields, the switches, the chips and the preview are all built
        // from state the dialog owns; drawing them must not panic. Two widths:
        // the two columns beside each other, and the stacked form a narrow
        // window gets.
        for width in [940.0, 700.0] {
            cx.draw(
                gpui::point(px(0.0), px(0.0)),
                gpui::size(px(width), px(950.0)),
                |_window, _cx| dialog.clone().into_any_element(),
            );
        }
    }
}
