//! One list of the local runs and the runs on the backup remote.

use std::collections::BTreeMap;
use std::io;

use anyhow::Result;

use crate::overview::{LocalRun, RemoteRun, size};
use crate::table;
use crate::verify::{RunListEntry, local_fields, split_modes, write_run_list_json, write_total};

/// One run of the list, keyed by its name without `.partial`.
enum Entry {
    /// A local run, and whether the remote has an uploaded copy (`Some(true)`),
    /// an incomplete one (`Some(false)`) or none.
    Local(LocalRun, Option<bool>),
    /// A run only on the remote.
    Remote(RemoteRun),
}

impl Entry {
    /// The cells of its line (name and age, place, state, count, size and
    /// modes) and its size.
    fn row(&self, now: u64) -> (Vec<String>, u64) {
        match self {
            Self::Local(run, remote) => {
                let place = match remote {
                    None => "local",
                    Some(true) => "local+remote",
                    Some(false) => "local+remote(incomplete)",
                };
                let mut row = vec![table::name_and_age(&run.name, now), place.to_owned()];
                row.extend(local_fields(run));
                (row, run.bytes)
            }
            Self::Remote(run) => {
                let row = vec![
                    table::name_and_age(&run.name, now),
                    "remote".to_owned(),
                    run.state().to_owned(),
                    "-".to_owned(),
                    size(run.bytes),
                    "-".to_owned(),
                ];
                (row, run.bytes)
            }
        }
    }
}

/// Writes one line per run, newest first, in aligned columns, and the total
/// line. A run with a local copy shows the fields of `holo backup ls`, and a
/// run only on the remote shows its remote state and size.
pub(crate) fn write(
    out: &mut impl io::Write,
    now: u64,
    local: impl IntoIterator<Item = LocalRun>,
    remote: impl IntoIterator<Item = RemoteRun>,
) -> io::Result<()> {
    let mut total = 0_u64;
    let rows: Vec<_> = join(local, remote)
        .values()
        .rev()
        .map(|entry| {
            let (row, bytes) = entry.row(now);
            total = total.saturating_add(bytes);
            row
        })
        .collect();
    holo_log::write_rows(out, &rows)?;
    write_total(out, rows.len(), total)
}

pub(crate) fn write_json(
    out: &mut impl io::Write,
    local: impl IntoIterator<Item = LocalRun>,
    remote: impl IntoIterator<Item = RemoteRun>,
) -> Result<()> {
    let mut total = 0_u64;
    let runs: Vec<_> = join(local, remote)
        .into_values()
        .rev()
        .map(|entry| match entry {
            Entry::Local(run, remote) => {
                total = total.saturating_add(run.bytes);
                let place = match remote {
                    None => "local",
                    Some(true) => "local+remote",
                    Some(false) => "local+remote(incomplete)",
                };
                RunListEntry {
                    name: run.name,
                    place,
                    state: run.state.to_string(),
                    apps: Some(run.apps),
                    bytes: run.bytes,
                    modes: split_modes(&run.modes),
                }
            }
            Entry::Remote(run) => {
                total = total.saturating_add(run.bytes);
                RunListEntry {
                    state: run.state().to_owned(),
                    name: run.name,
                    place: "remote",
                    apps: None,
                    bytes: run.bytes,
                    modes: Vec::new(),
                }
            }
        })
        .collect();
    write_run_list_json(out, runs, total)
}

