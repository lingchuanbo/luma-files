//! The "Select" submenu's matching rules, kept pure so the picks can be
//! tested without a listing. Every rule works on the rows currently on screen
//! (`filtered_entries`), in their displayed order; folders are skipped by the
//! file rules except the two parity picks, which only count files as well.

use std::path::Path;

use nohrs_services::fs::listing::FileEntryDto;

use super::filter::KindFilter;

/// How many days "the last 7 days" covers in the menu.
pub(crate) const RECENT_DAYS: i64 = 7;
const DAY_SECONDS: i64 = 86_400;

/// Local wall-clock now, for "today" and "the last 7 days".
pub(crate) fn local_now() -> time::OffsetDateTime {
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    time::OffsetDateTime::now_utc().to_offset(offset)
}

/// Files are every row that is not a folder; links and other non-folder
/// entries count as files, as in the filter bar.
fn is_file(entry: &FileEntryDto) -> bool {
    entry.kind != "dir"
}

fn file_stem(entry: &FileEntryDto) -> Option<String> {
    Path::new(&entry.name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_lowercase())
}

fn extension(entry: &FileEntryDto) -> Option<String> {
    Path::new(&entry.name)
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
}

fn local_date(modified: u64, offset: time::UtcOffset) -> Option<time::Date> {
    let seconds = i64::try_from(modified).ok()?;
    let moment = time::OffsetDateTime::from_unix_timestamp(seconds).ok()?;
    Some(moment.to_offset(offset).date())
}

fn paths<'a>(entries: &'a [FileEntryDto], keep: impl Fn(&FileEntryDto) -> bool) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| is_file(entry) && keep(entry))
        .map(|entry| entry.path.clone())
        .collect()
}

/// Files at odd or even positions in the displayed order, counting only
/// files: `odd` picks the 1st, 3rd, 5th file, the other the 2nd, 4th, 6th.
pub(crate) fn odd_even_files(entries: &[FileEntryDto], odd: bool) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| is_file(entry))
        .enumerate()
        .filter(|(index, _)| (index % 2 == 0) == odd)
        .map(|(_, entry)| entry.path.clone())
        .collect()
}

/// Files sharing the clicked file's stem: `photo.png` picks `photo.jpg`,
/// `photo.webp`, and itself; the extension does not matter.
pub(crate) fn same_name_files(entries: &[FileEntryDto], reference: &FileEntryDto) -> Vec<String> {
    let Some(wanted) = file_stem(reference) else {
        return Vec::new();
    };
    paths(entries, |entry| {
        file_stem(entry).as_deref() == Some(wanted.as_str())
    })
}

/// Files sharing the clicked file's extension, ignoring case. A file without
/// an extension picks the other extensionless files.
pub(crate) fn same_extension_files(
    entries: &[FileEntryDto],
    reference: &FileEntryDto,
) -> Vec<String> {
    let wanted = extension(reference);
    paths(entries, |entry| extension(entry) == wanted)
}

/// Files of one kind (images, videos, audio, documents, archives, programs).
pub(crate) fn files_of_kind(entries: &[FileEntryDto], kind: KindFilter) -> Vec<String> {
    paths(entries, |entry| KindFilter::of_name(&entry.name) == kind)
}

/// Files last modified on the local calendar day of `now`.
pub(crate) fn files_modified_today(
    entries: &[FileEntryDto],
    now: time::OffsetDateTime,
) -> Vec<String> {
    let today = now.date();
    let offset = now.offset();
    paths(entries, |entry| {
        local_date(entry.modified, offset).is_some_and(|date| date == today)
    })
}

/// Files last modified within the last `days` days of `now`, counting back
/// from that instant (not calendar days).
pub(crate) fn files_modified_in_last_days(
    entries: &[FileEntryDto],
    now: time::OffsetDateTime,
    days: i64,
) -> Vec<String> {
    let cutoff = now
        .unix_timestamp()
        .saturating_sub(days.max(0).saturating_mul(DAY_SECONDS));
    paths(entries, |entry| {
        i64::try_from(entry.modified).is_ok_and(|modified| modified >= cutoff)
    })
}

