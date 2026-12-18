//! The filters of the whole-computer search, as Everything's filters are: a
//! named search that narrows what the search box finds — picked with `@` in
//! the field or in the search window's filter bar, then shown as a coloured
//! button under it — and, with it, how the words typed beside it are matched.
//!
//! The list is `[search] filters` in `search.toml`, kept in a global so that
//! the search window, its dialogs and the settings page all read the same
//! filters. The dialogs that change the list — one filter being written, the
//! list being arranged, one being picked — are a view of their own, drawn over
//! the search window (see [`FilterDialog`]).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, KeyDownEvent, Pixels, Render,
    SharedString, Stateful, Subscription, Window, div, px, rgb, rgba,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Icon, IconName};
use nohrs_core::config::{self, SearchFilter, SearchSort};
use nohrs_core::shortcuts::{self, Chord};
use nohrs_core::telemetry::LogErr;
use nohrs_services::launch::{StartMenuApp, on_shell_thread, start_menu_apps};
use nohrs_ui::theme::theme;

use crate::explorer::everything::{MatchFlags, name_holds};

// ---------------------------------------------------------------------------
// The list

/// The filters as the last configuration read them.
#[derive(Default)]
struct Current(Vec<SearchFilter>);

impl gpui::Global for Current {}

/// The filters the search takes, in the order their file lists them; before
/// any configuration is applied, the ones a new one starts with.
pub(crate) fn all(cx: &App) -> Vec<SearchFilter> {
    cx.try_global::<Current>()
        .map_or_else(SearchFilter::builtins, |current| current.0.clone())
}

/// Makes `filters` the list every search reads from now on.
pub(crate) fn set(filters: Vec<SearchFilter>, cx: &mut App) {
    if cx
        .try_global::<Current>()
        .is_some_and(|current| current.0 == filters)
    {
        return;
    }
    cx.set_global(Current(filters));
    cx.refresh_windows();
}

/// The colours a filter's button can be given, in the order the filter editor
/// lays them out. They are the built-in filters' own, so a filter written
/// beside them can match the colour it is next to.
pub(crate) const COLORS: [&str; 9] = [
    "#ef4444", "#f97316", "#f59e0b", "#22c55e", "#06b6d4", "#3b82f6", "#8b5cf6", "#ec4899",
    "#64748b",
];

/// Where the list is kept, as soon as a configuration has said so (see
/// [`keep_in`]). Until then, as in the tests, the list lives in memory only.
#[derive(Clone)]
struct File(Option<PathBuf>);

impl gpui::Global for File {}

/// Names the file [`save`] keeps the list in.
pub(crate) fn keep_in(path: PathBuf, cx: &mut App) {
    cx.set_global(File(Some(path)));
}

/// Keeps `filters` as the configuration's list: every window reads it at
/// once, and `search.toml` is written for the next start. The file's watcher
/// brings the same list back through [`set`] a moment later.
pub(crate) fn save(filters: Vec<SearchFilter>, cx: &mut App) {
    set(filters.clone(), cx);
    let Some(path) = cx.try_global::<File>().and_then(|file| file.0.clone()) else {
        return;
    };
    let write = cx.background_spawn(async move { write_filters(&path, &filters) });
    cx.spawn(async move |_cx| {
        if let Err(error) = write.await {
            tracing::warn!(%error, "the search filters were not saved");
        }
    })
    .detach();
}

// Written line by line, so the file keeps the comments its reader wrote.
#[allow(clippy::disallowed_methods)]
fn write_filters(path: &Path, filters: &[SearchFilter]) -> std::io::Result<()> {
    config::set_value_sparse(
        path,
        "search",
        "filters",
        &SearchFilter::list_to_toml(filters),
    )
}

// ---------------------------------------------------------------------------
// What the search searches for

/// What the search window searches for: the words in its field, narrowed by
/// the filters switched on beneath it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Applied {
    /// The searches to run: here one, the filters' conditions in front of the
    /// words, with how the words are matched.
    pub(crate) alternatives: Vec<(String, MatchFlags)>,
    /// The column a filter asks the list to be ordered by, and whether from
    /// the largest down; the first filter that asks decides.
    pub(crate) sort: Option<(SearchSort, bool)>,
}

/// The search `words` makes once `active` — the one filter switched on, by
/// name — is added to it. A name that is not in `filters` anymore (a filter
/// renamed or deleted while it was on) narrows nothing.
pub(crate) fn applied(words: &str, active: Option<&str>, filters: &[SearchFilter]) -> Applied {
    let filter = active
        .and_then(|name| named_by(name, filters).first().copied())
        .and_then(|index| filters.get(index));
    let mut text = filter
        .map(|filter| filter.search.trim())
        .unwrap_or_default()
        .to_string();
    let words = words.trim();
    if !words.is_empty() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(words);
    }
    Applied {
        alternatives: vec![(text, filter.map(MatchFlags::of).unwrap_or_default())],
        sort: filter.and_then(|filter| filter.sort.map(|chosen| (chosen, filter.descending))),
    }
}

/// The filters a name or a macro names: the ones with that name, or, failing
/// that, every one whose macro it is. A name is read without regard to case
/// and to the spaces in it.
pub(crate) fn named_by(token: &str, filters: &[SearchFilter]) -> Vec<usize> {
    let by_name: Vec<usize> = filters
        .iter()
        .enumerate()
        .filter(|(_, filter)| compact(&filter.name) == compact(token))
        .map(|(index, _)| index)
        .collect();
    if !by_name.is_empty() {
        return by_name;
    }
    filters
        .iter()
        .enumerate()
        .filter(|(_, filter)| {
            filter
                .macro_name
                .as_deref()
                .is_some_and(|macro_name| compact(macro_name) == compact(token))
        })
        .map(|(index, _)| index)
        .collect()
}

