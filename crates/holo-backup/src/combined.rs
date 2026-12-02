//! One list of the local runs and the runs on the backup remote.

use std::collections::BTreeMap;
use std::io;

use crate::overview::{LocalRun, RemoteRun, size};
use crate::verify::{local_fields, write_total};

/// One run of the list, keyed by its name without `.partial`.
enum Entry {
    /// A local run, and whether the remote has an uploaded copy (`Some(true)`),
    /// an incomplete one (`Some(false)`) or none.
    Local(LocalRun, Option<bool>),
    /// A run only on the remote.
    Remote(RemoteRun),
}

impl Entry {
    fn line(&self) -> (String, u64) {
        match self {
            Self::Local(run, remote) => {
                let place = match remote {
                    None => "local",
                    Some(true) => "local+remote",
                    Some(false) => "local+remote(incomplete)",
                };
                let line = format!("{}  {place}  {}", run.name, local_fields(run));
                (line, run.bytes)
            }
            Self::Remote(run) => {
                let line = format!(
                    "{}  remote  {}  -  {}  -",
                    run.name,
                    run.state(),
                    size(run.bytes)
                );
                (line, run.bytes)
            }
        }
    }
}

/// Writes one line per run, newest first, and the total line. A run with a
/// local copy shows the fields of `holo backup ls`, and a run only on the
/// remote shows its remote state and size.
pub(crate) fn write(
    out: &mut impl io::Write,
    local: impl IntoIterator<Item = LocalRun>,
    remote: impl IntoIterator<Item = RemoteRun>,
) -> io::Result<()> {
    let mut runs = BTreeMap::new();
    for run in local {
        let key = run.name.strip_suffix(".partial").unwrap_or(&run.name);
        runs.insert(key.to_owned(), Entry::Local(run, None));
    }
    for run in remote {
        match runs.get_mut(&run.name) {
            Some(Entry::Local(_, copy)) => *copy = Some(run.uploaded),
            _ => {
                runs.insert(run.name.clone(), Entry::Remote(run));
            }
        }
    }
    let mut total = 0_u64;
    for entry in runs.values().rev() {
        let (line, bytes) = entry.line();
        writeln!(out, "{line}")?;
        total = total.saturating_add(bytes);
    }
    write_total(out, runs.len(), total)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let mut out = Vec::new();
        write(&mut out, local, remote).unwrap();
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
            "20261203T030000Z.partial  local+remote  incomplete  2 apps  10 B  snapshot\n\
             20261202T030000Z  local+remote  complete  2 apps  2.0 KiB  snapshot\n\
             20261201T030000Z  local+remote(incomplete)  failed: 1  2 apps  30 B  snapshot\n\
             20261130T030000Z  remote  uploaded  -  1.0 KiB  -\n\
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
            "20261202T030000Z  local  complete  2 apps  1 B  snapshot\n\
             20261201T030000Z  remote  incomplete  -  2 B  -\n\
             total  2 runs  3 B\n"
        );
    }

    #[test]
    fn no_runs_print_nothing() {
        assert_eq!(render(Vec::new(), Vec::new()), "");
    }
}
