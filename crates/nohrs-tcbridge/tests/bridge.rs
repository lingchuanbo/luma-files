//! The bridge end to end: a real `luma-tcbridge.exe`, started by the main
//! program's side of the protocol, with the fixture plugin loaded into it.
//!
//! Together these are what milestone P0 has to prove (design document §15):
//! fields and values come through; a stop and a state notice reach the plugin;
//! a crashed bridge is restarted, one that crashes too often is disabled and
//! one that hangs is ended; unloading is orderly; and a file that is not a
//! 64-bit content plugin is refused before anything is started.
#![cfg(windows)]
// The fixtures here are plain files, written directly, and a test that cannot
// make one has nothing better to do than panic.
#![allow(clippy::disallowed_methods)]
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use nohrs_plugins::content::{
    ContentProvider, ContentState, FieldFlags, FieldKind, FieldResult, FieldValue, SortOrder,
    Substitute,
};
use nohrs_plugins::pe::{self, Machine};
use nohrs_plugins::tc::{TcContentPlugin, TcOptions, Timeouts};
use nohrs_plugins::{PluginError, PluginState};

/// The bridge program this package builds.
const BRIDGE: &str = env!("CARGO_BIN_EXE_luma-tcbridge");

/// The fixture plugin, as cargo names its DLL.
const FIXTURE: &str = "tcbridge_fixture_wdx.dll";

/// How a process ends on an access violation, which is what the fixture does
/// to itself for a `crash-` file (`NTSTATUS.h`: `STATUS_ACCESS_VIOLATION`).
const ACCESS_VIOLATION: i32 = 0xC000_0005u32 as i32;

// The fixture's fields, by index.
const SIZE: u16 = 0;
const LINES: u16 = 1;
const ON_DEMAND: u16 = 2;
const NAME: u16 = 3;
const KIND: u16 = 4;
const EMPTY: u16 = 5;
const RATIO: u16 = 6;
const DAY: u16 = 7;
const CLOCK: u16 = 8;
const STAMP: u16 = 9;
const FLAG: u16 = 10;
const DOWN: u16 = 11;
const INI: u16 = 12;
const VERSION: u16 = 13;
const PLAIN: u16 = 14;
const STATE: u16 = 15;
const STATE_PATH: u16 = 16;

/// The fixture plugin opened in a folder of its own under `target`, so that
/// the folder outlives the plugin: unloading writes a marker into it.
struct Setup {
    plugin: Arc<TcContentPlugin>,
    root: PathBuf,
    _folder: tempfile::TempDir,
}

impl Setup {
    /// Opened with time to spare, for a machine that is busy with other
    /// things.
    fn open() -> Self {
        Self::with(generous())
    }

    fn with(timeouts: Timeouts) -> Self {
        Self::with_settings("plugins/tc", timeouts)
    }

    /// Opened with its settings at `relative` under the scratch folder, so a
    /// test can name a load-time behaviour in the settings path the plugin is
    /// told about.
    fn with_settings(relative: &str, timeouts: Timeouts) -> Self {
        show_logs();
        let folder = tempfile::Builder::new()
            .prefix("bridge-test-")
            .tempdir_in(target())
            .unwrap();
        let settings = folder.path().join(relative);
        std::fs::create_dir_all(&settings).unwrap();
        let plugin = TcContentPlugin::open(fixture(), options(&settings, timeouts)).unwrap();
        assert_eq!(plugin.plugin_state(), PluginState::Starting);
        assert!(plugin.pid().is_none());
        Self {
            plugin: Arc::new(plugin),
            root: folder.path().to_path_buf(),
            _folder: folder,
        }
    }

    /// Options for opening a plugin with the settings this setup made.
    fn options(&self, timeouts: Timeouts) -> TcOptions {
        options(&self.root.join("plugins").join("tc"), timeouts)
    }

    /// The settings file the plugin was pointed at.
    fn ini(&self) -> PathBuf {
        self.root.join("plugins").join("tc").join("wincmd.ini")
    }

