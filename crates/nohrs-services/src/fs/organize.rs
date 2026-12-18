//! The folder organizer: rules that move a folder's entries into subfolders,
//! and the plan that says what they would do before anything moves.
//!
//! A rule has conditions (extensions, part of the name, size, age) and a folder
//! template (`{ext}`, `{year}`, `{month}`, `{kind}`). The engine never moves
//! anything: [`plan`] returns the moves and, for every entry a rule matched but
//! could not place, the reason. The explorer shows that plan and applies it
//! through the same move operation the rest of the window uses, so the undo
//! stack and the conflict rules stay in one place.
//!
//! Safety is in the plan: nothing is overwritten (an existing target is
//! skipped), nothing leaves the folder being organized (`..` and absolute
//! templates are refused), and a folder is never moved into itself.

use std::path::{Path, PathBuf};

use nohrs_core::config::OrganizeRule;

/// One entry the organizer looks at, read once so the rules do not stat the
/// disk per condition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The entry on disk.
    pub path: PathBuf,
    /// Its name, final component.
    pub name: String,
    /// A folder rather than a file.
    pub is_dir: bool,
    /// Bytes; 0 for a folder (its size is not what the rules ask about).
    pub size: u64,
    /// Last write, Unix seconds; 0 when unknown.
    pub modified: u64,
}

/// One move the plan would make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedMove {
    /// The entry as it is.
    pub from: PathBuf,
    /// Where it would land.
    pub to: PathBuf,
    /// The rule that matched, for the preview.
    pub rule: String,
}

/// What the rules would do to a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The moves, in the order the folder lists its entries.
    pub moves: Vec<PlannedMove>,
    /// Entries a rule matched but could not place, with the reason.
    pub skipped: Vec<(String, String)>,
}

/// What to do when the destination already holds an entry with that name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    /// Leave the entry where it is and report the collision in `skipped`.
    #[default]
    Skip,
    /// Put it beside the existing one under the next free `name (n)`.
    Number,
}

/// Where a bucket scheme would place one candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    /// Target folder, relative to the folder being organized.
    pub folder: String,
    /// Label the preview groups the move under (category, month, extension).
    pub label: String,
}

/// Reads the entries of `folder` (skipping `.` and `..`, which read_dir does
/// not list anyway) into candidates. Missing metadata is skipped rather than
/// failing the whole folder.
pub fn candidates(folder: &Path) -> Result<Vec<Candidate>, String> {
    #[allow(clippy::disallowed_methods)]
    let entries = std::fs::read_dir(folder).map_err(|error| format!("无法读取文件夹：{error}"))?;
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        #[allow(clippy::disallowed_methods)]
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0);
        candidates.push(Candidate {
            path: entry.path(),
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: metadata.is_dir(),
            size: if metadata.is_dir() { 0 } else { metadata.len() },
            modified,
        });
    }
    candidates.sort_by_key(|candidate| candidate.name.to_lowercase());
    Ok(candidates)
}

/// What the rules would do to `folder`'s `candidates` at `now_unix`.
///
/// The first rule that matches an entry decides for it; later rules are not
/// asked. Rules whose `into` is empty (or renders empty) are ignored.
pub fn plan(
    folder: &Path,
    candidates: &[Candidate],
    rules: &[OrganizeRule],
    now_unix: u64,
) -> Result<Plan, String> {
    let mut plan = Plan::default();
    let mut taken: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        let Some(rule) = rules
            .iter()
            .find(|rule| rule.enabled && matches(rule, candidate, now_unix))
        else {
            continue;
        };
        let Some(rendered) = render(&rule.into, candidate) else {
            plan.skipped
                .push((candidate.name.clone(), "模板为空".to_string()));
            continue;
        };
        let target_dir = match safe_join(folder, &rendered) {
            Ok(dir) => dir,
            Err(reason) => {
                plan.skipped.push((candidate.name.clone(), reason));
                continue;
            }
        };
        if target_dir == candidate.path.parent().unwrap_or(folder) {
            continue; // Already where the rule would put it.
        }
        let to = target_dir.join(&candidate.name);
        #[allow(clippy::disallowed_methods)]
        if to.exists() {
            plan.skipped
                .push((candidate.name.clone(), format!("{} 已经存在", to.display())));
            continue;
        }
        if taken.iter().any(|path| same_path(path, &to)) {
            plan.skipped
                .push((candidate.name.clone(), "另一个条目也去这里".to_string()));
            continue;
        }
        taken.push(to.clone());
        let rule_name = if rule.name.trim().is_empty() {
            rule.into.clone()
        } else {
            rule.name.clone()
        };
        plan.moves.push(PlannedMove {
            from: candidate.path.clone(),
            to,
            rule: rule_name,
        });
    }
    Ok(plan)
}

