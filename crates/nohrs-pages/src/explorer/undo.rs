//! Undo (Ctrl+Z) and redo (Ctrl+Y) for the operations the explorer did.
//!
//! Windows' own undo stack is not scriptable, so each operation records what it
//! changed and the inverse is run from that record: renames, new folders, pasted
//! copies and moves, and items sent to the trash. The stack lives for the run of
//! the program (as Explorer's does), keeps [`CAPACITY`] steps, and a new
//! operation drops whatever could have been redone.
//!
//! Everything here runs off the window's thread: [`run`] is blocking filesystem
//! work, and the pane calls it through `cx.background_spawn`.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use nohrs_core::errors::Error;
use nohrs_core::{t, tf};
use nohrs_services::fs::ops;
use nohrs_services::fs::trash::{self, Ledger as TrashLedger};

use gpui::{AppContext as _, Context};

use super::state::ExplorerPane;
use super::types::StatusLevel;

/// How many operations the stack keeps, as Explorer's own does.
const CAPACITY: usize = 50;

/// What an operation did, for a menu entry that names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Renamed,
    Created,
    Copied,
    Moved,
    Recycled,
}

/// A copy or a move, which undo treats differently: a copy is taken away, a
/// move is carried back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferKind {
    Copy,
    Move,
}

/// One step on the stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    /// A rename in place: `from` is the path before, `to` the path after.
    Renamed { from: PathBuf, to: PathBuf },
    /// New folders this program made.
    Created { paths: Vec<PathBuf> },
    /// Pasted entries and where they went.
    Transferred {
        kind: TransferKind,
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    /// Files the organizer moved, and the folders it had to create for them.
    /// Undo carries the files back, then takes those folders away while they
    /// are still empty; redo creates them and moves the files again.
    Organized {
        pairs: Vec<(PathBuf, PathBuf)>,
        created_dirs: Vec<PathBuf>,
    },
    /// Items sent to the trash, by their original paths.
    Recycled { paths: Vec<PathBuf> },
}

impl Op {
    /// What the operation was, for the menu's label.
    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::Renamed { .. } => Kind::Renamed,
            Self::Created { .. } => Kind::Created,
            Self::Transferred {
                kind: TransferKind::Copy,
                ..
            } => Kind::Copied,
            Self::Transferred {
                kind: TransferKind::Move,
                ..
            } => Kind::Moved,
            Self::Organized { .. } => Kind::Moved,
            Self::Recycled { .. } => Kind::Recycled,
        }
    }
}

/// The name a menu shows for a kind of operation ("撤销：删除").
pub(crate) fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Renamed => t!("Renomeação"),
        Kind::Created => t!("Criação"),
        Kind::Copied => t!("Cópia"),
        Kind::Moved => t!("Movimentação"),
        Kind::Recycled => t!("Exclusão"),
    }
}

#[derive(Default)]
struct Stacks {
    undo: Vec<Op>,
    redo: Vec<Op>,
}

fn stacks() -> &'static Mutex<Stacks> {
    static STACKS: OnceLock<Mutex<Stacks>> = OnceLock::new();
    STACKS.get_or_init(|| Mutex::new(Stacks::default()))
}

fn lock() -> std::sync::MutexGuard<'static, Stacks> {
    stacks()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Records an operation the user just did; whatever could have been redone is
/// gone, as in Explorer.
pub(crate) fn record(op: Op) {
    let mut stacks = lock();
    stacks.undo.push(op);
    if stacks.undo.len() > CAPACITY {
        stacks.undo.remove(0);
    }
    stacks.redo.clear();
}

/// What a menu would say for Ctrl+Z and Ctrl+Y: the kinds on top of either
/// stack, or `None` when there is nothing.
pub(crate) fn labels() -> (Option<Kind>, Option<Kind>) {
    let stacks = lock();
    (
        stacks.undo.last().map(Op::kind),
        stacks.redo.last().map(Op::kind),
    )
}

/// Takes the operation Ctrl+Z (`undo`) or Ctrl+Y would run.
pub(crate) fn take(undo: bool) -> Option<Op> {
    let mut stacks = lock();
    if undo {
        stacks.undo.pop()
    } else {
        stacks.redo.pop()
    }
}

/// Puts `op` where it belongs after a run: on the opposite stack when it worked,
/// back on its own when it did not (a failure must not be lost).
pub(crate) fn finish(op: Op, was_undo: bool, done: bool) {
    let mut stacks = lock();
    if was_undo && done {
        stacks.redo.push(op);
        if stacks.redo.len() > CAPACITY {
            stacks.redo.remove(0);
        }
    } else if was_undo {
        stacks.undo.push(op);
    } else if done {
        stacks.undo.push(op);
        if stacks.undo.len() > CAPACITY {
            stacks.undo.remove(0);
        }
    } else {
        stacks.redo.push(op);
    }
}

