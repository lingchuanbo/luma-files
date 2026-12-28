<div align="center">
  <img src="assets/icon/prime-files.png" alt="LumaFiles" width="112" height="112">

  # LumaFiles

  **A fast file manager for Windows**, written from scratch in Rust with GPUI.

  [![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
  [![Rust](https://img.shields.io/badge/rust-1.95%2B-orange.svg)](rust-toolchain.toml)
  [![Platform](https://img.shields.io/badge/platform-Windows%2010%2B-lightgrey.svg)](#requirements)

  [中文](README.md) · **English**
</div>

LumaFiles is a Windows file manager: tabs in the title bar, a two-pane split view, native Windows icons and thumbnails, Explorer's own right-click menu, a preview pane that shows almost anything, and whole-computer search that answers as you type the way Everything does. All of it is Rust, drawn with [GPUI](third_party/gpui/NOHRS.md).

It puts in one window what usually takes several programs: browsing and batch file operations, whole-computer name search, a quick-launch tile panel on a global hotkey, the QuickMain category menu, start-up tasks, an embedded terminal, themes, and nine interface languages.

> **About the names**: the product and its release files are **LumaFiles** (`LumaFiles-Setup-*`, `LumaFiles-Portable-*`). Inside the code the old name `nohrs` remains (crates `nohrs-*`, config directory `.config/nohrs`, log files `nohrs.log.*`, index service name `PrimeFilesIndexer`), and a few legacy assets still say `prime-files`. They all refer to the same program; the updater accepts both the new `LumaFiles-Setup-*` and the old `PrimeFiles-Setup-*` assets.

> **Where it comes from**: this repository, [`lingchuanbo/luma-files`](https://github.com/lingchuanbo/luma-files), is a modified version of [CakeDev4k/prime-files](https://github.com/CakeDev4k/prime-files); the installer and portable archives are published on this repository's [Releases](https://github.com/lingchuanbo/luma-files/releases) page.

---

## Contents

- [Download and install](#download-and-install)
- [Requirements](#requirements)
- [Features](#features)
  - [Windows, tabs and panes](#windows-tabs-and-panes)
  - [Browsing and views](#browsing-and-views)
  - [Selecting, sorting and filtering](#selecting-sorting-and-filtering)
  - [File operations](#file-operations)
  - [Preview](#preview)
  - [Search](#search)
  - [Places, sidebar and workspaces](#places-sidebar-and-workspaces)
  - [Quick launch panel](#quick-launch-panel)
  - [QuickMain category menu](#quickmain-category-menu)
  - [Start-up tasks (autorun)](#start-up-tasks-autorun)
  - [Windows integration](#windows-integration)
  - [Appearance and themes](#appearance-and-themes)
  - [Embedded terminal](#embedded-terminal)
  - [Languages](#languages)
  - [Portable mode](#portable-mode)
  - [Updates, diagnostics and performance](#updates-diagnostics-and-performance)
  - [Plugins (native WASM)](#plugins-native-wasm)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Command line](#command-line)
- [Configuration](#configuration)
- [Building from source](#building-from-source)
- [Project layout](#project-layout)
- [Testing and quality gates](#testing-and-quality-gates)
- [Translating](#translating)
- [FAQ](#faq)
- [Documentation index](#documentation-index)
- [Planned, not implemented](#planned-not-implemented)
- [License](#license)

---

## Download and install

Releases: <https://github.com/lingchuanbo/luma-files/releases/latest>

Each release ships:

| File | What it is |
|---|---|
| `LumaFiles-Setup-<version>.exe` | Inno Setup installer, per-user; installing itself needs no administrator |
| `LumaFiles-Portable-<version>-x64.zip` / `-arm64.zip` | Portable archive; unpack and run, with config and data in `userdata` beside the executable |
| `SHA256SUMS.txt` | SHA-256 of every published file, for checking the download |

The installer fetches what the machine may lack:

- **Visual C++ runtime** (`vcruntime140.dll`): downloaded from Microsoft when missing;
- **Media Feature Pack**: Windows "N" editions ship without Media Foundation, and without it the program does not start at all; DISM turns it on;
- **7-Zip**: an optional task, used to preview `.rar`, `.7z` and `.iso` (without it those simply have no preview);
- **Index service** (`luma-files-indexer.exe`): shipped in the package, installed only when instant indexing is turned on in Settings.

The installer is not code-signed, so Windows may show "Windows protected your PC". Choose **More info → Run anyway**, and check the file against `SHA256SUMS.txt`. The installer wizard itself is Portuguese/English only; the program's interface language is chosen in Settings and supports nine languages.

### Requirements

| Item | Requirement |
|---|---|
| OS | Windows 10 1903 (10.0.18362) or newer; Windows 11 is fine |
| Architecture | x64 (installer and portable); ARM64 has a portable build |
| Runtime | Visual C++ 2015–2022 runtime (the installer adds it) |
| Session | A desktop session; no browser or .NET needed |

The code keeps cross-platform abstractions (services, CLI and store build on non-Windows too), but releases, the interface and this document are about Windows.

---

## Features

### Windows, tabs and panes

- **Tabs** live in the title bar. They can sit horizontally or as a **vertical column** (left or right) like Zen; width adaptive or fixed; optional numbers, icons and drive letters; a title length limit; new tabs beside the current one.
- **Two panes**: `Ctrl+\` splits left/right (press again to close), `Ctrl+Shift+\` splits top/bottom. Each pane has its own tabs, history and view; panes can be swapped and can follow the same folder, and `F5`/`F6` copy or move between them.
- **Session restore**: tabs and their folders come back on the next launch (can be turned off).
- **Multiple windows**, each independent.
- **Sidebar, preview and terminal** dock to any side of the listing; the side is a setting.
- Closing the window can just **send it to the tray** (copies and other tasks keep running); the tray icon is configurable, and the app can **start with Windows** minimised.

### Browsing and views

- **Continuous zoom** takes the listing from the details table → tree → list → icon tiles with one value, adjusted smoothly with `Ctrl+wheel`, instead of switching between fixed modes. There is also a **Miller columns** view (one column per folder, the picked entry opening the next column to its right).
- **Each folder remembers its own view**: sort, zoom and grouping stay with the folder, in any tab and after a restart; folders never touched use the defaults.
- **Tree view**: folders open in place, their children spliced in one level deeper, with selection, rename, context menu and file operations working as usual.
- **Icons and thumbnails** come from the Windows Shell, extracted on worker threads at a size suited to the zoom; audio files can show their **waveform** in place of the icon.
- **Group by** kind, date or size, with labelled runs.
- **Custom columns**: besides name, type, size and modified time, one or more columns fed by the Windows Shell property system (`System.DateCreated`, `System.FileOwner`, `System.Video.FrameWidth`, `System.Author`, …); columns resize, fit to content, and have a maximum width.
- **File type colours**: semicolon-separated name globs (`*.jpg;*.svg`, `README*`) colour the name, type badge, size and date; earlier rules win.
- **Status badges**: Git/SVN working-copy state, and whether a cloud file (OneDrive and its family) is present on this device.
- **Live folder**: files another program saves, downloads, deletes or renames appear (or disappear) without `F5`.
- Display details: fixed header, zebra rows, selection outline, row height, smooth scrolling, name line count.
- **Address bar**: click the breadcrumb to walk it, double-click to turn it into an editable full path. Hovering This PC lists every drive (with free/total space, click to open); hovering another path level lists that level's folders (or its sibling folders) with Chinese/pinyin-initial filtering (`Enter` opens the selection, `Ctrl+Enter` or the footer button hands off to Quick Search under that folder). Click `…` or the trailing chevron, or press `Alt+L`, for the full level switcher (then `1`–`9` or arrow keys + `Enter` inside it to jump to a level, leaving `Alt+number` tab switching untouched). It doubles as a **Run box**: `> notepad` starts a program, a URL opens in the browser, anything else is tried as a path first.
- **This PC** shows a capacity card per drive, plus small bars in the sidebar.
- **Network places**: SMB shares, mapped drives and WebDAV all browse.

### Selecting, sorting and filtering

- Rubber-band selection (press on empty space and drag), `Ctrl+A` / `Ctrl+Shift+A` / `Ctrl+I` to invert, one key to select every file with the same extension, plus the usual `Shift`/`Ctrl` multi-select.
- Sorting by name, extension, size or time (each reversible). Comparison can be by character code (lower- or upper-cased) or by the system language's collation, with runs of digits compared as numbers (`2` before `10`); folders can also keep name order while the listing is sorted by date or size.
- **Filter bar** (`Ctrl+Shift+L`): narrow the folder on screen by kind and name pattern, without touching search.
- **Quick search bar**: one field, File Pilot style — by default it filters the current folder; `Ctrl+F` turns it into a search of the folder and everything under it, results arriving as you type.
- **Ignore list**: keep chosen names out of listings.

### File operations

- Copy, cut and paste (`Ctrl+C`/`X`/`V`) with a full **conflict dialog** (replace, skip, rename, apply to all); cross-volume moves are handled.
- **Two levels of delete**: `Delete` goes to the Recycle Bin, `Shift+Delete` deletes permanently (with an optional confirmation). Trashed items show where they came from and can be restored or purged.
- **Undo / redo** (`Ctrl+Z` / `Ctrl+Y`) for operations the app performed; Windows' own undo stack is not scriptable, so this one is recorded separately.
- Rename in place (`F2`), new folder (`F7`), and **batch rename** in its own window (rules, preview, history, transactional commit).
- **Drag and drop** out to Explorer, the desktop, Premiere or a browser's upload field; and in, onto the listing or onto one of its folders.
- **Long operations** report progress, can be paused, cancelled and speed-limited, and mirror their progress on the taskbar button.
- **Hash**: right-click to compute MD5/SHA-1/SHA-256, one line per file on the clipboard.
- **Organise folder**: move a folder's entries into subfolders by `[organize]` rules (`{ext}`, `{year}`, `{month}`, `{kind}` templates), previewed before anything moves and undoable.
- **Compress and extract**: maximum 7z, fast or maximum ZIP, selection only as 7z, extract to a folder of the same name. Extraction uses the bundled HatchZip, so 7-Zip is not required; browsing and previewing `.rar`, `.7z`, `.iso` does use 7-Zip.
- **Shelf**: park paths (not copies) for a moment and open the shelf as a place in the window; it survives restarts.
- **Favourite folders**: sidebar favourites plus a `Ctrl+D` directory menu, Total Commander style, with your own submenus.

### Preview

The preview has two entries: the **preview pane** docked beside the listing (every format in the table below shows there), and **out-of-process** `LumaPreview.exe`. The latter can open a window of its own for one file, or decode a single frame and hand it back so it can be embedded as a card over the listing (embedded preview) — decoding outside the app means a third-party codec that crashes costs the preview, not the file manager.

| Kind | What it does |
|---|---|
| Images | Decoded from the file at the size the panel shows; PNG, JPEG, GIF, BMP, SVG, WebP, TIFF, AVIF and more |
| Video / audio | Windows Media Foundation (the engine behind Films & TV), hardware decoding; audio shows a waveform, video and audio start on open |
| PDF | `Windows.Data.Pdf` renders page by page on a background thread, the first page first |
| 3D models | OBJ, STL, glTF, FBX, drawn by a small CPU rasteriser; drag to turn, wheel to zoom, double-click to reset |
| Documents | Word, OpenDocument, RTF and whatever Windows Search can read, laid out as formatted text (headings, lists, tables, bold and italics) |
| Creative apps | Photoshop (.psd/.psb), Illustrator (.ai), Affinity (.af/.afphoto/.afdesign/.afpub), Premiere (.prproj), After Effects (.aep/.aepx) |
| Text / code / Markdown | With syntax highlighting |
| Archives | Browsed like a folder (an `arc:` address), subfolders included |
| Folders | Their contents listed |
| Audio auditioning | Resting the pointer on a sound file plays it; the delay is adjustable |

### Search

Three layers that do not interfere:

1. **Filter the current folder**: the quick search bar narrows the listing on screen; `Ctrl+Alt+F` opens the standalone search window locked to the current folder.
2. **Search subfolders** (`Ctrl+F`): the folder and everything under it, by name, results streamed in.
3. **Whole-computer search** (Everything style: `Ctrl+Alt+E` for the bar under the listing, `Ctrl+Shift+F` for the standalone window): every name on the fixed drives, as you type.

The whole-computer syntax follows Everything:

| Syntax | Meaning |
|---|---|
| `report 2026` | All words must match (AND, not necessarily adjacent) |
| `*.webp`, `IMG_?` | Name wildcards |
| `-draft`, `-*.tmp` | Exclusions |
| `D:\Downloads\assets` | A path: that folder and everything under it; a partial path works, a trailing `\` is optional |
| `"D:\My Files"` | Quoted path with spaces |
| `regex:^IMG_\d+` | Regular expression (Rust `regex` syntax, case-insensitive by default; `-regex:` negates) |
| `ext:pdf`, `size:>2MB`, `date:today`, `folder:` | Kind, size, date and scope filters, combinable with any of the above (the keywords accept both English and Portuguese spellings) |

Where the names come from depends on the index source:

- **The app's own index**: the fixed drives are walked at start-up (or when needed) and the names kept in memory; without the service it is rebuilt when older than six hours.
- **NTFS instant index service** (`luma-files-indexer.exe`): reads each volume's **MFT** (master file table) for every name on the disk, then keeps it current from the USN change journal — the way Everything does it. The first scan is a matter of seconds (a cold whole-disk walk takes minutes), and it re-reads every 30 minutes. It installs into the system (needs administrator); installing and switching it on or off happen in Settings › Search index.
- **Everything's own index**: with Everything installed, its SDK (`Everything*.dll` in the `dll` folder) is read directly and no index is built here.

**Pinyin initials**: `wjj` finds 文件夹 and `gz` finds 工作 — initials only, not whole syllables, matching Total Commander's habit.

**Exclusions** (Settings › Search index, written to `search.toml`): per-drive switches, exclude hidden and system items, excluded folders, excluded patterns (`*.tmp`, `*/node_modules/*`), and "only these files" / "not these files" masks. All of it is **applied at query time**: the next keystroke obeys the new rules, with no rebuild and no service restart.

### Places, sidebar and workspaces

- The **sidebar** reads the Windows Shell: Quick access (pinned first, then frequent), the drives under This PC with their Explorer names, and Network.
- The **Recycle Bin** is a place in the window, not a panel over it: the address bar names it and the listing's room shows what it holds, with where each item came from.
- The **shelf** is a place too.
- **Workspaces**: collect folders into a workspace; opening it shows cards (name, source folder, how much is inside, when it last changed) with a card at the end to drop more folders on, and a per-card icon.
- **Recent folders**: `Alt+↓`.

### Quick launch panel

A tile panel summoned by a global hotkey (default `Ctrl+Alt+Space`), like a phone home screen or Launchpad:

- **Grid or list** layout; cell size, icon size, grid outlines, name tooltips and column count are all configurable.
- **Groups**: each group is one screen with its own name; items sit in slots.
- **Item types**: program, folder, file, URL, UWP app, command (`cmd`/`pwsh`/`powershell`/`python` script, optionally windowless or kept open), and group references.
- **Dynamic groups**: `source = "folder:<path>"` lists a folder's top level; `recent` and `most_used` are generated from usage.
- Window behaviour: auto-hide, always on top, close after launching, and "activate / start another / ask" when the target is already running.
- Stored in `quicklaunch.toml`, hot-reloaded after every edit, and manageable from the command line (`noh quick-launch`, see "Command line" below).
- There is also a separate **launcher window** (`LumaFiles.exe launcher`, with a global hotkey and ranked results); it belongs to the earlier "launcher" pillar, while the interface's main entry points are the quick launch panel and QuickMain.

### QuickMain category menu

Another global hotkey (default `Alt+G`) opens a **category menu** for "run this command on the current selection" (Total Commander's context-menu extensions, in other words):

- The menu is a tree: category → category → command, one level at a time, by keyboard or pointer; each category can have its own global hotkey.
- Commands take placeholders: `%P` (full path), `%N` (file name), `%S` (the selection, item by item), `%E` (extension), `%D` (containing folder), `%T` (temp folder), and paths accept `%NAME%` environment variables plus `{luma}`/`{config}`/`{portable}`.
- A visual editor: the whole menu on the left, the children of the picked node in the middle, the properties on the right, and a "test open" button.
- The menu lives in `quickmain.toml`; Settings › Advanced can switch the whole thing off (which releases its global hotkey).

### Start-up tasks (autorun)

A list of tasks in `autorun.toml`, run once in order after the window is ready:

- Six task kinds: `delay`, `set_env` (an environment variable for the rest of the run, visible to QuickMain and quick launch too), `run` (start a program, with arguments, working directory and elevation), `config_set` (write one config value), and `load_plugin` / `action` (parsed and kept, not executed yet).
- Each task can say whether the following ones still run when it fails (the default is to continue), and can be disabled on its own.
- Can **import Total Commander's `autorun.cfg`**.
- Settings › Advanced has the single switch (`[advanced] autorun_enabled`); the file is hand-writable and also editable as a list in Settings.

### Windows integration

All under Settings › Windows integration, each item optional:

- **Default file manager**: folders, drives, `Win+E` and the taskbar's Explorer button all open LumaFiles. The uninstaller writes the registry back so folders return to Explorer.
- **Listary**: folders opened from Listary land in LumaFiles (Listary 6 has no CLI or API, so its own JSON is edited and Listary restarted); the uninstaller restores it.
- **"Open file location" from other programs**: QQ, WeChat, WPS, Premiere's "Reveal in Explorer", a browser's "Show in folder", `explorer /select,...` — all arrive in a LumaFiles window.
- **File dialog assist**: a jump bar under other programs' Open/Save dialogs, to jump to the folder LumaFiles is showing or hand the selected file to the dialog.
- **Taskbar jump list**: three tasks — show the window, search the computer, open quick launch.
- **Context menu**: the right-click menu is the native Windows menu (Send to, Properties, …) plus LumaFiles' own rows. Which rows appear on which surface, in which order, is configured in Settings › Context menu with three presets (`full`, `standard`, `slim`, or `custom`).
- **Single instance**: `LumaFiles.exe <path>` hands the path to the running window as a new tab instead of starting a second process.
- **Tray**: an icon in the notification area with a menu to bring the window back or quit.

### Appearance and themes

- Light, dark or follow-system mode; an accent colour (preset or any `#rrggbb`, with a colour wheel); a background colour for the content area.
- **Theme files**: a TOML with only the fields to override (see [`docs/themes/forest.toml`](docs/themes/forest.toml)), pointed at by `[theme] file`; everything else comes from the main config.
- The whole interface's font can be set by installed family name; the icon pack is switchable.
- **Space map**: a treemap of what a folder weighs, coloured by size or by file kind, with three size bands and four colours.
- **Compact mode** (Zen browser style): tabs, header, sidebar, preview and bottom bar hide and slide in when the pointer reaches the window edge. Which bars hide, whether they overlay the listing, the reveal/hide delays, the animation time, the trigger width and the rounded frame are all settings.

### Embedded terminal

Each tab can carry a terminal (`Ctrl+'` or ``Ctrl+` ``) started in that tab's folder and docked to a side of the panes. It runs in a Windows pseudo console (ConPTY), its output parsed into a character grid by `alacritty_terminal` and painted by the view; the shell is PowerShell 7 (`pwsh.exe`) when installed, and Windows PowerShell otherwise.

If you only want an external window in that folder, the shortcut table also has "Open the folder in Command Prompt" and "Open the folder in PowerShell" (no default keys; bind them yourself).

### Languages

Nine interface languages: Portuguese, English, Spanish, French, German, Italian, Russian, Japanese and Simplified Chinese. The default follows the Windows regional format; Settings › General pins one.

### Portable mode

Settings › About › Storage can switch to portable mode: config, databases, index cache and logs all move into `userdata` beside the executable, so the folder can be copied wholesale. Switching copies the existing config and data over without overwriting anything already in the destination; caches and historical logs stay behind because they are rebuilt. The `LumaFiles-Portable-*.zip` release is already set up this way.

### Updates, diagnostics and performance

- **Automatic updates**: only an installed copy updates itself (recognised by the `unins000.exe` beside it, so a build run from `target\` never overwrites itself). At start-up it asks GitHub for the latest release; when newer, it downloads the installer in the background and checks it against `SHA256SUMS.txt`, discarding a mismatch. The installer then runs silently when the app closes, or at once from Settings › About (`/RELAUNCH=1` reopens the app). The check can be switched off there. Networking uses the `curl.exe` that ships with Windows rather than an added HTTP stack.
- **Runtime log**: off by default; Settings › About › Runtime log turns it on. It then writes a rolling `nohrs.log.<date>` (per-file and total size limits) and a `panic.log` for crashes. Location: beside the executable when installed, `userdata\logs` in portable mode.
- **Speed test**: Settings › About runs a handful of fixed operations (create, list, copy, hash) so two machines or two versions can be compared.
- **Benchmarks**: criterion benches for directory listing and the store; see [Testing and quality gates](#testing-and-quality-gates).

### Plugins (native WASM)

- **Total Commander plugins**: on Windows, WFX / WLX / WDX plugins (64-bit) run through the `luma-tcbridge.exe` bridge process; add and manage them in Settings › Plugins, and plugin filesystems appear in the sidebar.
- **Native WASM plugins**: `nohrs-plugin-host` runs `lumafiles:plugin@0.2.0` components on wasmtime in three kinds:
  - **Content plugins (columns)**: `[[wasm]]` columns take part in column selection and value lookup, with slow-value retry and rebuild hot-reload; `noh plugin new/build/test/dev` and the `linecount` example (`Lines`).
  - **Viewer plugins**: F3 prefers a WASM viewer for text, table, image and paged documents in its own window (Esc/N/P/F2, PageUp/PageDown); examples `textpeek`, `pixpeek`, `pagepeek`; they can also produce thumbnails.
  - **Filesystem plugins**: `\\<root name>` appears in the sidebar with browse, navigate, icons, preview, F3 download to a local copy, create/rename/delete/copy/move/cut; transfers report byte progress and can be paused or cancelled mid-file; example `samplefs`. Network plugins can request an outbound TCP allowlist with `[permissions] sockets = ["host:port"]` (no rules means all networking is denied; HTTP/UDP are not supported yet).
- **Packaging and distribution**: `noh plugin keygen`, `pack` (always writes SHA-256 checksums, optionally Ed25519-signed), `install` (local `.lfp` / HTTPS URL / repository), `verify`, `trust/untrust/keys`, `list`, `update --check` / `update`, `rollback`, `uninstall`, `repo add/list/remove/refresh`, `search`; the Settings “Native WASM plugins” card installs `.lfp` packages, shows version/source/signature/previous version and offers Update…/Roll back/Uninstall. See [docs/wasm-plugins.md](docs/wasm-plugins.md).
- **Safety**: every guest call has a 10-second watchdog by default (an endless loop cannot freeze the UI; paused time does not count), and a timed-out plugin is dropped and reopened; tampered or badly signed `.lfp` packages are refused while the previous install stays intact; unsigned packages still install with a clear warning. TypeScript/Python templates, temporary panels, dragging out to Explorer and the Plugin Store remain planned.

---

## Keyboard shortcuts

These are the defaults. Every one can be changed in Settings › Shortcuts, or in `[keybindings]` of `config.toml` (an empty string unbinds; a key used by two commands is reported as a conflict).

### Files

| Keys | Command |
|---|---|
| `Ctrl+C` | Copy |
| `Ctrl+X` | Cut |
| `Ctrl+V` | Paste |
| `F2` | Rename |
| `Ctrl+Z` | Undo |
| `Ctrl+Y` | Redo |
| `F1` | Refresh folder |
| `F5` | Copy to the other pane |
| `F6` | Move to the other pane |
| `Ctrl+Shift+N` | Copy the name |
| `Ctrl+Shift+M` | Copy the name without its extension |
| `Ctrl+Shift+C` | Copy the file path |
| `Ctrl+Alt+Shift+C` | Copy every custom column |
| — | Copy name and full path |
| `Alt+D` | Focus the address bar |
| `Alt+L` | Toggle address-bar level switcher (`1`–`9` inside it jump to level 1–9) |
| `Alt+Shift+Z` | Open the desktop folder |
| `Delete` | Move to the Recycle Bin |
| `Shift+Delete` | Delete permanently |
| `F7` | New folder |
| `Alt+↑` | Go up one folder |
| `Alt+↓` | Recent folders |
| `Ctrl+D` | Favourite folders menu |
| `Ctrl+Shift+S` | Send to the shelf |
| — | Open the shelf |
| — | Organise the folder |
| — | Preview in a new process |
| — | Embedded preview (separate process) |
| `Ctrl+Shift+7` | Compress to 7z (maximum) |
| `Ctrl+Shift+8` | Compress to ZIP (fast) |
| `Ctrl+Shift+9` | Compress to ZIP (maximum) |
| `Ctrl+Shift+0` | Compress the selection to 7z |
| `Ctrl+E` | Extract to a folder of the same name |

### Selection and search

| Keys | Command |
|---|---|
| `Ctrl+Shift+P` | Command palette |
| `Ctrl+A` | Select all |
| `Ctrl+Shift+A` | Deselect all |
| `Ctrl+I` | Invert selection |
| `Alt+=` | Select files with the same extension |
| `Ctrl+F` | Search subfolders |
| `Ctrl+Alt+E` | Search the whole computer |
| `Ctrl+Shift+F` | Search the index (standalone window) |
| `Ctrl+Alt+F` | Search in this folder |
| `Ctrl+Shift+L` | Filter bar |
| `Ctrl+0` | Choose which file kinds to show |
| `Ctrl+9` | Show all files |
| `Ctrl+1` | Sort by name |
| `Ctrl+2` | Sort by extension |
| `Ctrl+3` | Sort by size |
| `Ctrl+4` | Sort by date |

### Tabs and panes

| Keys | Command |
|---|---|
| `Ctrl+T` | New tab |
| `Ctrl+W` | Close tab |
| `Ctrl+\` | Split or close side by side |
| `Ctrl+Shift+\` | Split top and bottom |
| `Ctrl+Alt+1` | Go to pane 1 |
| `Ctrl+Alt+2` | Go to pane 2 |
| `Ctrl+]` / `Tab` | Next pane |
| `Ctrl+[` / `Ctrl+Shift+Tab` | Previous pane |
| `Ctrl+Tab` | Swap the panes |
| `Shift+]` | Next tab |
| `Shift+[` | Previous tab |
| `Ctrl+P` | Tab menu |
| `Alt+P` | Columns menu |
| `Ctrl+→` | Send the active tab to the right pane |
| `Ctrl+←` | Send the active tab to the left pane |
| `Ctrl+Shift+→` | Open the current folder in the right pane |
| `Ctrl+Shift+←` | Open the current folder in the left pane |
| `Ctrl+B` | Show or hide the sidebar |
| `Alt+Q` | Show or hide the preview pane |
| `Ctrl+'` / ``Ctrl+` `` | Show or hide the tab's terminal |

### View

| Keys | Command |
|---|---|
| `Ctrl+/` | Show every shortcut |
| `Ctrl+=` | Zoom in |
| `Ctrl+-` | Zoom out |
| `Ctrl+Alt+0` | Default zoom |

### Open in another program

These three have no default keys; bind them from the context menu, the command palette or Settings:

- Open the folder in Command Prompt
- Open the folder in PowerShell
- Open the folder in Windows Explorer

> Also: Space opens a quick-look card over the listing (press it again to put it away), and `Ctrl+Shift+F` summons whole-computer search from any program (that one is a global hotkey).

---

## Command line

### `LumaFiles.exe`

| Command | What it does |
|---|---|
| `LumaFiles.exe [path]` | Open a folder, or the folder of a file with it selected; a running instance opens it as a new tab |
| `LumaFiles.exe open <path>` | The same, spelled out |
| `LumaFiles.exe current-path` | Print the active tab's folder (needs a running window) |
| `LumaFiles.exe launcher` | Open the launcher window on its own, without the explorer |
| `LumaFiles.exe quick_launcher` | Open or hide the quick launch panel (also accepts `-quick_launcher`, `--quick-launcher`) |
| `LumaFiles.exe search` | Open or hide the standalone search window (also `-search`) |
| `LumaFiles.exe config <subcommand>` | Configuration, see below |
| `LumaFiles.exe --theme dark` / `--accent "#3b82f6"` | Override theme or accent for this run |
| `LumaFiles.exe --background` | Start minimised (used at sign-in) |

`config` subcommands:

```powershell
LumaFiles.exe config show      # merged config as JSON (defaults < file < env < CLI)
LumaFiles.exe config edit      # open config.toml in $EDITOR (created when missing)
LumaFiles.exe config validate  # validate config.toml, reporting errors and warnings
LumaFiles.exe config schema    # print the config.toml JSON Schema
LumaFiles.exe config path      # print the full path to config.toml
LumaFiles.exe config reset     # reset to defaults, backing up the existing file
```

### `noh` command-line tool

`noh` is the terminal side of the app, sharing the same file-operation code as the GUI. It is not shipped in the installer; build it:

```powershell
cargo build --release -p nohrs-cli
# -> target\release\noh.exe
```

| Command | Purpose |
|---|---|
| `noh rm [flags] <paths...>` | Delete that **moves to the trash** by default, so it can sit in front of `rm`; only `--permanent` really deletes |
| `noh restore [name/path]` | Put trashed items back; with no operand, the most recent one |
| `noh trash list` / `purge` / `empty` | List the trash, purge by condition, empty it |
| `noh log show` / `path` / `clear` | Read back the app's rolling log (`--ops` for completed operations with durations, `--json` for `jq`) |
| `noh quick-launch list` / `add` / `remove` / `run` / `check` / `apps` | Manage the quick launch panel from a terminal (alias `noh ql`) |
| `noh doctor` | Check that everything `noh rm` depends on is in place |
| `noh shim install` / `uninstall` / `status` | Put `noh` in front of a system command with symlinks (mainly Linux/macOS; on Windows just add `noh.exe`'s folder to `PATH`) |
| `noh completions <shell>` | Generate bash/zsh/fish completion |
| `noh plugin probe <dll>` | Windows only: load a Total Commander content plugin (`.wdx64`) in the bridge process for inspection (its fields, and with `--file <file>` its values) |

`noh rm` in particular: `-f` does **not** mean permanent (`rm -rf build/` still lands in the trash; real deletion needs `--permanent`), `.`, `..` and the filesystem root are refused, a symlink is removed as a link, a failing item does not stop the rest, and any failure exits with code 1.

---

## Configuration

### Locations

Paths are resolved XDG-style (`%USERPROFILE%` is home on Windows):

| Content | Installed | Portable |
|---|---|---|
| Config | `%USERPROFILE%\.config\nohrs\` | `userdata\` beside the exe |
| Data (databases, state) | `%USERPROFILE%\.local\share\nohrs\` | `userdata\data\` |
| Cache (index, icons) | `%USERPROFILE%\.cache\nohrs\` | `userdata\cache\` |
| State (session) | `%USERPROFILE%\.local\state\nohrs\` | `userdata\state\` |
| Runtime log | beside the exe | `userdata\logs\` |
| IPC endpoint | `%LOCALAPPDATA%\nohrs\` | `userdata\runtime\` |

`XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` and `XDG_STATE_HOME` win when set to absolute paths.

### Files

| File | Contents |
|---|---|
| `config.toml` | General: interface, listing, tabs, panes, keybindings, context menu, open-with rules, organise rules, advanced switches |
| `appearance.toml` | Theme, accent, background, file type colours, space map |
| `search.toml` | Index source, drives, exclusion rules, search backend |
| `quicklaunch.toml` | Quick launch window, groups and items |
| `quickmain.toml` | QuickMain menu tree |
| `autorun.toml` | Start-up tasks |

The split exists so that UI edits never rewrite the comments you hand-wrote in `config.toml`; a missing split file is normal, and at load time it overrides the same categories from `config.toml`.

### Common snippets

```toml
# config.toml
schema_version = 1

[ui]
app_name = ""                    # window title; empty shows LumaFiles
default_sort = "name"            # "name" | "modified" | "size" | "kind"
default_sort_descending = false
show_hidden = false
font_family = ""                 # e.g. "Segoe UI"; empty keeps the system font
property_columns = []            # e.g. ["System.DateCreated", "System.FileOwner"]
file_type_colors = [
  { pattern = "*.webp;*.svg", color = "#ff8800" },
  { pattern = "README*",      color = "#22aaff" },
]

[keybindings]
copy = "ctrl-shift-c"            # bind another key
trash = ""                       # empty string unbinds
```

```toml
# config.toml -- which program a double click uses
[explorer.open_with]
force_external_modifier = "ctrl" # hold it to use the system default even when a rule exists

[[explorer.open_with.rule]]
id = "rule-psd"
extensions = ["psd", "psb"]      # no dot; "" means files without an extension
enabled = true
program = "%LumaFiles%\\tools\\photopea.exe"
args = "%S"                      # placeholders %P %N %S %E; empty means "%S"
cwd = ""                         # empty = the program's own folder
run_mode = "normal"              # "normal" | "hidden" | "minimized"
elevated = false
```

```toml
# config.toml -- organise folder
[organize]
rules = [
  { name = "Photos by month", extensions = ["jpg", "png"], into = "Photos/{year}/{month}" },
  { name = "Big files",       min_size_kib = 102400,       into = "Big" },
  { name = "Old videos",      extensions = ["mp4"], older_than_days = 365, into = "Old" },
]
```

```toml
# appearance.toml -- space map
[space_map]
color = "size"                                    # "size" by volume | "kind" by file kind
bands_gb = [10, 5, 1]                             # three descending thresholds
colors = ["#ef4444", "#f97316", "#fb923c", "#22c55e"]
```

```toml
# search.toml -- what whole-computer search covers
[indexing]
source = "auto"          # "auto" | "prime-files" | "everything"
volumes = []             # e.g. ["C:", "D:"]; empty = every fixed drive

[indexing.exclude]
enabled = true           # master switch for the lists below
hidden = false
system = false
paths = ["C:\\Temp"]     # whole folders left out
globs = ["*.tmp", "*/node_modules/*"]
include_only = []        # only these file masks
masks = ["*.tmp"]        # never these file masks
```

```toml
# config.toml -- advanced
[advanced]
autorun_enabled = false  # run autorun.toml at start-up
quickmenu_enabled = true # the QuickMain menu; off releases its global hotkey
```

### Validation, schemas and hot reload

- A syntax error never stops the app from starting: it runs on the default config and says why, and where the file is, in the status bar. Unknown keys only warn. A `schema_version` newer than the build suggests updating.
- Committed JSON Schemas: [`docs/config.schema.json`](docs/config.schema.json) and [`docs/quicklaunch.schema.json`](docs/quicklaunch.schema.json), usable in VS Code (Even Better TOML) for completion and validation.
- Regenerate them (byte-for-byte reproducible; unit tests compare the committed file):

  ```powershell
  cargo run -p nohrs-core --example schema > docs/config.schema.json
  cargo run -p nohrs-core --example quicklaunch_schema > docs/quicklaunch.schema.json
  ```

- **Hot reload**: theme, appearance, listing, search and index settings apply immediately; `[keybindings]` and the diagnostics logging settings need a restart.

---

## Building from source

### Environment

- [Rust](https://rustup.rs) stable (`rust-toolchain.toml` pins it; `rust-version = "1.95"`)
- Windows 10/11 with the MSVC toolchain (`x86_64-pc-windows-msvc`, or `aarch64-pc-windows-msvc`)
- Optional: Inno Setup 6 (installer), Python 3 (regenerating the icon and the i18n tables)

### Commands

```powershell
# Day-to-day: release profile, incremental with many codegen units, quick to rebuild
cargo build --release -p nohrs -p nohrs-indexer

# What the installer ships: dist profile, one codegen unit and fat LTO
cargo build --profile dist -p nohrs -p nohrs-indexer

# Run it
cargo run --release -p nohrs

# The CLI
cargo build --release -p nohrs-cli
```

Artifacts:

| File | What it is |
|---|---|
| `target\<profile>\LumaFiles.exe` | The main program |
| `target\<profile>\LumaPreview.exe` | Out-of-process preview (a second bin in the same crate) |
| `target\<profile>\luma-files-indexer.exe` | The NTFS index service |
| `target\<profile>\noh.exe` | The CLI |

The two profiles are documented in `Cargo.toml`: `release` serves day-to-day rebuilds, `dist` is what gets published.

### Build scripts

| Script | What it does |
|---|---|
| `iniciar-nohrs.bat` | Closes a running LumaFiles (normally, so tabs are saved) → `cargo build --release -p nohrs` → launches it |
| `compilar.bat` | Builds `LumaFiles.exe` and `luma-files-indexer.exe` with the `release` profile |
| `compilar.bat dist` | Builds with the `dist` profile into `target\dist` and copies `target\release\dll` (Everything SDK) and `target\release\tools` (HatchZip) there for the installer |

### Building the installer

```powershell
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" `
  /DAppVersion=0.4.0 `
  /DExeSource=..\target\dist\LumaFiles.exe `
  /DIndexerSource=..\target\dist\luma-files-indexer.exe `
  /DPreviewSource=..\target\dist\LumaPreview.exe `
  installer\luma-files.iss
```

`installer\luma-files.iss` has the details: per-user install (`PrivilegesRequired=lowest`), `MinVersion=10.0.18362`, the on-demand downloads for the VC++ runtime and 7-Zip, the DISM step for the Media Feature Pack on N editions, copying the index service into place and uninstalling it, and the uninstaller handing folders and Listary back to Explorer.

### Release pipeline

`.github/workflows/release.yml`: pushing a `v*` tag (which must equal `v<workspace version>`) builds on `windows-latest` and `windows-11-arm`, produces x64/ARM64 portable archives and the x64 installer, writes `SHA256SUMS.txt`, optionally submits to VirusTotal, and publishes with `installer/RELEASE_NOTES.md` as the body (a tag containing `-` marks a prerelease). A manual run only uploads artifacts.

### Third-party patch

The repository carries a copy of [gpui](https://github.com/zed-industries/zed) 0.2.2 in `third_party/gpui` with one Windows drag-and-drop fix: without it, dragging files out of the window and back over it crashes. The details are in [`third_party/gpui/NOHRS.md`](third_party/gpui/NOHRS.md).

The icon is generated by `assets/icon/make_icon.py` (`.ico` and `.png`), and `crates/nohrs/build.rs` embeds it plus the version information into the executable.

---

## Project layout

### Crates

| Crate | Responsibility |
|---|---|
| `nohrs` | The binaries: `LumaFiles.exe` and `LumaPreview.exe`; owns the start-up sequence and wires the modules together |
| `nohrs-cli` | The `noh` command-line tool (no GUI dependency, so it builds and tests off Windows too) |
| `nohrs-core` | Config (4-layer merge, schema, split files), errors, i18n tables, the shortcut table, logging, window class names |
| `nohrs-models` | Pure data types (`FileEntry` and friends), depending on nothing else |
| `nohrs-services` | Filesystem: listing, copy/move/rename/delete/trash, space usage, shelf, organise rules, transfer progress; search; launching; syntax highlighting; start-up tasks |
| `nohrs-store` | Persistence: SQLite (metadata, history, trash ledger) plus redb (KV: session, tags, window positions) |
| `nohrs-ui` | GPUI components, theme, icon assets, window chrome |
| `nohrs-pages` | Pages: the explorer (browsing, operations, preview, search), settings, quick launch, the standalone search window, tray, updater, terminal, extra windows |
| `nohrs-launcher` | The separate launcher window: global hotkey, ranking, search field |
| `nohrs-quickmain` | The QuickMain menu: config, editor, hotkey, placeholder expansion, running |
| `nohrs-indexer` | The NTFS index service `luma-files-indexer.exe` and its client (MFT parsing, USN deltas, pipe protocol, pinyin) |

### Layers and dependency direction

```text
        nohrs (bin)                nohrs-cli (noh)
            │                          │
   ┌────────┼─────────┐                │
   ▼        ▼         ▼                │
 pages   launcher   quickmain          │
   │        │         │                │
   └────────┴────┬────┘                │
                 ▼                     ▼
            ┌─────────┐          ┌──────────┐
            │   ui    │          │ services │
            └────┬────┘          └────┬─────┘
                 │                    ▼
                 │              ┌──────────┐
                 │              │  store   │
                 │              └────┬─────┘
                 └────────┬──────────┘
                          ▼
                     ┌─────────┐
                     │ models  │
                     └────┬────┘
                          ▼
                     ┌─────────┐
                     │  core   │
                     └─────────┘
```

Only downward dependencies are allowed; `models` and `core` depend on nothing above them; pages never reference each other — shared logic moves down into `services` or `store`.

### A few data flows

- **Listing**: a folder is clicked → the page calls `services::fs::list_dir` on a background thread → `Vec<FileEntry>` comes back over a channel → the listing updates and repaints.
- **Whole-computer search**: typing → debounce → the name source (in-memory index / index service pipe / Everything SDK) → exclusion rules applied at query time → results stream into the listing or the standalone window.
- **Preview**: the selection changes → `LumaPreview.exe` is started (or reused) → the child decodes and hands frames back to the main process, which only displays them.
- **File operations**: the service layer performs them with progress, cancellation and a speed limit → the undo stack records them → long runs also drive the taskbar progress.

---

## Testing and quality gates

```powershell
cargo test                      # default members: cli / core / models / services / store
cargo test --workspace          # including the GUI crates (needs a Windows desktop session)
cargo clippy --workspace --all-targets
cargo fmt --all -- --check
cargo deny check                # deny.toml: licences, duplicates, banned crates
typos                           # typos.toml
```

- **Benchmarks**: `crates/nohrs-services/benches/listing.rs` and `crates/nohrs-store/benches/store.rs` (criterion); `crates/nohrs-services/examples/` holds A/B timing programs used to compare before and after an optimisation.
- **Schema consistency**: `cargo test` compares the committed JSON Schemas with freshly generated output, byte for byte.
- **i18n consistency**: `python scripts/i18n_generate.py --check` catches stale generated tables, `python scripts/i18n_check.py --list` validates the source, and `python scripts/i18n_index.py --check` catches a stale [`docs/i18n.md`](docs/i18n.md) index; a Rust test additionally checks that the JSON and the compiled tables agree.
- **UI tests**: `nohrs-pages` uses GPUI's `TestAppContext` to cover navigation and history, the search lifecycle, preview loading, sorting and filtering, column resizing and status reporting. `docs/testing.md` holds the conventions; `docs/PERFORMANCE.md` holds the budgets and how they are measured.

Style constraints (`Cargo.toml` lints plus `clippy.toml`): `unsafe` is denied outside the platform-binding layer, `unwrap`/`expect` warn in application code and are allowed in tests, public items need doc comments, and synchronous file reads/writes are lint-banned in app code (they must go through `services::fs` or a background task so the render thread never blocks).

---

## Translating

The single source of every interface string is [`locales/translations.json`](locales/translations.json): one entry per key, nine languages. The Portuguese text **is** the key (the code writes `t!("Copiar")`), so a key and its use cannot drift apart; placeholders (`{name}`, `{n}`) must be spelled identically in every language.

You do not need Portuguese to find a key: **[`docs/i18n.md`](docs/i18n.md)** is a generated index of every key with its English and Chinese text, sorted by English — find the sentence, and the first column is the literal to write in the code. It also lists the 17 groups whose English text is shared (`Nenhum`/`Nenhuma`/`Sem` are all `None`); those keys must stay separate or the gender and verb/noun agreement of the other languages is lost.

```powershell
python scripts/i18n_generate.py       # regenerate crates/nohrs-core/src/i18n/{strings.rs,extra.rs}
python scripts/i18n_check.py --list   # validate the JSON itself (missing languages, empty texts, placeholders)
python scripts/i18n_index.py          # regenerate docs/i18n.md
python scripts/i18n_index.py --check  # fail when the index is stale
```

Do not edit the generated files by hand; forgetting to regenerate is caught by `cargo test`.

---

## FAQ

**Windows says "Windows protected your PC".**
The installer is not code-signed. Choose "More info → Run anyway" and verify the file against `SHA256SUMS.txt` from the release page.

**It will not start, or closes immediately.**
Most often a Windows "N" edition missing Media Foundation. The installer turns the Media Feature Pack on with DISM and you need to restart; `panic.log` beside the executable has the details.

**`.rar`, `.7z` and `.iso` show nothing in the preview.**
Those need 7-Zip (an option in the installer). ZIP and the tar family are handled by the bundled HatchZip, with no 7-Zip needed.

**Whole-computer search finds nothing.**
Check, in order: the drives enabled in Settings › Search index → the exclusion rules → the index source (this app / Everything / automatic) → whether the index service is installed and running. "Rebuild now" is there too.

**Why does the portable build never offer updates?**
Automatic updates only apply to installed copies, so a build of your own is never overwritten; download a new portable archive instead.

**Where are the logs?**
Nothing is written by default; turn on Settings › About › Runtime log first. Installed: beside the executable (`nohrs.log.<date>`, `panic.log`); portable: `userdata\logs`. `LumaFiles.exe config path` confirms where the config file is.

**Where is `noh`?**
Not shipped in the installer; build it with `cargo build --release -p nohrs-cli`.

---

## Documentation index

| Document | Contents |
|---|---|
| [`docs/architecture.md`](docs/architecture.md) | Workspace layers, crate responsibilities, dependency rules |
| [`docs/config.md`](docs/config.md) | Full config reference, load order, hot reload, migration |
| [`docs/cli.md`](docs/cli.md) | `noh` in detail, and the trash ledger design |
| [`docs/explorer-essentials.md`](docs/explorer-essentials.md) | File operations, drag and drop, split view, tabs |
| [`docs/search-index-settings.md`](docs/search-index-settings.md) | The search index settings page, query syntax, exclusions |
| [`docs/search.md`](docs/search.md) | Search backends (Tantivy / ripgrep / Spotlight) and resource policy |
| [`docs/QuickDock-技术实现方案与边界约定.md`](docs/QuickDock-技术实现方案与边界约定.md) | Quick launch: implementation plan and boundaries |
| [`docs/QuickMain-设计文档.md`](docs/QuickMain-设计文档.md) | The QuickMain menu in full |
| [`docs/LumaFiles-自动启动任务-使用指南.md`](docs/LumaFiles-自动启动任务-使用指南.md) | Writing and debugging start-up tasks |
| [`docs/内链外链程序打开方式-设计文档.md`](docs/内链外链程序打开方式-设计文档.md) | Open-with rules: the decision and its implementation |
| [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md) / [`docs/size.md`](docs/size.md) | Performance budgets and binary size notes |
| [`docs/persistence.md`](docs/persistence.md) / [`docs/logging.md`](docs/logging.md) | The store and the logs |
| [`docs/testing.md`](docs/testing.md) | Testing conventions |
| [`docs/i18n.md`](docs/i18n.md) | Translation index: every key with its English and Chinese text (generated) |
| [`docs/adr/`](docs/adr) | Architecture decision records (search strategy, workspace split, dropping tokio, …) |

> Note: some documents under `docs/` were written during the macOS phase or at design time (`launcher.md`, `plugin-*.md`, `ROADMAP.md`). Their conclusions are still useful, but where platform details disagree with the current code, the code and this README win.

---

## Planned, not implemented

These have design documents in the repository but are **not** implemented. They are listed so they are not mistaken for current features:

- **Plugins (future)**: TypeScript/Python templates, temporary-panel plugins (compare/search operators, `FsLinksToLocalFiles`), dragging out to Explorer, HTTP outgoing/UDP, Plugin Store and background update notifications, signing-key rotation, and more; the implemented content/viewer/filesystem plugins and `.lfp` distribution are described under “Plugins (native WASM)” above and in [docs/wasm-plugins.md](docs/wasm-plugins.md).
- **Git / S3 pages**: placeholder views only.

---

## License

MIT, see [`LICENSE`](LICENSE).