fn join(
    local: impl IntoIterator<Item = LocalRun>,
    remote: impl IntoIterator<Item = RemoteRun>,
) -> BTreeMap<(String, bool), Entry> {
    let mut runs = BTreeMap::new();
    for run in local {
        let base = run.base_name().to_owned();
        let partial = run.name != base;
        runs.insert((base, partial), Entry::Local(run, None));
    }
    for run in remote {
        let key = (run.name.clone(), false);
        if let Some(Entry::Local(_, copy)) = runs.get_mut(&key) {
            *copy = Some(run.uploaded);
        } else if let Some(Entry::Local(_, copy)) = runs.get_mut(&(run.name.clone(), true)) {
            *copy = Some(run.uploaded);
        } else {
            runs.insert(key, Entry::Remote(run));
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::run_seconds;
    use crate::overview::LocalRunState;

    fn local(name: &str, state: LocalRunState, bytes: u64) -> LocalRun {
        LocalRun {
            name: name.to_owned(),
            state,
            apps: 2,
            bytes,
            modes: "snapshot".to_owned(),
        }
    }

    fn remote(name: &str, uploaded: bool, bytes: u64) -> RemoteRun {
        RemoteRun {
            name: name.to_owned(),
            uploaded,
            bytes,
        }
    }

    fn render(local: Vec<LocalRun>, remote: Vec<RemoteRun>) -> String {
        let now = run_seconds("20261203T060000Z").unwrap();
        let mut out = Vec::new();
        write(&mut out, now, local, remote).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_run_in_both_places_is_one_line_marked_local_and_remote() {
        let text = render(
            vec![
                local("20261203T030000Z.partial", LocalRunState::Incomplete, 10),
                local("20261202T030000Z", LocalRunState::Complete, 2048),
                local("20261201T030000Z", LocalRunState::Failed(1), 30),
            ],
            vec![
                remote("20261203T030000Z", true, 99),
                remote("20261202T030000Z", true, 2100),
                remote("20261201T030000Z", false, 5),
                remote("20261130T030000Z", true, 1024),
            ],
        );
        assert_eq!(
            text,
            "20261203T030000Z.partial (3h ago)  local+remote              incomplete  2 apps  10 B     snapshot\n\
             20261202T030000Z (1d ago)          local+remote              complete    2 apps  2.0 KiB  snapshot\n\
             20261201T030000Z (2d ago)          local+remote(incomplete)  failed: 1   2 apps  30 B     snapshot\n\
             20261130T030000Z (3d ago)          remote                    uploaded    -       1.0 KiB  -\n\
             total  4 runs  3.0 KiB\n"
        );
    }

    #[test]
    fn runs_in_one_place_are_marked_with_that_place() {
        let text = render(
            vec![local("20261202T030000Z", LocalRunState::Complete, 1)],
            vec![remote("20261201T030000Z", false, 2)],
        );
        assert_eq!(
            text,
            "20261202T030000Z (1d ago)  local   complete    2 apps  1 B  snapshot\n\
             20261201T030000Z (2d ago)  remote  incomplete  -       2 B  -\n\
             total  2 runs  3 B\n"
        );
    }

    #[test]
    fn no_runs_print_nothing() {
        assert_eq!(render(Vec::new(), Vec::new()), "");
    }

    #[test]
    fn same_timestamp_finished_and_partial_local_runs_stay_distinct() {
        let text = render(
            vec![
                local("20261202T030000Z.partial", LocalRunState::Incomplete, 10),
                local("20261202T030000Z", LocalRunState::Complete, 2048),
            ],
            vec![remote("20261202T030000Z", true, 2100)],
        );
        assert_eq!(
            text,
            "20261202T030000Z.partial (1d ago)  local         incomplete  2 apps  10 B     snapshot\n\
             20261202T030000Z (1d ago)          local+remote  complete    2 apps  2.0 KiB  snapshot\n\
             total  2 runs  2.0 KiB\n"
        );

        let local_only = render(
            vec![
                local("20261202T030000Z", LocalRunState::Complete, 2048),
                local("20261202T030000Z.partial", LocalRunState::Incomplete, 10),
            ],
            Vec::new(),
        );
        assert_eq!(
            local_only,
            "20261202T030000Z.partial (1d ago)  local  incomplete  2 apps  10 B     snapshot\n\
             20261202T030000Z (1d ago)          local  complete    2 apps  2.0 KiB  snapshot\n\
             total  2 runs  2.0 KiB\n"
        );
    }
}
