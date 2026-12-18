//! The organize-files panel: groups the folder's visible loose files into
//! subfolders by kind, local modification month or extension, or replays the
//! `[organize]` rules from the config. The plan comes from `nohrs-services`
//! (pure); nothing moves until Apply, and the moves go through the same
//! `move_path_no_replace` and undo stack the rest of the window uses.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::Icon;
use nohrs_core::config::OrganizeRule;
use nohrs_core::telemetry::LogErr as _;
use nohrs_core::{t, tf};
use nohrs_services::fs::ops;
pub(crate) use nohrs_services::fs::organize::ConflictPolicy;
use nohrs_services::fs::organize::{self, Bucket, Candidate, Plan};
use nohrs_ui::theme::theme;

use super::filter::KindFilter;
use super::state::ExplorerPane;
use super::types::StatusLevel;

// Requests have unique numbers across panels, so a plan from a closed panel
// can never land in a newly opened one.
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// How the panel groups the files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Scheme {
    /// Into `图片/`, `视频/`, `文档/` ... by the file's kind.
    #[default]
    Kind,
    /// Into `2026/12/` by the local modification month.
    Date,
    /// Into `png/`, `jpg/`, `txt/` ... by the lowercased extension.
    Extension,
    /// The `[organize]` rules from `config.toml`, as before.
    MyRules,
}

/// Which files the plan looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Scope {
    /// Every visible loose file in the current folder.
    #[default]
    Folder,
    /// Only the selected files of the current listing.
    Selected,
}

/// The panel's state while it is open.
pub(crate) struct State {
    /// What the chosen scheme would move.
    pub(crate) plan: Plan,
    /// The plan has been read (an empty one is "nothing to move", not "loading").
    pub(crate) loaded: bool,
    /// Apply is running and must not run twice.
    busy: bool,
    pub(crate) scheme: Scheme,
    pub(crate) scope: Scope,
    pub(crate) conflict: ConflictPolicy,
    pub(crate) folder_files: usize,
    pub(crate) selected_files: usize,
    folder: String,
    folder_candidates: Vec<Candidate>,
    selected_candidates: Vec<Candidate>,
    rules: Vec<OrganizeRule>,
    request: u64,
}

impl ExplorerPane {
    /// Whether the current folder is a real folder the organizer may write
    /// into: not an archive, a virtual listing, or a drive/share root.
    pub(crate) fn can_organize(&self) -> bool {
        let folder = Path::new(&self.cwd);
        folder.is_absolute()
            && super::archive::split(&self.cwd).is_none()
            && folder
                .parent()
                .is_some_and(|parent| !parent.as_os_str().is_empty())
    }

    /// Opens the panel for the current folder from the command palette: reuse
    /// the configured rules when there are any, otherwise the by-kind scheme.
    pub(crate) fn open_organize(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let scheme = if self.organize_rules.is_empty() {
            Scheme::Kind
        } else {
            Scheme::MyRules
        };
        self.open_organize_panel(scheme, Scope::Folder, cx);
    }

    /// Opens the panel from the right-click menu. A file's menu organizes the
    /// selected files; empty space organizes the whole visible folder.
    pub(crate) fn open_organize_files(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.open_organize_panel(Scheme::Kind, scope, cx);
    }

    fn open_organize_panel(&mut self, scheme: Scheme, scope: Scope, cx: &mut Context<Self>) {
        if self.organize.is_some() || !self.can_organize() {
            return;
        }
        let (folder_candidates, selected_candidates) = self.organize_candidates();
        let scope = if scope == Scope::Selected && selected_candidates.is_empty() {
            Scope::Folder
        } else {
            scope
        };
        let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        self.organize = Some(State {
            plan: Plan::default(),
            loaded: false,
            busy: false,
            scheme,
            scope,
            conflict: ConflictPolicy::Skip,
            folder_files: folder_candidates.len(),
            selected_files: selected_candidates.len(),
            folder: self.cwd.clone(),
            folder_candidates,
            selected_candidates,
            rules: self.organize_rules.clone(),
            request,
        });
        self.spawn_organize_plan(request, cx);
        cx.notify();
    }

