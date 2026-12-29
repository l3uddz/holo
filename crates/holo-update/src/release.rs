//! Names and extracts binary release archives for supported targets.

use std::io::{self, Read};
use std::path::{Component, Path};

use anyhow::{Context as _, Result, bail, ensure};
use flate2::read::MultiGzDecoder;
use holo_release::Limited;

/// The only target that releases are built for.
pub(crate) const TARGET: &str = "x86_64-unknown-linux-musl";

/// The largest archive holo downloads.
pub(crate) const ARCHIVE_LIMIT: u64 = 100 * 1024 * 1024;

/// The most bytes holo inflates from an archive.
const INFLATED_LIMIT: u64 = 256 * 1024 * 1024;

/// The largest binary holo installs.
const BINARY_LIMIT: u64 = 128 * 1024 * 1024;

/// The name of the archive that holds `binary`.
pub(crate) fn archive_name(binary: &str) -> String {
    format!("{binary}-{TARGET}.tar.gz")
}

/// Takes the one regular file `binary` at the top level out of a gzip tar
/// archive. Nothing is written to disk, so no path in the archive matters.
pub(crate) fn extract(archive: &[u8], binary: &str) -> Result<Vec<u8>> {
    let inflated = Limited::new(MultiGzDecoder::new(archive), INFLATED_LIMIT);
    let mut tar = tar::Archive::new(inflated);
    let mut found = None;
    for entry in tar.entries().context("failed to read the archive")? {
        let entry = entry.context("failed to read the archive")?;
        if !entry.header().entry_type().is_file() || !is_top_level(&entry.path()?, binary) {
            continue;
        }
        ensure!(found.is_none(), "the archive has more than one `{binary}`");
        found = Some(read_binary(entry, binary, BINARY_LIMIT)?);
    }
    // tar stops at its end marker, but gzip checks its trailer only at the
    // end of the stream, and bytes after the marker count towards the limit.
    io::copy(&mut tar.into_inner(), &mut io::sink()).context("failed to read the archive")?;
    found.with_context(|| format!("the archive has no `{binary}`"))
}

fn read_binary(entry: impl Read, binary: &str, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    entry
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .context("failed to read the archive")?;
    ensure!(!bytes.is_empty(), "`{binary}` in the archive is empty");
    ensure!(
        u64::try_from(bytes.len()).is_ok_and(|len| len <= limit),
        "`{binary}` in the archive is larger than {limit} bytes"
    );
    Ok(bytes)
}

/// Whether `path` is `binary` or `./binary`.
fn is_top_level(path: &Path, binary: &str) -> bool {
    let mut parts = path
        .components()
        .filter(|part| !matches!(part, Component::CurDir));
    matches!(parts.next(), Some(Component::Normal(name)) if name == binary)
        && parts.next().is_none()
}