/// `text` lowered and without its spaces.
fn compact(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

// ---------------------------------------------------------------------------
// Programs

/// How many programs are listed among the files of one search.
const APP_RESULTS: usize = 6;
/// How long the Start Menu is read before it is walked again.
const APPS_FRESH_FOR: Duration = Duration::from_secs(10 * 60);
/// How long a search that finds another one reading the Start Menu waits for
/// it before going on without the programs; the search that owns the read
/// keeps it until the Shell answers or the search is cancelled.
const APPS_WAIT: Duration = Duration::from_secs(5);

struct Apps {
    list: Arc<Vec<StartMenuApp>>,
    read: Instant,
}

static APPS: Mutex<Option<Apps>> = Mutex::new(None);
static APPS_READING: AtomicBool = AtomicBool::new(false);

/// Held while the Start Menu is being read. Dropping it — the read finishing,
/// failing, or the search that began it being cancelled — frees the next
/// caller to read again, instead of leaving it waiting for a reading that is
/// no longer coming.
struct Reading;

impl Reading {
    fn acquire() -> Option<Self> {
        APPS_READING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        APPS_READING.store(false, Ordering::SeqCst);
    }
}

/// The Start Menu's programs, for listing them among the results. The Shell
/// is apartment-threaded, so they are read on a thread of their own the first
/// time and again after [`APPS_FRESH_FOR`]; a search that finds a reading
/// under way waits for it.
pub(crate) async fn apps(cx: &mut gpui::AsyncApp) -> Option<Arc<Vec<StartMenuApp>>> {
    let deadline = Instant::now() + APPS_WAIT;
    loop {
        if let Some(list) = fresh_apps() {
            return Some(list);
        }
        if let Some(reading) = Reading::acquire() {
            let read = cx.background_spawn(async { read_apps() }).await;
            let list = Arc::new(read);
            *locked(&APPS) = Some(Apps {
                list: list.clone(),
                read: Instant::now(),
            });
            drop(reading);
            return Some(list);
        }
        if Instant::now() >= deadline {
            // The reading under way is taking too long: go on without
            // programs, or with the list read last time when there is one.
            return locked(&APPS).as_ref().map(|apps| apps.list.clone());
        }
        cx.background_executor()
            .timer(Duration::from_millis(40))
            .await;
    }
}

/// The programs read the last time, while that reading is still worth one.
fn fresh_apps() -> Option<Arc<Vec<StartMenuApp>>> {
    locked(&APPS)
        .as_ref()
        .filter(|apps| apps.read.elapsed() < APPS_FRESH_FOR)
        .map(|apps| apps.list.clone())
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A thread that panicked while holding it is the only way this fails,
    // and then the programs are the least of what went wrong.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The Start Menu, read from a thread that has not seen the Shell before (see
/// [`on_shell_thread`]).
fn read_apps() -> Vec<StartMenuApp> {
    on_shell_thread("search-window-apps", start_menu_apps).unwrap_or_default()
}

/// The programs the typed `words` name, best first, for listing among the
/// files: by their name, or by the pinyin of it.
pub(crate) fn matching_apps(apps: &[StartMenuApp], words: &[String]) -> Vec<StartMenuApp> {
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u8, &StartMenuApp)> = apps
        .iter()
        .filter_map(|app| {
            let name = app.name.to_lowercase();
            words
                .iter()
                .all(|word| name_holds(&name, word))
                .then(|| (fit(&name, words), app))
        })
        .collect();
    found.sort_by(|(left_rank, left), (right_rank, right)| {
        right_rank
            .cmp(left_rank)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    found
        .into_iter()
        .map(|(_, app)| app.clone())
        .take(APP_RESULTS)
        .collect()
}

/// How well a program's lowered `name` fits the typed `words`: 3 they are its
/// whole name, 2 each of them begins a word of it, 1 the rest.
fn fit(name: &str, words: &[String]) -> u8 {
    if words.join(" ") == name {
        return 3;
    }
    let parts: Vec<&str> = name
        .split(|character: char| !character.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    let every_word_begins_one = words
        .iter()
        .all(|word| parts.iter().any(|part| part.starts_with(word.as_str())));
    if every_word_begins_one { 2 } else { 1 }
}

// ---------------------------------------------------------------------------
// Keys

/// Keys the search window uses to move about and to open results, which a
/// filter cannot take.
const TAKEN_KEYS: &[&str] = &[
    "escape",
    "enter",
    "tab",
    "backspace",
    "delete",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "space",
    "insert",
];

/// Why `chord` cannot be the keys of a filter, when it cannot. `editing` is
/// the filter being written, which may keep the keys it already has.
pub(crate) fn key_problem(
    chord: &Chord,
    filters: &[SearchFilter],
    editing: Option<usize>,
) -> Option<&'static str> {
    if chord.is_typing_key() {
        return Some("字母、数字和符号要输入搜索框，需加上 Ctrl、Alt 或 Shift");
    }
    if TAKEN_KEYS.contains(&chord.key.as_str()) {
        return Some("搜索窗口用这个键操作列表和结果");
    }
    let single = chord.key.chars().count() == 1
        && chord
            .key
            .chars()
            .all(|character| character.is_ascii_alphanumeric());
    if chord.alt && !chord.ctrl && !chord.shift && single {
        return Some("Alt 加一个字母或数字用来按位置打开结果");
    }
    if filters
        .iter()
        .enumerate()
        .filter(|(index, _)| Some(*index) != editing)
        .any(|(_, filter)| same_key(&filter.key, chord))
    {
        return Some("另一个筛选器已经在用这组键");
    }
    None
}

fn same_key(text: &str, chord: &Chord) -> bool {
    Chord::parse(text).is_some_and(|other| other == *chord)
}

/// The filter whose keys are `chord`, if one has them.
pub(crate) fn filter_on_key(chord: &Chord, filters: &[SearchFilter]) -> Option<usize> {
    filters
        .iter()
        .position(|filter| !filter.key.trim().is_empty() && same_key(&filter.key, chord))
}

/// The filter the editor's fields hold, or why it cannot be saved. `others`
/// is the list it joins, without the filter being rewritten.
fn checked(
    written: &SearchFilter,
    name: &str,
    search: &str,
    macro_name: &str,
    others: &[SearchFilter],
) -> Result<SearchFilter, String> {
    let filter = SearchFilter {
        name: name.trim().to_string(),
        search: search.trim().to_string(),
        macro_name: (!macro_name.trim().is_empty()).then(|| macro_name.trim().to_string()),
        color: written
            .color
            .as_deref()
            .map(str::trim)
            .filter(|color| !color.is_empty())
            .map(str::to_string),
        ..written.clone()
    };
    if filter.name.is_empty() {
        return Err("筛选器需要一个名字".into());
    }
    if filter
        .color
        .as_deref()
        .is_some_and(|color| !SearchFilter::is_color(color))
    {
        return Err("颜色要写成 #rrggbb".into());
    }
    if others
        .iter()
        .any(|other| compact(&other.name) == compact(&filter.name))
    {
        return Err("已有同名的筛选器".into());
    }
    if let Some(problem) =
        Chord::parse(&filter.key).and_then(|chord| key_problem(&chord, others, None))
    {
        return Err(problem.into());
    }
    Ok(filter)
}

// ---------------------------------------------------------------------------
// The dialogs

/// What a filter dialog hands the window it was opened from when it closes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The list of filters changed: the window reads it again.
    ListChanged,
    /// A filter is to be switched on, named as its token is typed.
    Picked(String),
}

/// Called with what came of the dialog: `None` when nothing was changed.
type Done = Box<dyn FnOnce(Option<Outcome>, &mut Window, &mut App)>;

/// A dialog over the search window about its filters: one being written
/// ([`FilterDialog::editor`]), the list being arranged
/// ([`FilterDialog::organizer`]) or one to pick ([`FilterDialog::picker`]).
/// Exactly one of them is open.
pub(crate) struct FilterDialog {
    editor: Option<Box<Editor>>,
    organizer: Option<Box<Organizer>>,
    picker: Option<Box<Picker>>,
    /// Run when the dialog closes.
    done: Option<Done>,
}

/// One filter being written: a new one (`index` is `None`) or the one at
/// `index` of the list it was opened from.
struct Editor {
    index: Option<usize>,
    /// What the check boxes and the key field hold; the name, the search and
    /// the macro are in the fields.
    filter: SearchFilter,
    name: Entity<InputState>,
    search: Entity<InputState>,
    macro_name: Entity<InputState>,
    /// The next key press becomes the filter's keys.
    recording: bool,
    /// Why the filter cannot be saved, for as long as it cannot.
    error: Option<String>,
    /// The list this one was opened from, gone back to once it is done.
    back: Option<Box<Organizer>>,
    _subscriptions: Vec<Subscription>,
}

/// The list as it is being changed; OK keeps it.
struct Organizer {
    draft: Vec<SearchFilter>,
    selected: usize,
    /// What the last import or export came to, and whether it went wrong.
    note: Option<(String, bool)>,
}

/// The list to pick one filter from, narrowed by what is typed into it.
struct Picker {
    input: Entity<InputState>,
    /// The filters as they were when the list opened.
    filters: Vec<SearchFilter>,
    /// The row of the narrowed list that is selected.
    selected: usize,
    _subscription: Subscription,
}

/// A text field holding `value`.
fn text_field(
    value: &str,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<FilterDialog>,
) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(window, cx));
    input.update(cx, |state, cx| {
        state.set_placeholder(placeholder, window, cx);
        state.set_value(value.to_string(), window, cx);
    });
    input
}