    // The visible loose files in display order, and the selected ones among
    // them. Subfolders, links and rows hidden by the current filter or the
    // hidden-files setting are left alone.
    fn organize_candidates(&self) -> (Vec<Candidate>, Vec<Candidate>) {
        let selected = self.selected_paths();
        let mut folder = Vec::new();
        let mut picked = Vec::new();
        for entry in &self.filtered_entries {
            if entry.kind != "file" {
                continue;
            }
            let candidate = Candidate {
                path: PathBuf::from(&entry.path),
                name: entry.name.clone(),
                is_dir: false,
                size: entry.size,
                modified: entry.modified,
            };
            if selected.iter().any(|path| path == &entry.path) {
                picked.push(candidate.clone());
            }
            folder.push(candidate);
        }
        (folder, picked)
    }

    fn queue_organize_replan(&mut self) -> Option<u64> {
        let state = self.organize.as_mut()?;
        state.plan = Plan::default();
        state.loaded = false;
        let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        state.request = request;
        Some(request)
    }

    pub(crate) fn set_organize_scheme(&mut self, scheme: Scheme, cx: &mut Context<Self>) {
        let Some(state) = self.organize.as_mut() else {
            return;
        };
        if state.busy
            || state.scheme == scheme
            || (scheme == Scheme::MyRules && state.rules.is_empty())
        {
            return;
        }
        state.scheme = scheme;
        if let Some(request) = self.queue_organize_replan() {
            self.spawn_organize_plan(request, cx);
            cx.notify();
        }
    }

