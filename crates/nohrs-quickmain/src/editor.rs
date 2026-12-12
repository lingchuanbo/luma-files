//! The QuickMain editor: the three-pane window of §11.
//!
//! The tree on the left is the whole menu, the middle lists the children of the
//! selected category — where order and deletion happen — and the right is the
//! form for whatever is selected.
//!
//! The form's inputs hold the text while it is being typed; [`EditorView::sync`]
//! folds them into the working copy on every change, so the preview and the
//! "unsaved" mark follow the keyboard. Only [`EditorView::save`] touches the
//! file, and it re-registers the hotkey afterwards.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, Hsla, KeyDownEvent,
    PathPromptOptions, SharedString, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Sizable};
use nohrs_core::telemetry::LogErr;

use crate::config::{
    self, HotkeyScope, MenuNode, MultiSelect, NodeKind, QuickMainConfig, RunMode, Scope,
};
use crate::menu::{self, Lookup};
use crate::placeholders::SelectionContext;
use crate::runner;
use crate::variables::{self, VariableContext};
use crate::view::Notice;

/// Width of the tree pane.
const TREE_WIDTH: f32 = 210.0;
/// Width of the children pane.
const LIST_WIDTH: f32 = 220.0;
/// Height of the toolbar and of one row.
const TOOLBAR_HEIGHT: f32 = 46.0;
const ROW_HEIGHT: f32 = 27.0;
/// Height of the footer.
const FOOTER_HEIGHT: f32 = 28.0;

/// The form inputs of the node being edited.
///
/// One set at a time: a field belongs to the node it was filled from, so
/// switching selection drops the old set instead of trying to reuse it.
struct FormInputs {
    trail: Vec<usize>,
    kind: NodeKind,
    name: Entity<InputState>,
    icon: Entity<InputState>,
    key: Entity<InputState>,
    /// The category's own global chord, for a second group.
    global_hotkey: Option<Entity<InputState>>,
    program: Option<Entity<InputState>>,
    arguments: Option<Entity<InputState>>,
    cwd: Option<Entity<InputState>>,
    extensions: Option<Entity<InputState>>,
    _subscriptions: Vec<Subscription>,
}

/// One row of the left-hand tree, flattened for rendering.
struct TreeRow {
    trail: Vec<usize>,
    depth: usize,
    name: String,
    key: Option<char>,
    is_category: bool,
    selected: bool,
}

/// One line of the command preview (§11.6).
struct PreviewLine {
    label: &'static str,
    text: String,
    undefined: Vec<String>,
}

/// What the editor's test run produced (§11.7).
struct TestResult {
    /// The command line the test ran.
    label: String,
    /// Exit code, or the reason it never finished.
    outcome: String,
    /// What the program wrote, both streams.
    output: String,
    /// Whether it ended the way a command is expected to.
    failed: bool,
}

/// Which field a "浏览…" button fills.
#[derive(Clone, Copy)]
enum Browse {
    Program,
    WorkingDir,
}

/// A menu node being dragged to another place in the tree.
#[derive(Clone)]
struct NodeDrag {
    trail: Vec<usize>,
    name: String,
}

/// What follows the pointer while a node is dragged.
struct DragPreview {
    name: String,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(3.0))
            .rounded(px(4.0))
            .bg(cx.theme().primary)
            .text_color(cx.theme().primary_foreground)
            .text_size(px(11.0))
            .child(SharedString::from(self.name.clone()))
    }
}

/// The QuickMain settings window's root view.
pub struct EditorView {
    path: PathBuf,
    config: QuickMainConfig,
    /// The configuration as it is on disk, for the "unsaved" mark.
    saved: QuickMainConfig,
    selected: Option<Vec<usize>>,
    inputs: Option<FormInputs>,
    global_hotkey: Entity<InputState>,
    /// The programs that keep the global chord quiet (§3.1).
    blocked_programs: Entity<InputState>,
    _toolbar_subscriptions: Vec<Subscription>,
    variables: VariableContext,
    notice: Option<Notice>,
    /// Set when a close or reload was refused once for unsaved changes.
    close_armed: bool,
    /// A menu read from another file, waiting for "replace" or "merge".
    pending_import: Option<(QuickMainConfig, String)>,
    /// What the last test run produced.
    test_result: Option<TestResult>,
    focus_handle: FocusHandle,
}

impl EditorView {
    /// Opens the editor over the menu at `path`.
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let loaded = crate::load_menu(cx, &path);
        for notice in &loaded.notices {
            tracing::warn!("quick menu editor: {notice}");
        }
        let notice = loaded.notices.first().map(|notice| {
            if loaded.recovered {
                // A damaged file is the one thing worth painting in red here.
                Notice::error(notice.clone())
            } else {
                Notice::warning(notice.clone())
            }
        });
        let config = (*loaded.config).clone();
        let selected = (!config.menu.is_empty()).then(|| vec![0]);
        let global_hotkey = Self::text_field(&config.global_hotkey, "Alt+G", window, cx);
        let blocked_programs = Self::text_field(
            &config.blocked_programs.join(", "),
            "game.exe, photoshop.exe",
            window,
            cx,
        );