/// Regular files of zero bytes; folders and links are never "empty files".
pub(crate) fn empty_files(entries: &[FileEntryDto]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| entry.kind == "file" && entry.size == 0)
        .map(|entry| entry.path.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: &str, size: u64, modified: u64) -> FileEntryDto {
        FileEntryDto {
            name: name.into(),
            path: format!("C:/select-test/{name}"),
            kind: kind.into(),
            size,
            modified,
        }
    }

    fn names(paths: Vec<String>) -> Vec<String> {
        paths
            .into_iter()
            .map(|path| path.rsplit('/').next().unwrap_or(path.as_str()).to_string())
            .collect()
    }

    #[test]
    fn odd_and_even_count_only_files_in_displayed_order() {
        let entries = vec![
            entry("folder", "dir", 0, 0),
            entry("a.txt", "file", 1, 0),
            entry("b.txt", "file", 2, 0),
            entry("c.txt", "file", 3, 0),
            entry("d.txt", "file", 4, 0),
        ];
        assert_eq!(
            names(odd_even_files(&entries, true)),
            ["a.txt", "c.txt"],
            "the 1st and 3rd file; the folder is not counted and not picked"
        );
        assert_eq!(names(odd_even_files(&entries, false)), ["b.txt", "d.txt"]);
    }

    #[test]
    fn same_name_picks_every_extension_of_the_stem() {
        let entries = vec![
            entry("photo.png", "file", 1, 0),
            entry("photo.jpg", "file", 1, 0),
            entry("PHOTO.webp", "file", 1, 0),
            entry("other.png", "file", 1, 0),
            entry("photo", "dir", 0, 0),
        ];
        let reference = &entries[0];
        assert_eq!(
            names(same_name_files(&entries, reference)),
            ["photo.png", "photo.jpg", "PHOTO.webp"]
        );
    }

    #[test]
    fn same_extension_ignores_case_and_handles_files_without_one() {
        let entries = vec![
            entry("a.PNG", "file", 1, 0),
            entry("b.png", "file", 1, 0),
            entry("c.jpg", "file", 1, 0),
            entry("readme", "file", 1, 0),
            entry("LICENSE", "file", 1, 0),
            entry("folder.png", "dir", 0, 0),
        ];
        assert_eq!(
            names(same_extension_files(&entries, &entries[0])),
            ["a.PNG", "b.png"]
        );
        assert_eq!(
            names(same_extension_files(&entries, &entries[3])),
            ["readme", "LICENSE"]
        );
    }

    #[test]
    fn kinds_follow_the_filter_bar_and_skip_folders() {
        let entries = vec![
            entry("a.png", "file", 1, 0),
            entry("b.mp4", "file", 1, 0),
            entry("c.txt", "file", 1, 0),
            entry("d.zip", "file", 1, 0),
            entry("e.exe", "file", 1, 0),
            entry("f.mp3", "file", 1, 0),
            entry("pictures", "dir", 0, 0),
        ];
        assert_eq!(
            names(files_of_kind(&entries, KindFilter::Images)),
            ["a.png"]
        );
        assert_eq!(
            names(files_of_kind(&entries, KindFilter::Videos)),
            ["b.mp4"]
        );
        assert_eq!(names(files_of_kind(&entries, KindFilter::Audio)), ["f.mp3"]);
        assert_eq!(
            names(files_of_kind(&entries, KindFilter::Documents)),
            ["c.txt"]
        );
        assert_eq!(
            names(files_of_kind(&entries, KindFilter::Archives)),
            ["d.zip"]
        );
        assert_eq!(
            names(files_of_kind(&entries, KindFilter::Programs)),
            ["e.exe"]
        );
    }

    #[test]
    fn today_and_recent_days_use_local_time() {
        let offset = time::UtcOffset::from_hms(8, 0, 0).expect("a valid offset");
        let midnight = time::Date::from_calendar_date(2026, time::Month::December, 18)
            .expect("a valid date")
            .with_time(time::Time::MIDNIGHT)
            .assume_offset(offset);
        let now = midnight + time::Duration::hours(10);
        let stamp = |moment: time::OffsetDateTime| u64::try_from(moment.unix_timestamp()).unwrap();
        let entries = vec![
            entry("today-start", "file", 1, stamp(midnight)),
            entry("today-now", "file", 1, stamp(now)),
            entry(
                "yesterday-late",
                "file",
                1,
                stamp(midnight - time::Duration::seconds(1)),
            ),
            entry(
                "six-days-ago",
                "file",
                1,
                stamp(now - time::Duration::days(6)),
            ),
            entry(
                "eight-days-ago",
                "file",
                1,
                stamp(now - time::Duration::days(8)),
            ),
            entry("folder", "dir", 0, stamp(now)),
        ];
        assert_eq!(
            names(files_modified_today(&entries, now)),
            ["today-start", "today-now"],
            "midnight belongs to today, the second before does not"
        );
        assert_eq!(
            names(files_modified_in_last_days(&entries, now, RECENT_DAYS)),
            ["today-start", "today-now", "yesterday-late", "six-days-ago"]
        );
    }

    #[test]
    fn empty_files_are_regular_files_of_zero_bytes() {
        let entries = vec![
            entry("empty.txt", "file", 0, 0),
            entry("full.txt", "file", 1, 0),
            entry("empty-folder", "dir", 0, 0),
            entry("dangling-link", "symlink", 0, 0),
            entry("zero-but-other", "other", 0, 0),
        ];
        assert_eq!(names(empty_files(&entries)), ["empty.txt"]);
    }
}