    pub(crate) fn set_organize_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let Some(state) = self.organize.as_mut() else {
            return;
        };
        if state.busy
            || state.scope == scope
            || (scope == Scope::Selected && state.selected_files == 0)
        {
            return;
        }
        state.scope = scope;
        if let Some(request) = self.queue_organize_replan() {
            self.spawn_organize_plan(request, cx);
            cx.notify();
        }
    }

    pub(crate) fn set_organize_conflict(
        &mut self,
        conflict: ConflictPolicy,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.organize.as_mut() else {
            return;
        };
        if state.busy || state.scheme == Scheme::MyRules || state.conflict == conflict {
            return;
        }
        state.conflict = conflict;
        if let Some(request) = self.queue_organize_replan() {
            self.spawn_organize_plan(request, cx);
            cx.notify();
        }
    }

    fn spawn_organize_plan(&mut self, request: u64, cx: &mut Context<Self>) {
        let Some(state) = self.organize.as_ref() else {
            return;
        };
        let folder = state.folder.clone();
        let scheme = state.scheme;
        let scope = state.scope;
        let conflict = state.conflict;
        let folder_candidates = state.folder_candidates.clone();
        let selected_candidates = state.selected_candidates.clone();
        let rules = state.rules.clone();
        let task = cx.background_spawn(async move {
            match scheme {
                Scheme::MyRules => {
                    let candidates = if scope == Scope::Selected {
                        selected_candidates
                    } else {
                        organize::candidates(Path::new(&folder))?
                    };
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|elapsed| elapsed.as_secs())
                        .unwrap_or(0);
                    organize::plan(Path::new(&folder), &candidates, &rules, now)
                }
                Scheme::Kind | Scheme::Date | Scheme::Extension => {
                    let candidates = if scope == Scope::Selected {
                        selected_candidates
                    } else {
                        folder_candidates
                    };
                    let offset =
                        time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
                    organize::plan_buckets(Path::new(&folder), &candidates, conflict, |candidate| {
                        organize_bucket(scheme, candidate, offset)
                    })
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| match result {
                Ok(plan) => {
                    if let Some(state) = pane.organize.as_mut()
                        && state.request == request
                    {
                        state.plan = plan;
                        state.loaded = true;
                        cx.notify();
                    }
                }
                Err(error) => {
                    if pane
                        .organize
                        .as_ref()
                        .is_some_and(|state| state.request == request)
                    {
                        pane.organize = None;
                        pane.set_status(
                            StatusLevel::Error,
                            tf!("Não foi possível organizar: {error}", error = error),
                        );
                        cx.notify();
                    }
                }
            })
            .log_err();
        })
        .detach();
    }

    /// Escape, the backdrop or Close: closes the panel without moving anything.
    pub(crate) fn close_organize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.organize.take().is_some() {
            cx.focus_self(window);
            cx.notify();
        }
    }

    pub(crate) fn organize_open(&self) -> bool {
        self.organize.is_some()
    }

    /// Enter or Apply: moves everything the plan lists on a worker thread and
    /// records the batch on the undo stack, together with the folders it made.
    pub(crate) fn apply_organize(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.organize.as_ref() else {
            return;
        };
        if state.busy || !state.loaded || state.plan.moves.is_empty() {
            return;
        }
        let moves = state.plan.moves.clone();
        let skipped = state.plan.skipped.len();
        let folder = PathBuf::from(&state.folder);
        if let Some(state) = self.organize.as_mut() {
            state.busy = true;
        }
        cx.notify();
        let task = cx.background_spawn(async move {
            let mut created: Vec<PathBuf> = Vec::new();
            let mut failures: Vec<String> = Vec::new();
            // Make the target folders ahead of the moves, shallow first. Only
            // the ones missing before this run are recorded, so undo removes
            // nothing that was already there.
            for planned in &moves {
                let Some(parent) = planned.to.parent() else {
                    continue;
                };
                let mut missing: Vec<PathBuf> = Vec::new();
                for ancestor in parent.ancestors() {
                    if ancestor == folder.as_path() || !ancestor.starts_with(&folder) {
                        break;
                    }
                    if ancestor.exists() {
                        break;
                    }
                    missing.push(ancestor.to_path_buf());
                }
                for dir in missing.into_iter().rev() {
                    if created.contains(&dir) {
                        continue;
                    }
                    match std::fs::create_dir(&dir) {
                        Ok(()) => created.push(dir),
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(error) => failures.push(format!("{}: {error}", dir.display())),
                    }
                }
            }
            let mut pairs = Vec::new();
            for planned in moves {
                match ops::move_path_no_replace(&planned.from, &planned.to) {
                    Ok(_) => pairs.push((planned.from, planned.to)),
                    Err(error) => failures.push(format!("{}: {error}", planned.from.display())),
                }
            }
            if pairs.is_empty() {
                for dir in created.iter().rev() {
                    if let Err(error) = std::fs::remove_dir(dir)
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::debug!(%error, "could not remove an unused organize folder");
                    }
                }
            }
            (pairs, failures, created, skipped)
        });
        cx.spawn(async move |this, cx| {
            let (pairs, failures, created, skipped) = task.await;
            this.update(cx, |pane, cx| {
                let moved = pairs.len();
                let folders = {
                    let mut dirs: Vec<PathBuf> = pairs
                        .iter()
                        .filter_map(|(_, destination)| destination.parent().map(Path::to_path_buf))
                        .collect();
                    dirs.sort();
                    dirs.dedup();
                    dirs.len()
                };
                if !pairs.is_empty() {
                    super::undo::record(super::undo::Op::Organized {
                        pairs,
                        created_dirs: created,
                    });
                }
                if !failures.is_empty() {
                    let level = if moved == 0 {
                        StatusLevel::Error
                    } else {
                        StatusLevel::Warning
                    };
                    pane.set_status(
                        level,
                        tf!(
                            "Organizados: {done} arquivos; {failed} falharam: {error}",
                            done = moved,
                            failed = failures.len(),
                            error = failures[0]
                        ),
                    );
                } else if skipped > 0 {
                    pane.set_status(
                        StatusLevel::Info,
                        tf!(
                            "Organizados: {n} arquivos em {folders} pastas; {skipped} ignorados",
                            n = moved,
                            folders = folders,
                            skipped = skipped
                        ),
                    );
                } else {
                    pane.set_status(
                        StatusLevel::Info,
                        tf!(
                            "Organizados: {n} arquivos em {folders} pastas",
                            n = moved,
                            folders = folders
                        ),
                    );
                }
                pane.organize = None;
                pane.reload(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}

/// What the chosen built-in scheme would do with one file.
fn organize_bucket(scheme: Scheme, candidate: &Candidate, offset: time::UtcOffset) -> Bucket {
    match scheme {
        Scheme::Kind => {
            let label = category_label(KindFilter::of_name(&candidate.name));
            Bucket {
                folder: label.to_string(),
                label: label.to_string(),
            }
        }
        Scheme::Date => {
            let folder = match local_year_month(candidate.modified, offset) {
                Some((year, month)) => format!("{year}/{month:02}"),
                None => t!("Outros").to_string(),
            };
            Bucket {
                label: folder.clone(),
                folder,
            }
        }
        Scheme::Extension => {
            let folder = Path::new(&candidate.name)
                .extension()
                .map(|extension| extension.to_string_lossy().to_lowercase())
                .filter(|extension| !extension.is_empty())
                .unwrap_or_else(|| t!("Sem extensão").to_string());
            Bucket {
                label: folder.clone(),
                folder,
            }
        }
        Scheme::MyRules => Bucket {
            folder: String::new(),
            label: String::new(),
        },
    }
}

fn category_label(kind: KindFilter) -> &'static str {
    match kind {
        KindFilter::Images => t!("Imagens"),
        KindFilter::Videos => t!("Vídeos"),
        KindFilter::Audio => t!("Áudio"),
        KindFilter::Documents => t!("Documentos"),
        KindFilter::Archives => t!("Compactados"),
        KindFilter::Programs => t!("Programas"),
        _ => t!("Outros"),
    }
}

// The file's local year and month; `None` when the timestamp is unusable.
fn local_year_month(modified: u64, offset: time::UtcOffset) -> Option<(i32, u32)> {
    let seconds = i64::try_from(modified).ok()?;
    let moment = time::OffsetDateTime::from_unix_timestamp(seconds).ok()?;
    let local = moment.to_offset(offset);
    Some((local.year(), u32::from(u8::from(local.month()))))
}

/// A small button of the panel's footer; inert when `enabled` is false.
fn footer_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    on_click: impl Fn(&mut ExplorerPane, &ClickEvent, &mut Window, &mut Context<ExplorerPane>) + 'static,
    cx: &mut Context<ExplorerPane>,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .text_sm()
        .whitespace_nowrap()
        .border_color(rgb(theme::border_hover()))
        .text_color(rgb(theme::fg()))
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(on_click))
        })
        .when(!enabled, |this| this.opacity(0.45))
        .child(label)
}