/// Fails unless holo runs on the target that releases are built for.
pub(crate) fn check_target() -> Result<()> {
    if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
        Ok(())
    } else {
        bail!("releases are built only for {TARGET}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a gzip tar archive of `(path, contents)` regular files.
    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, contents) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            header.set_entry_type(tar::EntryType::Regular);
            // `append_data` refuses `..`, so write the name into the header.
            header.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_cksum();
            builder.append(&header, *contents).unwrap();
        }
        gzip(&builder.into_inner().unwrap())
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    proptest::proptest! {
        #[test]
        fn proptest_extract_ignores_nested_namesakes_in_either_order(
            directory in "[a-z]{1,16}", payload in proptest::collection::vec(0..=255u8, 1..128),
            nested_first in proptest::bool::ANY,
        ) {
            let nested = format!("{directory}/holo");
            let mut files = [("./holo", payload.as_slice()), (&nested, b"other".as_slice())];
            if nested_first {
                files.reverse();
            }
            assert_eq!(extract(&archive(&files), "holo").unwrap(), payload);
        }
    }

    #[test]
    fn takes_the_top_level_binary() {
        let only = archive(&[("LICENSE-MIT", b"mit"), ("holo", b"#!/bin/sh\n")]);
        assert_eq!(extract(&only, "holo").unwrap(), b"#!/bin/sh\n");
        let dotted = archive(&[("./holo", b"new")]);
        assert_eq!(extract(&dotted, "holo").unwrap(), b"new");
    }

    #[test]
    fn refuses_archives_without_one_usable_binary() {
        type Files<'a> = &'a [(&'a str, &'a [u8])];
        let cases: [(Files<'_>, &str); 5] = [
            (&[("LICENSE-MIT", b"mit")], "has no `holo`"),
            (&[("../holo", b"x"), ("dir/holo", b"x")], "has no `holo`"),
            (&[("holo", b"")], "is empty"),
            (&[("holo", b"a"), ("./holo", b"b")], "more than one"),
            (&[("holo-docker", b"x")], "has no `holo`"),
        ];
        for (files, message) in cases {
            let err = extract(&archive(files), "holo").unwrap_err();
            assert!(format!("{err:#}").contains(message), "{files:?}: {err:#}");
        }
    }

    #[test]
    fn ignores_a_link_named_like_the_binary() {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        builder
            .append_link(&mut header, "holo", "/etc/passwd")
            .unwrap();
        let link = gzip(&builder.into_inner().unwrap());
        let err = extract(&link, "holo").unwrap_err();
        assert!(err.to_string().contains("has no `holo`"), "{err}");
    }

    #[test]
    fn refuses_truncated_and_oversized_archives() {
        let full = archive(&[("holo", b"#!/bin/sh\n")]);
        assert!(extract(&full[..full.len() / 2], "holo").is_err());
        assert!(extract(b"not gzip", "holo").is_err());

        // A gzip stream without its trailer, which holds the checksum.
        let err = extract(&full[..full.len() - 8], "holo").unwrap_err();
        assert!(
            format!("{err:#}").contains("failed to read the archive"),
            "{err:#}"
        );

        // Zeros compress well: a small archive whose bytes after the tar end
        // marker inflate past the limit.
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        builder
            .append_data(&mut header, "holo", &b"new"[..])
            .unwrap();
        let mut tar = builder.into_inner().unwrap();
        tar.resize(usize::try_from(INFLATED_LIMIT).unwrap() + 1024, 0);
        let bomb = gzip(&tar);
        assert!(bomb.len() < tar.len() / 100);
        let err = extract(&bomb, "holo").unwrap_err();
        assert!(
            format!("{err:#}").contains("inflates to more than"),
            "{err:#}"
        );
    }

    #[test]
    fn extracts_binary_from_multi_member_gzip_archive() {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(12);
        header.set_mode(0o755);
        header.set_entry_type(tar::EntryType::Regular);
        builder
            .append_data(&mut header, "holo", &b"#!/bin/sh\n#x"[..])
            .unwrap();
        let tar = builder.into_inner().unwrap();
        let mid = tar.len() / 2;
        let mut multi = gzip(&tar[..mid]);
        multi.extend_from_slice(&gzip(&tar[mid..]));
        assert_eq!(extract(&multi, "holo").unwrap(), b"#!/bin/sh\n#x");
    }

    #[test]
    fn read_binary_enforces_exact_and_over_limit_boundaries() {
        assert_eq!(read_binary(&b"abcd"[..], "holo", 4).unwrap(), b"abcd");
        let err = read_binary(&b"abcde"[..], "holo", 4).unwrap_err();
        assert!(err.to_string().contains("larger than 4 bytes"), "{err:#}");
    }

    #[test]
    fn extracts_binary_larger_than_one_mib() {
        let payload = vec![b'x'; 1_100_000];
        let tar_gz = archive(&[("holo", &payload)]);
        let extracted = extract(&tar_gz, "holo").unwrap();
        assert_eq!(extracted.len(), payload.len());
    }
}