        let mut view = Self {
            path,
            saved: config.clone(),
            config,
            selected,
            inputs: None,
            global_hotkey,
            blocked_programs,
            _toolbar_subscriptions: Vec::new(),
            variables: crate::variables(cx),
            notice,
            close_armed: false,
            pending_import: None,
            test_result: None,
            focus_handle: cx.focus_handle(),
        };
        let mut subscriptions = Vec::new();
        for input in [&view.global_hotkey, &view.blocked_programs] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _input, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.sync(cx);
                        cx.notify();
                    }
                },
            ));
        }
        view._toolbar_subscriptions = subscriptions;
        view.rebuild_form(window, cx);
        window.focus(&view.focus_handle);
        view
    }

    /// The path of the file the editor writes.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Whether the working copy differs from the file on disk.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.config != self.saved
    }

    /// The node the form is editing, if any.
    #[must_use]
    pub fn selected_trail(&self) -> Option<&[usize]> {
        self.selected.as_deref()
    }

    /// The working copy, for tests.
    #[must_use]
    pub fn config(&self) -> &QuickMainConfig {
        &self.config
    }

    /// What the editor is telling the user, after a save or a refused close.
    #[must_use]
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    fn node_at(&self, trail: &[usize]) -> Option<&MenuNode> {
        self.config.node_at(trail)
    }

    fn node_mut(&mut self, trail: &[usize]) -> Option<&mut MenuNode> {
        let (last, parent) = trail.split_last()?;
        self.level_mut(parent)?.get_mut(*last)
    }

    /// The children list at `trail`, as a mutable slice of the tree.
    fn level_mut(&mut self, trail: &[usize]) -> Option<&mut Vec<MenuNode>> {
        let mut level = &mut self.config.menu;
        for step in trail {
            level = &mut level.get_mut(*step)?.children;
        }
        Some(level)
    }

    fn selected_node(&self) -> Option<&MenuNode> {
        self.selected
            .as_deref()
            .and_then(|trail| self.node_at(trail))
    }

    fn selected_node_mut(&mut self) -> Option<&mut MenuNode> {
        let trail = self.selected.clone()?;
        self.node_mut(&trail)
    }

    /// Folds the form's text into the working copy.
    ///
    /// Called on every keystroke through the input subscriptions, before any
    /// action that depends on the current values, and before the preview is
    /// computed. It only reads the inputs, so calling it from a render is safe.
    fn sync(&mut self, cx: &App) {
        self.config.global_hotkey = self.global_hotkey.read(cx).value().trim().to_string();
        // The scope is set by the toolbar's buttons, not read back from an
        // input: only the blocked list is typed text.
        let blocked = self.blocked_programs.read(cx).value().to_string();
        self.config.blocked_programs = config::parse_program_list(&blocked);
        let Some(inputs) = self.inputs.as_ref() else {
            return;
        };
        let trail = inputs.trail.clone();
        let kind = inputs.kind;
        let name = inputs.name.read(cx).value().trim().to_string();
        let icon = inputs.icon.read(cx).value().trim().to_string();
        let key = inputs.key.read(cx).value().trim().to_string();
        let node_hotkey = inputs
            .global_hotkey
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string());
        let program = inputs
            .program
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string());
        let arguments = inputs
            .arguments
            .as_ref()
            .map(|input| input.read(cx).value().to_string());
        let cwd = inputs
            .cwd
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string());
        let extensions = inputs
            .extensions
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string());

        let Some(node) = self.node_mut(&trail) else {
            return;
        };
        node.name = name;
        node.icon = (!icon.is_empty()).then_some(icon);
        node.hotkey_local = (!key.is_empty()).then_some(key);
        if kind == NodeKind::Category {
            node.hotkey = node_hotkey.filter(|hotkey| !hotkey.is_empty());
        }
        if kind == NodeKind::Command {
            node.program = program.filter(|program| !program.is_empty());
            node.args = arguments;
            node.cwd = cwd.filter(|cwd| !cwd.is_empty());
            node.extensions = extensions.and_then(|list| {
                let parsed: Vec<String> = list
                    .split([',', ';', ' '])
                    .map(str::trim)
                    .filter(|extension| !extension.is_empty())
                    .map(str::to_string)
                    .collect();
                (!parsed.is_empty()).then_some(parsed)
            });
        }
    }

    /// Rebuilds the form inputs for the current selection.
    fn rebuild_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inputs = None;
        self.sync(cx);
        let Some(trail) = self.selected.clone() else {
            return;
        };
        let Some(node) = self.node_at(&trail).cloned() else {
            self.selected = None;
            return;
        };

        let name = Self::text_field(&node.name, "显示名称", window, cx);
        let icon = Self::text_field(
            node.icon.as_deref().unwrap_or_default(),
            "图标名(可留空)",
            window,
            cx,
        );
        let key = Self::text_field(
            node.hotkey_local.as_deref().unwrap_or_default(),
            "单字符",
            window,
            cx,
        );
        let command = node.kind == NodeKind::Command;
        let global_hotkey = (!command).then(|| {
            Self::text_field(
                node.hotkey.as_deref().unwrap_or_default(),
                "Alt+H(可留空)",
                window,
                cx,
            )
        });
        let program = command.then(|| {
            Self::text_field(
                node.program.as_deref().unwrap_or_default(),
                "%SystemRoot%\\System32\\notepad.exe",
                window,
                cx,
            )
        });
        let arguments = command.then(|| {
            Self::multi_line_field(node.args.as_deref().unwrap_or_default(), "%S", window, cx)
        });
        let cwd = command.then(|| {
            Self::text_field(
                node.cwd.as_deref().unwrap_or_default(),
                "留空则用程序所在目录",
                window,
                cx,
            )
        });
        let extensions = command.then(|| {
            Self::text_field(
                &node
                    .extensions
                    .as_ref()
                    .map(|list| list.join(", "))
                    .unwrap_or_default(),
                ".mov, .gif",
                window,
                cx,
            )
        });

        let mut subscriptions = Vec::new();
        for input in [&name, &icon, &key]
            .into_iter()
            .chain(global_hotkey.iter())
            .chain(program.iter())
            .chain(arguments.iter())
            .chain(cwd.iter())
            .chain(extensions.iter())
        {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _input, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.sync(cx);
                        cx.notify();
                    }
                },
            ));
        }

        self.inputs = Some(FormInputs {
            trail,
            kind: node.kind,
            name,
            icon,
            key,
            global_hotkey,
            program,
            arguments,
            cwd,
            extensions,
            _subscriptions: subscriptions,
        });
    }

    fn text_field(
        value: &str,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_placeholder(SharedString::from(placeholder.to_string()), window, cx);
            state.set_value(SharedString::from(value.to_string()), window, cx);
        });
        input
    }

    fn multi_line_field(
        value: &str,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).multi_line(true).rows(4));
        input.update(cx, |state, cx| {
            state.set_placeholder(SharedString::from(placeholder.to_string()), window, cx);
            state.set_value(SharedString::from(value.to_string()), window, cx);
        });
        input
    }

    /// Selects a node, folding pending text into the working copy first.
    fn select(&mut self, trail: Option<Vec<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        if self.selected == trail {
            return;
        }
        self.selected = trail;
        self.rebuild_form(window, cx);
        cx.notify();
    }

    /// Adds a category or a command beside the selection.
    fn add(&mut self, kind: NodeKind, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let parent = match self.selected.clone() {
            Some(trail) => match self.node_at(&trail) {
                Some(node) if node.kind == NodeKind::Category => trail,
                _ => {
                    let mut parent = trail;
                    parent.pop();
                    parent
                }
            },
            None => Vec::new(),
        };
        let mut node = match kind {
            NodeKind::Category => MenuNode::category("新分类"),
            NodeKind::Command => {
                MenuNode::command("新命令", "%SystemRoot%\\System32\\notepad.exe", "%S")
            }
        };
        node.id = new_id(kind);
        let index = {
            let Some(level) = self.level_mut(&parent) else {
                return;
            };
            level.push(node);
            renumber(level);
            level.len() - 1
        };
        let mut trail = parent;
        trail.push(index);
        self.selected = Some(trail);
        self.rebuild_form(window, cx);
        cx.notify();
    }

    /// Removes the selected node.
    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(trail) = self.selected.clone() else {
            return;
        };
        let Some((last, parent)) = trail
            .split_last()
            .map(|(last, parent)| (*last, parent.to_vec()))
        else {
            return;
        };
        if let Some(level) = self.level_mut(&parent)
            && last < level.len()
        {
            level.remove(last);
            renumber(level);
        }
        self.selected = if parent.is_empty() {
            (!self.config.menu.is_empty()).then(|| vec![0])
        } else {
            Some(parent)
        };
        self.rebuild_form(window, cx);
        cx.notify();
    }

    /// Moves the selected node one place among its siblings.
    fn reorder(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(trail) = self.selected.clone() else {
            return;
        };
        let Some((last, parent)) = trail
            .split_last()
            .map(|(last, parent)| (*last, parent.to_vec()))
        else {
            return;
        };
        let Some(level) = self.level_mut(&parent) else {
            return;
        };
        let Some(target) = last
            .checked_add_signed(delta)
            .filter(|target| *target < level.len())
        else {
            return;
        };
        level.swap(last, target);
        renumber(level);
        let mut trail = parent;
        trail.push(target);
        self.selected = Some(trail);
        self.rebuild_form(window, cx);
        cx.notify();
    }

    /// Writes the working copy to the file and re-registers the hotkey.
    fn save(&mut self, cx: &mut Context<Self>) {
        self.sync(cx);
        let notices = config::validate(&self.config);
        // Every chord is taken before the file is written: a menu that names a
        // chord the system will not give up must not be saved as if it worked.
        // Unchanged chords stay registered, so saving does not churn them.
        let problems = crate::sync_hotkeys(cx, &self.config);
        if !problems.is_empty() {
            self.notice = Some(Notice::error(format!(
                "热键未就绪,未保存: {}",
                problems.join(";")
            )));
            cx.notify();
            return;
        }
        match config::save(&self.path, &self.config) {
            Ok(()) => {
                self.saved = self.config.clone();
                // The next summon reuses what was just written instead of
                // reading and parsing it again.
                crate::remember_menu(cx, &self.path, &self.config, notices.clone());
                let mut message = format!("已保存到 {}", self.path.display());
                if let Some(first) = notices.first() {
                    message.push(';');
                    message.push_str(first);
                }
                self.notice = Some(Notice::warning(message));
            }
            Err(error) => self.notice = Some(Notice::error(error.to_string())),
        }
        cx.notify();
    }

    /// Re-reads the file, discarding unsaved changes only after a second ask.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_dirty() && !self.close_armed {
            self.close_armed = true;
            self.notice = Some(Notice::warning(
                "有未保存的改动;再按一次「重新载入」会丢弃它们".to_string(),
            ));
            cx.notify();
            return;
        }
        let loaded = crate::load_menu(cx, &self.path);
        let hotkey = loaded.config.global_hotkey.clone();
        let blocked = loaded.config.blocked_programs.join(", ");
        self.close_armed = false;
        self.config = (*loaded.config).clone();
        self.saved = self.config.clone();
        self.selected = (!self.config.menu.is_empty()).then(|| vec![0]);
        self.global_hotkey.update(cx, |state, cx| {
            state.set_value(SharedString::from(hotkey), window, cx);
        });
        self.blocked_programs.update(cx, |state, cx| {
            state.set_value(SharedString::from(blocked), window, cx);
        });
        self.rebuild_form(window, cx);
        self.notice = Some(Notice::warning("已重新载入".to_string()));
        cx.notify();
    }

    /// Closes the window, asking once when there are unsaved changes.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_dirty() && !self.close_armed {
            self.close_armed = true;
            self.notice = Some(Notice::warning(
                "有未保存的改动;再按一次「关闭」会丢弃它们".to_string(),
            ));
            cx.notify();
            return;
        }
        window.remove_window();
    }

    /// Appends a placeholder to the end of the arguments field.
    fn insert_placeholder(&mut self, token: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(arguments) = self
            .inputs
            .as_ref()
            .and_then(|inputs| inputs.arguments.clone())
        else {
            return;
        };
        let current = arguments.read(cx).value().to_string();
        let spacer = if current.is_empty() || current.ends_with(' ') {
            ""
        } else {
            " "
        };
        let next = format!("{current}{spacer}{token}");
        arguments.update(cx, |state, cx| {
            state.set_value(SharedString::from(next), window, cx);
        });
        self.sync(cx);
        cx.notify();
    }

    /// Fills the program or working-directory field from the system's picker
    /// (§11.4).
    fn browse(&mut self, target: Browse, window: &mut Window, cx: &mut Context<Self>) {
        let (files, directories, prompt) = match target {
            Browse::Program => (true, false, "选择程序或脚本"),
            Browse::WorkingDir => (false, true, "选择工作目录"),
        };
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files,
            directories,
            multiple: false,
            prompt: Some(SharedString::from(prompt)),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let Some(path) = picked else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let input = this.inputs.as_ref().and_then(|inputs| match target {
                    Browse::Program => inputs.program.clone(),
                    Browse::WorkingDir => inputs.cwd.clone(),
                });
                let Some(input) = input else {
                    return;
                };
                input.update(cx, |state, cx| {
                    state.set_value(
                        SharedString::from(path.to_string_lossy().into_owned()),
                        window,
                        cx,
                    );
                });
                this.sync(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Writes the working copy to a file the user picks (§11.8).
    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let directory = self
            .path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        let receiver = cx.prompt_for_new_path(&directory, Some("quickmain-export.toml"));
        let config = self.config.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(path))) => Some(path),
                _ => None,
            };
            let Some(path) = picked else {
                return;
            };
            let result = config::export_to(&path, &config);
            this.update_in(cx, |this, _window, cx| {
                this.notice = Some(match result {
                    Ok(()) => Notice::warning(format!("已导出到 {}", path.display())),
                    Err(error) => Notice::error(error.to_string()),
                });
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Reads another menu file and offers to replace or merge it (§11.8).
    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from("选择要导入的菜单文件")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let Some(path) = picked else {
                return;
            };
            let result = config::read_import(&path);
            this.update_in(cx, |this, _window, cx| {
                match result {
                    Ok(config) => {
                        this.pending_import = Some((config, path.display().to_string()));
                    }
                    Err(error) => this.notice = Some(Notice::error(error.to_string())),
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Applies the pending import, replacing the tree or adding to it.
    fn apply_import(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((imported, _source)) = self.pending_import.take() else {
            return;
        };
        self.sync(cx);
        if replace {
            self.config.menu = imported.menu;
            if !imported.global_hotkey.trim().is_empty() {
                self.config.global_hotkey = imported.global_hotkey.clone();
                self.global_hotkey.update(cx, |state, cx| {
                    state.set_value(
                        SharedString::from(imported.global_hotkey.clone()),
                        window,
                        cx,
                    );
                });
            }
            // The scope and the blocked list follow the chord's policy: only a
            // non-default value in the imported file replaces what is here.
            if imported.hotkey_scope != HotkeyScope::Global {
                self.config.hotkey_scope = imported.hotkey_scope;
            }
            if !imported.blocked_programs.is_empty() {
                let blocked = imported.blocked_programs.join(", ");
                self.config.blocked_programs = imported.blocked_programs;
                self.blocked_programs.update(cx, |state, cx| {
                    state.set_value(SharedString::from(blocked), window, cx);
                });
            }
        } else {
            self.config.menu.extend(imported.menu);
        }
        renumber(&mut self.config.menu);
        self.selected = (!self.config.menu.is_empty()).then(|| vec![0]);
        self.rebuild_form(window, cx);
        self.notice = Some(Notice::warning("已导入到编辑区,记得保存".to_string()));
        cx.notify();
    }

    /// Runs the selected command once against files the user picks (§11.7).
    fn test_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(cx);
        let Some(node) = self.selected_node().cloned() else {
            return;
        };
        let variables = self.variables.clone();
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::from("选择用于测试的文件")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                _ => return,
            };
            let Some(folder) = picked
                .first()
                .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
            else {
                return;
            };
            let selection = SelectionContext {
                folder: Some(folder),
                selected: picked,
            };
            let mut invocations = match runner::plan(&node, &selection, &variables) {
                Ok(invocations) => invocations,
                Err(error) => {
                    this.update_in(cx, |this, _window, cx| {
                        this.test_result = Some(TestResult {
                            label: node.name.clone(),
                            outcome: error.to_string(),
                            output: String::new(),
                            failed: true,
                        });
                        cx.notify();
                    })
                    .log_err();
                    return;
                }
            };
            for invocation in &mut invocations {
                // A test run must not open windows of its own: its output comes
                // back through the pipes instead.
                invocation.run_mode = RunMode::Hidden;
            }
            let captured = cx
                .background_spawn(async move {
                    invocations
                        .iter()
                        .map(|invocation| runner::run_capture(invocation, runner::RUN_TIMEOUT))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update_in(cx, |this, _window, cx| {
                this.test_result = Some(summarise_test_run(&node.name, &captured));
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    /// Takes the node at `trail` out of the tree, for a move.
    fn take_node(&mut self, trail: &[usize]) -> Option<MenuNode> {
        let (last, parent) = trail.split_last()?;
        let level = self.level_mut(parent)?;
        if *last >= level.len() {
            return None;
        }
        let node = level.remove(*last);
        renumber(level);
        Some(node)
    }

    /// Puts a dragged node at `target_index` inside `target_parent` (§11.2).
    ///
    /// A category cannot be dropped into itself or into its own descendants: that
    /// would detach the subtree from the tree and lose it.
    fn drop_node(
        &mut self,
        target_parent: &[usize],
        target_index: usize,
        drag: &NodeDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target_parent.starts_with(&drag.trail) {
            self.notice = Some(Notice::warning(
                "不能把条目拖进它自己或它的子级".to_string(),
            ));
            cx.notify();
            return;
        }
        let Some((source_index, source_parent)) = drag
            .trail
            .split_last()
            .map(|(last, parent)| (*last, parent.to_vec()))
        else {
            return;
        };
        let Some(node) = self.take_node(&drag.trail) else {
            return;
        };
        let mut target_index = target_index;
        if source_parent.as_slice() == target_parent && source_index < target_index {
            target_index -= 1;
        }
        let Some(level) = self.level_mut(target_parent) else {
            // The target moved out from under the drag: put the node back where
            // it was rather than dropping it on the floor.
            if let Some(level) = self.level_mut(&source_parent) {
                let at = source_index.min(level.len());
                level.insert(at, node);
                renumber(level);
            }
            return;
        };
        let index = target_index.min(level.len());
        level.insert(index, node);
        renumber(level);
        let mut trail = target_parent.to_vec();
        trail.push(index);
        self.selected = Some(trail);
        self.rebuild_form(window, cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "escape" => {
                self.close(window, cx);
                cx.stop_propagation();
            }
            "s" if modifiers.secondary() => {
                self.save(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// The parent whose children the middle pane lists.
    fn list_parent(&self) -> Vec<usize> {
        match self.selected.as_deref() {
            Some(trail) => match self.node_at(trail) {
                Some(node) if node.kind == NodeKind::Category => trail.to_vec(),
                _ => {
                    let mut parent = trail.to_vec();
                    parent.pop();
                    parent
                }
            },
            None => Vec::new(),
        }
    }

    /// The command line each sample context produces, for the preview (§11.6).
    fn preview_lines(&self, node: &MenuNode) -> Vec<PreviewLine> {
        if node.kind != NodeKind::Command {
            return Vec::new();
        }
        let program = node.program.as_deref().unwrap_or_default();
        let joined = node.multi_select == MultiSelect::Joined;
        [
            ("选中 1 个文件", sample_single()),
            ("选中 2 个文件", sample_multiple()),
            ("未选中", sample_none()),
        ]
        .into_iter()
        .map(|(label, selection)| {
            let arguments = runner::command_line(node, &selection, joined, &self.variables);
            let program = variables::expand(program, &self.variables);
            let mut undefined = program.undefined;
            for name in arguments.undefined {
                if !undefined.contains(&name) {
                    undefined.push(name);
                }
            }
            let text = format!("{} {}", program.text, arguments.text);
            PreviewLine {
                label,
                text: text.trim().to_string(),
                undefined,
            }
        })
        .collect()
    }
}

/// A sample selection of one file, for the preview.
fn sample_single() -> SelectionContext {
    SelectionContext {
        folder: Some(PathBuf::from("D:\\素材")),
        selected: vec![PathBuf::from("D:\\素材\\clip.mov")],
    }
}

/// A sample selection of two files, for the preview.
fn sample_multiple() -> SelectionContext {
    SelectionContext {
        folder: Some(PathBuf::from("D:\\素材")),
        selected: vec![
            PathBuf::from("D:\\素材\\clip.mov"),
            PathBuf::from("D:\\素材\\b 2.mov"),
        ],
    }
}

/// A sample with nothing selected, for the preview.
fn sample_none() -> SelectionContext {
    SelectionContext {
        folder: Some(PathBuf::from("D:\\素材")),
        selected: Vec::new(),
    }
}

/// Rewrites `sort_order` to follow the array order, so the file a hand editor
/// sees agrees with what the menu does after a move or a delete.
fn renumber(level: &mut [MenuNode]) {
    for (index, node) in level.iter_mut().enumerate() {
        node.sort_order = i32::try_from(index).unwrap_or(i32::MAX);
    }
}

/// Reduces a test run's outcomes to the one block the editor shows (§11.7).
fn summarise_test_run(
    name: &str,
    results: &[Result<runner::Captured, runner::RunError>],
) -> TestResult {
    let mut failed = false;
    let mut outcome = String::from("退出码 0");
    let mut output = String::new();
    for result in results {
        match result {
            Ok(captured) if captured.succeeded() => {
                outcome = format!("退出码 {}", captured.code.unwrap_or(0));
            }
            Ok(captured) => {
                failed = true;
                outcome = captured.summary(200);
                if !captured.stdout.trim().is_empty() {
                    output.push_str("stdout:\n");
                    output.push_str(&runner::truncate(&captured.stdout, 2000));
                    output.push('\n');
                }
                if !captured.stderr.trim().is_empty() {
                    output.push_str("stderr:\n");
                    output.push_str(&runner::truncate(&captured.stderr, 2000));
                }
            }
            Err(error) => {
                failed = true;
                outcome = error.to_string();
            }
        }
    }
    TestResult {
        label: name.to_string(),
        outcome,
        output,
        failed,
    }
}

/// A unique id for a new node.
fn new_id(kind: NodeKind) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    match kind {
        NodeKind::Category => format!("cat-{stamp}"),
        NodeKind::Command => format!("cmd-{stamp}"),
    }
}

/// Sets the selected command's run mode.
fn set_run_mode(this: &mut EditorView, value: RunMode) {
    if let Some(node) = this.selected_node_mut() {
        node.run_mode = value;
    }
}

/// Sets the selected command's scope.
fn set_scope(this: &mut EditorView, value: Scope) {
    if let Some(node) = this.selected_node_mut() {
        node.scope = value;
    }
}

/// Sets what the selected command does with a multiple selection.
fn set_multi_select(this: &mut EditorView, value: MultiSelect) {
    if let Some(node) = this.selected_node_mut() {
        node.multi_select = value;
    }
}

/// Sets whether the menu's chords are held by the OS or only in the app.
fn set_hotkey_scope(this: &mut EditorView, value: HotkeyScope) {
    this.config.hotkey_scope = value;
}

/// Sets whether the selected command asks for elevation.
fn set_elevated(this: &mut EditorView, value: bool) {
    if let Some(node) = this.selected_node_mut() {
        node.elevated = value;
    }
}

impl Focusable for EditorView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for EditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_toolbar(cx))
            .when_some(self.pending_import.clone(), |this, (imported, source)| {
                this.child(self.render_import_bar(imported, source, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .child(self.render_tree(cx))
                    .child(self.render_list(cx))
                    .child(self.render_form(cx)),
            )
            .child(self.render_footer(cx))
    }
}

impl EditorView {
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .h(px(TOOLBAR_HEIGHT))
            .px(px(14.0))
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(SharedString::from("QuickMain 菜单")),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(muted)
                    .child(SharedString::from("全局热键")),
            )
            .child(
                div()
                    .w(px(130.0))
                    .child(Input::new(&self.global_hotkey).small()),
            )
            .child(chips(
                "qm-hotkey-scope",
                &[(HotkeyScope::Global, "全局"), (HotkeyScope::App, "软件内")],
                self.config.hotkey_scope,
                set_hotkey_scope,
                cx,
            ))
            .when(self.config.hotkey_scope == HotkeyScope::Global, |this| {
                this.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(muted)
                        .child(SharedString::from("屏蔽程序")),
                )
                .child(
                    div()
                        .w(px(200.0))
                        .child(Input::new(&self.blocked_programs).small()),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("qm-add-category")
                    .label("＋ 分类")
                    .small()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.add(NodeKind::Category, window, cx);
                    })),
            )
            .child(
                Button::new("qm-add-command")
                    .label("＋ 命令")
                    .small()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.add(NodeKind::Command, window, cx);
                    })),
            )
            .child(
                Button::new("qm-import")
                    .label("导入")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.import(window, cx);
                    })),
            )
            .child(
                Button::new("qm-export")
                    .label("导出")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.export(window, cx);
                    })),
            )
            .child(
                Button::new("qm-save")
                    .label("保存")
                    .small()
                    .primary()
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.save(cx);
                    })),
            )
            .child(
                Button::new("qm-reload")
                    .label("重新载入")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.reload(window, cx);
                    })),
            )
            .child(
                Button::new("qm-close")
                    .label("关闭")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.close(window, cx);
                    })),
            )
    }

    /// The bar that asks what to do with a menu read from another file (§11.8).
    fn render_import_bar(
        &self,
        imported: QuickMainConfig,
        source: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id("qm-import-bar")
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(6.0))
            .bg(cx.theme().secondary)
            .text_size(px(11.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .child(SharedString::from(format!(
                        "导入 {source}:{} 个顶层项",
                        imported.menu.len()
                    ))),
            )
            .child(
                Button::new("qm-import-replace")
                    .label("替换")
                    .xsmall()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.apply_import(true, window, cx);
                    })),
            )
            .child(
                Button::new("qm-import-merge")
                    .label("合并")
                    .xsmall()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.apply_import(false, window, cx);
                    })),
            )
            .child(
                Button::new("qm-import-cancel")
                    .label("取消")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.pending_import = None;
                        cx.notify();
                    })),
            )
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut rows = Vec::new();
        collect_tree(
            &self.config.menu,
            &mut Vec::new(),
            0,
            self.selected.as_deref(),
            &mut rows,
        );
        let muted = cx.theme().muted_foreground;
        div()
            .w(px(TREE_WIDTH))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(28.0))
                    .px(px(10.0))
                    .text_size(px(10.5))
                    .text_color(muted)
                    .child(SharedString::from("菜单树")),
            )
            .child(
                div()
                    .id("qm-tree")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .py(px(2.0))
                    .children(rows.into_iter().map(|row| tree_row(row, cx))),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let parent = self.list_parent();
        let title = if parent.is_empty() {
            "顶层".to_string()
        } else {
            self.node_at(&parent)
                .map(|node| node.name.clone())
                .unwrap_or_else(|| "顶层".to_string())
        };
        let children: Vec<(usize, String, bool, Option<char>)> = self
            .config
            .level(&parent)
            .iter()
            .enumerate()
            .map(|(index, node)| {
                (
                    index,
                    node.name.clone(),
                    node.kind == NodeKind::Category,
                    node.local_key(),
                )
            })
            .collect();
        let muted = cx.theme().muted_foreground;
        let selected = self.selected.clone();

        div()
            .w(px(LIST_WIDTH))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(28.0))
                    .px(px(10.0))
                    .text_size(px(10.5))
                    .text_color(muted)
                    .child(SharedString::from(format!(
                        "{title} · {} 项",
                        children.len()
                    ))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .pb(px(4.0))
                    .child(
                        Button::new("qm-move-up")
                            .label("↑")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.reorder(-1, window, cx);
                            })),
                    )
                    .child(
                        Button::new("qm-move-down")
                            .label("↓")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.reorder(1, window, cx);
                            })),
                    )
                    .child(
                        Button::new("qm-delete")
                            .label("删除")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.delete(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id("qm-children")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .px(px(6.0))
                    .py(px(2.0))
                    .children(children.into_iter().map(|(index, name, is_category, key)| {
                        let mut trail = parent.clone();
                        trail.push(index);
                        let is_selected = selected.as_deref() == Some(trail.as_slice());
                        let trail_for_click = trail.clone();
                        let trail_for_drag = trail.clone();
                        let drag_name = name.clone();
                        let drop_parent = parent.clone();
                        div()
                            .id(("qm-child", index))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .h(px(ROW_HEIGHT))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .when(is_selected, |this| this.bg(cx.theme().selection))
                            .when(!is_selected, |this| {
                                this.hover(|style| style.bg(cx.theme().secondary))
                            })
                            .on_click(cx.listener(move |this, _event, window, cx| {
                                this.select(Some(trail_for_click.clone()), window, cx);
                            }))
                            .on_drag(
                                NodeDrag {
                                    trail: trail_for_drag,
                                    name: drag_name,
                                },
                                |drag, _offset, _window, cx| {
                                    cx.new(|_| DragPreview {
                                        name: drag.name.clone(),
                                    })
                                },
                            )
                            .on_drop(cx.listener(move |this, drag: &NodeDrag, window, cx| {
                                this.drop_node(&drop_parent, index, drag, window, cx);
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(px(12.0))
                                    .child(SharedString::from(name)),
                            )
                            .when(is_category, |this| {
                                this.child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(SharedString::from("分类")),
                                )
                            })
                            .when_some(key, |this, key| {
                                this.child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(SharedString::from(
                                            key.to_ascii_uppercase().to_string(),
                                        )),
                                )
                            })
                    })),
            )
    }

    fn render_form(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(node) = self.selected_node().cloned() else {
            return div()
                .id("qm-form-empty")
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(20.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .child(SharedString::from("从左侧选择一个条目,或新建一个")),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(cx.theme().muted_foreground)
                        .child(SharedString::from(
                            "「＋ 分类」用于分组,「＋ 命令」绑定程序与参数;改动要点「保存」才写入文件。",
                        )),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(cx.theme().muted_foreground)
                        .child(SharedString::from(self.path.display().to_string())),
                )
                .into_any_element();
        };

        let muted = cx.theme().muted_foreground;
        let mut form = div().flex().flex_col().gap(px(10.0)).p(px(18.0)).child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(SharedString::from(match node.kind {
                    NodeKind::Category => "分类",
                    NodeKind::Command => "命令",
                })),
        );

        if let Some(inputs) = self.inputs.as_ref() {
            form = form.child(labeled(
                "名称",
                Input::new(&inputs.name).small().into_any_element(),
                None,
                muted,
            ));
            form = form.child(labeled(
                "图标(可选)",
                Input::new(&inputs.icon).small().into_any_element(),
                Some("内置图标名,暂不绘制".to_string()),
                muted,
            ));
            form = form.child(
                div()
                    .flex()
                    .gap(px(12.0))
                    .child(div().w(px(110.0)).child(labeled(
                        "菜单内子热键",
                        Input::new(&inputs.key).small().into_any_element(),
                        Some("单个字符".to_string()),
                        muted,
                    )))
                    .child(
                        div().flex_1().child(labeled(
                            "排序",
                            div()
                                .text_size(px(11.0))
                                .text_color(muted)
                                .child(SharedString::from("用中间栏的 ↑ ↓ 调整"))
                                .into_any_element(),
                            None,
                            muted,
                        )),
                    ),
            );

            if node.kind == NodeKind::Category
                && let Some(hotkey) = inputs.global_hotkey.as_ref()
            {
                form = form.child(labeled(
                    "全局热键(可选)",
                    Input::new(hotkey).small().into_any_element(),
                    Some(
                        "按下它直接以本分类为根打开菜单,例如 Alt+H;留空表示只从主热键进入"
                            .to_string(),
                    ),
                    muted,
                ));
            }

            if node.kind == NodeKind::Command {
                if let Some(program) = inputs.program.as_ref() {
                    form = form.child(labeled(
                        "程序或脚本",
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(Input::new(program).small()),
                            )
                            .child(
                                Button::new("qm-browse-program")
                                    .label("浏览…")
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(|this, _event, window, cx| {
                                        this.browse(Browse::Program, window, cx);
                                    })),
                            )
                            .into_any_element(),
                        Some(
                            "支持 %SystemRoot%、%LumaFiles%、{luma} 等;裸程序名会在 PATH 中查找"
                                .to_string(),
                        ),
                        muted,
                    ));
                }
                if let Some(arguments) = inputs.arguments.as_ref() {
                    let placeholder_chips = ["%P", "%N", "%S", "%P%S", "%E", "%D", "%T"]
                        .into_iter()
                        .fold(div().flex().items_center().gap(px(4.0)), |row, token| {
                            row.child(
                                div()
                                    .id(SharedString::from(format!("qm-insert-{token}")))
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(cx.theme().secondary)
                                    .cursor_pointer()
                                    .text_size(px(10.5))
                                    .on_click(cx.listener(move |this, _event, window, cx| {
                                        this.insert_placeholder(token, window, cx);
                                    }))
                                    .child(SharedString::from(token)),
                            )
                        });
                    form = form.child(labeled(
                        "命令行参数",
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(Input::new(arguments).small())
                            .child(placeholder_chips)
                            .into_any_element(),
                        Some("点上面的占位符可追加到末尾;引号内的占位符不会重复加引号;%P%S 一次传入所有选中文件".to_string()),
                        muted,
                    ));
                }
                if let Some(cwd) = inputs.cwd.as_ref() {
                    form = form.child(labeled(
                        "工作目录",
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().min_w(px(0.0)).child(Input::new(cwd).small()))
                            .child(
                                Button::new("qm-browse-cwd")
                                    .label("浏览…")
                                    .xsmall()
                                    .ghost()
                                    .on_click(cx.listener(|this, _event, window, cx| {
                                        this.browse(Browse::WorkingDir, window, cx);
                                    })),
                            )
                            .into_any_element(),
                        None,
                        muted,
                    ));
                }
                if let Some(extensions) = inputs.extensions.as_ref() {
                    form = form.child(labeled(
                        "扩展名过滤",
                        Input::new(extensions).small().into_any_element(),
                        Some("逗号分隔,例如 .mov, .gif;留空表示不限制".to_string()),
                        muted,
                    ));
                }

                form = form.child(labeled(
                    "适用对象",
                    chips(
                        "qm-scope",
                        &[
                            (Scope::File, "文件"),
                            (Scope::Folder, "文件夹"),
                            (Scope::Any, "任意"),
                        ],
                        node.scope,
                        set_scope,
                        cx,
                    ),
                    None,
                    muted,
                ));
                form = form.child(labeled(
                    "多选处理",
                    chips(
                        "qm-multi",
                        &[
                            (MultiSelect::Disabled, "禁止多选"),
                            (MultiSelect::Joined, "合并为一次"),
                            (MultiSelect::Foreach, "逐个执行"),
                        ],
                        node.multi_select,
                        set_multi_select,
                        cx,
                    ),
                    None,
                    muted,
                ));
                form = form.child(labeled(
                    "运行方式",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(chips(
                            "qm-run",
                            &[
                                (RunMode::Normal, "正常窗口"),
                                (RunMode::Hidden, "隐藏窗口"),
                                (RunMode::Minimized, "最小化"),
                            ],
                            node.run_mode,
                            set_run_mode,
                            cx,
                        ))
                        .into_any_element(),
                    None,
                    muted,
                ));
                form = form.child(labeled(
                    "管理员权限",
                    chips(
                        "qm-elevated",
                        &[(false, "普通权限"), (true, "管理员")],
                        node.elevated,
                        set_elevated,
                        cx,
                    ),
                    Some("管理员权限暂不支持运行,保存后该项会置灰".to_string()),
                    muted,
                ));

                let previews = self.preview_lines(&node);
                let reason = menu::availability(
                    &node,
                    &Lookup {
                        selection: &sample_single(),
                        variables: &self.variables,
                    },
                )
                .err();
                form = form.child(
                    div()
                        .id("qm-preview")
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .pt(px(4.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(muted)
                                .child(SharedString::from("实时预览")),
                        )
                        .when_some(reason, |this, reason| {
                            this.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(cx.theme().danger)
                                    .child(SharedString::from(reason)),
                            )
                        })
                        .children(previews.into_iter().map(|line| {
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(muted)
                                        .child(SharedString::from(line.label)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .child(SharedString::from(line.text)),
                                )
                                .when(!line.undefined.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(cx.theme().danger)
                                            .child(SharedString::from(format!(
                                                "未定义的变量: {}",
                                                line.undefined.join(", ")
                                            ))),
                                    )
                                })
                        })),
                );
                form = form.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .pt(px(2.0))
                        .child(
                            Button::new("qm-test-run")
                                .label("测试运行")
                                .small()
                                .on_click(cx.listener(|this, _event, window, cx| {
                                    this.test_run(window, cx);
                                })),
                        )
                        .child(div().text_size(px(10.0)).text_color(muted).child(
                            SharedString::from("选择示例文件,按当前表单配置立即运行一次"),
                        )),
                );
                form = form.child(self.render_test_result(cx));
            }
        }

        div()
            .id("qm-form")
            .flex_1()
            .min_w(px(0.0))
            .overflow_y_scroll()
            .child(form)
            .into_any_element()
    }

    /// What the last test run wrote, when there is one (§11.7).
    fn render_test_result(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(result) = self.test_result.as_ref() else {
            return div().into_any_element();
        };
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        div()
            .id("qm-test-result")
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(8.0))
            .rounded(px(6.0))
            .bg(cx.theme().secondary)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(if result.failed { danger } else { muted })
                    .child(SharedString::from(format!(
                        "测试运行:{} · {}",
                        result.label, result.outcome
                    ))),
            )
            .when(!result.output.trim().is_empty(), |this| {
                this.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(muted)
                        .font_family(SharedString::from("Consolas"))
                        .child(SharedString::from(result.output.clone())),
                )
            })
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let dirty = self.is_dirty();
        let notices = config::validate(&self.config);
        let message = self
            .notice
            .as_ref()
            .map(|notice| (notice.text.clone(), notice.error))
            .or_else(|| notices.first().map(|notice| (notice.clone(), false)));
        let danger = cx.theme().danger;
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(FOOTER_HEIGHT))
            .px(px(14.0))
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(10.0))
                    .text_color(muted)
                    .child(SharedString::from(self.path.display().to_string())),
            )
            .when(dirty, |this| {
                this.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(danger)
                        .child(SharedString::from("未保存")),
                )
            })
            .when_some(message, |this, (text, error)| {
                this.child(
                    div()
                        .max_w(px(420.0))
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(if error { danger } else { muted })
                        .child(SharedString::from(text)),
                )
            })
    }
}