/// Runs the inverse of `op` (`undo`) or the operation again, returning one
/// message per thing that could not be done.
pub(crate) fn run(op: &Op, undo: bool, ledger: &TrashLedger) -> Vec<String> {
    match op {
        Op::Renamed { from, to } => {
            let (source, destination) = if undo { (to, from) } else { (from, to) };
            let Some(name) = destination.file_name() else {
                return vec![tf!(
                    "Não foi possível renomear: {error}",
                    error = "the path has no name"
                )];
            };
            match ops::rename_in_place(source, &name.to_string_lossy()) {
                Ok(_) => Vec::new(),
                Err(error) => vec![tf!(
                    "Não foi possível renomear: {error}",
                    error = format!("{}: {error}", source.display())
                )],
            }
        }
        Op::Created { paths } => {
            if undo {
                remove_created(paths)
            } else {
                recreate(paths)
            }
        }
        Op::Transferred { kind, pairs } => {
            let mut failures = Vec::new();
            for (source, destination) in pairs {
                let result = match (undo, kind) {
                    // Undoing a copy takes the copy away; undoing a move carries
                    // it back to where it was.
                    (true, TransferKind::Copy) => remove_path(destination),
                    (true, TransferKind::Move) => {
                        claim(ops::move_path_no_replace(destination, source)).map(|_| ())
                    }
                    (false, TransferKind::Copy) => {
                        claim(ops::copy_path_no_replace(source, destination))
                    }
                    (false, TransferKind::Move) => {
                        claim(ops::move_path_no_replace(source, destination)).map(|_| ())
                    }
                };
                if let Err(error) = result {
                    failures.push(format!("{}: {error}", source.display()));
                }
            }
            failures
        }
        Op::Organized {
            pairs,
            created_dirs,
        } => {
            let mut failures = Vec::new();
            if undo {
                for (source, destination) in pairs {
                    if let Err(error) = ops::move_path_no_replace(destination, source) {
                        failures.push(format!("{}: {error}", destination.display()));
                    }
                }
                for dir in created_dirs.iter().rev() {
                    match std::fs::remove_dir(dir) {
                        Ok(()) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::NotFound
                                    | std::io::ErrorKind::DirectoryNotEmpty
                            ) => {}
                        Err(error) => failures.push(format!("{}: {error}", dir.display())),
                    }
                }
            } else {
                for dir in created_dirs {
                    if let Err(error) = std::fs::create_dir_all(dir) {
                        failures.push(format!("{}: {error}", dir.display()));
                    }
                }
                for (source, destination) in pairs {
                    if let Err(error) = ops::move_path_no_replace(source, destination) {
                        failures.push(format!("{}: {error}", source.display()));
                    }
                }
            }
            failures
        }
        Op::Recycled { paths } => {
            if undo {
                restore_from_trash(paths, ledger)
            } else {
                trash_again(paths, ledger)
            }
        }
    }
}

fn remove_created(paths: &[PathBuf]) -> Vec<String> {
    let mut failures = Vec::new();
    for path in paths {
        // A folder made by "new folder" is only taken away while it is still
        // empty: anything the person put in it is not ours to delete.
        let result = match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => std::fs::remove_dir(path).map_err(Error::from),
            Ok(_) => std::fs::remove_file(path).map_err(Error::from),
            Err(error) => Err(Error::from(error)),
        };
        if let Err(error) = result
            && !matches!(error, Error::Io(ref io) if io.kind() == std::io::ErrorKind::NotFound)
        {
            failures.push(format!("{}: {error}", path.display()));
        }
    }
    failures
}

fn recreate(paths: &[PathBuf]) -> Vec<String> {
    let mut failures = Vec::new();
    for path in paths {
        if let Err(error) = std::fs::create_dir_all(path) {
            failures.push(format!("{}: {error}", path.display()));
        }
    }
    failures
}

// Removes one entry: a file, a symlink, or a whole folder. Only called for a
// path this program made (a pasted copy or a new folder).
fn remove_path(path: &Path) -> Result<(), Error> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(path).map_err(Error::from),
        Ok(_) => std::fs::remove_file(path).map_err(Error::from),
        Err(error) => Err(Error::from(error)),
    }
}

// A claim's failure is not an `Error`; the message is what the status bar shows.
fn claim<T>(result: ops::ClaimResult<T>) -> Result<T, Error> {
    result.map_err(|failure| Error::Other(failure.to_string()))
}

