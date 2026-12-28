//! Interactive address-bar breadcrumbs: hovering a level lists its folders
//! with a pinyin-aware filter and a hand-off to the standalone Quick Search,
//! and a level switcher jumps to any level of the full hierarchy.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    App, AppContext as _, Context, Entity, Focusable as _, KeyBinding, KeyDownEvent, Subscription,
    Window, actions,
};
use gpui_component::input::{InputEvent, InputState};
use nohrs_core::config;
use nohrs_core::i18n;
use nohrs_core::t;
use nohrs_core::telemetry::LogErr;
use nohrs_services::fs::listing::{FileEntryDto, ListParams, list_dir_sync};

use super::ExplorerPane;
use super::filter::NameMatcher;
use super::view::header::{path_parts, starts_with_drive};

const HOVER_CLOSE_DELAY: Duration = Duration::from_millis(200);
const MAX_CACHE_ENTRIES: usize = 32;
pub(crate) const MAX_LEVEL_BADGES: usize = 9;

actions!(explorer_breadcrumb, [ToggleLevelSwitcher]);

pub(crate) fn bind_breadcrumb_keys(cx: &mut App) {
    struct BreadcrumbKeysBound;
    impl gpui::Global for BreadcrumbKeysBound {}
    if cx.try_global::<BreadcrumbKeysBound>().is_none() {
        cx.set_global(BreadcrumbKeysBound);
        cx.bind_keys(vec![KeyBinding::new("alt-l", ToggleLevelSwitcher, None)]);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderChoice {
    pub(crate) name: String,
    pub(crate) path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BreadcrumbLevel {
    pub(crate) label: String,
    pub(crate) target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HoverTarget {
    Folder { path: String },
    Choices { choices: Vec<FolderChoice> },
    Drives,
}

pub(crate) struct BreadcrumbItemModel {
    pub(crate) label: String,
    pub(crate) target: Option<String>,
    pub(crate) hover: Option<HoverTarget>,
    pub(crate) truncated: bool,
}

pub(crate) struct BreadcrumbModel {
    pub(crate) items: Vec<BreadcrumbItemModel>,
    pub(crate) levels: Vec<BreadcrumbLevel>,
}

pub(crate) struct HoverDropdown {
    pub(crate) target: HoverTarget,
    pub(crate) input: Entity<InputState>,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) choices: Vec<FolderChoice>,
    pub(crate) siblings: bool,
    pub(crate) loading: bool,
    pub(crate) load_failed: bool,
    pub(crate) hovered_anchor: bool,
    pub(crate) hovered_panel: bool,
    pub(crate) close_token: u64,
    _subscription: Subscription,
}

#[derive(Default)]
pub(crate) struct BreadcrumbState {
    pub(crate) hover: Option<HoverDropdown>,
    pub(crate) switcher_open: bool,
    pub(crate) switcher_selected: usize,
    pub(crate) switcher_levels: Vec<BreadcrumbLevel>,
    cache: HashMap<String, Vec<FolderChoice>>,
    generation: u64,
    close_serial: u64,
}

pub(crate) fn is_listable_folder(target: &str) -> bool {
    !target.is_empty()
        && !target.starts_with("::")
        && !target.starts_with(crate::explorer::wfx::ROOTS)
}

pub(crate) fn sibling_source_dir(target: &str) -> Option<String> {
    Path::new(target)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .filter(|parent| !parent.is_empty())
}

fn source_dir_for(target: &HoverTarget, siblings: bool) -> Option<String> {
    match target {
        HoverTarget::Folder { path } => {
            if siblings {
                sibling_source_dir(path).or_else(|| Some(path.clone()))
            } else {
                Some(path.clone())
            }
        }
        HoverTarget::Choices { .. } | HoverTarget::Drives => None,
    }
}

fn drive_choices_from(places: Option<&super::places::Places>) -> Vec<FolderChoice> {
    let Some(places) = places else {
        return Vec::new();
    };
    places
        .drives
        .iter()
        .map(|place| FolderChoice {
            name: place.name.clone(),
            path: place
                .path
                .clone()
                .unwrap_or_else(|| place.parsing_name.clone()),
        })
        .collect()
}

pub(crate) fn filter_choices(choices: &[FolderChoice], query: &str) -> Vec<FolderChoice> {
    let matcher = NameMatcher::new(query);
    choices
        .iter()
        .filter(|choice| matcher.matches(&choice.name))
        .cloned()
        .collect()
}

/// The query handed to the standalone Quick Search: `em:` scopes it under the
/// folder (even when the folder name has spaces or ends in `\`), and `query`
/// stays its own word so Chinese names still match by pinyin initials rather
/// than as a literal path prefix.
pub(crate) fn quick_search_seed(folder: &str, query: &str) -> String {
    let scope = format!("em:\"{folder}\"");
    let query = query.trim();
    if query.is_empty() {
        scope
    } else {
        format!("{scope} {query}")
    }
}

fn folder_choices(entries: Vec<FileEntryDto>) -> Vec<FolderChoice> {
    let mut choices: Vec<FolderChoice> = entries
        .into_iter()
        .filter(|entry| entry.kind == "dir")
        .map(|entry| FolderChoice {
            name: entry.name,
            path: entry.path,
        })
        .collect();
    choices.sort_by_cached_key(|choice| choice.name.to_lowercase());
    choices
}

fn push_model_item(
    items: &mut Vec<BreadcrumbItemModel>,
    levels: &mut Vec<BreadcrumbLevel>,
    label: String,
    target: Option<String>,
    listable: bool,
) {
    let hover = target
        .as_deref()
        .filter(|_| listable)
        .filter(|target| is_listable_folder(target))
        .map(|target| HoverTarget::Folder {
            path: target.to_string(),
        });
    if let Some(target) = &target {
        levels.push(BreadcrumbLevel {
            label: label.clone(),
            target: target.clone(),
        });
    }
    items.push(BreadcrumbItemModel {
        label,
        target,
        hover,
        truncated: false,
    });
}

/// The crumbs drawn on the bar and the complete (untruncated) level chain used
/// by the switcher and the Alt+1…9 jumps.
pub(crate) fn build_breadcrumb_model(page: &ExplorerPane, cx: &App) -> BreadcrumbModel {
    let location = page.location_name(cx);
    let wfx_location = crate::explorer::wfx::locate(&page.cwd);
    let address = page.location_address();
    let parts = if location.is_some() || wfx_location.is_some() {
        Vec::new()
    } else {
        path_parts(&page.cwd)
    };
    let under_this_pc = location.is_none() && starts_with_drive(&page.cwd);
    let this_pc_name = page
        .sidebar
        .places
        .as_ref()
        .and_then(|places| places.this_pc.as_ref())
        .map(|place| place.name.clone())
        .unwrap_or_else(|| i18n::tr(crate::explorer::places::THIS_PC_NAME).to_string());
    let unc_server = if wfx_location.is_some() {
        None
    } else {
        crate::explorer::network::server_of(&page.cwd).map(str::to_string)
    };

    let mut items: Vec<BreadcrumbItemModel> = Vec::new();
    let mut levels: Vec<BreadcrumbLevel> = Vec::new();

    if let Some(wfx_location) = &wfx_location {
        push_model_item(
            &mut items,
            &mut levels,
            t!("Plugins").to_string(),
            Some(crate::explorer::wfx::ROOTS.to_string()),
            false,
        );
        if let crate::explorer::wfx::Location::Plugin { root, internal } = wfx_location {
            let mut path_here = format!("{}{}", crate::explorer::wfx::ROOTS, root);
            push_model_item(
                &mut items,
                &mut levels,
                (*root).to_string(),
                Some(path_here.clone()),
                false,
            );
            for part in internal
                .trim_start_matches('\\')
                .split('\\')
                .filter(|part| !part.is_empty())
            {
                path_here.push('\\');
                path_here.push_str(part);
                push_model_item(
                    &mut items,
                    &mut levels,
                    part.to_string(),
                    Some(path_here.clone()),
                    false,
                );
            }
        }
    }
    if unc_server.is_some() {
        push_model_item(
            &mut items,
            &mut levels,
            i18n::tr(crate::explorer::network::NETWORK_NAME).to_string(),
            Some(crate::explorer::network::NETWORK.to_string()),
            false,
        );
    }

    if let Some(name) = location {
        let label = address.unwrap_or(name);
        let cwd = page.cwd.clone();
        push_model_item(&mut items, &mut levels, label, Some(cwd), false);
        if page
            .cwd
            .eq_ignore_ascii_case(crate::explorer::places::THIS_PC)
            && let Some(crumb) = items.last_mut()
        {
            crumb.hover = Some(HoverTarget::Drives);
        }
        return BreadcrumbModel { items, levels };
    }

    if under_this_pc {
        push_model_item(
            &mut items,
            &mut levels,
            this_pc_name,
            Some(crate::explorer::places::THIS_PC.to_string()),
            false,
        );
        if let Some(crumb) = items.last_mut() {
            crumb.hover = Some(HoverTarget::Drives);
        }
    } else if let Some(server) = unc_server.clone() {
        let address = format!("\\\\{server}");
        push_model_item(&mut items, &mut levels, server, Some(address), true);
    }

    let start_idx = if parts.len() > 5 { parts.len() - 5 } else { 0 };

    if start_idx > 0 {
        let mut omitted_levels: Vec<BreadcrumbLevel> = Vec::new();
        for (index, part) in parts.iter().take(start_idx).enumerate() {
            let label = part_label(part, index, &unc_server);
            let path_here = part_prefix(&parts, index, &page.cwd);
            let level = BreadcrumbLevel {
                label,
                target: path_here,
            };
            omitted_levels.push(level.clone());
            levels.push(level);
        }
        let choices = omitted_levels
            .iter()
            .map(|level| FolderChoice {
                name: level.label.clone(),
                path: level.target.clone(),
            })
            .collect();
        items.push(BreadcrumbItemModel {
            label: "…".to_string(),
            target: None,
            hover: Some(HoverTarget::Choices { choices }),
            truncated: true,
        });
    }

    for (display_i, part) in parts[start_idx..].iter().enumerate() {
        let actual_i = start_idx + display_i;
        let label = part_label(part, actual_i, &unc_server);
        let path_here = part_prefix(&parts, actual_i, &page.cwd);
        push_model_item(&mut items, &mut levels, label, Some(path_here), true);
    }

    BreadcrumbModel { items, levels }
}

fn part_label(part: &str, index: usize, unc_server: &Option<String>) -> String {
    if part.is_empty() {
        String::from("/")
    } else if index == 0 && unc_server.is_some() {
        part.trim_end_matches('\\')
            .rsplit('\\')
            .next()
            .unwrap_or(part)
            .to_string()
    } else {
        part.to_string()
    }
}

fn part_prefix(parts: &[String], actual_i: usize, cwd: &str) -> String {
    let mut prefix = PathBuf::new();
    for (j, part) in parts.iter().enumerate() {
        prefix.push(part);
        if j >= actual_i {
            break;
        }
    }
    let mut path_here = prefix.to_string_lossy().to_string();
    if path_here.is_empty() {
        path_here = cwd.to_string();
    }
    path_here
}

fn next_index(selected: usize, delta: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (selected as i32 + delta).rem_euclid(len as i32) as usize
}

fn normalize_folder_key(path: &str) -> String {
    path.trim_end_matches(['\\', '/']).to_lowercase()
}

impl ExplorerPane {
    pub(crate) fn open_breadcrumb_hover(
        &mut self,
        target: HoverTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .breadcrumb
            .hover
            .as_ref()
            .is_some_and(|hover| hover.target == target)
        {
            if let Some(hover) = self.breadcrumb.hover.as_mut() {
                hover.hovered_anchor = true;
                self.breadcrumb.close_serial += 1;
                hover.close_token = self.breadcrumb.close_serial;
            }
            if matches!(target, HoverTarget::Drives) && self.sidebar.places.is_none() {
                self.ensure_places(cx);
            }
            cx.notify();
            return;
        }

        self.breadcrumb.generation += 1;
        self.breadcrumb.close_serial += 1;
        let close_token = self.breadcrumb.close_serial;
        self.recent_menu = false;
        self.open_in_menu = false;
        self.breadcrumb.switcher_open = false;

        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_placeholder(t!("Filtrar a pasta…"), window, cx);
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |pane, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value().to_string();
                    if let Some(hover) = pane.breadcrumb.hover.as_mut() {
                        hover.query = query;
                        hover.selected = 0;
                        hover.close_token = 0;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { secondary } => {
                    if *secondary {
                        pane.run_breadcrumb_quick_search(window, cx);
                    } else {
                        pane.activate_breadcrumb_selection(window, cx);
                    }
                }
                InputEvent::Focus => {
                    pane.breadcrumb.close_serial += 1;
                    let token = pane.breadcrumb.close_serial;
                    if let Some(hover) = pane.breadcrumb.hover.as_mut() {
                        hover.close_token = token;
                    }
                    cx.notify();
                }
                InputEvent::Blur => {}
            },
        );

        let cached = match &target {
            HoverTarget::Folder { path } => self.breadcrumb.cache.get(path).cloned(),
            HoverTarget::Choices { .. } | HoverTarget::Drives => None,
        };
        let initial_choices = match &target {
            HoverTarget::Folder { .. } => cached.clone().unwrap_or_default(),
            HoverTarget::Choices { choices } => choices.clone(),
            HoverTarget::Drives => drive_choices_from(self.sidebar.places.as_ref()),
        };
        let loading = matches!(&target, HoverTarget::Folder { .. }) && cached.is_none();
        let is_drives = matches!(target, HoverTarget::Drives);
        self.breadcrumb.hover = Some(HoverDropdown {
            target,
            input,
            query: String::new(),
            selected: 0,
            choices: initial_choices,
            siblings: false,
            loading,
            load_failed: false,
            hovered_anchor: true,
            hovered_panel: false,
            close_token,
            _subscription: subscription,
        });
        if is_drives && self.sidebar.places.is_none() {
            self.ensure_places(cx);
        }
        self.load_breadcrumb_choices(false, cx);
        cx.notify();
    }

    pub(crate) fn set_breadcrumb_hover_scope(
        &mut self,
        siblings: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hover) = self.breadcrumb.hover.as_ref() else {
            return;
        };
        if hover.siblings == siblings {
            return;
        }
        let cached = source_dir_for(&hover.target, siblings)
            .and_then(|source| self.breadcrumb.cache.get(&source).cloned());
        if let Some(hover) = self.breadcrumb.hover.as_mut() {
            hover.siblings = siblings;
            hover.selected = 0;
            hover.close_token = 0;
            hover.load_failed = false;
            if let Some(choices) = cached {
                hover.choices = choices;
                hover.loading = false;
            } else {
                hover.choices.clear();
                hover.loading = true;
            }
        }
        self.load_breadcrumb_choices(siblings, cx);
        if let Some(hover) = self.breadcrumb.hover.as_ref() {
            hover.input.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    fn load_breadcrumb_choices(&mut self, siblings: bool, cx: &mut Context<Self>) {
        let Some(hover) = self.breadcrumb.hover.as_ref() else {
            return;
        };
        let Some(source_dir) = source_dir_for(&hover.target, siblings) else {
            return;
        };
        let generation = self.breadcrumb.generation;
        let read_source = source_dir.clone();
        let read = cx.background_spawn(async move {
            match list_dir_sync(ListParams {
                path: &read_source,
                limit: config::DIR_LISTING_LIMIT,
                cursor: None,
            }) {
                Ok(listing) => Ok(folder_choices(listing.entries)),
                Err(error) => Err(error.to_string()),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |pane, cx| {
                let Ok(choices) = result else {
                    if let Err(error) = &result {
                        tracing::debug!(%error, "breadcrumb folder list failed");
                    }
                    if pane.breadcrumb.generation == generation
                        && let Some(hover) = pane.breadcrumb.hover.as_mut()
                        && source_dir_for(&hover.target, hover.siblings).as_deref()
                            == Some(source_dir.as_str())
                    {
                        hover.loading = false;
                        hover.load_failed = true;
                        hover.choices.clear();
                        cx.notify();
                    }
                    return;
                };
                if pane.breadcrumb.cache.len() >= MAX_CACHE_ENTRIES {
                    pane.breadcrumb.cache.clear();
                }
                pane.breadcrumb
                    .cache
                    .insert(source_dir.clone(), choices.clone());
                if pane.breadcrumb.generation == generation
                    && let Some(hover) = pane.breadcrumb.hover.as_mut()
                    && source_dir_for(&hover.target, hover.siblings).as_deref()
                        == Some(source_dir.as_str())
                {
                    hover.choices = choices;
                    hover.loading = false;
                    hover.load_failed = false;
                    let count = pane.breadcrumb_visible_choices().len();
                    if let Some(hover) = pane.breadcrumb.hover.as_mut() {
                        hover.selected = hover.selected.min(count.saturating_sub(1));
                    }
                    cx.notify();
                }
            })
            .log_err();
        })
        .detach();
    }

    pub(crate) fn breadcrumb_visible_choices(&self) -> Vec<FolderChoice> {
        let Some(hover) = self.breadcrumb.hover.as_ref() else {
            return Vec::new();
        };
        if matches!(hover.target, HoverTarget::Drives) {
            let base = drive_choices_from(self.sidebar.places.as_ref());
            return filter_choices(&base, &hover.query);
        }
        let mut base = hover.choices.clone();
        if hover.siblings
            && let HoverTarget::Folder { path } = &hover.target
        {
            let self_key = normalize_folder_key(path);
            base.retain(|choice| normalize_folder_key(&choice.path) != self_key);
        }
        base.retain(|choice| {
            (self.show_hidden || !super::state::is_hidden(&choice.name))
                && !config::name_is_ignored(&self.ignore_list, &choice.name)
        });
        filter_choices(&base, &hover.query)
    }

    pub(crate) fn set_breadcrumb_anchor_hovered(
        &mut self,
        target: &HoverTarget,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches = self
            .breadcrumb
            .hover
            .as_ref()
            .is_some_and(|hover| &hover.target == target);
        if !matches {
            if hovered {
                self.open_breadcrumb_hover(target.clone(), window, cx);
            }
            return;
        }
        self.breadcrumb.close_serial += 1;
        let token = self.breadcrumb.close_serial;
        if let Some(hover) = self.breadcrumb.hover.as_mut() {
            hover.hovered_anchor = hovered;
            hover.close_token = token;
        }
        if !hovered {
            self.schedule_breadcrumb_hover_close(window, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn set_breadcrumb_panel_hovered(
        &mut self,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.breadcrumb.hover.is_none() {
            return;
        }
        self.breadcrumb.close_serial += 1;
        let token = self.breadcrumb.close_serial;
        if let Some(hover) = self.breadcrumb.hover.as_mut() {
            hover.hovered_panel = hovered;
            hover.close_token = token;
        }
        if !hovered {
            self.schedule_breadcrumb_hover_close(window, cx);
        } else {
            cx.notify();
        }
    }

    fn schedule_breadcrumb_hover_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.breadcrumb.close_serial += 1;
        let token = self.breadcrumb.close_serial;
        let generation = self.breadcrumb.generation;
        if let Some(hover) = self.breadcrumb.hover.as_mut() {
            hover.close_token = token;
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(HOVER_CLOSE_DELAY).await;
            this.update_in(cx, |pane, window, cx| {
                let should_close = pane.breadcrumb.generation == generation
                    && pane.breadcrumb.hover.as_ref().is_some_and(|hover| {
                        hover.close_token == token
                            && !hover.hovered_anchor
                            && !hover.hovered_panel
                            && !hover.input.read(cx).focus_handle(cx).is_focused(window)
                    });
                if should_close {
                    pane.close_breadcrumb_popups(window, cx);
                }
            })
            .log_err();
        })
        .detach();
    }

    pub(crate) fn close_breadcrumb_popups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let restore_focus = self.breadcrumb.switcher_open
            || self
                .breadcrumb
                .hover
                .as_ref()
                .is_some_and(|hover| hover.input.read(cx).focus_handle(cx).is_focused(window));
        if self.clear_breadcrumb_popups() {
            if restore_focus {
                cx.focus_self(window);
            }
            cx.notify();
        }
    }

    pub(crate) fn clear_breadcrumb_popups(&mut self) -> bool {
        let had_open = self.breadcrumb.hover.is_some() || self.breadcrumb.switcher_open;
        self.breadcrumb.hover = None;
        self.breadcrumb.switcher_open = false;
        if had_open {
            self.breadcrumb.generation += 1;
        }
        had_open
    }

    pub(crate) fn toggle_breadcrumb_switcher(
        &mut self,
        levels: Vec<BreadcrumbLevel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.breadcrumb.switcher_open {
            self.close_breadcrumb_popups(window, cx);
            return;
        }
        self.clear_breadcrumb_popups();
        self.recent_menu = false;
        self.open_in_menu = false;
        self.breadcrumb.switcher_selected = levels.len().saturating_sub(1);
        self.breadcrumb.switcher_levels = levels;
        self.breadcrumb.switcher_open = true;
        cx.focus_self(window);
        cx.notify();
    }

    pub(crate) fn toggle_breadcrumb_switcher_current(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.path_edit.is_some() || self.command_palette_open() || self.renaming.is_some() {
            return;
        }
        let levels = build_breadcrumb_model(self, cx).levels;
        if !levels.is_empty() {
            self.toggle_breadcrumb_switcher(levels, window, cx);
        }
    }

    pub(crate) fn move_breadcrumb_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.breadcrumb.switcher_open {
            let count = self.breadcrumb.switcher_levels.len();
            self.breadcrumb.switcher_selected =
                next_index(self.breadcrumb.switcher_selected, delta, count);
            cx.notify();
            return;
        }
        let count = self.breadcrumb_visible_choices().len();
        if let Some(hover) = self.breadcrumb.hover.as_mut() {
            hover.selected = next_index(hover.selected, delta, count);
            cx.notify();
        }
    }

    pub(crate) fn activate_breadcrumb_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.breadcrumb.switcher_open {
            let target = self
                .breadcrumb
                .switcher_levels
                .get(self.breadcrumb.switcher_selected)
                .map(|level| level.target.clone());
            self.clear_breadcrumb_popups();
            if let Some(target) = target {
                cx.focus_self(window);
                self.change_dir(target, window, cx);
            } else {
                cx.notify();
            }
            return;
        }
        let choices = self.breadcrumb_visible_choices();
        let target = self
            .breadcrumb
            .hover
            .as_ref()
            .and_then(|hover| choices.get(hover.selected.min(choices.len().saturating_sub(1))))
            .map(|choice| choice.path.clone());
        if let Some(target) = target {
            self.close_breadcrumb_popups(window, cx);
            self.change_dir(target, window, cx);
        } else {
            // A query with nothing left in this level goes straight to Quick
            // Search below it instead of closing on an empty result.
            self.run_breadcrumb_quick_search(window, cx);
        }
    }

    pub(crate) fn run_breadcrumb_quick_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hover) = self.breadcrumb.hover.as_ref() else {
            return;
        };
        let folder = match &hover.target {
            HoverTarget::Folder { path } => path.clone(),
            HoverTarget::Choices { .. } | HoverTarget::Drives => self.cwd.clone(),
        };
        let seed = quick_search_seed(&folder, &hover.query);
        let _ = self.clear_breadcrumb_popups();
        cx.focus_self(window);
        cx.notify();
        crate::search_window::open_for_folder(seed, cx).log_err();
    }

    /// Returns true when the key belonged to the address bar's open popups.
    pub(crate) fn handle_breadcrumb_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.path_edit.is_some() || self.command_palette_open() || self.renaming.is_some() {
            return false;
        }
        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        let hover_open = self.breadcrumb.hover.is_some();
        let switcher_open = self.breadcrumb.switcher_open;
        if !hover_open && !switcher_open {
            return false;
        }
        if switcher_open
            && !modifiers.alt
            && !modifiers.control
            && !modifiers.platform
            && !modifiers.shift
            && key.len() == 1
            && let Some(digit) = key.bytes().next()
            && (b'1'..=b'9').contains(&digit)
        {
            let index = usize::from(digit - b'1');
            if index < self.breadcrumb.switcher_levels.len() {
                self.breadcrumb.switcher_selected = index;
                self.activate_breadcrumb_selection(window, cx);
            }
            return true;
        }
        match key.as_str() {
            "escape" => {
                self.close_breadcrumb_popups(window, cx);
                true
            }
            "up" => {
                self.move_breadcrumb_selection(-1, cx);
                true
            }
            "down" => {
                self.move_breadcrumb_selection(1, cx);
                true
            }
            "enter" if switcher_open => {
                self.activate_breadcrumb_selection(window, cx);
                true
            }
            "enter" if hover_open => {
                let input_focused =
                    self.breadcrumb.hover.as_ref().is_some_and(|hover| {
                        hover.input.read(cx).focus_handle(cx).is_focused(window)
                    });
                if !input_focused {
                    self.activate_breadcrumb_selection(window, cx);
                }
                !input_focused
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(names: &[&str]) -> Vec<FolderChoice> {
        names
            .iter()
            .map(|name| FolderChoice {
                name: (*name).to_string(),
                path: format!("D:\\{name}"),
            })
            .collect()
    }

    #[test]
    fn filter_matches_chinese_ascii_and_initials() {
        let list = choices(&["文件夹", "工作报告", "Downloads", "3DE4"]);
        assert_eq!(filter_choices(&list, "").len(), 4);
        assert_eq!(filter_choices(&list, "下载").len(), 0);
        assert_eq!(filter_choices(&list, "DOWN")[0].name, "Downloads");
        assert_eq!(filter_choices(&list, "工作")[0].name, "工作报告");
        #[cfg(windows)]
        {
            let matched = filter_choices(&list, "wjj");
            assert_eq!(matched.len(), 1);
            assert_eq!(matched[0].name, "文件夹");
        }
        assert_eq!(filter_choices(&list, "wenjianjia").len(), 1);
    }

    #[test]
    fn quick_search_seed_keeps_scope_and_pinyin_word_apart() {
        assert_eq!(
            quick_search_seed("D:\\Downloads\\", "wjj"),
            "em:\"D:\\Downloads\\\" wjj"
        );
        assert_eq!(
            quick_search_seed("D:\\我的 文件夹", ""),
            "em:\"D:\\我的 文件夹\""
        );
        assert_eq!(quick_search_seed("C:\\", "  报告 "), "em:\"C:\\\" 报告");
    }

    #[test]
    fn selection_wraps_and_handles_empty_lists() {
        assert_eq!(next_index(0, -1, 3), 2);
        assert_eq!(next_index(2, 1, 3), 0);
        assert_eq!(next_index(4, 1, 0), 0);
    }

    #[test]
    fn sibling_source_uses_parent_and_falls_back_on_root() {
        assert_eq!(
            sibling_source_dir("C:\\Users\\ada"),
            Some("C:\\Users".to_string())
        );
        assert_eq!(
            source_dir_for(
                &HoverTarget::Folder {
                    path: "C:\\".into()
                },
                true
            ),
            Some("C:\\".into())
        );
        assert_eq!(sibling_source_dir("C:\\"), None);
    }

    #[test]
    fn this_pc_drive_choices_lists_every_drive_in_places_order() {
        let drive = |name: &str, root: &str| super::super::places::Place {
            name: name.to_string(),
            path: Some(root.to_string()),
            parsing_name: root.to_string(),
            pinned: false,
        };
        let places = super::super::places::Places {
            quick_access: Vec::new(),
            this_pc: None,
            drives: vec![
                drive("本地磁盘 (C:)", "C:\\"),
                drive("本地磁盘 (D:)", "D:\\"),
                drive("资料盘 (E:)", "E:\\"),
            ],
            other: Vec::new(),
            trash: None,
        };
        let choices = drive_choices_from(Some(&places));
        assert_eq!(choices.len(), 3);
        assert_eq!(choices[2].path, "E:\\");
        assert_eq!(filter_choices(&choices, "e:").len(), 1);
        assert_eq!(filter_choices(&choices, "e:")[0].name, "资料盘 (E:)");
        assert!(drive_choices_from(None).is_empty());
    }
}