/// Plans a built-in scheme: the caller chooses a [`Bucket`] for each entry
/// (by kind, by local month, by extension) and this keeps the same safety
/// rules as [`plan`]: targets stay inside `folder`, an entry already there is
/// left alone, and nothing is overwritten.
///
/// With [`ConflictPolicy::Skip`] an occupied destination (or one another entry
/// in the same batch already claimed) is reported in `skipped`; with
/// [`ConflictPolicy::Number`] the entry lands under the next free
/// `name (n)` beside it instead.
pub fn plan_buckets<F>(
    folder: &Path,
    candidates: &[Candidate],
    conflict: ConflictPolicy,
    bucket: F,
) -> Result<Plan, String>
where
    F: Fn(&Candidate) -> Bucket,
{
    let mut plan = Plan::default();
    let mut taken: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        let bucket = bucket(candidate);
        let target_dir = match safe_join(folder, &bucket.folder) {
            Ok(dir) => dir,
            Err(reason) => {
                plan.skipped.push((candidate.name.clone(), reason));
                continue;
            }
        };
        if target_dir == candidate.path.parent().unwrap_or(folder) {
            continue;
        }
        let base = target_dir.join(&candidate.name);
        let target = match conflict {
            ConflictPolicy::Skip => {
                #[allow(clippy::disallowed_methods)]
                if base.exists() {
                    plan.skipped.push((
                        candidate.name.clone(),
                        format!("{} 已经存在", base.display()),
                    ));
                    continue;
                }
                if taken.iter().any(|path| same_path(path, &base)) {
                    plan.skipped
                        .push((candidate.name.clone(), "另一个条目也去这里".to_string()));
                    continue;
                }
                base
            }
            ConflictPolicy::Number => numbered_destination(&target_dir, &candidate.name, &taken),
        };
        taken.push(target.clone());
        let label = if bucket.label.trim().is_empty() {
            bucket.folder
        } else {
            bucket.label
        };
        plan.moves.push(PlannedMove {
            from: candidate.path.clone(),
            to: target,
            rule: label,
        });
    }
    Ok(plan)
}

// The first of `name`, `stem (2).ext`, `stem (3).ext`, ... that neither exists
// in `dir` nor is already claimed by this batch. Falls back to the plain name
// when every number is taken; the move then fails without overwriting.
fn numbered_destination(dir: &Path, name: &str, taken: &[PathBuf]) -> PathBuf {
    let free = |path: &Path| {
        #[allow(clippy::disallowed_methods)]
        let exists = path.exists();
        !exists && !taken.iter().any(|claimed| same_path(claimed, path))
    };
    let base = dir.join(name);
    if free(&base) {
        return base;
    }
    for number in 2..=10_000u32 {
        let candidate = dir.join(numbered_name(name, number));
        if free(&candidate) {
            return candidate;
        }
    }
    base
}

fn numbered_name(name: &str, number: u32) -> String {
    let path = Path::new(name);
    match (path.file_stem(), path.extension()) {
        (Some(stem), Some(extension)) if !extension.is_empty() => format!(
            "{} ({number}).{}",
            stem.to_string_lossy(),
            extension.to_string_lossy()
        ),
        _ => format!("{name} ({number})"),
    }
}