fn store_for(ledger: &TrashLedger) -> Result<Box<dyn trash::Store>, Error> {
    trash::default_store(|| match ledger {
        TrashLedger::Ours(shared) => Ok(shared.clone()),
        _ => Err(Error::Other("the trash ledger is not open".to_string())),
    })
}

fn restore_from_trash(paths: &[PathBuf], ledger: &TrashLedger) -> Vec<String> {
    let paths = paths.to_vec();
    let ledger = ledger.clone();
    // The `trash` crate starts COM on its thread: it runs on one of its own.
    trash::on_own_thread(move || {
        let mut failures = Vec::new();
        let mut store = match store_for(&ledger) {
            Ok(store) => store,
            Err(error) => {
                return Ok(paths
                    .iter()
                    .map(|path| format!("{}: {error}", path.display()))
                    .collect());
            }
        };
        let items = match store.list() {
            Ok(items) => items,
            Err(error) => {
                return Ok(paths
                    .iter()
                    .map(|path| format!("{}: {error}", path.display()))
                    .collect());
            }
        };
        for path in &paths {
            let item = items.iter().find(|item| &item.original_path == path);
            match item {
                Some(item) => {
                    if let Err(error) = store.restore(item) {
                        failures.push(tf!(
                            "Não foi possível restaurar: {error}",
                            error = format!("{}: {error}", path.display())
                        ));
                    }
                }
                None => failures.push(tf!(
                    "Não está mais na Lixeira: {name}",
                    name = path.display()
                )),
            }
        }
        Ok(failures)
    })
    .unwrap_or_else(|error| vec![error.to_string()])
}

fn trash_again(paths: &[PathBuf], ledger: &TrashLedger) -> Vec<String> {
    let record = match ledger.to_record() {
        Ok(record) => record,
        Err(error) => {
            return paths
                .iter()
                .map(|path| format!("{}: {error}", path.display()))
                .collect();
        }
    };
    ops::trash_paths(paths, record)
        .into_iter()
        .map(|(path, error)| format!("{}: {error}", path.display()))
        .collect()
}

impl ExplorerPane {
    /// Ctrl+Z: undoes the most recent operation, off the window's thread.
    pub(crate) fn undo(&mut self, cx: &mut Context<Self>) {
        self.run_history(true, cx);
    }

    /// Ctrl+Y: runs the most recently undone operation again.
    pub(crate) fn redo(&mut self, cx: &mut Context<Self>) {
        self.run_history(false, cx);
    }