/// Flattens the tree into the rows the left pane draws.
fn collect_tree(
    nodes: &[MenuNode],
    parent: &mut Vec<usize>,
    depth: usize,
    selected: Option<&[usize]>,
    out: &mut Vec<TreeRow>,
) {
    for (index, node) in nodes.iter().enumerate() {
        parent.push(index);
        out.push(TreeRow {
            trail: parent.clone(),
            depth,
            name: node.name.clone(),
            key: node.local_key(),
            is_category: node.kind == NodeKind::Category,
            selected: selected == Some(parent.as_slice()),
        });
        collect_tree(&node.children, parent, depth + 1, selected, out);
        parent.pop();
    }
}

/// One row of the left pane.
fn tree_row(row: TreeRow, cx: &mut Context<EditorView>) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    let trail = row.trail;
    // Dropping onto a category appends to it; dropping onto a command lands just
    // before that command among its siblings (§11.2).
    let (drop_parent, drop_index) = if row.is_category {
        (trail.clone(), usize::MAX)
    } else {
        trail
            .split_last()
            .map(|(last, parent)| (parent.to_vec(), *last))
            .unwrap_or_default()
    };
    let drag_trail = trail.clone();
    let drag_name = row.name.clone();
    div()
        .id(SharedString::from(format!(
            "qm-tree-{}",
            trail
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<String>>()
                .join("-")
        )))
        .flex()
        .items_center()
        .gap(px(4.0))
        .h(px(ROW_HEIGHT))
        .pl(px(8.0 + row.depth as f32 * 12.0))
        .pr(px(6.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .when(row.selected, |this| this.bg(cx.theme().selection))
        .when(!row.selected, |this| {
            this.hover(|style| style.bg(cx.theme().secondary))
        })
        .on_click(cx.listener(move |this, _event, window, cx| {
            this.select(Some(trail.clone()), window, cx);
        }))
        .on_drag(
            NodeDrag {
                trail: drag_trail,
                name: drag_name,
            },
            |drag, _offset, _window, cx| {
                cx.new(|_| DragPreview {
                    name: drag.name.clone(),
                })
            },
        )
        .on_drop(cx.listener(move |this, drag: &NodeDrag, window, cx| {
            this.drop_node(&drop_parent, drop_index, drag, window, cx);
        }))
        .child(
            div()
                .text_size(px(10.0))
                .text_color(muted)
                .child(SharedString::from(if row.is_category {
                    "▸"
                } else {
                    "·"
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(12.0))
                .child(SharedString::from(row.name)),
        )
        .when_some(row.key, |this, key| {
            this.child(
                div()
                    .text_size(px(9.5))
                    .text_color(muted)
                    .child(SharedString::from(key.to_ascii_uppercase().to_string())),
            )
        })
}

/// A labelled field: the caption above the control, the hint below it.
fn labeled(label: &str, control: impl IntoElement, hint: Option<String>, muted: Hsla) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(muted)
                .child(SharedString::from(label.to_string())),
        )
        .child(control)
        .when_some(hint, |this, hint| {
            this.child(
                div()
                    .text_size(px(10.0))
                    .text_color(muted)
                    .child(SharedString::from(hint)),
            )
        })
}

/// A row of mutually exclusive chips, one of which is `current`.
fn chips<T: Copy + PartialEq + 'static>(
    group: &'static str,
    options: &[(T, &'static str)],
    current: T,
    set: fn(&mut EditorView, T),
    cx: &mut Context<EditorView>,
) -> impl IntoElement + use<T> {
    let mut row = div().flex().items_center().gap(px(4.0));
    for (value, label) in options {
        let value = *value;
        let chosen = value == current;
        row = row.child(
            div()
                .id(SharedString::from(format!("{group}-{label}")))
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(11.0))
                .when(chosen, |this| {
                    this.bg(cx.theme().primary)
                        .text_color(cx.theme().primary_foreground)
                })
                .when(!chosen, |this| {
                    this.bg(cx.theme().secondary)
                        .text_color(cx.theme().secondary_foreground)
                        .hover(|style| style.bg(cx.theme().secondary_hover))
                })
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.sync(cx);
                    set(this, value);
                    cx.notify();
                }))
                .child(SharedString::from(*label)),
        );
    }
    row
}