/// A pill the panel uses for its scheme, scope and conflict choices.
fn choice_chip(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    enabled: bool,
    on_click: impl Fn(&mut ExplorerPane, &ClickEvent, &mut Window, &mut Context<ExplorerPane>) + 'static,
    cx: &mut Context<ExplorerPane>,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .h(px(26.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .rounded(px(13.0))
        .border_1()
        .text_xs()
        .whitespace_nowrap()
        .border_color(rgb(if active {
            theme::accent()
        } else {
            theme::border_hover()
        }))
        .bg(rgb(if active {
            theme::accent_subtle()
        } else {
            theme::bg_hover()
        }))
        .text_color(rgb(if active {
            theme::fg()
        } else {
            theme::fg_secondary()
        }))
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(|style| style.border_color(rgb(theme::accent())))
                .on_click(cx.listener(on_click))
        })
        .when(!enabled, |this| this.opacity(0.45))
        .child(label)
}

fn row_label(label: impl Into<SharedString>) -> Div {
    let label: SharedString = label.into();
    div()
        .w(px(76.0))
        .flex_shrink_0()
        .text_xs()
        .text_color(rgb(theme::muted()))
        .child(label)
}

/// The panel's overlay, or `None` while it is closed.
pub(crate) fn render(
    page: &ExplorerPane,
    _window: &mut Window,
    cx: &mut Context<ExplorerPane>,
) -> Option<AnyElement> {
    let state = page.organize.as_ref()?;
    let moves = state.plan.moves.clone();
    let skipped = state.plan.skipped.clone();
    let busy = state.busy;
    let loaded = state.loaded;
    let scheme = state.scheme;
    let scope = state.scope;
    let conflict = state.conflict;
    let folder_files = state.folder_files;
    let selected_files = state.selected_files;
    let has_rules = !state.rules.is_empty();
    let folder = state.folder.clone();

    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (index, planned) in moves.iter().enumerate() {
        if let Some((_, indices)) = groups.iter_mut().find(|(label, _)| *label == planned.rule) {
            indices.push(index);
        } else {
            groups.push((planned.rule.clone(), vec![index]));
        }
    }
    let destination_folders = {
        let mut dirs: Vec<PathBuf> = moves
            .iter()
            .filter_map(|planned| planned.to.parent().map(Path::to_path_buf))
            .collect();
        dirs.sort();
        dirs.dedup();
        dirs.len()
    };
    let summary: SharedString = if loaded {
        tf!(
            "{n} arquivos serão movidos para {folders} pastas",
            n = moves.len(),
            folders = destination_folders
        )
        .into()
    } else {
        t!("Calculando…").into()
    };

    let folder_chip = choice_chip(
        "organize-scope-folder",
        tf!("Pasta atual ({n} arquivos)", n = folder_files),
        scope == Scope::Folder,
        !busy,
        |pane, _event, _window, cx| pane.set_organize_scope(Scope::Folder, cx),
        cx,
    );
    let selected_chip = (selected_files > 0).then(|| {
        choice_chip(
            "organize-scope-selected",
            tf!("Somente selecionados ({n} arquivos)", n = selected_files),
            scope == Scope::Selected,
            !busy,
            |pane, _event, _window, cx| pane.set_organize_scope(Scope::Selected, cx),
            cx,
        )
    });
    let mut scheme_chips = vec![
        choice_chip(
            "organize-scheme-kind",
            t!("Por tipo"),
            scheme == Scheme::Kind,
            !busy,
            |pane, _event, _window, cx| pane.set_organize_scheme(Scheme::Kind, cx),
            cx,
        ),
        choice_chip(
            "organize-scheme-date",
            t!("Por data de modificação"),
            scheme == Scheme::Date,
            !busy,
            |pane, _event, _window, cx| pane.set_organize_scheme(Scheme::Date, cx),
            cx,
        ),
        choice_chip(
            "organize-scheme-extension",
            t!("Por extensão"),
            scheme == Scheme::Extension,
            !busy,
            |pane, _event, _window, cx| pane.set_organize_scheme(Scheme::Extension, cx),
            cx,
        ),
    ];
    if has_rules {
        scheme_chips.push(choice_chip(
            "organize-scheme-rules",
            t!("Minhas regras"),
            scheme == Scheme::MyRules,
            !busy,
            |pane, _event, _window, cx| pane.set_organize_scheme(Scheme::MyRules, cx),
            cx,
        ));
    }
    let conflict_row: Option<Div> = (scheme != Scheme::MyRules).then(|| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(row_label(t!("Quando o nome já existe no destino")))
            .child(choice_chip(
                "organize-conflict-skip",
                t!("Pular existentes"),
                conflict == ConflictPolicy::Skip,
                !busy,
                |pane, _event, _window, cx| pane.set_organize_conflict(ConflictPolicy::Skip, cx),
                cx,
            ))
            .child(choice_chip(
                "organize-conflict-number",
                t!("Numerar automaticamente"),
                conflict == ConflictPolicy::Number,
                !busy,
                |pane, _event, _window, cx| pane.set_organize_conflict(ConflictPolicy::Number, cx),
                cx,
            ))
    });

    let preview: AnyElement = if !loaded {
        div()
            .id("organize-preview")
            .flex()
            .flex_col()
            .px(px(10.0))
            .py(px(12.0))
            .text_sm()
            .text_color(rgb(theme::muted()))
            .child(t!("Calculando…"))
            .into_any_element()
    } else if moves.is_empty() && skipped.is_empty() {
        div()
            .id("organize-preview")
            .flex()
            .flex_col()
            .px(px(10.0))
            .py(px(12.0))
            .text_sm()
            .text_color(rgb(theme::muted()))
            .child(t!("Nenhum arquivo para organizar nesta pasta."))
            .into_any_element()
    } else {
        let mut list = div()
            .id("organize-preview")
            .flex()
            .flex_col()
            .gap_0()
            .max_h(px(280.0))
            .overflow_y_scroll();
        for (label, indices) in &groups {
            list = list
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(10.0))
                        .pt(px(8.0))
                        .pb(px(2.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::fg_secondary()))
                                .child(format!("{label}/")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::muted()))
                                .child(format!("({})", indices.len())),
                        ),
                )
                .children(indices.iter().map(|&index| {
                    let planned = &moves[index];
                    let from = planned
                        .from
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let to = planned
                        .to
                        .strip_prefix(Path::new(&folder))
                        .map(|path| path.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| planned.to.to_string_lossy().into_owned());
                    div()
                        .id(ElementId::NamedInteger("organize-row".into(), index as u64))
                        .h(px(30.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap_3()
                        .rounded(px(5.0))
                        .text_sm()
                        .text_color(rgb(theme::fg()))
                        .child(div().flex_shrink_0().w(px(260.0)).truncate().child(from))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::muted()))
                                .flex_shrink_0()
                                .child("→"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_xs()
                                .text_color(rgb(theme::fg_secondary()))
                                .child(to),
                        )
                }));
        }
        if !skipped.is_empty() {
            list = list
                .child(
                    div()
                        .h(px(1.0))
                        .mx(px(10.0))
                        .mt(px(8.0))
                        .mb(px(4.0))
                        .bg(rgb(theme::border_hover())),
                )
                .child(
                    div()
                        .px(px(10.0))
                        .pb(px(2.0))
                        .text_xs()
                        .text_color(rgb(theme::muted()))
                        .child(tf!("{n} ignorados", n = skipped.len())),
                )
                .children(skipped.iter().map(|(name, reason)| {
                    div()
                        .h(px(24.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(rgb(theme::danger()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(240.0))
                                .truncate()
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .child(reason.clone()),
                        )
                }));
        }
        list.into_any_element()
    };

    let apply_label = if busy {
        t!("Aplicando…")
    } else {
        t!("Aplicar")
    };
    let can_apply = loaded && !busy && !moves.is_empty();
    Some(
        div()
            .id("organize-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.25))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pane, _event, window, cx| pane.close_organize(window, cx)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(16.0))
                    .left(px(12.0))
                    .right(px(12.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("organize-card")
                            .w_full()
                            .max_w(px(820.0))
                            .max_h(px(660.0))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p(px(14.0))
                            .rounded(px(10.0))
                            .bg(rgb(theme::bg_secondary()))
                            .border_1()
                            .border_color(rgb(theme::border_hover()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_pane, _event, _window, cx| cx.stop_propagation()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px(px(2.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .text_lg()
                                            .child(
                                                Icon::new(Icon::empty())
                                                    .path("icons/folder-down.svg")
                                                    .size_5(),
                                            )
                                            .child(t!("Organizar arquivos")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(theme::muted()))
                                            .truncate()
                                            .child(summary),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(row_label(t!("Escopo")))
                                    .child(folder_chip)
                                    .children(selected_chip),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(row_label(t!("Organizar por")))
                                    .children(scheme_chips),
                            )
                            .children(conflict_row)
                            .child(
                                div()
                                    .px(px(2.0))
                                    .text_xs()
                                    .text_color(rgb(theme::muted()))
                                    .child(t!(
                                        "Somente arquivos visíveis nesta pasta; subpastas, itens ocultos e do sistema não são tocados."
                                    )),
                            )
                            .child(div().h(px(1.0)).bg(rgb(theme::border_hover())))
                            .child(preview)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .mt(px(2.0))
                                    .child(footer_button(
                                        "organize-apply",
                                        apply_label,
                                        can_apply,
                                        |pane, _event, _window, cx| pane.apply_organize(cx),
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(rgb(theme::muted()))
                                                    .child(t!("Pode desfazer com Ctrl+Z")),
                                            )
                                            .child(footer_button(
                                                "organize-cancel",
                                                t!("Fechar"),
                                                true,
                                                |pane, _event, window, cx| {
                                                    pane.close_organize(window, cx)
                                                },
                                                cx,
                                            )),
                                    ),
                            ),
                    ),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Candidate, KindFilter, Scheme, category_label, organize_bucket};
    use nohrs_core::t;
    use std::path::PathBuf;

    fn candidate(name: &str, modified: u64) -> Candidate {
        Candidate {
            path: PathBuf::from("C:/pasta").join(name),
            name: name.to_string(),
            is_dir: false,
            size: 1,
            modified,
        }
    }

    #[test]
    fn kind_scheme_follows_the_listing_categories() {
        let offset = time::UtcOffset::UTC;
        for (name, kind) in [
            ("a.psd", KindFilter::Images),
            ("clip.mp4", KindFilter::Videos),
            ("song.flac", KindFilter::Audio),
            ("notes.md", KindFilter::Documents),
            ("pack.7z", KindFilter::Archives),
            ("setup.exe", KindFilter::Programs),
            ("blob.bin", KindFilter::Files),
        ] {
            let bucket = organize_bucket(Scheme::Kind, &candidate(name, 0), offset);
            assert_eq!(bucket.folder, category_label(kind), "{name}");
            assert_eq!(bucket.label, bucket.folder, "{name}");
        }
        assert_eq!(category_label(KindFilter::Files), t!("Outros"));
    }

    #[test]
    fn date_scheme_uses_the_local_month_across_new_year() {
        let date = time::Date::from_calendar_date(2026, time::Month::December, 31).unwrap();
        let time_of_day = time::Time::from_hms(17, 30, 0).unwrap();
        let moment = time::PrimitiveDateTime::new(date, time_of_day).assume_utc();
        let modified = u64::try_from(moment.unix_timestamp()).unwrap();
        let utc = time::UtcOffset::UTC;
        let east = time::UtcOffset::from_hms(8, 0, 0).unwrap();

        let west_bucket = organize_bucket(Scheme::Date, &candidate("a.jpg", modified), utc);
        assert_eq!(west_bucket.folder, "2026/12");
        assert_eq!(west_bucket.label, "2026/12");
        let east_bucket = organize_bucket(Scheme::Date, &candidate("a.jpg", modified), east);
        assert_eq!(east_bucket.folder, "2027/01", "local time crosses midnight");
        let unknown = organize_bucket(Scheme::Date, &candidate("a.jpg", u64::MAX), east);
        assert_eq!(unknown.folder, t!("Outros"));
    }

    #[test]
    fn extension_scheme_lowercases_and_names_files_without_one() {
        let offset = time::UtcOffset::UTC;
        let jpg = organize_bucket(Scheme::Extension, &candidate("Photo.JPG", 0), offset);
        assert_eq!(jpg.folder, "jpg");
        assert_eq!(jpg.label, "jpg");
        let gz = organize_bucket(Scheme::Extension, &candidate("archive.tar.gz", 0), offset);
        assert_eq!(gz.folder, "gz");
        let none = organize_bucket(Scheme::Extension, &candidate("README", 0), offset);
        assert_eq!(none.folder, t!("Sem extensão"));
    }
}