/// Whether `candidate` satisfies every condition of `rule`.
fn matches(rule: &OrganizeRule, candidate: &Candidate, now_unix: u64) -> bool {
    if !rule.extensions.is_empty() {
        let extension = extension_of(&candidate.name);
        let listed = rule
            .extensions
            .iter()
            .map(|ext| ext.trim().trim_start_matches('.').to_lowercase())
            .any(|ext| !ext.is_empty() && ext == extension);
        if !listed {
            return false;
        }
    }
    if !rule.name_contains.trim().is_empty() {
        let needle = rule.name_contains.trim().to_lowercase();
        if !candidate.name.to_lowercase().contains(&needle) {
            return false;
        }
    }
    const KIB: u64 = 1024;
    if rule.min_size_kib > 0 && candidate.size < rule.min_size_kib.saturating_mul(KIB) {
        return false;
    }
    if rule.max_size_kib > 0 && candidate.size > rule.max_size_kib.saturating_mul(KIB) {
        return false;
    }
    if rule.older_than_days > 0 {
        if candidate.modified == 0 {
            return false;
        }
        let age_seconds = now_unix.saturating_sub(candidate.modified);
        if age_seconds < rule.older_than_days.saturating_mul(86_400) {
            return false;
        }
    }
    true
}

/// The name's extension, lowercased and without the dot; empty when there is
/// none.
fn extension_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase()
}

/// Expands the placeholders of `into` for `candidate`. `None` when nothing is
/// left, which would move the entry onto itself.
fn render(template: &str, candidate: &Candidate) -> Option<String> {
    let (year, month) = year_month(candidate.modified);
    let extension = extension_of(&candidate.name);
    let extension = if candidate.is_dir || extension.is_empty() {
        "outros".to_string()
    } else {
        extension
    };
    let kind = if candidate.is_dir {
        "pastas"
    } else {
        "arquivos"
    };
    let rendered = template
        .replace("{ext}", &extension)
        .replace("{year}", &year.to_string())
        .replace("{month}", &format!("{month:02}"))
        .replace("{kind}", kind);
    let rendered = rendered.trim().trim_matches('/').to_string();
    (!rendered.is_empty()).then_some(rendered)
}

/// `folder` + a rendered template, refusing anything that would leave `folder`.
fn safe_join(folder: &Path, rendered: &str) -> Result<PathBuf, String> {
    let mut target = folder.to_path_buf();
    for component in rendered.split(['/', '\\']) {
        let component = component.trim();
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            return Err("模板不能包含 ..".to_string());
        }
        if component.contains(':') {
            return Err("模板不能包含盘符".to_string());
        }
        target.push(component);
    }
    Ok(target)
}

/// Year and month of a Unix timestamp, in UTC. The rules only need the date to
/// put a file under `2026/11`; a timezone offset would move a January 1st file
/// around depending on the machine, which the preview would then show.
fn year_month(seconds: u64) -> (i32, u32) {
    let days = (seconds / 86_400) as i64 + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097; // [0, 146096]
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    // The era is counted from March: January and February belong to the next
    // civil year.
    let year = if month <= 2 { year + 1 } else { year };
    (year as i32, month as u32)
}