/// The filter at `index` of `list`, or an empty one for a filter that is new.
fn filter_at(list: &[SearchFilter], index: Option<usize>) -> SearchFilter {
    index
        .and_then(|index| list.get(index))
        .cloned()
        .unwrap_or_default()
}

impl Editor {
    fn new(
        index: Option<usize>,
        prefill: Option<&str>,
        back: Option<Box<Organizer>>,
        list: &[SearchFilter],
        window: &mut Window,
        cx: &mut Context<FilterDialog>,
    ) -> Self {
        let current = filter_at(list, index);
        let filter = current.clone();
        let name = text_field(&current.name, "名字，如 视频", window, cx);
        let search = text_field(
            prefill.unwrap_or(&current.search),
            "搜索条件，如 ext:mp4;mov、folder: 或 D:\\Downloads",
            window,
            cx,
        );
        let macro_name = text_field(
            current.macro_name.as_deref().unwrap_or_default(),
            "别名，如 video（可选，“查找筛选器”里也能用）",
            window,
            cx,
        );
        // The name is where a filter starts.
        name.update(cx, |state, cx| state.focus(window, cx));
        // Enter in any of the three fields is OK.
        let subscriptions = [&name, &search, &macro_name]
            .into_iter()
            .map(|field| {
                cx.subscribe_in(
                    field,
                    window,
                    |dialog, _field, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::PressEnter { .. }) {
                            dialog.save_filter(window, cx);
                        }
                    },
                )
            })
            .collect();
        Self {
            index,
            filter,
            name,
            search,
            macro_name,
            recording: false,
            error: None,
            back,
            _subscriptions: subscriptions,
        }
    }

    /// The list the filter joins, without the filter itself.
    fn others(&self, cx: &App) -> Vec<SearchFilter> {
        self.list(cx)
            .into_iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != self.index)
            .map(|(_, filter)| filter)
            .collect()
    }

    /// The list the filter joins: the one behind it, or the configuration's.
    fn list(&self, cx: &App) -> Vec<SearchFilter> {
        self.back
            .as_ref()
            .map_or_else(|| all(cx), |organizer| organizer.draft.clone())
    }

    /// Makes `chord` the filter's keys, or says why it cannot be one.
    fn take_key(&mut self, chord: Chord, cx: &App) {
        match key_problem(&chord, &self.others(cx), None) {
            None => {
                self.filter.key = chord.to_config();
                self.error = None;
            }
            Some(problem) => self.error = Some(problem.to_string()),
        }
    }
}

impl FilterDialog {
    /// A dialog to write one filter: the one at `index` of `filters`, or a new
    /// one, which starts from `prefill` (the search the field holds).
    pub(crate) fn editor(
        filters: &[SearchFilter],
        index: Option<usize>,
        prefill: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = Editor::new(index, prefill.as_deref(), None, filters, window, cx);
        Self {
            editor: Some(Box::new(editor)),
            organizer: None,
            picker: None,
            done: None,
        }
    }