    /// A file of three lines, called `name`, wherever the plugin is asked
    /// about it from.
    fn file(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, b"a\nb\nc\n").unwrap();
        path
    }

    fn value(&self, file: &Path, field: u16, unit: u16, allow_slow: bool) -> FieldValue {
        match self.plugin.value(file, field, unit, allow_slow) {
            FieldResult::Value(value) => value,
            other => panic!("field {field} of {} came back as {other:?}", file.display()),
        }
    }
}

fn options(settings: &Path, timeouts: Timeouts) -> TcOptions {
    TcOptions {
        ini_name: settings.join("wincmd.ini"),
        bridge: Some(PathBuf::from(BRIDGE)),
        timeouts,
    }
}

/// Waits that let a slow machine pass and a real hang fail.
fn generous() -> Timeouts {
    Timeouts {
        fast_value: Duration::from_secs(10),
        slow_value: Duration::from_secs(20),
        call: Duration::from_secs(30),
        handshake: Duration::from_secs(60),
        stall: Duration::from_secs(60),
        unload: Duration::from_secs(10),
    }
}

/// The build's output folder: two up from a test program in `target\debug\deps`.
fn target() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Puts what the host logs, and what the bridges print, where `--nocapture`
/// shows it. Once for the whole test program.
fn show_logs() {
    static SHOWN: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    SHOWN.get_or_init(|| {
        let shown = tracing_subscriber::fmt()
            .with_env_filter("lumafiles::plugin=debug")
            .with_test_writer()
            .try_init();
        // Another test got there first: the logs are shown either way.
        drop(shown);
    });
}