fn same_path(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    // The fixtures write files; there is no worker thread here.
    #![allow(clippy::disallowed_methods)]

    use super::*;

    fn rule() -> OrganizeRule {
        OrganizeRule {
            enabled: true,
            into: "{ext}".to_string(),
            ..OrganizeRule::default()
        }
    }

    fn candidate(name: &str, size: u64, modified: u64) -> Candidate {
        Candidate {
            path: PathBuf::from("C:\\pasta").join(name),
            name: name.to_string(),
            is_dir: false,
            size,
            modified,
        }
    }

    fn folder() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp folder")
    }

    #[test]
    fn a_rule_sorts_files_by_extension_into_folders() {
        let folder = folder();
        let planned = plan(
            folder.path(),
            &[
                candidate("foto.JPG", 10, 1_700_000_000),
                candidate("nota.txt", 10, 1_700_000_000),
            ],
            &[rule()],
            now(),
        )
        .expect("plan");
        assert_eq!(planned.moves.len(), 2);
        assert!(
            planned
                .moves
                .iter()
                .any(|entry| entry.to.ends_with("jpg/foto.JPG"))
        );
        assert!(
            planned
                .moves
                .iter()
                .any(|entry| entry.to.ends_with("txt/nota.txt"))
        );
    }

    #[test]
    fn conditions_are_anded_and_the_first_matching_rule_wins() {
        let folder = folder();
        let rules = [
            OrganizeRule {
                name: "grandes".into(),
                min_size_kib: 1024,
                into: "Grandes".into(),
                ..OrganizeRule::default()
            },
            OrganizeRule {
                name: "todos".into(),
                into: "Tudo".into(),
                ..OrganizeRule::default()
            },
        ];
        let planned = plan(
            folder.path(),
            &[
                candidate("grande.bin", 2 * 1024 * 1024, now()),
                candidate("pequeno.bin", 10, now()),
            ],
            &rules,
            now(),
        )
        .expect("plan");
        let by_name = |name: &str| {
            planned
                .moves
                .iter()
                .find(|entry| entry.from.ends_with(name))
                .map(|entry| (entry.to.clone(), entry.rule.clone()))
        };
        let (big, big_rule) = by_name("grande.bin").expect("the big file moved");
        assert!(big.ends_with("Grandes/grande.bin"), "{big:?}");
        assert_eq!(big_rule, "grandes");
        let (small, small_rule) = by_name("pequeno.bin").expect("the small file moved");
        assert!(small.ends_with("Tudo/pequeno.bin"), "{small:?}");
        assert_eq!(small_rule, "todos");
    }

    #[test]
    fn a_rule_can_filter_by_age_and_extension() {
        let folder = folder();
        let now = 1_800_000_000u64;
        let rules = [OrganizeRule {
            extensions: vec!["mp4".into()],
            older_than_days: 30,
            into: "Antigos".into(),
            ..OrganizeRule::default()
        }];
        let planned = plan(
            folder.path(),
            &[
                candidate("velho.mp4", 10, now - 60 * 86_400),
                candidate("novo.mp4", 10, now - 86_400),
                candidate("velho.txt", 10, now - 60 * 86_400),
            ],
            &rules,
            now,
        )
        .expect("plan");
        assert_eq!(planned.moves.len(), 1);
        assert!(planned.moves[0].from.ends_with("velho.mp4"));
    }

    #[test]
    fn an_existing_target_or_a_climbing_template_is_skipped_not_overwritten() {
        let folder = folder();
        std::fs::create_dir(folder.path().join("jpg")).expect("target folder");
        std::fs::write(folder.path().join("jpg").join("foto.jpg"), b"old").expect("existing");
        let planned = plan(
            folder.path(),
            &[candidate("foto.jpg", 10, now())],
            &[rule()],
            now(),
        )
        .expect("plan");
        assert!(planned.moves.is_empty());
        assert_eq!(planned.skipped.len(), 1);
        assert!(
            planned.skipped[0].1.contains("已经存在"),
            "{:?}",
            planned.skipped
        );

        let planned = plan(
            folder.path(),
            &[candidate("foto.jpg", 10, now())],
            &[OrganizeRule {
                into: "../fora".into(),
                ..OrganizeRule::default()
            }],
            now(),
        )
        .expect("plan");
        assert!(planned.moves.is_empty());
        assert!(planned.skipped[0].1.contains(".."), "{:?}", planned.skipped);
    }

    #[test]
    fn a_disabled_rule_and_a_rule_that_would_not_move_do_nothing() {
        let folder = folder();
        let disabled = OrganizeRule {
            enabled: false,
            into: "X".into(),
            ..OrganizeRule::default()
        };
        assert!(
            plan(
                folder.path(),
                &[candidate("a.txt", 1, now())],
                &[disabled],
                now()
            )
            .expect("plan")
            .moves
            .is_empty()
        );
        // The template that renders to nothing is reported, not applied.
        let empty = OrganizeRule {
            into: "{ext}".into(),
            ..OrganizeRule::default()
        };
        let planned = plan(
            folder.path(),
            &[candidate("sem-extensao", 1, now())],
            &[empty],
            now(),
        )
        .expect("plan");
        // "{ext}" renders "outros" for a name with no extension, so this one
        // does move; a template of only slashes is the empty case.
        assert_eq!(planned.moves.len(), 1);
        let slash = OrganizeRule {
            into: "/".into(),
            ..OrganizeRule::default()
        };
        let planned = plan(
            folder.path(),
            &[candidate("a.txt", 1, now())],
            &[slash],
            now(),
        )
        .expect("plan");
        assert!(planned.moves.is_empty());
        assert_eq!(planned.skipped.len(), 1);
    }

    #[test]
    fn templates_expand_the_year_and_month_in_utc() {
        let folder = folder();
        let timestamp = 1_767_225_600; // 2026-01-01T00:00:00Z
        let rule = OrganizeRule {
            into: "Fotos/{year}/{month}".into(),
            ..OrganizeRule::default()
        };
        let planned = plan(
            folder.path(),
            &[candidate("a.jpg", 1, timestamp)],
            &[rule],
            now(),
        )
        .expect("plan");
        assert!(
            planned.moves[0]
                .to
                .ends_with(Path::new("Fotos").join("2026").join("01").join("a.jpg")),
            "{:?}",
            planned.moves[0].to
        );
    }

    #[test]
    fn a_bucket_scheme_groups_by_its_labels_and_never_overwrites() {
        let folder = folder();
        std::fs::create_dir(folder.path().join("Imagens")).expect("target folder");
        std::fs::write(folder.path().join("Imagens").join("a.png"), b"old").expect("existing");
        let bucket = |candidate: &Candidate| Bucket {
            folder: if candidate.name.ends_with(".png") {
                "Imagens".into()
            } else {
                "Documentos".into()
            },
            label: "categories".into(),
        };
        let planned = plan_buckets(
            folder.path(),
            &[
                candidate("a.png", 1, now()),
                candidate("b.png", 1, now()),
                candidate("c.txt", 1, now()),
            ],
            ConflictPolicy::Skip,
            bucket,
        )
        .expect("plan");
        let destinations: Vec<_> = planned
            .moves
            .iter()
            .map(|planned| (planned.from.file_name().unwrap(), planned.to.clone()))
            .collect();
        assert_eq!(destinations.len(), 2);
        assert!(destinations.iter().any(|(name, to)| {
            *name == "b.png" && to.ends_with(Path::new("Imagens").join("b.png"))
        }));
        assert!(destinations.iter().any(|(name, to)| {
            *name == "c.txt" && to.ends_with(Path::new("Documentos").join("c.txt"))
        }));
        assert_eq!(
            planned.skipped.len(),
            1,
            "the occupied target is skipped, not overwritten"
        );
        assert_eq!(planned.skipped[0].0, "a.png");
        assert!(planned.skipped[0].1.contains("已经存在"));
        assert!(
            planned
                .moves
                .iter()
                .all(|planned| planned.rule == "categories")
        );
        assert_eq!(
            std::fs::read_to_string(folder.path().join("Imagens").join("a.png")).unwrap(),
            "old"
        );
    }

    #[test]
    fn numbering_a_bucket_collision_uses_the_next_free_name_in_the_batch() {
        let folder = folder();
        std::fs::create_dir(folder.path().join("Imagens")).expect("target folder");
        std::fs::write(folder.path().join("Imagens").join("a.png"), b"old").expect("existing");
        let bucket = |_: &Candidate| Bucket {
            folder: "Imagens".into(),
            label: "Imagens".into(),
        };
        let planned = plan_buckets(
            folder.path(),
            &[candidate("a.png", 1, now()), candidate("a.png", 2, now())],
            ConflictPolicy::Number,
            bucket,
        )
        .expect("plan");
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
        let names: Vec<_> = planned
            .moves
            .iter()
            .map(|planned| {
                planned
                    .to
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["a (2).png", "a (3).png"]);
        assert!(
            planned.moves[1]
                .to
                .ends_with(Path::new("Imagens").join("a (3).png"))
        );
    }

    #[test]
    fn a_bucket_that_climbs_out_of_the_folder_is_refused() {
        let folder = folder();
        let planned = plan_buckets(
            folder.path(),
            &[candidate("a.txt", 1, now())],
            ConflictPolicy::Skip,
            |_| Bucket {
                folder: "../fora".into(),
                label: "fora".into(),
            },
        )
        .expect("plan");
        assert!(planned.moves.is_empty());
        assert_eq!(planned.skipped.len(), 1);
        assert!(planned.skipped[0].1.contains(".."));
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0)
    }
}