    /// A dialog to arrange the whole list.
    pub(crate) fn organizer(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            editor: None,
            organizer: Some(Box::new(Organizer {
                draft: all(cx),
                selected: 0,
                note: None,
            })),
            picker: None,
            done: None,
        }
    }

    /// A dialog to pick one filter from the list.
    pub(crate) fn picker(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = text_field("", "输入名字或别名", window, cx);
        input.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |dialog, _input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Some(picker) = dialog.picker.as_mut() {
                        picker.selected = 0;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => dialog.pick_row(window, cx),
                _ => {}
            },
        );
        Self {
            editor: None,
            organizer: None,
            picker: Some(Box::new(Picker {
                input,
                filters: all(cx),
                selected: 0,
                _subscription: subscription,
            })),
            done: None,
        }
    }

    /// Runs `done` when the dialog closes.
    pub(crate) fn when_done(mut self, done: Done) -> Self {
        self.done = Some(done);
        self
    }

    fn close(&mut self, outcome: Option<Outcome>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(done) = self.done.take() {
            done(outcome, window, cx);
        }
    }

    /// Closes what is open. An editor goes back to the list it was opened
    /// from; anything else ends the dialog with nothing changed.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.take() {
            self.organizer = editor.back;
            cx.notify();
            return;
        }
        self.close(None, window, cx);
    }

    /// Keeps the filter the fields hold: in the list behind it, or in the
    /// configuration when there is none.
    fn save_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let mut list = editor.list(cx);
        let others = editor.others(cx);
        let (name, search, macro_name) = (
            editor.name.read(cx).value(),
            editor.search.read(cx).value(),
            editor.macro_name.read(cx).value(),
        );
        match checked(&editor.filter, &name, &search, &macro_name, &others) {
            Ok(filter) => {
                match editor.index {
                    Some(index) if index < list.len() => list[index] = filter,
                    _ => list.push(filter),
                }
                if let Some(mut organizer) = editor.back.take() {
                    organizer.draft = list;
                    self.editor = None;
                    self.organizer = Some(organizer);
                } else {
                    save(list, cx);
                    self.close(Some(Outcome::ListChanged), window, cx);
                }
            }
            Err(problem) => {
                if editor.error.as_deref() != Some(problem.as_str()) {
                    editor.error = Some(problem);
                }
            }
        }
        cx.notify();
    }

    /// Opens the editor on the filter at `index` of the list, or on a new one.
    fn edit(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let list = self
            .organizer
            .as_ref()
            .map_or_else(|| all(cx), |organizer| organizer.draft.clone());
        let editor = Editor::new(index, None, self.organizer.take(), &list, window, cx);
        self.editor = Some(Box::new(editor));
        cx.notify();
    }

    fn organizer_ok(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(organizer) = self.organizer.take() {
            save(organizer.draft, cx);
            self.close(Some(Outcome::ListChanged), window, cx);
        }
    }

    /// Moves the selected filter one place up (`up`) or down.
    fn move_filter(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(organizer) = self.organizer.as_mut() else {
            return;
        };
        let selected = organizer.selected;
        let to = if up {
            selected.checked_sub(1)
        } else {
            (selected + 1 < organizer.draft.len()).then_some(selected + 1)
        };
        let Some(to) = to else {
            return;
        };
        if selected < organizer.draft.len() {
            organizer.draft.swap(selected, to);
            organizer.selected = to;
            cx.notify();
        }
    }

    fn delete_filter(&mut self, cx: &mut Context<Self>) {
        let Some(organizer) = self.organizer.as_mut() else {
            return;
        };
        if organizer.selected >= organizer.draft.len() {
            return;
        }
        organizer.draft.remove(organizer.selected);
        organizer.selected = organizer
            .selected
            .min(organizer.draft.len().saturating_sub(1));
        cx.notify();
    }

    fn reset_filters(&mut self, cx: &mut Context<Self>) {
        if let Some(organizer) = self.organizer.as_mut() {
            organizer.draft = SearchFilter::builtins();
            organizer.selected = 0;
            cx.notify();
        }
    }

    /// Asks for a file and puts the filters it holds into the list.
    fn import_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = crate::quick_launch::path_prompt_for(
            cx,
            crate::quick_launch::PathWant::Files,
            false,
            "导入筛选器",
        );
        let receiver = cx.prompt_for_paths(prompt);
        cx.spawn_in(window, async move |dialog, cx| {
            let Ok(Ok(Some(picked))) = receiver.await else {
                return;
            };
            let Some(path) = picked.first().cloned() else {
                return;
            };
            let read = cx.background_spawn(async move {
                read_text(&path).and_then(|text| SearchFilter::import_toml(&text))
            });
            let imported = read.await;
            dialog
                .update_in(cx, |dialog, _window, cx| dialog.imported(imported, cx))
                .log_err();
        })
        .detach();
    }

    /// Puts what a file held into the list: a filter takes the place of the
    /// one with its name, and the rest follow the ones already there.
    fn imported(&mut self, imported: Result<Vec<SearchFilter>, String>, cx: &mut Context<Self>) {
        let (note, failed) = match imported {
            Ok(filters) => {
                let (mut added, mut replaced) = (0, 0);
                if let Some(organizer) = self.organizer.as_mut() {
                    for filter in filters {
                        if let Some(existing) = organizer
                            .draft
                            .iter_mut()
                            .find(|existing| compact(&existing.name) == compact(&filter.name))
                        {
                            *existing = filter;
                            replaced += 1;
                        } else {
                            organizer.draft.push(filter);
                            added += 1;
                        }
                    }
                    organizer.selected = 0;
                }
                (
                    format!("已导入：新增 {added} 个，替换 {replaced} 个"),
                    false,
                )
            }
            Err(error) => (error, true),
        };
        self.note(note, failed, cx);
    }

    /// Writes the list to a file of the user's choosing, to bring it back
    /// later or on another computer.
    fn export_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(filters) = self
            .organizer
            .as_ref()
            .map(|organizer| organizer.draft.clone())
        else {
            return;
        };
        let directory = config::paths::config_file()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let receiver = cx.prompt_for_new_path(&directory, Some("search-filters.toml"));
        cx.spawn_in(window, async move |dialog, cx| {
            let Ok(Ok(Some(path))) = receiver.await else {
                return;
            };
            let written = cx.background_spawn(async move {
                SearchFilter::export_toml(&filters)
                    .map_err(|error| error.to_string())
                    .and_then(|text| {
                        nohrs_services::fs::write_atomically(&path, &text)
                            .map_err(|error| error.to_string())
                    })
            });
            let outcome = written.await.map(|_| "筛选器已导出".to_string());
            dialog
                .update_in(cx, |dialog, _window, cx| dialog.noted(outcome, cx))
                .log_err();
        })
        .detach();
    }

    fn noted(&mut self, outcome: Result<String, String>, cx: &mut Context<Self>) {
        let (note, failed) = match outcome {
            Ok(note) => (note, false),
            Err(error) => (error, true),
        };
        self.note(note, failed, cx);
    }

    /// Puts a line about the last import or export under the list.
    fn note(&mut self, text: String, failed: bool, cx: &mut Context<Self>) {
        if let Some(organizer) = self.organizer.as_mut() {
            organizer.note = Some((text, failed));
            cx.notify();
        }
    }

    /// The rows of the picker's list that match what was typed.
    fn pick_rows(&self, cx: &App) -> Vec<usize> {
        self.picker
            .as_ref()
            .map_or_else(Vec::new, |picker| picker.rows(cx))
    }

    /// Moves the picker's selection one row down (`down`) or up, staying
    /// inside the list.
    fn move_pick(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = self.pick_rows(cx).len();
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        picker.selected = if down {
            picker
                .selected
                .saturating_add(1)
                .min(rows.saturating_sub(1))
        } else {
            picker.selected.saturating_sub(1)
        };
        cx.notify();
    }

    /// Picks the selected row: the window switches that filter on.
    fn pick_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.picker.as_ref().map_or(0, |picker| picker.selected);
        if let Some(index) = self.pick_rows(cx).get(selected).copied() {
            self.pick_index(index, window, cx);
        }
    }

    /// Switches on the filter at `index` of the picker's list.
    fn pick_index(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .picker
            .as_ref()
            .and_then(|picker| picker.filters.get(index))
            .map(|filter| filter.name.clone());
        if let Some(name) = name {
            self.close(Some(Outcome::Picked(name)), window, cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        let plain = !(modifiers.control || modifiers.alt || modifiers.platform || modifiers.shift);
        if let Some(editor) = self.editor.as_mut() {
            if editor.recording {
                // A modifier on its own is the start of the keys, not the keys.
                if shortcuts::MODIFIER_KEYS.contains(&key.as_str()) {
                    cx.stop_propagation();
                    return;
                }
                editor.recording = false;
                if key != "escape" || !plain {
                    editor.take_key(
                        Chord {
                            ctrl: modifiers.control || modifiers.platform,
                            alt: modifiers.alt,
                            shift: modifiers.shift,
                            key,
                        },
                        cx,
                    );
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if key == "escape" {
                cx.stop_propagation();
                self.cancel(window, cx);
            }
            return;
        }
        if self.organizer.is_some() {
            if key == "escape" {
                cx.stop_propagation();
                self.cancel(window, cx);
                return;
            }
            if !plain {
                return;
            }
            let selected = self
                .organizer
                .as_ref()
                .map_or(0, |organizer| organizer.selected);
            match key.as_str() {
                "up" => self.move_filter(true, cx),
                "down" => self.move_filter(false, cx),
                "enter" => self.edit(Some(selected), window, cx),
                "delete" => self.delete_filter(cx),
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.picker.is_some() {
            if key == "escape" {
                cx.stop_propagation();
                self.close(None, window, cx);
                return;
            }
            if !plain {
                return;
            }
            match key.as_str() {
                "up" => self.move_pick(false, cx),
                "down" => self.move_pick(true, cx),
                "enter" => self.pick_row(window, cx),
                _ => return,
            }
            cx.stop_propagation();
        }
    }
}

// A file the user chose on purpose: read where it can fail without stopping
// the window.
#[allow(clippy::disallowed_methods)]
fn read_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}：{error}", path.display()))
}

impl Render for FilterDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = if let Some(editor) = self.editor.as_deref() {
            Self::editor_panel(editor, cx)
        } else if let Some(organizer) = self.organizer.as_deref() {
            Self::organizer_panel(organizer, cx)
        } else if let Some(picker) = self.picker.as_deref() {
            Self::picker_panel(picker, cx)
        } else {
            // Closed, before the window that hosted it dropped it.
            div().id("filter-dialog-closed")
        };
        div()
            .id("filter-dialog")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .p(px(12.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000066))
            .capture_key_down(cx.listener(Self::on_key_down))
            .child(panel)
    }
}

impl FilterDialog {
    /// One filter being written: its name, how it has the typed words matched,
    /// what it searches with, and its keys.
    fn editor_panel(editor: &Editor, cx: &mut Context<Self>) -> Stateful<Div> {
        let written = &editor.filter;
        let sort = written.sort;
        let keys = Chord::parse(&written.key)
            .map(|chord| chord.display())
            .unwrap_or_default();
        let editing = editor.index.is_some();
        frame(
            if editing {
                "编辑筛选器"
            } else {
                "新建筛选器"
            },
            px(620.0),
            cx,
        )
        .child(line("名称", field(&editor.name)))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(20.0))
                .gap_y(px(2.0))
                .children(Way::ALL.into_iter().map(|way| {
                    check_box(way.label(), way.of(written), cx, move |dialog| {
                        if let Some(editor) = dialog.editor.as_mut() {
                            let on = !way.of(&editor.filter);
                            way.set(&mut editor.filter, on);
                        }
                    })
                })),
        )
        .child(line("搜索", field(&editor.search)))
        .child(line("颜色", color_choices(written, cx)))
        .child(line(
            "排序",
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(SORTS.into_iter().map(|(label, chosen)| {
                    chip(label, sort == chosen, cx, move |dialog| {
                        if let Some(editor) = dialog.editor.as_mut() {
                            editor.filter.sort = chosen;
                        }
                    })
                }))
                .when(sort.is_some(), |this| {
                    this.child(check_box("从大到小", written.descending, cx, |dialog| {
                        if let Some(editor) = dialog.editor.as_mut() {
                            editor.filter.descending = !editor.filter.descending;
                        }
                    }))
                }),
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(16.0))
                .child(div().flex_1().child(line("宏", field(&editor.macro_name))))
                .child(
                    div()
                        .flex_1()
                        .child(line("快捷键", key_control(editor, keys, cx))),
                ),
        )
        .when_some(editor.error.clone(), |this, error| {
            this.child(
                div()
                    .text_xs()
                    .text_color(rgb(theme::danger()))
                    .child(error),
            )
        })
        .child(confirmation(cx, |dialog, window, cx| {
            dialog.save_filter(window, cx)
        }))
    }

    /// The whole list being arranged.
    fn organizer_panel(organizer: &Organizer, cx: &mut Context<Self>) -> Stateful<Div> {
        let selected = organizer.selected;
        let count = organizer.draft.len();
        let chosen = selected < count;
        let note = organizer.note.clone();
        frame("整理筛选器", px(880.0), cx)
            .child(list_heading())
            .child(
                div()
                    .id("filter-list")
                    .max_h(px(340.0))
                    .min_h(px(64.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .children(
                        organizer
                            .draft
                            .iter()
                            .enumerate()
                            .map(|(index, filter)| list_row(filter, index, index == selected, cx)),
                    )
                    .when(count == 0, |this| this.child(empty_list("列表是空的"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(action(
                        "filter-new",
                        "新建…",
                        true,
                        Button::Plain,
                        cx,
                        |dialog, window, cx| dialog.edit(None, window, cx),
                    ))
                    .child(action(
                        "filter-edit",
                        "编辑…",
                        chosen,
                        Button::Plain,
                        cx,
                        move |dialog, window, cx| dialog.edit(Some(selected), window, cx),
                    ))
                    .child(action(
                        "filter-up",
                        "上移",
                        chosen && selected > 0,
                        Button::Plain,
                        cx,
                        |dialog, _, cx| dialog.move_filter(true, cx),
                    ))
                    .child(action(
                        "filter-down",
                        "下移",
                        selected + 1 < count,
                        Button::Plain,
                        cx,
                        |dialog, _, cx| dialog.move_filter(false, cx),
                    ))
                    .child(action(
                        "filter-delete",
                        "删除",
                        chosen,
                        Button::Danger,
                        cx,
                        |dialog, _, cx| dialog.delete_filter(cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_xs()
                            .text_color(rgb(match &note {
                                // A line about how an import or an export came out.
                                Some((_, failed)) if *failed => theme::danger(),
                                Some(_) => theme::fg_secondary(),
                                None => theme::muted(),
                            }))
                            .child(note.map_or_else(
                                || "上移、下移改变筛选器栏里的顺序".to_string(),
                                |(text, _)| text,
                            )),
                    )
                    .child(action(
                        "filter-import",
                        "导入…",
                        true,
                        Button::Plain,
                        cx,
                        |dialog, window, cx| dialog.import_filters(window, cx),
                    ))
                    .child(action(
                        "filter-export",
                        "导出…",
                        true,
                        Button::Plain,
                        cx,
                        |dialog, window, cx| dialog.export_filters(window, cx),
                    ))
                    .child(action(
                        "filter-reset",
                        "重置",
                        true,
                        Button::Plain,
                        cx,
                        |dialog, _, cx| dialog.reset_filters(cx),
                    )),
            )
            .child(confirmation(cx, |dialog, window, cx| {
                dialog.organizer_ok(window, cx)
            }))
    }

    /// The list to pick one filter from, narrowed by what is typed.
    fn picker_panel(picker: &Picker, cx: &mut Context<Self>) -> Stateful<Div> {
        let selected = picker.selected;
        let rows: Vec<Stateful<Div>> = picker
            .rows(cx)
            .into_iter()
            .enumerate()
            .filter_map(|(position, index)| {
                let filter = picker.filters.get(index)?;
                Some(pick_row(filter, index, position == selected, cx))
            })
            .collect();
        let empty = rows.is_empty();
        frame("查找筛选器", px(520.0), cx)
            .child(field(&picker.input))
            .child(
                div()
                    .id("filter-pick-list")
                    .max_h(px(340.0))
                    .min_h(px(40.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .children(rows)
                    .when(empty, |this| this.child(empty_list("没有匹配的筛选器"))),
            )
            .child(hint("↑ ↓ 选择 · Enter 切换 · Esc 取消"))
    }
}

impl Picker {
    /// The filters of the list whose name or macro holds what was typed.
    fn rows(&self, cx: &App) -> Vec<usize> {
        let typed = self.input.read(cx).value().to_lowercase();
        self.filters
            .iter()
            .enumerate()
            .filter(|(_, filter)| {
                typed.is_empty()
                    || filter.name.to_lowercase().contains(typed.as_str())
                    || filter.macro_name.as_deref().is_some_and(|macro_name| {
                        macro_name.to_lowercase().contains(typed.as_str())
                    })
            })
            .map(|(index, _)| index)
            .collect()
    }
}

/// What a filter can ask the list to be ordered by; `None` leaves the sort as
/// it is.
const SORTS: [(&str, Option<SearchSort>); 5] = [
    ("默认", None),
    ("名称", Some(SearchSort::Name)),
    ("路径", Some(SearchSort::Path)),
    ("大小", Some(SearchSort::Size)),
    ("修改时间", Some(SearchSort::Modified)),
];

/// One way a filter has the typed words matched, as the editor's check boxes
/// list them.
#[derive(Clone, Copy)]
enum Way {
    Case,
    WholeWords,
    Path,
    Prefix,
    Suffix,
    Punctuation,
    Whitespace,
    Regex,
}

impl Way {
    const ALL: [Way; 8] = [
        Way::Case,
        Way::WholeWords,
        Way::Path,
        Way::Prefix,
        Way::Suffix,
        Way::Punctuation,
        Way::Whitespace,
        Way::Regex,
    ];

    fn label(self) -> &'static str {
        match self {
            Way::Case => "区分大小写",
            Way::WholeWords => "全词匹配",
            Way::Path => "匹配路径",
            Way::Prefix => "匹配前缀",
            Way::Suffix => "匹配后缀",
            Way::Punctuation => "忽略标点",
            Way::Whitespace => "忽略空格",
            Way::Regex => "正则表达式",
        }
    }

    fn of(self, filter: &SearchFilter) -> bool {
        match self {
            Way::Case => filter.match_case,
            Way::WholeWords => filter.match_whole_words,
            Way::Path => filter.match_path,
            Way::Prefix => filter.match_prefix,
            Way::Suffix => filter.match_suffix,
            Way::Punctuation => filter.ignore_punctuation,
            Way::Whitespace => filter.ignore_whitespace,
            Way::Regex => filter.regex,
        }
    }

    fn set(self, filter: &mut SearchFilter, on: bool) {
        match self {
            Way::Case => filter.match_case = on,
            Way::WholeWords => filter.match_whole_words = on,
            Way::Path => filter.match_path = on,
            Way::Prefix => filter.match_prefix = on,
            Way::Suffix => filter.match_suffix = on,
            Way::Punctuation => filter.ignore_punctuation = on,
            Way::Whitespace => filter.ignore_whitespace = on,
            Way::Regex => filter.regex = on,
        }
    }
}

/// How a dialog's button is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Plain,
    Primary,
    Danger,
}

/// The card a dialog is drawn in, over the search window: its title, a way to
/// close it, and what follows under them.
fn frame(title: &str, width: Pixels, cx: &mut Context<FilterDialog>) -> Stateful<Div> {
    div()
        .id("filter-dialog-frame")
        .w(width)
        .max_w_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(16.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(rgb(theme::border()))
        .bg(rgb(theme::bg()))
        .text_color(rgb(theme::fg()))
        .text_sm()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .id("filter-dialog-close")
                        .size(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(theme::bg_hover())))
                        .on_click(cx.listener(|dialog, _, window, cx| dialog.cancel(window, cx)))
                        .child(Icon::new(IconName::Close).size_4()),
                ),
        )
}

/// A labelled line of a dialog, its control beside the label.
fn line(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .w(px(56.0))
                .flex_shrink_0()
                .text_color(rgb(theme::fg_secondary()))
                .child(label),
        )
        .child(control)
}

/// A text field, in the frame the search window draws its own search field in.
fn field(state: &Entity<InputState>) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .h(px(32.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .bg(rgb(theme::footer_bg()))
        .border_1()
        .border_color(rgb(theme::border()))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(Input::new(state).appearance(false)),
        )
}

/// A check box, drawn as everything in the search window is.
fn check_box(
    label: &'static str,
    on: bool,
    cx: &mut Context<FilterDialog>,
    flip: impl Fn(&mut FilterDialog) + 'static,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(SharedString::from(label)))
        .h(px(26.0))
        .flex()
        .items_center()
        .gap(px(7.0))
        .cursor_pointer()
        .on_click(cx.listener(move |dialog, _, _, cx| {
            flip(dialog);
            cx.notify();
        }))
        .child(
            div()
                .size(px(15.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(rgb(if on {
                    theme::accent()
                } else {
                    theme::border_hover()
                }))
                .bg(rgb(if on { theme::accent() } else { theme::bg() }))
                .when(on, |this| {
                    this.child(
                        Icon::new(IconName::Check)
                            .size_3()
                            .text_color(rgb(theme::bg())),
                    )
                }),
        )
        .child(label)
}

/// One of a few choices drawn as a pill.
fn chip(
    label: &'static str,
    selected: bool,
    cx: &mut Context<FilterDialog>,
    choose: impl Fn(&mut FilterDialog) + 'static,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "filter-sort-{label}"
        ))))
        .h(px(26.0))
        .px(px(11.0))
        .flex()
        .items_center()
        .rounded(px(13.0))
        .cursor_pointer()
        .text_xs()
        .bg(rgb(if selected {
            theme::accent_subtle()
        } else {
            theme::bg()
        }))
        .text_color(rgb(if selected {
            theme::accent()
        } else {
            theme::fg_secondary()
        }))
        .when(!selected, |this| {
            this.border_1()
                .border_color(rgb(theme::border()))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
        })
        .on_click(cx.listener(move |dialog, _, _, cx| {
            choose(dialog);
            cx.notify();
        }))
        .child(label)
}

/// The colours a filter's button can be given, the accent for "no colour of
/// its own" first.
fn color_choices(written: &SearchFilter, cx: &mut Context<FilterDialog>) -> Div {
    let chosen = written.color_hex();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(color_swatch(None, chosen.is_none(), cx, |dialog| {
            if let Some(editor) = dialog.editor.as_mut() {
                editor.filter.color = None;
            }
        }))
        .children(COLORS.into_iter().map(|color| {
            let selected = chosen == Some(color);
            color_swatch(Some(color), selected, cx, move |dialog| {
                if let Some(editor) = dialog.editor.as_mut() {
                    editor.filter.color = Some(color.to_string());
                }
            })
        }))
}

/// One colour of [`color_choices`]: `None` is the accent, drawn hollow.
fn color_swatch(
    color: Option<&'static str>,
    selected: bool,
    cx: &mut Context<FilterDialog>,
    choose: impl Fn(&mut FilterDialog) + 'static,
) -> Stateful<Div> {
    let fill = color
        .and_then(theme::parse_color)
        .map_or_else(theme::accent, theme::type_color);
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "filter-color-{}",
            color.unwrap_or("accent")
        ))))
        .size(px(20.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(10.0))
        .cursor_pointer()
        .bg(rgb(fill))
        .when(selected, |this| {
            this.border_2().border_color(rgb(theme::fg()))
        })
        .when(color.is_none(), |this| {
            this.child(div().size(px(7.0)).rounded(px(3.5)).bg(rgb(theme::bg())))
        })
        .on_click(cx.listener(move |dialog, _, _, cx| {
            choose(dialog);
            cx.notify();
        }))
}