#[cfg(test)]
// Tests write fixture files and open windows; a panic is the failure a test
// wants, and the scratch directories are fixtures rather than UI-thread I/O.
#[allow(clippy::unwrap_used, clippy::disallowed_methods)]
mod tests {
    use std::path::Path;

    use gpui::{Bounds, TestAppContext, px, size};

    use super::*;

    /// A directory under the workspace's own `target` folder.
    fn scratch(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/quickmain-tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("the scratch directory should be made");
        directory
    }

    /// Opens the editor over `path` in a test window.
    ///
    /// The window is rooted in `gpui_component::Root` exactly as the real one is:
    /// the editor's inputs look that root up by type when they take focus, and a
    /// window without it panics on the first click.
    fn open(cx: &mut TestAppContext, path: &Path) -> gpui::WindowHandle<gpui_component::Root> {
        let path = path.to_path_buf();
        cx.update(|cx| {
            let bounds = Bounds::centered(None, size(px(900.0), px(600.0)), cx);
            cx.open_window(crate::window::editor_options(bounds), move |window, cx| {
                let view = cx.new(|cx| EditorView::new(path, window, cx));
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            })
            .expect("the editor window should open")
        })
    }

    /// Runs `f` against the editor inside the window's root.
    fn on_editor(
        handle: &gpui::WindowHandle<gpui_component::Root>,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut EditorView, &mut Window, &mut Context<EditorView>),
    ) {
        handle
            .update(cx, |root, window, cx| {
                let view = root
                    .view()
                    .clone()
                    .downcast::<EditorView>()
                    .expect("the window should hold the editor");
                view.update(cx, |view, cx| f(view, window, cx));
            })
            .expect("the editor window should still be open");
    }

    #[gpui::test]
    fn the_editor_window_is_rooted_in_a_component_root(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let path = scratch("editor-root").join("quickmain.toml");
        std::fs::write(&path, "version = 1\n").expect("the fixture should be written");
        let handle = open(cx, &path);

        handle
            .update(cx, |_root, window, _cx| {
                assert!(
                    window.root::<gpui_component::Root>().flatten().is_some(),
                    "gpui-component inputs require their Root as the window's first layer"
                );
            })
            .expect("the editor window should still be open");
    }

    #[gpui::test]
    fn a_new_command_is_nested_under_the_selected_category_and_saved(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let directory = scratch("editor-add");
        let path = directory.join("quickmain.toml");
        std::fs::write(&path, "version = 1\n").expect("the fixture should be written");
        let handle = open(cx, &path);

        on_editor(&handle, cx, |view, window, cx| {
            assert!(!view.is_dirty());
            view.add(NodeKind::Category, window, cx);
            assert_eq!(view.config().menu.len(), 1);
            assert_eq!(view.selected_trail(), Some([0].as_slice()));
            assert!(view.is_dirty());

            view.add(NodeKind::Command, window, cx);
            assert_eq!(view.config().menu[0].children.len(), 1);
            assert_eq!(view.selected_trail(), Some([0, 0].as_slice()));

            view.save(cx);
            assert!(!view.is_dirty(), "saving is what clears the mark");
        });

        let loaded = config::load(&path);
        assert_eq!(loaded.config.menu.len(), 1);
        assert_eq!(loaded.config.menu[0].children.len(), 1);
        assert_eq!(loaded.config.menu[0].children[0].kind, NodeKind::Command);
    }

    #[gpui::test]
    fn closing_with_unsaved_changes_asks_once(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let directory = scratch("editor-close");
        let path = directory.join("quickmain.toml");
        std::fs::write(&path, "version = 1\n").expect("the fixture should be written");
        let handle = open(cx, &path);

        on_editor(&handle, cx, |view, window, cx| {
            view.add(NodeKind::Category, window, cx);
            assert!(view.is_dirty());
            view.close(window, cx);
            assert!(view.notice().is_some_and(|notice| !notice.error));
        });
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);

        on_editor(&handle, cx, |view, window, cx| view.close(window, cx));
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    }

    /// Two categories, the first holding one command.
    const DRAG_FIXTURE: &str = r#"
