use super::*;

use std::collections::HashMap;

use nohrs_core::config::Indexing;

// The filters a config with these exclude lists asks for.
fn filters_with(
    paths: &[&str],
    globs: &[&str],
    include_only: &[&str],
    masks: &[&str],
) -> IndexFilters {
    let mut indexing = Indexing::default();
    indexing.exclude.paths = paths.iter().map(|path| (*path).to_string()).collect();
    indexing.exclude.globs = globs.iter().map(|glob| (*glob).to_string()).collect();
    indexing.exclude.include_only = include_only
        .iter()
        .map(|mask| (*mask).to_string())
        .collect();
    indexing.exclude.masks = masks.iter().map(|mask| (*mask).to_string()).collect();
    IndexFilters::from_config(&indexing)
}

fn fixture(count: usize) -> Segment {
    let mut segment = Segment::empty();
    let root = segment.push(NO_PARENT, "C:", true);
    for index in 0..count {
        let word = [
            "report", "photo", "audio", "notes", "backup", "project", "render",
        ][index % 7];
        segment.push(root, &format!("{word}_{index:08}.txt"), false);
    }
    for name in [
        "ab",
        "aba",
        "aaa",
        "aa",
        "文件夹",
        "工作报告.docx",
        "项目report.txt",
        "İSTANBUL.txt",
        "🦀报告.txt",
    ] {
        segment.push(root, name, false);
    }
    segment.complete = true;
    segment
}

fn reference(segment: &Segment, query: &Query, fuzzy: bool) -> Vec<(u32, u16, u32)> {
    segment
        .entries
        .iter()
        .enumerate()
        .filter_map(|(position, entry)| {
            query
                .rank(segment, position as u32, entry, fuzzy)
                .map(|rank| (rank, entry.name_len, position as u32))
        })
        .collect()
}

#[test]
fn optimized_scan_preserves_matching_and_ranking() {
    let segment = fixture(40_000);
    for text in [
        "report",
        "photo 123",
        "aba",
        "aaa",
        "报告",
        "wjj",
        "wenjianjia",
        "report -项目",
        "*.txt",
        "ext:docx",
        "rprt",
        "path:missing",
        "i̇stanbul",
    ] {
        let query = Query::parse(text, "C:\\").unwrap();
        for fuzzy in [false, true] {
            let mut expected = reference(&segment, &query, fuzzy);
            let mut actual = segment.search(&query, fuzzy, &Arc::new(AtomicBool::new(false)));
            expected.sort_unstable();
            actual.sort_unstable();
            assert_eq!(expected, actual, "query={text}, fuzzy={fuzzy}");
        }
    }
}

#[test]
fn parallel_index_scan_preserves_the_reference_results() {
    let segment = Arc::new(fixture(40_000));
    let index = Index {
        segments: vec![segment.clone()],
        built: SystemTime::now(),
    };
    for text in [
        "report",
        "photo 123",
        "aba",
        "报告",
        "wjj",
        "wenjianjia",
        "*.txt",
        "report -项目",
        "ext:docx",
        "i̇stanbul",
    ] {
        let mut query = Query::parse(text, "C:\\").unwrap();
        query.fuzzy = None;
        let mut ranked = reference(&segment, &query, false);
        ranked.sort_unstable();
        let expected: Vec<_> = ranked
            .into_iter()
            .take(MAX_RESULTS)
            .map(|(_, _, position)| segment.path(position))
            .collect();
        let actual = gather(
            Some(&index),
            None,
            None,
            &query,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(
            expected,
            actual
                .into_iter()
                .map(|(_, path, _)| path)
                .collect::<Vec<_>>(),
            "query={text}"
        );
    }
}

#[test]
fn cancelled_search_returns_no_results() {
    let segment = fixture(40_000);
    let query = Query::parse("report", "").unwrap();
    assert!(
        segment
            .search(&query, false, &AtomicBool::new(true))
            .is_empty()
    );
}

#[test]
fn indexed_names_are_found_by_full_pinyin() {
    let segment = fixture(0);
    let query = Query::parse("wenjianjia", "").unwrap();
    let actual = segment.search(&query, false, &AtomicBool::new(false));

    assert_eq!(
        actual
            .into_iter()
            .map(|(_, _, position)| segment.path(position))
            .collect::<Vec<_>>(),
        ["C:\\文件夹"]
    );
}

#[test]
fn small_batches_are_delivered_when_the_time_budget_expires() {
    assert!(!batch_ready(0, FIRST_BATCH, RESULT_SLICE));
    assert!(!batch_ready(1, FIRST_BATCH, RESULT_SLICE / 2));
    assert!(batch_ready(1, FIRST_BATCH, RESULT_SLICE));
    assert!(batch_ready(FIRST_BATCH, FIRST_BATCH, Duration::ZERO));
    assert!(batch_ready(1, BATCH, RESULT_SLICE));
}

#[test]
fn loaded_cache_rebuilds_the_pinyin_candidates_and_rejects_unordered_offsets() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("search.idx");
    let mut segment = fixture(400);
    save_segments(SystemTime::now(), &[&segment], &path).unwrap();
    let loaded = load(&path).unwrap();
    let query = Query::parse("wjj", "").unwrap();
    assert_eq!(
        reference(&segment, &query, false),
        loaded.segments[0].search(&query, false, &AtomicBool::new(false))
    );
    segment.entries[2].lower = segment.entries[1].lower;
    save_segments(SystemTime::now(), &[&segment], &path).unwrap();
    assert!(load(&path).is_none());
}