/// A dialog's button. One that cannot run is drawn greyed, and does nothing.
fn action(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    kind: Button,
    cx: &mut Context<FilterDialog>,
    run: impl Fn(&mut FilterDialog, &mut Window, &mut Context<FilterDialog>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .text_sm()
        .whitespace_nowrap()
        .bg(rgb(match (kind, enabled) {
            (Button::Primary, true) => theme::accent(),
            (Button::Danger, true) => theme::danger(),
            _ => theme::bg(),
        }))
        .text_color(rgb(match (kind, enabled) {
            (Button::Primary, true) => theme::accent_fg(),
            (_, true) => theme::fg(),
            (_, false) => theme::muted(),
        }))
        .when(kind == Button::Plain, |this| {
            this.border_1().border_color(rgb(theme::border()))
        })
        .when(enabled && kind == Button::Plain, |this| {
            this.hover(|style| style.bg(rgb(theme::bg_hover())))
        })
        .on_click(cx.listener(move |dialog, _, window, cx| {
            if enabled {
                run(dialog, window, cx);
            }
        }))
        .child(label)
}

/// The OK and Cancel of a dialog; `keep` is what OK does.
fn confirmation(
    cx: &mut Context<FilterDialog>,
    keep: impl Fn(&mut FilterDialog, &mut Window, &mut Context<FilterDialog>) + 'static,
) -> Div {
    div()
        .flex()
        .justify_end()
        .gap_2()
        .child(action(
            "filter-cancel",
            "取消",
            true,
            Button::Plain,
            cx,
            |dialog, window, cx| dialog.cancel(window, cx),
        ))
        .child(action("filter-ok", "确定", true, Button::Primary, cx, keep))
}

/// Where a filter's keys are shown, recorded and cleared.
fn key_control(editor: &Editor, keys: String, cx: &mut Context<FilterDialog>) -> Div {
    let recording = editor.recording;
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .id("filter-key")
                .h(px(30.0))
                .min_w(px(190.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if recording {
                    theme::accent()
                } else {
                    theme::border()
                }))
                .text_color(rgb(if keys.is_empty() && !recording {
                    theme::muted()
                } else {
                    theme::fg()
                }))
                .on_click(cx.listener(|dialog, _, _, cx| {
                    if let Some(editor) = dialog.editor.as_mut() {
                        editor.recording = !editor.recording;
                    }
                    cx.notify();
                }))
                .child(if recording {
                    "按下组合键…".to_string()
                } else if keys.is_empty() {
                    "未设置，点击录制".to_string()
                } else {
                    keys.clone()
                }),
        )
        .when(!keys.is_empty(), |this| {
            this.child(
                div()
                    .id("filter-key-clear")
                    .size(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(|dialog, _, _, cx| {
                        if let Some(editor) = dialog.editor.as_mut() {
                            editor.filter.key = String::new();
                        }
                        cx.notify();
                    }))
                    .child(
                        Icon::new(IconName::Close)
                            .size_3()
                            .text_color(rgb(theme::muted())),
                    ),
            )
        })
}