    fn run_history(&mut self, was_undo: bool, cx: &mut Context<Self>) {
        use nohrs_core::telemetry::LogErr as _;

        let Some(op) = take(was_undo) else {
            self.set_status(
                StatusLevel::Info,
                if was_undo {
                    t!("Nada para desfazer.").to_string()
                } else {
                    t!("Nada para refazer.").to_string()
                },
            );
            cx.notify();
            return;
        };
        let label = kind_label(op.kind());
        let ledger = self.trash_ledger.clone();
        let finished = op.clone();
        let task = cx.background_spawn(async move { run(&op, was_undo, &ledger) });
        cx.spawn(async move |this, cx| {
            let failures = task.await;
            finish(finished, was_undo, failures.is_empty());
            this.update(cx, |pane, cx| {
                pane.reload(cx);
                match failures.first() {
                    None => pane.set_status(
                        StatusLevel::Info,
                        if was_undo {
                            tf!("Desfeito: {action}", action = label)
                        } else {
                            tf!("Refeito: {action}", action = label)
                        },
                    ),
                    Some(failure) => pane.set_status(StatusLevel::Error, failure.clone()),
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}

#[cfg(test)]
pub(crate) fn forget() {
    let mut stacks = lock();
    stacks.undo.clear();
    stacks.redo.clear();
}

#[cfg(test)]
mod tests {
    // The fixtures write into a temporary folder directly; the synchronous-fs
    // ban targets app code.
    #![allow(clippy::disallowed_methods)]

    use super::*;

    // The `KeptByOs` ledger is what Windows uses: nothing here writes to it.
    fn ledger() -> TrashLedger {
        TrashLedger::KeptByOs
    }

    #[test]
    fn a_rename_undoes_and_redoes_itself() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("a.txt");
        let to = dir.path().join("b.txt");
        std::fs::write(&from, "a").unwrap();
        std::fs::rename(&from, &to).unwrap();

        let op = Op::Renamed {
            from: from.clone(),
            to: to.clone(),
        };
        assert!(run(&op, true, &ledger()).is_empty());
        assert!(from.exists() && !to.exists(), "the old name is back");

        assert!(run(&op, false, &ledger()).is_empty());
        assert!(to.exists() && !from.exists(), "the new name is back");
    }

    #[test]
    fn a_created_folder_goes_away_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let created = dir.path().join("new");
        std::fs::create_dir(&created).unwrap();

        let op = Op::Created {
            paths: vec![created.clone()],
        };
        assert!(run(&op, true, &ledger()).is_empty());
        assert!(!created.exists(), "the new folder is gone");

        assert!(run(&op, false, &ledger()).is_empty());
        assert!(created.is_dir(), "the new folder is back");
    }

    #[test]
    fn a_created_folder_that_is_no_longer_empty_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let created = dir.path().join("new");
        std::fs::create_dir(&created).unwrap();
        std::fs::write(created.join("keep.txt"), "keep").unwrap();

        let op = Op::Created {
            paths: vec![created.clone()],
        };
        let failures = run(&op, true, &ledger());
        assert_eq!(1, failures.len());
        assert!(created.join("keep.txt").exists(), "nothing was deleted");
    }

    #[test]
    fn a_pasted_copy_is_taken_away_and_pasted_again() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        let destination = dir.path().join("copy.txt");
        std::fs::write(&source, "mine").unwrap();
        std::fs::copy(&source, &destination).unwrap();

        let op = Op::Transferred {
            kind: TransferKind::Copy,
            pairs: vec![(source.clone(), destination.clone())],
        };
        assert!(run(&op, true, &ledger()).is_empty());
        assert!(!destination.exists(), "the copy is gone");
        assert!(source.exists(), "the original stays");

        assert!(run(&op, false, &ledger()).is_empty());
        assert_eq!(
            "mine",
            std::fs::read_to_string(&destination).unwrap(),
            "the copy is back"
        );
    }

    #[test]
    fn a_pasted_move_is_carried_back_and_moved_again() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        let destination = dir.path().join("moved.txt");
        std::fs::write(&source, "mine").unwrap();
        std::fs::rename(&source, &destination).unwrap();

        let op = Op::Transferred {
            kind: TransferKind::Move,
            pairs: vec![(source.clone(), destination.clone())],
        };
        assert!(run(&op, true, &ledger()).is_empty());
        assert!(source.exists() && !destination.exists(), "carried back");

        assert!(run(&op, false, &ledger()).is_empty());
        assert!(destination.exists() && !source.exists(), "moved again");
    }

    #[test]
    fn an_organizer_move_undoes_the_files_and_the_folders_it_created() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("month");
        let destination = folder.join("a.txt");
        let source = dir.path().join("a.txt");
        std::fs::write(&source, "mine").unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::rename(&source, &destination).unwrap();
        let op = Op::Organized {
            pairs: vec![(source.clone(), destination.clone())],
            created_dirs: vec![folder.clone()],
        };
        assert_eq!(op.kind(), Kind::Moved);

        assert!(run(&op, true, &ledger()).is_empty());
        assert!(source.exists() && !destination.exists(), "carried back");
        assert!(
            !folder.exists(),
            "the folder the organizer made is gone again"
        );

        assert!(run(&op, false, &ledger()).is_empty());
        assert!(destination.exists() && !source.exists(), "moved again");
        assert!(folder.is_dir(), "the folder is recreated for the redo");
    }

    #[test]
    fn the_stack_names_what_it_holds_and_a_new_operation_drops_redo() {
        forget();
        assert_eq!((None, None), labels());
        assert_eq!(None, take(true));

        record(Op::Created {
            paths: vec![PathBuf::from("one")],
        });
        assert_eq!((Some(Kind::Created), None), labels());
        let undone = take(true).unwrap();
        assert_eq!((None, None), labels());
        finish(undone, true, true);
        assert_eq!((None, Some(Kind::Created)), labels(), "redo has it now");

        record(Op::Created {
            paths: vec![PathBuf::from("two")],
        });
        assert_eq!(
            (Some(Kind::Created), None),
            labels(),
            "a new operation drops redo"
        );

        // A failed undo goes back on its own stack instead of being lost.
        let failed = take(true).unwrap();
        finish(failed, true, false);
        assert_eq!((Some(Kind::Created), None), labels());

        // The stack keeps the last fifty operations.
        forget();
        for index in 0..60 {
            record(Op::Created {
                paths: vec![PathBuf::from(format!("folder-{index}"))],
            });
        }
        let mut kept = 0;
        while take(true).is_some() {
            kept += 1;
        }
        assert_eq!(CAPACITY, kept);
        forget();
    }
}
