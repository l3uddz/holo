//! Run age formatting for `holo backup ls`.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::manifest::run_seconds;

/// Seconds since the Unix epoch now, or 0 if the clock is before it.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A run name followed by its age, such as `20261202T155647Z (3h ago)`.
/// A name without a time stays as it is.
pub(crate) fn name_and_age(name: &str, now: u64) -> String {
    let stamp = name.strip_suffix(".partial").unwrap_or(name);
    run_seconds(stamp).map_or_else(
        || name.to_owned(),
        |seconds| format!("{name} ({})", ago(now.saturating_sub(seconds))),
    )
}

fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{}m ago", seconds / 60),
        3_600..86_400 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_reports_current_unix_timestamp() {
        let expected = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(now().abs_diff(expected) <= 60);
    }

    proptest::proptest! {
        #[test]
        fn proptest_invalid_dates_and_times_have_no_age(
            year in 1970..=2999u16, day in 30..=31u8, hour in 24..=99u8,
        ) {
            let name = format!("{year}02{day}T030000Z");
            assert_eq!(name_and_age(&name, 1_800_000_000), name);
            let name = format!("{year}0101T{hour}0000Z");
            assert_eq!(name_and_age(&name, 1_800_000_000), name);
        }
    }

    #[test]
    fn the_age_follows_the_run_name() {
        let name = "20261202T155647Z";
        let start = run_seconds(name).unwrap();
        for (now, age) in [
            (start - 5, "just now"),
            (start + 59, "just now"),
            (start + 60, "1m ago"),
            (start + 3_599, "59m ago"),
            (start + 3 * 3_600 + 1, "3h ago"),
            (start + 86_400, "1d ago"),
        ] {
            assert_eq!(name_and_age(name, now), format!("{name} ({age})"));
        }
        assert_eq!(
            name_and_age("20261202T155647Z.partial", start),
            "20261202T155647Z.partial (just now)"
        );
        assert_eq!(name_and_age("other", start), "other");
    }
}