/// The column headings of the list being arranged, over the widths its rows use.
fn list_heading() -> Div {
    div()
        .h(px(26.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .px(px(8.0))
        .text_xs()
        .text_color(rgb(theme::muted()))
        .child(cell("名称".to_string(), px(180.0)))
        .child(cell("搜索".to_string(), px(340.0)))
        .child(cell("宏".to_string(), px(110.0)))
        .child("键")
}

/// One filter of the list being arranged: one click selects it, a double
/// click opens it for writing.
fn list_row(
    filter: &SearchFilter,
    index: usize,
    selected: bool,
    cx: &mut Context<FilterDialog>,
) -> Stateful<Div> {
    let keys = Chord::parse(&filter.key)
        .map(|chord| chord.display())
        .unwrap_or_default();
    div()
        .id(("filter-list-row", index))
        .h(px(30.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .px(px(8.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .when(selected, |this| this.bg(rgb(theme::bg_hover())))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .on_click(cx.listener(move |dialog, event: &ClickEvent, window, cx| {
            if let Some(organizer) = dialog.organizer.as_mut() {
                organizer.selected = index;
            }
            if event.click_count() >= 2 {
                dialog.edit(Some(index), window, cx);
            } else {
                cx.notify();
            }
        }))
        .child(cell(filter.name.clone(), px(180.0)))
        .child(cell(filter.search.clone(), px(340.0)))
        .child(cell(
            filter.macro_name.clone().unwrap_or_default(),
            px(110.0),
        ))
        .child(keys)
}

/// A column of a list row, cut short rather than wrapped.
fn cell(text: String, width: Pixels) -> Div {
    div()
        .w(width)
        .flex_shrink_0()
        .min_w(px(0.0))
        .pr(px(8.0))
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .child(text)
}

/// One filter of the list to pick from: one click switches it on.
fn pick_row(
    filter: &SearchFilter,
    index: usize,
    selected: bool,
    cx: &mut Context<FilterDialog>,
) -> Stateful<Div> {
    div()
        .id(("filter-pick-row", index))
        .h(px(30.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(10.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .when(selected, |this| this.bg(rgb(theme::bg_hover())))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .on_click(cx.listener(move |dialog, _, window, cx| dialog.pick_index(index, window, cx)))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(filter.name.clone()),
        )
        .child(
            div()
                .w(px(220.0))
                .flex_shrink_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child(filter.search.clone()),
        )
        .child(
            div()
                .w(px(70.0))
                .flex_shrink_0()
                .text_xs()
                .text_color(rgb(theme::muted()))
                .child(filter.macro_name.clone().unwrap_or_default()),
        )
}

/// What a list with nothing in it says.
fn empty_list(text: &str) -> Div {
    div()
        .p(px(10.0))
        .text_xs()
        .text_color(rgb(theme::muted()))
        .child(text.to_string())
}

/// The keys a dialog answers to, under it.
fn hint(text: &str) -> Div {
    div()
        .text_xs()
        .text_color(rgb(theme::muted()))
        .child(text.to_string())
}

#[cfg(test)]
// Tests build filters and programs by hand; a panic is the failure a test wants.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::explorer::everything::typed_words;

    fn filter(name: &str, search: &str, macro_name: Option<&str>) -> SearchFilter {
        SearchFilter {
            name: name.to_string(),
            search: search.to_string(),
            macro_name: macro_name.map(str::to_string),
            ..SearchFilter::default()
        }
    }

    fn program(name: &str) -> StartMenuApp {
        StartMenuApp {
            name: name.to_string(),
            path: None,
            aumid: None,
        }
    }

    fn words(text: &str) -> Vec<String> {
        typed_words(text)
    }

    #[test]
    fn the_filter_switched_on_goes_in_front_of_the_words() {
        let filters = vec![filter("视频", "ext:mp4;mov", Some("video"))];
        let applied = applied("猫", Some("视频"), &filters);

        assert_eq!(applied.alternatives.len(), 1);
        let (text, flags) = &applied.alternatives[0];
        assert_eq!(text, "ext:mp4;mov 猫");
        assert_eq!(*flags, MatchFlags::default());
    }

    #[test]
    fn one_filter_narrows_and_none_leaves_the_words_alone() {
        let filters = vec![
            filter("视频", "ext:mp4", None),
            filter("文件夹", "folder:", None),
        ];
        assert_eq!(
            applied("猫", Some("文件夹"), &filters).alternatives,
            vec![("folder: 猫".to_string(), MatchFlags::default())],
            "the one switched on is the one that narrows"
        );
        assert_eq!(
            applied("猫", None, &filters).alternatives,
            vec![("猫".to_string(), MatchFlags::default())],
            "with nothing switched on, the words are the whole search"
        );
    }

    #[test]
    fn a_name_that_no_filter_has_any_more_narrows_nothing() {
        let filters = vec![filter("视频", "ext:mp4", None)];

        assert_eq!(
            applied("猫", Some("不在了"), &filters).alternatives,
            vec![("猫".to_string(), MatchFlags::default())]
        );
        // A name is read without regard to case and to its spaces.
        assert_eq!(
            applied("猫", Some(" 视 频 "), &filters).alternatives,
            vec![("ext:mp4 猫".to_string(), MatchFlags::default())]
        );
    }

    #[test]
    fn a_filter_on_its_own_lists_everything_it_accepts() {
        let filters = vec![filter("视频", "ext:mp4", None)];

        assert_eq!(
            applied("", Some("视频"), &filters).alternatives,
            vec![("ext:mp4".to_string(), MatchFlags::default())]
        );
        // A filter that narrows nothing adds nothing to the words.
        let all = vec![filter("所有", "", None)];
        assert_eq!(
            applied("猫", Some("所有"), &all).alternatives,
            vec![("猫".to_string(), MatchFlags::default())]
        );
    }

    #[test]
    fn a_filter_is_found_by_its_macro_and_by_a_name_without_its_spaces() {
        let filters = vec![
            filter("视频", "ext:mp4", Some("video")),
            filter("My Videos", "ext:mkv", None),
        ];

        assert_eq!(named_by("video", &filters), [0]);
        assert_eq!(named_by("Video", &filters), [0]);
        assert_eq!(named_by("myvideos", &filters), [1]);
        assert!(named_by("nothing", &filters).is_empty());
        assert!(named_by("", &filters).is_empty());
    }

    #[test]
    fn the_filter_switched_on_decides_the_order() {
        let mut newest = filter("新", "dm:thisweek", None);
        newest.sort = Some(SearchSort::Modified);
        newest.descending = true;
        let by_name = filter("名", "file:", None);
        let ordered = applied("猫", Some("新"), &[newest, by_name.clone()]);

        assert_eq!(ordered.sort, Some((SearchSort::Modified, true)));
        assert_eq!(applied("猫", Some("名"), &[by_name]).sort, None);
    }

    #[test]
    fn the_filter_switched_on_says_how_the_words_are_matched() {
        let mut exact = filter("全词", "file:", None);
        exact.match_whole_words = true;
        exact.match_case = true;
        let (_, flags) = applied("猫", Some("全词"), &[exact]).alternatives[0].clone();

        assert!(flags.whole_words && flags.case_sensitive);
        assert!(!flags.path && !flags.prefix);
    }

    #[test]
    fn programs_are_listed_best_first_and_only_when_something_is_typed() {
        let apps = vec![
            program("Visual Studio Code"),
            program("Code"),
            program("VSCode Helpers"),
            program("Encode"),
            program("微信"),
            program("记事本"),
        ];

        let found = matching_apps(&apps, &words("code"));
        assert_eq!(
            found
                .iter()
                .map(|app| app.name.as_str())
                .collect::<Vec<_>>(),
            ["Code", "Visual Studio Code", "Encode", "VSCode Helpers"],
            "a whole name first, then a word of one; a name that only holds it is last"
        );
        assert_eq!(
            matching_apps(&apps, &words("wx"))
                .iter()
                .map(|app| app.name.as_str())
                .collect::<Vec<_>>(),
            ["微信"],
            "the initials of a Chinese name are typed as they sound"
        );
        assert!(matching_apps(&apps, &[]).is_empty());
    }

    #[test]
    fn a_cancelled_start_menu_read_frees_the_next_one() {
        // Nothing else in the tests reads the Start Menu, so the cache and the
        // flag can be put back to their first-run state around this one.
        *locked(&APPS) = None;
        APPS_READING.store(false, Ordering::SeqCst);

        let reading = Reading::acquire().expect("the first read starts");
        assert!(Reading::acquire().is_none(), "one read at a time");
        // The search that began the read is replaced by the next keystroke
        // (or the window closes): its task is dropped mid-read.
        drop(reading);
        let next = Reading::acquire().expect("the next search can read again");
        drop(next);
        assert!(
            !APPS_READING.load(Ordering::SeqCst),
            "the last read finishing frees the flag for good"
        );
    }

    #[test]
    fn a_filter_takes_only_keys_that_are_free() {
        let mut taken = filter("视频", "ext:mp4", None);
        taken.key = "ctrl-alt-v".into();
        let filters = vec![taken];

        assert!(key_problem(&Chord::parse("ctrl-alt-v").unwrap(), &filters, None).is_some());
        assert!(
            key_problem(&Chord::parse("ctrl-alt-v").unwrap(), &filters, Some(0)).is_none(),
            "a filter keeps the keys it already has"
        );
        assert!(key_problem(&Chord::parse("alt-d").unwrap(), &filters, None).is_some());
        assert!(key_problem(&Chord::parse("down").unwrap(), &filters, None).is_some());
        assert!(key_problem(&Chord::parse("v").unwrap(), &filters, None).is_some());
        assert!(key_problem(&Chord::parse("ctrl-alt-f9").unwrap(), &filters, None).is_none());

        assert_eq!(
            filter_on_key(&Chord::parse("ctrl-alt-v").unwrap(), &filters),
            Some(0)
        );
        assert_eq!(
            filter_on_key(&Chord::parse("ctrl-alt-b").unwrap(), &filters),
            None
        );
    }

    #[test]
    fn a_filter_needs_a_name_of_its_own() {
        let others = vec![filter("视频", "ext:mp4", None)];

        let saved = checked(
            &SearchFilter::default(),
            "  音乐 ",
            " ext:mp3 ",
            " music ",
            &others,
        )
        .unwrap();
        assert_eq!(saved.name, "音乐");
        assert_eq!(saved.search, "ext:mp3");
        assert_eq!(saved.macro_name.as_deref(), Some("music"));

        let blank = checked(&SearchFilter::default(), "   ", "ext:mp3", "", &others);
        assert_eq!(blank.unwrap_err(), "筛选器需要一个名字");
        let same = checked(&SearchFilter::default(), "视 频", "", "", &others);
        assert_eq!(same.unwrap_err(), "已有同名的筛选器");
        let cleared = checked(&SearchFilter::default(), "音乐", "", "", &others).unwrap();
        assert_eq!(cleared.macro_name, None, "a blank macro is no macro");
        // A colour is `#rrggbb` or nothing; the blank of the field is nothing.
        let unlucky = SearchFilter {
            color: Some("red".to_string()),
            ..SearchFilter::default()
        };
        let wrong = checked(&unlucky, "音乐", "", "", &others);
        assert_eq!(wrong.unwrap_err(), "颜色要写成 #rrggbb");
        let colored = SearchFilter {
            color: Some(" #10b981 ".to_string()),
            ..SearchFilter::default()
        };
        let kept = checked(&colored, "音乐", "", "", &others).unwrap();
        assert_eq!(kept.color.as_deref(), Some("#10b981"));
        let blank_color = checked(&SearchFilter::default(), "音乐", "", "", &others).unwrap();
        assert_eq!(blank_color.color, None, "no colour of its own");
    }
}