[[category]]
type = "category"
name = "A"

  [[category.children]]
  type = "command"
  name = "cmd1"
  program = "%SystemRoot%\\System32\\notepad.exe"
  args = ""

[[category]]
type = "category"
name = "B"
"#;

    fn imported_menu() -> QuickMainConfig {
        let mut config = QuickMainConfig::default();
        let mut category = MenuNode::category("导入的分类");
        category.children.push(MenuNode::command(
            "导入的命令",
            "%SystemRoot%\\System32\\notepad.exe",
            "",
        ));
        config.menu.push(category);
        config
    }

    #[gpui::test]
    fn an_import_can_merge_or_replace_the_tree(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let directory = scratch("editor-import");
        let path = directory.join("quickmain.toml");
        std::fs::write(&path, DRAG_FIXTURE).expect("the fixture should be written");
        let handle = open(cx, &path);

        on_editor(&handle, cx, |view, window, cx| {
            let before = view.config().menu.len();
            view.pending_import = Some((imported_menu(), "fixture.toml".to_string()));
            view.apply_import(false, window, cx);
            assert_eq!(view.config().menu.len(), before + 1, "merge appends");
            assert_eq!(view.config().menu[before].name, "导入的分类");
            assert!(view.is_dirty(), "an import is not saved until asked");

            view.pending_import = Some((imported_menu(), "fixture.toml".to_string()));
            view.apply_import(true, window, cx);
            assert_eq!(view.config().menu.len(), 1, "replace drops the old tree");
            assert_eq!(view.config().menu[0].name, "导入的分类");
        });
    }

    #[gpui::test]
    fn a_dragged_node_moves_into_the_category_it_is_dropped_on(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let directory = scratch("editor-drop");
        let path = directory.join("quickmain.toml");
        std::fs::write(&path, DRAG_FIXTURE).expect("the fixture should be written");
        let handle = open(cx, &path);

        on_editor(&handle, cx, |view, window, cx| {
            assert_eq!(view.config().menu[0].children.len(), 1);
            view.drop_node(
                &[1],
                0,
                &NodeDrag {
                    trail: vec![0, 0],
                    name: "cmd1".to_string(),
                },
                window,
                cx,
            );
            assert_eq!(view.config().menu[0].children.len(), 0, "removed from A");
            assert_eq!(view.config().menu[1].children.len(), 1, "added to B");
            assert_eq!(view.config().menu[1].children[0].name, "cmd1");
            assert_eq!(
                view.config().menu[1].children[0].sort_order,
                0,
                "the order is rewritten for the new place"
            );
            assert_eq!(view.selected_trail(), Some([1, 0].as_slice()));

            // A category cannot be dropped into its own subtree: that would
            // detach it from the tree.
            view.drop_node(
                &[0, 0],
                0,
                &NodeDrag {
                    trail: vec![0],
                    name: "A".to_string(),
                },
                window,
                cx,
            );
            assert!(
                view.notice()
                    .is_some_and(|notice| notice.text.contains("不能把条目拖进")),
                "the refusal should be visible"
            );
            assert_eq!(view.config().menu.len(), 2, "nothing was lost");
        });
    }

    #[gpui::test]
    fn a_category_form_can_set_its_own_global_chord(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let directory = scratch("editor-group-chord");
        let path = directory.join("quickmain.toml");
        std::fs::write(
            &path,
            r#"
[[category]]
type = "category"
name = "格式转换"
"#,
        )
        .expect("the fixture should be written");
        let handle = open(cx, &path);

        on_editor(&handle, cx, |view, window, cx| {
            let input = view
                .inputs
                .as_ref()
                .and_then(|inputs| inputs.global_hotkey.clone())
                .expect("a category has a global chord field");
            input.update(cx, |state, cx| {
                state.set_value(SharedString::from("Alt+H"), window, cx);
            });
            view.sync(cx);
            assert_eq!(
                view.config().hotkey_bindings(),
                vec![(vec![0], "Alt+H".to_string())]
            );

            // A command has no such field: only a category can open a menu.
            view.add(NodeKind::Command, window, cx);
            assert!(
                view.inputs
                    .as_ref()
                    .is_some_and(|inputs| inputs.global_hotkey.is_none()),
                "a command cannot own a global chord"
            );
            view.save(cx);
        });
    }

    #[test]
    fn a_test_run_summary_reports_the_failure() {
        let ok = Ok(runner::Captured {
            timed_out: false,
            code: Some(0),
            stdout: "hi".to_string(),
            stderr: String::new(),
        });
        let summary = summarise_test_run("命令", &[ok]);
        assert!(!summary.failed);
        assert!(summary.outcome.contains('0'), "{}", summary.outcome);

        let failed = Ok(runner::Captured {
            timed_out: false,
            code: Some(3),
            stdout: String::new(),
            stderr: "boom".to_string(),
        });
        let summary = summarise_test_run("命令", &[failed]);
        assert!(summary.failed);
        assert!(summary.output.contains("boom"), "{}", summary.output);
        assert!(summary.outcome.contains('3'), "{}", summary.outcome);
    }

    #[test]
    fn the_tree_flattens_in_document_order() {
        let config = config::parse(config::STARTER_MENU).expect("the starter menu parses");
        let mut rows = Vec::new();
        collect_tree(
            &config.menu,
            &mut Vec::new(),
            0,
            Some([0, 0].as_slice()),
            &mut rows,
        );
        assert_eq!(rows[0].trail, vec![0]);
        assert_eq!(rows[0].depth, 0);
        assert!(rows[0].is_category);
        // The first child of the first category follows its parent, one level in,
        // and is the selected node when the trail says so.
        assert_eq!(rows[1].trail, vec![0, 0]);
        assert_eq!(rows[1].depth, 1);
        assert!(rows[1].selected);
        assert!(!rows[1].is_category);
        assert!(
            rows.len() > config.menu.len(),
            "children are rows of their own"
        );
    }

    /// The toolbar's two settings are plain configuration: the scope button and
    /// the typed list must produce a menu that survives a write/read cycle.
    ///
    /// This is a window-free version of the working-copy test: the editor's
    /// window tests need a writable scratch directory, which this machine's
    /// `target` ACL refuses.
    #[test]
    fn the_scope_and_blocked_programs_live_in_the_working_config() {
        let mut config = QuickMainConfig::default();
        config.hotkey_scope = HotkeyScope::App;
        config.blocked_programs =
            config::parse_program_list("game.exe, C:\\Games\\steam.exe; game.exe");
        assert_eq!(
            config.blocked_programs,
            vec!["game.exe".to_string(), "C:\\Games\\steam.exe".to_string(),]
        );

        let text = config::to_toml(&config).expect("the menu writes");
        let read_back = config::parse(&text).expect("what was written reads back");
        assert_eq!(read_back.hotkey_scope, HotkeyScope::App);
        assert_eq!(read_back.blocked_programs, config.blocked_programs);
        assert!(config::program_is_blocked(
            &read_back.blocked_programs,
            "GAME.EXE"
        ));

        // Clicking 全局 hides the field but keeps the list for the next save.
        let mut global = read_back;
        global.hotkey_scope = HotkeyScope::Global;
        assert_eq!(global.blocked_programs.len(), 2);
    }
}