/// The fixture plugin's DLL, wherever cargo put it.
fn fixture() -> PathBuf {
    let out = target();
    [
        out.join(FIXTURE),
        out.join("deps").join(FIXTURE),
        out.join("deps").join(format!("lib{FIXTURE}")),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
    .unwrap_or_else(|| {
        panic!(
            "{FIXTURE} is not built under {}; build it with `cargo build -p nohrs-tcbridge-fixture`",
            out.display()
        )
    })
}

/// Waits until `done`, or fails after `limit`.
fn wait_for(done: impl Fn() -> bool, what: &str, limit: Duration) {
    let deadline = Instant::now() + limit;
    while !done() {
        if Instant::now() > deadline {
            panic!("gave up waiting for {what}");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// `path` as it would be typed from where this test program stands: `..` for
/// every folder between the two, then the rest. Both are on the same drive.
fn relative_from_here(path: &Path) -> PathBuf {
    let here = std::env::current_dir().unwrap();
    // The drive and the root are not folders to come down from.
    let between = here.components().count() - 2;
    let mut relative = PathBuf::new();
    for _ in 0..between {
        relative.push("..");
    }
    relative.extend(path.components().skip(2));
    relative
}

/// An executable file for `machine`: a DOS header, and a PE header saying it
/// was built for `machine`.
fn executable(machine: u16) -> Vec<u8> {
    let mut bytes = vec![0u8; 0x80 + 6];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    bytes[0x84..].copy_from_slice(&machine.to_le_bytes());
    bytes
}

/// A copy of `from` in which every occurrence of the export name `name` is
/// renamed, so that the copy no longer has it.
fn patch(from: &Path, to: &Path, name: &[u8], renamed: &[u8]) {
    assert_eq!(name.len(), renamed.len());
    let mut bytes = std::fs::read(from).unwrap();
    let occurrences = bytes
        .windows(name.len())
        .filter(|window| *window == name)
        .count();
    assert!(
        occurrences > 0,
        "{} does not export {:?}",
        from.display(),
        name
    );
    let mut at = 0;
    while let Some(found) = bytes[at..]
        .windows(name.len())
        .position(|window| window == name)
    {
        bytes[at + found..at + found + name.len()].copy_from_slice(renamed);
        at += found + name.len();
    }
    std::fs::write(to, bytes).unwrap();
}

#[test]
fn fields_come_from_the_plugin_with_units_choices_flags_and_sort_order() {
    let setup = Setup::open();
    let fields = setup.plugin.fields().unwrap();
    let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "size",
            "lines",
            "ondemand",
            "name",
            "kind",
            "empty",
            "ratio",
            "day",
            "clock",
            "stamp",
            "flag",
            "down",
            "ini",
            "version",
            "plain",
            "state",
            "statepath",
        ]
    );
    let size = &fields[usize::from(SIZE)];
    assert_eq!(size.kind, FieldKind::Int64);
    assert_eq!(size.units, ["bytes", "kbytes", "Mbytes"]);
    assert_eq!(
        size.flags,
        FieldFlags {
            substitute: Some(Substitute::Size),
            ..FieldFlags::default()
        }
    );
    let kind = &fields[usize::from(KIND)];
    assert_eq!(kind.kind, FieldKind::Choice);
    assert!(kind.units.is_empty());
    assert_eq!(kind.choices, ["File", "Folder"]);
    assert_eq!(
        fields[usize::from(STAMP)].flags.substitute,
        Some(Substitute::DateTime)
    );
    assert!(fields[usize::from(FLAG)].flags.edit);
    assert_eq!(fields[usize::from(DOWN)].sort_order, SortOrder::Descending);
    assert_eq!(setup.plugin.default_sort(DOWN), SortOrder::Descending);
    assert_eq!(setup.plugin.default_sort(SIZE), SortOrder::Ascending);
    assert_eq!(setup.plugin.plugin_state(), PluginState::Ready);
}

#[test]
fn values_of_every_kind_come_through() {
    let setup = Setup::open();
    let file = setup.file("note.txt");
    assert_eq!(setup.value(&file, SIZE, 0, false), FieldValue::Int64(6));
    assert_eq!(setup.value(&file, SIZE, 1, false), FieldValue::Int64(0));
    assert_eq!(
        setup.value(&file, NAME, 0, false),
        FieldValue::Text("note.txt".into())
    );
    assert_eq!(
        setup.value(&file, KIND, 0, false),
        FieldValue::Text("File".into())
    );
    assert_eq!(
        setup.plugin.value(&file, EMPTY, 0, false),
        FieldResult::Empty
    );
    assert_eq!(
        setup.value(&file, RATIO, 0, false),
        FieldValue::Float {
            value: 0.5,
            text: Some("1:2".into())
        }
    );
    assert_eq!(
        setup.value(&file, DAY, 0, false),
        FieldValue::Date {
            year: 2024,
            month: 1,
            day: 2
        }
    );
    assert_eq!(
        setup.value(&file, CLOCK, 0, false),
        FieldValue::Time {
            hour: 3,
            minute: 4,
            second: 5
        }
    );
    assert_eq!(
        setup.value(&file, STAMP, 0, false),
        FieldValue::DateTime(130_000_000_000_000_000)
    );
    assert_eq!(setup.value(&file, FLAG, 0, false), FieldValue::Bool(true));
    assert_eq!(setup.value(&file, DOWN, 7, false), FieldValue::Int32(7));
    assert_eq!(
        setup.value(&file, VERSION, 0, false),
        FieldValue::Text("2.12".into())
    );
    assert_eq!(
        setup.value(&file, PLAIN, 0, false),
        FieldValue::Text("plain ansi".into())
    );
}

#[test]
fn slow_fields_are_asked_again_and_on_demand_fields_only_when_allowed() {
    let setup = Setup::open();
    let file = setup.file("note.txt");
    assert_eq!(
        setup.plugin.value(&file, LINES, 0, false),
        FieldResult::Delayed
    );
    assert_eq!(
        setup.plugin.value(&file, ON_DEMAND, 0, false),
        FieldResult::OnDemand
    );
    assert_eq!(
        setup.plugin.value(&file, LINES, 0, true),
        FieldResult::Value(FieldValue::Text("3".into()))
    );
    assert_eq!(
        setup.plugin.value(&file, ON_DEMAND, 0, true),
        FieldResult::Value(FieldValue::Text("demanded".into()))
    );
}

#[test]
fn a_quick_call_that_takes_too_long_counts_as_delayed() {
    let mut timeouts = generous();
    timeouts.fast_value = Duration::from_millis(300);
    // Long enough that a cold bridge start cannot trip it; the fixture hangs
    // for two minutes, so the test still sees the bridge ended.
    timeouts.stall = Duration::from_secs(6);
    let setup = Setup::with(timeouts);
    let file = setup.file("hang-note.txt");
    // The fixture ignores the quick pass here and sleeps. The host's own clock
    // turns that into "ask again slowly" — and, since nothing more comes from
    // the bridge, ends it.
    assert_eq!(
        setup.plugin.value(&file, NAME, 0, false),
        FieldResult::Delayed
    );
    wait_for(
        || matches!(setup.plugin.plugin_state(), PluginState::Crashed { .. }),
        "the stuck bridge to be ended",
        Duration::from_secs(20),
    );
}

#[test]
fn missing_files_unknown_fields_and_strange_answers_are_told_apart() {
    let setup = Setup::open();
    let missing = setup.root.join("fail-note.txt");
    assert_eq!(
        setup.plugin.value(&missing, LINES, 0, true),
        FieldResult::FileError
    );
    let file = setup.file("note.txt");
    assert_eq!(
        setup.plugin.value(&file, 99, 0, true),
        FieldResult::NoSuchField
    );
    let weird = setup.file("weird-note.txt");
    let strange = setup.plugin.value(&weird, NAME, 0, false);
    assert!(
        matches!(strange, FieldResult::Err(PluginError::Other(_))),
        "{strange:?}"
    );
}

#[test]
fn a_stop_reaches_the_plugin_while_a_value_call_is_running() {
    let setup = Setup::open();
    let stop = setup.file("stop-note.txt");
    let asking = {
        let plugin = Arc::clone(&setup.plugin);
        let stop = stop.clone();
        thread::spawn(move || plugin.value(&stop, LINES, 0, true))
    };
    // The stop only lands once the call is inside the plugin, and the fixture
    // clears its stop flag when the value call starts; so the stop is repeated
    // until the call finishes rather than sent once after a guessed sleep.
    let started = Instant::now();
    while !asking.is_finished() && started.elapsed() < Duration::from_secs(20) {
        setup.plugin.stop(&stop);
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(asking.join().unwrap(), FieldResult::Empty);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the stop took {:?} to arrive",
        started.elapsed()
    );
}

#[test]
fn the_plugin_is_told_where_its_settings_are_and_what_the_user_does() {
    let setup = Setup::open();
    let file = setup.file("note.txt");
    let ini = setup.ini();
    assert_eq!(
        setup.value(&file, INI, 0, false),
        FieldValue::Text(ini.to_str().unwrap().into())
    );
    assert_eq!(setup.value(&file, STATE, 0, false), FieldValue::Int32(-1));
    let folder = setup.root.join("folder");
    setup.plugin.state(ContentState::ReadNewDir, &folder);
    setup.plugin.state(ContentState::ShowHint, &file);
    assert_eq!(setup.value(&file, STATE, 0, false), FieldValue::Int32(4));
    assert_eq!(
        setup.value(&file, STATE_PATH, 0, false),
        FieldValue::Text(file.to_str().unwrap().into())
    );
    assert_eq!(
        setup.plugin.detect_string().as_deref(),
        Some("EXT=\"TXT\" | EXT=\"FIX\"")
    );
}

#[test]
fn a_plugin_and_settings_named_by_relative_paths_mean_the_same_to_the_bridge() {
    let setup = Setup::open();
    // The bridge is another process: what it is given has to be full paths,
    // whoever gives them.
    let relative = relative_from_here(&fixture());
    assert!(relative.is_relative(), "{}", relative.display());
    let options = TcOptions {
        ini_name: relative_from_here(&setup.ini()),
        ..setup.options(generous())
    };
    let plugin = TcContentPlugin::open(&relative, options).unwrap();
    assert_eq!(plugin.dll(), fixture());
    let file = setup.file("note.txt");
    assert_eq!(plugin.fields().unwrap().len(), 17);
    assert_eq!(
        plugin.value(&file, INI, 0, false),
        FieldResult::Value(FieldValue::Text(setup.ini().to_str().unwrap().into()))
    );
}

#[test]
fn a_bridge_killed_on_purpose_is_booked_and_the_next_call_starts_a_new_one() {
    let setup = Setup::open();
    let file = setup.file("note.txt");
    // Nothing has been started, so there is nothing to end.
    assert!(setup.plugin.kill_bridge().is_none());
    assert_eq!(
        setup.plugin.value(&file, NAME, 0, false),
        FieldResult::Value(FieldValue::Text("note.txt".into()))
    );
    let first = setup.plugin.pid().unwrap();
    let ended = setup.plugin.kill_bridge().unwrap();
    assert_eq!(ended.code(), Some(1));
    // Booked by the time the call returns, so the state can be asked at once.
    assert!(setup.plugin.pid().is_none());
    assert!(matches!(
        setup.plugin.plugin_state(),
        PluginState::Crashed {
            count: 1,
            last: Some(_)
        }
    ));
    assert_eq!(
        setup.plugin.value(&file, NAME, 0, false),
        FieldResult::Value(FieldValue::Text("note.txt".into()))
    );
    assert_ne!(setup.plugin.pid(), Some(first));
}

#[test]
fn calls_from_many_threads_are_all_answered() {
    let setup = Setup::open();
    let file = setup.file("note.txt");
    let asking: Vec<_> = (0..8u16)
        .map(|worker| {
            let plugin = Arc::clone(&setup.plugin);
            let file = file.clone();
            thread::spawn(move || {
                (0..40u16)
                    .map(|round| plugin.value(&file, DOWN, worker * 100 + round, false))
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    for (worker, answers) in asking.into_iter().enumerate() {
        for (round, answer) in answers.join().unwrap().into_iter().enumerate() {
            assert_eq!(
                answer,
                FieldResult::Value(FieldValue::Int32(worker as i32 * 100 + round as i32))
            );
        }
    }
}

#[test]
fn a_crash_ends_the_bridge_and_the_next_call_starts_a_new_one() {
    let setup = Setup::open();
    assert_eq!(setup.plugin.fields().unwrap().len(), 17);
    let first = setup.plugin.pid().unwrap();
    let crash = setup.file("crash-note.txt");
    assert_eq!(
        setup.plugin.value(&crash, NAME, 0, false),
        FieldResult::Err(PluginError::Crashed)
    );
    assert!(matches!(
        setup.plugin.plugin_state(),
        PluginState::Crashed {
            count: 1,
            last: Some(_)
        }
    ));
    assert_eq!(
        setup.plugin.exit_status().map(|status| status.code()),
        Some(Some(ACCESS_VIOLATION))
    );
    assert!(setup.plugin.pid().is_none());

    // The fields belonged to the bridge that died, so they are asked for again.
    assert_eq!(setup.plugin.fields().unwrap().len(), 17);
    let second = setup.plugin.pid().unwrap();
    assert_ne!(first, second);
    assert_eq!(setup.plugin.plugin_state(), PluginState::Ready);
}

#[test]
fn a_crash_while_loading_is_counted_once() {
    // The fixture dies inside `ContentSetDefaultParams` when the settings path
    // tells it to (`crash-on-load`). Only the reader thread sees that end, and
    // the starting call sees it too; it has to be one crash, not two.
    let setup = Setup::with_settings("plugins/tc/crash-on-load", generous());
    let error = setup.plugin.fields().unwrap_err();
    assert!(matches!(error, PluginError::Crashed), "{error:?}");
    assert!(
        matches!(
            setup.plugin.plugin_state(),
            PluginState::Crashed {
                count: 1,
                last: Some(_)
            }
        ),
        "{:?}",
        setup.plugin.plugin_state()
    );

    // A second attempt is a second crash; a double-booked first one would
    // already have disabled the plugin here.
    let error = setup.plugin.fields().unwrap_err();
    assert!(matches!(error, PluginError::Crashed), "{error:?}");
    assert!(
        matches!(
            setup.plugin.plugin_state(),
            PluginState::Crashed { count: 2, .. }
        ),
        "{:?}",
        setup.plugin.plugin_state()
    );
}

#[test]
fn a_slow_load_is_a_timeout_not_a_delayed_field() {
    // The fixture dawdles inside `ContentSetDefaultParams` for 1.5 s when the
    // settings path says `slow-load`; with a short call budget the quick value
    // call has to report that timeout, not pretend the field is merely slow.
    let mut timeouts = generous();
    timeouts.call = Duration::from_millis(400);
    let setup = Setup::with_settings("plugins/tc/slow-load", timeouts);
    let file = setup.file("note.txt");
    let answer = setup.plugin.value(&file, NAME, 0, false);
    assert!(
        matches!(
            answer,
            FieldResult::Err(PluginError::Timeout {
                call: "ContentSetDefaultParams",
                ..
            })
        ),
        "{answer:?}"
    );
    assert!(
        matches!(
            setup.plugin.plugin_state(),
            PluginState::Crashed { count: 1, .. }
        ),
        "{:?}",
        setup.plugin.plugin_state()
    );
}

#[test]
fn three_crashes_in_ten_minutes_leave_the_plugin_disabled() {
    let setup = Setup::open();
    let crash = setup.file("crash-note.txt");
    for count in 1..3 {
        assert_eq!(
            setup.plugin.value(&crash, NAME, 0, false),
            FieldResult::Err(PluginError::Crashed)
        );
        assert!(
            matches!(
                setup.plugin.plugin_state(),
                PluginState::Crashed { count: seen, .. } if seen == count
            ),
            "after {count} crashes: {:?}",
            setup.plugin.plugin_state()
        );
    }
    assert_eq!(
        setup.plugin.value(&crash, NAME, 0, false),
        FieldResult::Err(PluginError::Crashed)
    );
    assert_eq!(setup.plugin.plugin_state(), PluginState::Disabled);
    assert_eq!(
        setup.plugin.fields().unwrap_err().to_string(),
        "the plugin is disabled: its process ended three times in ten minutes"
    );
    assert!(setup.plugin.pid().is_none());

    setup.plugin.re_enable();
    assert_eq!(setup.plugin.plugin_state(), PluginState::Starting);
    assert_eq!(setup.plugin.fields().unwrap().len(), 17);
    assert_eq!(setup.plugin.plugin_state(), PluginState::Ready);
}

#[test]
fn a_bridge_that_stops_answering_is_ended_and_booked_as_a_crash() {
    let mut timeouts = generous();
    timeouts.slow_value = Duration::from_millis(500);
    timeouts.stall = Duration::from_secs(6);
    let setup = Setup::with(timeouts);
    setup.plugin.fields().unwrap();
    let first = setup.plugin.pid().unwrap();
    let hang = setup.file("hang-note.txt");
    assert_eq!(
        setup.plugin.value(&hang, NAME, 0, true),
        FieldResult::Err(PluginError::Timeout {
            call: "ContentGetValue",
            after: Duration::from_millis(500)
        })
    );
    wait_for(
        || setup.plugin.pid().is_none(),
        "the bridge that stopped answering to be ended",
        Duration::from_secs(20),
    );
    assert!(matches!(
        setup.plugin.plugin_state(),
        PluginState::Crashed { count: 1, .. }
    ));
    // Ended by the host, which asks for exit code 1.
    assert_eq!(
        setup.plugin.exit_status().map(|status| status.code()),
        Some(Some(1))
    );
    setup.plugin.fields().unwrap();
    assert_ne!(setup.plugin.pid(), Some(first));
}

#[test]
fn unloading_lets_the_plugin_leave_first_and_ends_the_process() {
    let setup = Setup::open();
    setup.plugin.fields().unwrap();
    let running = setup.plugin.pid().unwrap();
    let status = setup.plugin.shutdown().unwrap();
    assert!(status.success(), "{status}");
    let marker = std::fs::read_to_string(format!("{}.unloaded", setup.ini().display())).unwrap();
    assert_eq!(marker, "unloaded\n");
    assert!(setup.plugin.pid().is_none());
    assert_eq!(setup.plugin.plugin_state(), PluginState::Starting);
    assert_eq!(setup.plugin.exit_status(), Some(status));

    // Stopped is not gone: the next call brings a bridge up again.
    setup.plugin.fields().unwrap();
    assert_ne!(setup.plugin.pid(), Some(running));
}

#[test]
fn files_that_are_not_x64_plugins_are_refused_before_anything_starts() {
    let setup = Setup::open();
    let x86 = setup.root.join("x86.wdx");
    std::fs::write(&x86, executable(0x014c)).unwrap();
    assert_eq!(pe::machine(&x86).unwrap(), Machine::X86);
    assert_eq!(
        TcContentPlugin::open(&x86, setup.options(generous())).unwrap_err(),
        PluginError::NotSupported
    );

    let arm = setup.root.join("arm.wdx64");
    std::fs::write(&arm, executable(0xaa64)).unwrap();
    assert_eq!(pe::machine(&arm).unwrap(), Machine::Other(0xaa64));
    assert_eq!(
        TcContentPlugin::open(&arm, setup.options(generous())).unwrap_err(),
        PluginError::NotSupported
    );

    let notes = setup.root.join("notes.txt");
    std::fs::write(
        &notes,
        b"not a program at all, and longer than a DOS header by far",
    )
    .unwrap();
    assert!(matches!(
        TcContentPlugin::open(&notes, setup.options(generous())).unwrap_err(),
        PluginError::Other(_)
    ));
    assert_eq!(
        TcContentPlugin::open(setup.root.join("missing.wdx64"), setup.options(generous()))
            .unwrap_err(),
        PluginError::NotFound
    );
}

#[test]
fn plugins_without_the_needed_exports_are_refused_by_the_bridge() {
    let setup = Setup::open();
    // Copies of the fixture with one export renamed in the file.
    let ansi_only = setup.root.join("ansi-only.wdx64");
    patch(
        &fixture(),
        &ansi_only,
        b"ContentGetValueW\0",
        b"ContentGetValueV\0",
    );
    let plugin = TcContentPlugin::open(&ansi_only, setup.options(generous())).unwrap();
    let refused = plugin.fields().unwrap_err();
    assert!(refused.to_string().contains("ANSI"), "{refused}");
    // Refused outright is not a crash: nothing is held against the plugin.
    assert_eq!(plugin.plugin_state(), PluginState::Starting);
    assert!(plugin.pid().is_none());

    let no_fields = setup.root.join("no-fields.wdx64");
    patch(
        &fixture(),
        &no_fields,
        b"ContentGetSupportedField\0",
        b"XontentGetSupportedField\0",
    );
    let plugin = TcContentPlugin::open(&no_fields, setup.options(generous())).unwrap();
    let refused = plugin.fields().unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("not a Total Commander content plugin"),
        "{refused}"
    );
    assert_eq!(plugin.plugin_state(), PluginState::Starting);
}

#[test]
fn a_program_that_is_not_the_bridge_fails_the_handshake() {
    let Some(system) = std::env::var_os("SystemRoot") else {
        return;
    };
    // A program that pays no attention to its arguments and leaves at once.
    let stand_in = PathBuf::from(system).join("System32").join("hostname.exe");
    if !stand_in.is_file() {
        return;
    }
    let setup = Setup::open();
    let mut options = setup.options(generous());
    options.bridge = Some(stand_in);
    let plugin = TcContentPlugin::open(fixture(), options).unwrap();
    assert_eq!(plugin.fields().unwrap_err(), PluginError::Crashed);
    assert!(matches!(
        plugin.plugin_state(),
        PluginState::Crashed { count: 1, .. }
    ));
}

#[test]
fn timings_are_reported() {
    let setup = Setup::open();
    let file = setup.file("note.txt");
    let started = Instant::now();
    let cold = setup.plugin.ping().unwrap();
    println!(
        "cold start, handshake, loading and first ping: {cold:?} ({:?} from the first call)",
        started.elapsed()
    );
    let mut pings: Vec<Duration> = (0..200).map(|_| setup.plugin.ping().unwrap()).collect();
    pings.sort();
    let mut values: Vec<Duration> = (0..500)
        .map(|_| {
            let started = Instant::now();
            assert_eq!(
                setup.plugin.value(&file, SIZE, 0, false),
                FieldResult::Value(FieldValue::Int64(6))
            );
            started.elapsed()
        })
        .collect();
    values.sort();
    println!("ping round trip: median {:?}", pings[pings.len() / 2]);
    println!("value round trip: median {:?}", values[values.len() / 2]);
}