#[test]
fn cancelled_index_search_does_not_publish_results() {
    let index = Index {
        segments: vec![Arc::new(fixture(40_000))],
        built: SystemTime::now(),
    };
    let query = Query::parse("txt", "").unwrap();
    assert!(
        gather(
            Some(&index),
            None,
            None,
            &query,
            &Arc::new(AtomicBool::new(true))
        )
        .is_empty()
    );
}

#[test]
fn broad_search_keeps_best_unique_results_across_duplicate_sources() {
    let segment = Arc::new(fixture(MAX_RESULTS * 3));
    let query = Query::parse("txt", "").unwrap();
    let mut ranked = reference(&segment, &query, false);
    ranked.sort_unstable();
    let expected: Vec<_> = ranked
        .into_iter()
        .take(MAX_RESULTS)
        .map(|(_, _, position)| segment.path(position))
        .collect();
    let index = Index {
        segments: vec![segment.clone(), segment],
        built: SystemTime::now(),
    };
    let actual = gather(
        Some(&index),
        None,
        None,
        &query,
        &Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(
        expected,
        actual
            .into_iter()
            .map(|(_, path, _)| path)
            .collect::<Vec<_>>()
    );
}

// 同一合成索引用于前后对比，不作为真实磁盘搜索耗时。
#[test]
#[ignore]
fn search_scan_benchmark() {
    let index = Index {
        segments: vec![Arc::new(fixture(2_000_000))],
        built: SystemTime::now(),
    };
    for text in ["report_001234", "photo 123", "txt", "报告", "wjj", "x"] {
        let mut query = Query::parse(text, "").unwrap();
        query.fuzzy = None;
        let mut timings = Vec::new();
        let mut count = 0;
        for _ in 0..5 {
            let started = Instant::now();
            count = gather(
                Some(&index),
                None,
                None,
                &query,
                &Arc::new(AtomicBool::new(false)),
            )
            .len();
            timings.push(started.elapsed());
        }
        timings.sort();
        println!("{text}: {count} hits, median {:?}", timings[2]);
    }
}

#[test]
fn the_default_config_filters_nothing() {
    let filters = IndexFilters::from_config(&Indexing::default());
    assert!(filters.is_default());
    assert!(IndexFilters::default().is_default());
    let mut pass = filters.pass();
    assert!(pass.accepts("C:\\anything\\a.txt", false));
    assert!(pass.accepts("C:\\anything", true));
}

#[test]
fn volumes_gate_the_drive_of_a_hit() {
    let indexing = Indexing {
        volumes: vec!["D:\\".to_string(), "e:".to_string()],
        ..Indexing::default()
    };
    let filters = IndexFilters::from_config(&indexing);
    assert!(!filters.is_default());
    assert!(filters.volume_allowed("D:"));
    assert!(filters.volume_allowed("d:\\"));
    assert!(filters.volume_allowed("E:"));
    assert!(!filters.volume_allowed("C:\\"));

    let mut pass = filters.pass();
    assert!(pass.accepts("D:\\Users\\a.txt", false));
    assert!(pass.accepts("e:\\x", true));
    assert!(!pass.accepts("C:\\Users\\a.txt", false));
    // A path with no drive letter is not narrowed by the list.
    assert!(pass.accepts("a.txt", false));
    assert!(pass.accepts("\\\\server\\share\\a.txt", false));
}

#[test]
fn excluded_folders_match_whole_components_only() {
    let filters = filters_with(&["C:\\Temp\\", "node_modules"], &[], &[], &[]);
    let mut pass = filters.pass();
    // The listed folder itself and everything inside it.
    assert!(!pass.accepts("C:\\Temp", true));
    assert!(!pass.accepts("C:\\Temp\\a.txt", false));
    assert!(!pass.accepts("c:\\temp\\sub\\b.dll", false));
    // A name that merely starts with it is kept.
    assert!(pass.accepts("C:\\Tempo\\a.txt", false));
    assert!(pass.accepts("C:\\Temporary", true));
    // A relative entry matches a folder of that name anywhere on a path...
    assert!(!pass.accepts("C:\\Projetos\\app\\node_modules\\left-pad.js", false));
    assert!(!pass.accepts("D:\\node_modules", true));
    // ...but not a name that only starts with it.
    assert!(pass.accepts("C:\\node_modules_backup\\a.js", false));
}

#[test]
fn globs_match_names_and_paths() {
    let filters = filters_with(&[], &["*.TMP", "*/cache/*", "*~"], &[], &[]);
    let mut pass = filters.pass();
    // A bare pattern covers the name, without case.
    assert!(!pass.accepts("C:\\Users\\a\\draft.tmp", false));
    assert!(!pass.accepts("C:\\Users\\a\\DRAFT.TMP", false));
    assert!(pass.accepts("C:\\Users\\a\\draft.txt", false));
    assert!(!pass.accepts("C:\\Users\\a\\backup~", true));
    // A pattern with a separator covers the whole path.
    assert!(!pass.accepts("C:\\Projetos\\cache\\x\\a.bin", false));
    assert!(!pass.accepts("D:\\cache\\x", true));
    assert!(pass.accepts("C:\\Projetos\\cache2\\a.bin", false));
}

#[test]
fn a_bare_pattern_takes_a_folder_and_everything_inside_it() {
    let filters = filters_with(&[], &[".git", ".svn", "temp"], &[], &[]);
    let mut pass = filters.pass();
    // The folder itself and every hit below it.
    assert!(!pass.accepts("C:\\repo\\.git", true));
    assert!(!pass.accepts("C:\\repo\\.git\\config", false));
    assert!(!pass.accepts("D:\\work\\app\\.svn\\entries\\base", false));
    assert!(!pass.accepts("C:\\Users\\bob\\AppData\\Local\\Temp\\x.tmp", false));
    assert!(!pass.accepts("C:\\proj\\Temp", true));
    // A longer name that merely contains one is kept.
    assert!(pass.accepts("C:\\repo\\.gitlab-ci.yml", false));
    assert!(pass.accepts("C:\\repo\\legit-config", false));
    assert!(pass.accepts("C:\\repo\\temporary\\a.txt", false));
}

#[test]
fn temporary_files_are_left_out_by_their_masks() {
    let filters = filters_with(&[], &[], &[], &["*.tmp", "*.temp", "~$*"]);
    let mut pass = filters.pass();
    assert!(!pass.accepts("C:\\a\\draft.tmp", false));
    assert!(!pass.accepts("C:\\a\\draft.temp", false));
    assert!(!pass.accepts("C:\\a\\~$report.docx", false));
    assert!(pass.accepts("C:\\a\\draft.txt", false));
    assert!(pass.accepts("C:\\a\\template.docx", false));
}

#[test]
fn include_only_keeps_matching_files_and_every_folder() {
    let filters = filters_with(&[], &[], &["*.pdf", "*.docx"], &[]);
    let mut pass = filters.pass();
    assert!(pass.accepts("C:\\a\\report.pdf", false));
    assert!(pass.accepts("C:\\a\\REPORT.DOCX", false));
    assert!(!pass.accepts("C:\\a\\notes.txt", false));
    // Folders are never kept out by a file mask.
    assert!(pass.accepts("C:\\a\\notes.txt", true));
}

#[test]
fn masks_keep_out_files_only() {
    let filters = filters_with(&[], &[], &[], &["*.log", "~$*"]);
    let mut pass = filters.pass();
    assert!(!pass.accepts("C:\\a\\debug.log", false));
    assert!(!pass.accepts("C:\\a\\~$report.docx", false));
    assert!(pass.accepts("C:\\a\\debug.txt", false));
    assert!(pass.accepts("C:\\a\\debug.log", true));
}

#[test]
fn disabling_the_exclusions_keeps_every_hit() {
    let mut indexing = Indexing::default();
    indexing.exclude.enabled = false;
    indexing.exclude.paths = vec!["C:\\Temp".to_string()];
    indexing.exclude.globs = vec!["*.tmp".to_string()];
    indexing.exclude.include_only = vec!["*.pdf".to_string()];
    indexing.exclude.masks = vec!["*.log".to_string()];
    let filters = IndexFilters::from_config(&indexing);
    assert!(filters.is_default());
    let mut pass = filters.pass();
    assert!(pass.accepts("C:\\Temp\\a.tmp", false));
    assert!(pass.accepts("C:\\x\\a.log", false));
    assert!(pass.accepts("C:\\x\\a.txt", false));

    // The attribute switches do not depend on that switch.
    indexing.exclude.hidden = true;
    let filters = IndexFilters::from_config(&indexing);
    assert!(!filters.is_default());
}

#[test]
fn entries_are_compared_without_case_and_with_either_separator() {
    let filters = filters_with(&["c:/Users/Bob/AppData/"], &["*.BAK"], &[], &[]);
    let mut pass = filters.pass();
    assert!(!pass.accepts("C:\\USERS\\bob\\APPDATA\\Local\\x.dat", false));
    assert!(!pass.accepts("c:\\users\\bob\\appdata", true));
    assert!(pass.accepts("C:\\Users\\Bob\\Documents\\x.dat", false));
    assert!(!pass.accepts("C:\\x\\y.Bak", false));
    assert!(pass.accepts("C:\\x\\y.bak.txt", false));
}

#[test]
fn hidden_and_system_attributes_come_from_the_entry_and_its_folders() {
    let mut indexing = Indexing::default();
    indexing.exclude.hidden = true;
    indexing.exclude.system = true;
    let filters = IndexFilters::from_config(&indexing);
    let mut attributes = HashMap::new();
    attributes.insert("c:\\users\\bob\\appdata".to_string(), FILE_ATTRIBUTE_HIDDEN);
    attributes.insert("c:\\windows\\system32".to_string(), FILE_ATTRIBUTE_SYSTEM);
    attributes.insert("d:\\a\\hidden.txt".to_string(), FILE_ATTRIBUTE_HIDDEN);
    let asked = std::cell::Cell::new(0usize);
    let mut lookup = |path: &str| {
        asked.set(asked.get() + 1);
        attributes.get(path).copied()
    };
    let mut pass = filters.pass();
    // A hidden folder keeps out everything under it, itself included.
    assert!(!pass.accepts_with("C:\\Users\\Bob\\AppData\\x.dat", false, &mut lookup));
    assert!(!pass.accepts_with("C:\\Users\\Bob\\AppData", true, &mut lookup));
    assert!(!pass.accepts_with("C:\\Windows\\System32\\cmd.exe", false, &mut lookup));
    // An entry carrying the attribute itself is left out too.
    assert!(!pass.accepts_with("D:\\a\\hidden.txt", false, &mut lookup));
    assert!(pass.accepts_with("C:\\Users\\Bob\\Desktop\\a.txt", false, &mut lookup));

    // The folders already asked are not asked again: only the hit itself is
    // a new path here.
    let before = asked.get();
    assert!(!pass.accepts_with("C:\\Users\\Bob\\AppData\\other.dat", false, &mut lookup));
    assert_eq!(asked.get() - before, 1);
}

#[test]
fn system_entries_are_kept_when_only_hidden_ones_are_left_out() {
    let mut indexing = Indexing::default();
    indexing.exclude.hidden = true;
    let filters = IndexFilters::from_config(&indexing);
    let mut attributes = HashMap::new();
    attributes.insert("c:\\a\\b".to_string(), FILE_ATTRIBUTE_SYSTEM);
    let mut lookup = |path: &str| attributes.get(path).copied();
    let mut pass = filters.pass();
    assert!(pass.accepts_with("C:\\a\\b\\c.txt", false, &mut lookup));
}

#[test]
fn service_attributes_keep_hidden_and_system_hits_off_the_disk() {
    let mut indexing = Indexing::default();
    indexing.exclude.hidden = true;
    indexing.exclude.system = true;
    let filters = IndexFilters::from_config(&indexing);
    let hits = vec![
        nohrs_indexer::protocol::Hit {
            path: "D:\\proj\\hidden\\x.txt".to_string(),
            dir: false,
            size: 1,
            modified: 1,
            hidden: true,
            system: false,
            attributes: true,
        },
        nohrs_indexer::protocol::Hit {
            path: "D:\\proj\\ok.txt".to_string(),
            dir: false,
            size: 1,
            modified: 1,
            hidden: false,
            system: false,
            attributes: true,
        },
    ];
    remember_service_attributes(&hits);
    let asked = std::cell::Cell::new(0usize);
    let mut lookup = |_path: &str| {
        asked.set(asked.get() + 1);
        None
    };
    let mut pass = filters.pass();
    assert!(!pass.accepts_with("D:\\proj\\hidden\\x.txt", false, &mut lookup));
    assert!(pass.accepts_with("D:\\proj\\ok.txt", false, &mut lookup));
    assert_eq!(
        asked.get(),
        0,
        "the service already answered the hidden and system bits"
    );
}

#[test]
fn a_failed_attribute_lookup_is_not_retried_for_every_hit() {
    let mut indexing = Indexing::default();
    indexing.exclude.hidden = true;
    let filters = IndexFilters::from_config(&indexing);
    let asked = std::cell::Cell::new(0usize);
    let mut lookup = |_path: &str| {
        asked.set(asked.get() + 1);
        None
    };
    let mut pass = filters.pass();
    // A lookup that fails leaves the hit in: the filters cannot prove it bad.
    assert!(pass.accepts_with("C:\\Users\\Bob\\a.txt", false, &mut lookup));
    let after_first = asked.get();
    assert!(pass.accepts_with("C:\\Users\\Bob\\b.txt", false, &mut lookup));
    assert_eq!(asked.get() - after_first, 1);
}

#[test]
fn the_attribute_check_asks_nothing_when_it_is_off() {
    let filters = IndexFilters::default();
    let asked = std::cell::Cell::new(0usize);
    let mut lookup = |_path: &str| {
        asked.set(asked.get() + 1);
        None
    };
    let mut pass = filters.pass();
    assert!(pass.accepts_with("C:\\a\\b.txt", false, &mut lookup));
    assert_eq!(asked.get(), 0);
}

#[test]
fn a_quoted_path_stays_one_term_and_keeps_its_spaces() {
    let query = Query::parse(r#""D:\My Files\139 麒麟""#, "").expect("a query");
    match query.terms.as_slice() {
        [Term::Path(path)] => assert_eq!(path, "d:\\my files\\139 麒麟"),
        other => panic!("expected one path term, got {other:?}"),
    }
    assert!(query.needs_path);
}

#[test]
fn a_path_with_a_trailing_separator_looks_for_its_contents() {
    let query = Query::parse(
        r"E:\Project\Xiyou2026\【游戏特效】\搬运\20261102\整理\ webp",
        "",
    )
    .expect("a query");
    assert_eq!(query.name_terms(), ["webp"]);
    assert!(query.needs_path);
    let folder = r"E:\Project\Xiyou2026\【游戏特效】\搬运\20261102\整理";
    assert!(
        query
            .score("a.webp", &format!("{folder}\\a.webp"), false, 10, 0)
            .is_some()
    );
    // The folder itself matches a path term of its own (without a name term
    // to satisfy).
    let path_only = Query::parse(r"E:\Project\Xiyou2026\【游戏特效】\搬运\20261102\整理\", "")
        .expect("a path query");
    assert!(path_only.score("整理", folder, true, 0, 0).is_some());
    // A name term still has to hold: the folder's own name is not "webp".
    assert!(query.score("整理", folder, true, 0, 0).is_none());
    assert!(
        query
            .score("b.webp", r"E:\Project\其他\b.webp", false, 10, 0)
            .is_none()
    );
}

#[test]
fn a_regex_matches_the_name_without_regard_to_case() {
    let query = Query::parse(r"regex:^IMG_\d+", "").expect("a query");
    assert!(query.name_terms().is_empty());
    assert!(
        query
            .score("IMG_1234.jpg", r"c:\x\IMG_1234.jpg", false, 5, 0)
            .is_some()
    );
    assert!(
        query
            .score("holiday.jpg", r"c:\x\holiday.jpg", false, 5, 0)
            .is_none()
    );
    // A name term and an expression must both hold, as with any two terms.
    let both = Query::parse(r"webp regex:^IMG_", "").expect("a query");
    assert!(
        both.score("IMG_7.webp", r"c:\x\IMG_7.webp", false, 5, 0)
            .is_some()
    );
    assert!(
        both.score("IMG_7.png", r"c:\x\IMG_7.png", false, 5, 0)
            .is_none()
    );
}

#[test]
fn a_regex_with_a_separator_matches_the_whole_path() {
    let query = Query::parse(r"regex:c:\\temp\\\d+", "").expect("a query");
    assert!(query.needs_path);
    assert!(query.score("42", r"C:\temp\42", false, 0, 0).is_some());
    assert!(
        query
            .score("a.txt", r"C:\temp\a.txt", false, 0, 0)
            .is_none()
    );
    assert!(query.score("42", r"D:\temp\42", false, 0, 0).is_none());
}

#[test]
fn an_excluded_regex_takes_its_hits_out() {
    let query = Query::parse(r"-regex:^IMG_", "").expect("a query");
    assert!(
        query
            .score("IMG_1.jpg", r"c:\x\IMG_1.jpg", false, 0, 0)
            .is_none()
    );
    assert!(
        query
            .score("photo.jpg", r"c:\x\photo.jpg", false, 0, 0)
            .is_some()
    );
}

#[test]
fn an_invalid_regex_leaves_nothing_to_search() {
    assert!(Query::parse(r"regex:(unclosed", "").is_none());
}

#[test]
fn a_regex_needle_is_only_text_the_expression_requires() {
    assert_eq!(regex_literal(r"^IMG_\d+"), Some("img_".to_string()));
    assert_eq!(regex_literal(r".*\.webp$"), Some(".webp".to_string()));
    // A class, a repeat count, a group or an alternation can change what is
    // required, so none is guessed at.
    assert_eq!(regex_literal(r"^\d{4}$"), None);
    assert_eq!(regex_literal(r"^(IMG|VID)_"), None);
    assert_eq!(regex_literal(r"[abc]def"), None);
    // `x*` and `x?` may take nothing of the run before them.
    assert_eq!(regex_literal(r"^abc*"), None);
    // Too short to narrow anything.
    assert_eq!(regex_literal(r"^a$"), None);
}

#[test]
fn a_wildcard_needle_is_the_longest_literal_run() {
    let of = |pattern: &str| wildcard_literal(&pattern.chars().collect::<Vec<_>>());
    assert_eq!(of("*.webp"), Some(".webp".to_string()));
    assert_eq!(of("*139*"), Some("139".to_string()));
    assert_eq!(of("ab?cd"), Some("ab".to_string()));
    assert_eq!(of("*"), None);
}

#[test]
fn a_path_scope_is_the_deepest_folder_that_exists() {
    let root = tempfile::tempdir().expect("temp dir");
    let folder = root.path().join("139 麒麟").join("整理");
    std::fs::create_dir_all(&folder).expect("the folders");
    let typed = format!("{}\\not-there", folder.display());
    let query = Query::parse(&format!("\"{typed}\""), "").expect("a query");
    let scope = query.path_scope().expect("the existing prefix");
    assert_eq!(
        scope.to_lowercase(),
        folder.to_string_lossy().to_lowercase()
    );
}

// The names a search for `text` with `flags` finds in `segment`, sorted: the
// order the index ranks them in is not what these tests are about.
fn found(segment: &Segment, text: &str, flags: MatchFlags) -> Vec<String> {
    let query = Query::parse_with(text, "", flags).expect("a query");
    let mut names: Vec<String> = segment
        .entries
        .iter()
        .enumerate()
        .filter_map(|(position, entry)| {
            query
                .rank(segment, position as u32, entry, false)
                .map(|_| segment.name(entry).to_string())
        })
        .collect();
    names.sort();
    names
}

#[test]
fn a_filters_options_say_how_the_typed_words_are_matched() {
    let mut segment = Segment::empty();
    let root = segment.push(NO_PARENT, "C:", true);
    for name in [
        "report.pdf",
        "Report.PDF",
        "report_v2.pdf",
        "my-report.pdf",
        "weekly report.pdf",
        "a-b.txt",
        "notes.txt",
    ] {
        segment.push(root, name, false);
    }
    let with = |flags: MatchFlags| flags;
    let every_report = [
        "Report.PDF",
        "my-report.pdf",
        "report.pdf",
        "report_v2.pdf",
        "weekly report.pdf",
    ];

    // Off, the words are any part of a name, in any case.
    assert_eq!(
        found(&segment, "report", MatchFlags::default()),
        every_report
    );
    assert_eq!(
        found(
            &segment,
            "report",
            with(MatchFlags {
                case_sensitive: true,
                ..MatchFlags::default()
            })
        ),
        [
            "my-report.pdf",
            "report.pdf",
            "report_v2.pdf",
            "weekly report.pdf"
        ],
        "a name spelled in capitals does not hold a lowercase word"
    );
    assert_eq!(
        found(
            &segment,
            "report",
            with(MatchFlags {
                whole_words: true,
                ..MatchFlags::default()
            })
        ),
        every_report,
        "a hyphen and a space end a word as a dot does"
    );
    assert!(
        found(
            &segment,
            "port",
            with(MatchFlags {
                whole_words: true,
                ..MatchFlags::default()
            })
        )
        .is_empty(),
        "the middle of a word is not a word"
    );
    assert_eq!(
        found(
            &segment,
            "report",
            with(MatchFlags {
                prefix: true,
                ..MatchFlags::default()
            })
        ),
        ["Report.PDF", "report.pdf", "report_v2.pdf"]
    );
    assert_eq!(
        found(
            &segment,
            "pdf",
            with(MatchFlags {
                suffix: true,
                ..MatchFlags::default()
            })
        ),
        every_report
    );
    assert_eq!(
        found(
            &segment,
            "reportpdf",
            with(MatchFlags {
                ignore_punctuation: true,
                ..MatchFlags::default()
            })
        ),
        [
            "Report.PDF",
            "my-report.pdf",
            "report.pdf",
            "weekly report.pdf"
        ]
    );
    assert_eq!(
        found(
            &segment,
            "abtxt",
            with(MatchFlags {
                ignore_punctuation: true,
                ..MatchFlags::default()
            })
        ),
        ["a-b.txt"]
    );
    assert!(found(&segment, "abtxt", MatchFlags::default()).is_empty());
    assert_eq!(
        found(
            &segment,
            "weeklyreport",
            with(MatchFlags {
                ignore_whitespace: true,
                ..MatchFlags::default()
            })
        ),
        ["weekly report.pdf"]
    );
    assert!(found(&segment, "weeklyreport", MatchFlags::default()).is_empty());
    // Punctuation looked past and a whole word asked for at once: the hyphen
    // is not read, but it still ends the word before it.
    assert_eq!(
        found(
            &segment,
            "reportpdf",
            with(MatchFlags {
                whole_words: true,
                ignore_punctuation: true,
                ..MatchFlags::default()
            })
        ),
        [
            "Report.PDF",
            "my-report.pdf",
            "report.pdf",
            "weekly report.pdf"
        ]
    );
    assert_eq!(
        found(
            &segment,
            r"^rep.*pdf$",
            with(MatchFlags {
                regex: true,
                ..MatchFlags::default()
            })
        ),
        ["Report.PDF", "report.pdf", "report_v2.pdf"]
    );
}

#[test]
fn match_path_reads_the_typed_words_in_the_whole_path() {
    let mut segment = Segment::empty();
    let root = segment.push(NO_PARENT, "C:", true);
    let downloads = segment.push(root, "Downloads", true);
    segment.push(downloads, "setup.log", false);
    segment.push(root, "downloads.txt", false);

    // The folder is named so itself; the file inside it is not.
    assert_eq!(
        found(&segment, "downloads", MatchFlags::default()),
        ["Downloads", "downloads.txt"]
    );
    assert_eq!(
        found(
            &segment,
            "downloads",
            MatchFlags {
                path: true,
                ..MatchFlags::default()
            }
        ),
        ["Downloads", "downloads.txt", "setup.log"]
    );
}

#[test]
fn hits_answered_by_another_program_are_judged_by_the_same_options() {
    let whole_words = MatchFlags {
        whole_words: true,
        ..MatchFlags::default()
    };
    let query = Query::parse_with("report", "", whole_words).expect("a query");
    assert!(
        query
            .score("weekly report.pdf", r"c:\x\weekly report.pdf", false, 0, 0)
            .is_some()
    );
    // `_` ends a word, as `starts_a_word` reads it; a letter does not.
    assert!(
        query
            .score("report_v2.pdf", r"c:\x\report_v2.pdf", false, 0, 0)
            .is_some()
    );
    assert!(
        query
            .score("yearlyreport.pdf", r"c:\x\yearlyreport.pdf", false, 0, 0)
            .is_none()
    );
    let case = Query::parse_with(
        "report",
        "",
        MatchFlags {
            case_sensitive: true,
            ..MatchFlags::default()
        },
    )
    .expect("a query");
    assert!(
        case.score("Report.PDF", r"c:\x\Report.PDF", false, 0, 0)
            .is_none()
    );
    assert!(
        case.score("report.pdf", r"c:\x\report.pdf", false, 0, 0)
            .is_some()
    );
}

#[test]
fn near_misses_are_not_offered_when_a_filter_says_how_words_match() {
    let mut segment = Segment::empty();
    let root = segment.push(NO_PARENT, "C:", true);
    segment.push(root, "report.pdf", false);
    let cancel = AtomicBool::new(false);
    // A plain search tries the letters in order when a word is misspelt.
    let plain = Query::parse("rport", "").expect("a query");
    assert_eq!(segment.search(&plain, true, &cancel).len(), 1);
    let strict = Query::parse_with(
        "rport",
        "",
        MatchFlags {
            whole_words: true,
            ..MatchFlags::default()
        },
    )
    .expect("a query");
    assert!(segment.search(&strict, true, &cancel).is_empty());
}

#[test]
fn a_word_is_split_over_ignored_characters_for_a_service_scan() {
    let plain = Query::parse("report.pdf", "").expect("a query");
    assert_eq!(plain.name_terms(), ["report.pdf"]);
    // A name that holds the word over its punctuation holds each run between
    // the punctuation as well, so asking for every run keeps the scan's answer
    // a superset of the real matches.
    let ignoring = Query::parse_with(
        "Report.PDF",
        "",
        MatchFlags {
            ignore_punctuation: true,
            ..MatchFlags::default()
        },
    )
    .expect("a query");
    assert_eq!(ignoring.name_terms(), ["report", "pdf"]);
    let spaced = Query::parse_with(
        "weekly report",
        "",
        MatchFlags {
            ignore_whitespace: true,
            ..MatchFlags::default()
        },
    )
    .expect("a query");
    assert_eq!(spaced.name_terms(), ["weekly", "report"]);
}

#[test]
fn windows_own_folders_are_left_out_by_kind() {
    let mut indexing = Indexing::default();
    indexing.exclude.system_folders = true;
    let filters = IndexFilters::from_config(&indexing);
    assert!(!filters.is_default());
    let accepts = |path: &str| {
        let mut pass = filters.pass();
        pass.accepts_with(path, false, |_| None)
    };
    assert!(!accepts(r"C:\Windows\System32\notepad.exe"));
    assert!(!accepts(r"D:\Windows\explorer.exe"), "on every drive");
    assert!(!accepts(r"C:\$Recycle.Bin\S-1-5-18\report.docx"));
    assert!(!accepts(r"C:\Windows.old\Users\me\report.docx"));
    assert!(!accepts(r"D:\proj\node_modules\lodash\index.js"));
    assert!(!accepts(r"C:\proj\.git\config"));
    assert!(!accepts(r"C:\Windows\WinSxS\amd64_a_b_c\manifest.bin"));
    if let Some(temp) = std::env::var_os("TEMP") {
        let inside = Path::new(&temp).join("report.tmp");
        assert!(!accepts(&inside.to_string_lossy()), "{}", inside.display());
    }
    assert!(accepts(r"C:\Projects\report.docx"));
    // A folder that merely starts like a system one is not one.
    assert!(accepts(r"C:\mytemp\a.txt"));
    assert!(accepts(r"C:\Projects\windows-forms\Control.cs"));

    // Only the kinds asked for: with development folders alone, Windows' own
    // are still found.
    indexing.exclude.system_sets = vec![SystemFolderSet::Development];
    let filters = IndexFilters::from_config(&indexing);
    let mut pass = filters.pass();
    assert!(pass.accepts_with(r"C:\Windows\System32\notepad.exe", false, |_| None));
    assert!(!pass.accepts_with(r"C:\proj\node_modules\lodash\index.js", false, |_| None));

    // Off, nothing of this is looked at: the pass has nothing to do.
    indexing.exclude.system_folders = false;
    assert!(IndexFilters::from_config(&indexing).is_default());
}
