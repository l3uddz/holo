//! Releases: versions and tags, the assets of a release, the checksum check,
//! and taking the binary out of its archive.

use std::fmt;
use std::io::{self, Read};
use std::path::{Component, Path};

use anyhow::{Context as _, Result, bail, ensure};
use flate2::read::GzDecoder;
use sha2::{Digest as _, Sha256};

/// The only target that releases are built for.
pub(crate) const TARGET: &str = "x86_64-unknown-linux-musl";

/// The checksum file of every release.
pub(crate) const SUMS: &str = "SHA256SUMS";

/// The largest `SHA256SUMS` holo reads.
pub(crate) const SUMS_LIMIT: u64 = 64 * 1024;

/// The largest archive holo downloads.
pub(crate) const ARCHIVE_LIMIT: u64 = 100 * 1024 * 1024;

/// The most bytes holo inflates from an archive.
const INFLATED_LIMIT: u64 = 256 * 1024 * 1024;

/// The largest binary holo installs.
const BINARY_LIMIT: u64 = 128 * 1024 * 1024;

/// A version as `MAJOR.MINOR.PATCH`, ordered by number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// Parses a bare `MAJOR.MINOR.PATCH`, such as an installed version.
    #[must_use]
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(number);
        let version = Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(version)
    }

    /// Parses a release tag: `v` followed by `MAJOR.MINOR.PATCH`.
    #[must_use]
    pub(crate) fn from_tag(tag: &str) -> Option<Self> {
        tag.strip_prefix('v').and_then(Self::parse)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// A decimal number of ASCII digits only.
fn number(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// One asset of a release: its name and its API download URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asset {
    pub(crate) name: String,
    pub(crate) url: String,
}

/// The latest release of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Release {
    pub(crate) tag: String,
    pub(crate) assets: Vec<Asset>,
}

/// The two assets holo installs a binary from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Assets<'a> {
    pub(crate) archive: &'a Asset,
    pub(crate) sums: &'a Asset,
}

/// The name of the archive that holds `binary`.
pub(crate) fn archive_name(binary: &str) -> String {
    format!("{binary}-{TARGET}.tar.gz")
}

/// Finds the archive of `binary` and `SHA256SUMS` in `release`.
pub(crate) fn assets<'a>(release: &'a Release, binary: &str) -> Result<Assets<'a>> {
    let find = |name: &str| {
        release
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .with_context(|| format!("release {} has no asset `{name}`", release.tag))
    };
    Ok(Assets {
        archive: find(&archive_name(binary))?,
        sums: find(SUMS)?,
    })
}

/// Checks the SHA-256 of `archive` against its line in `sums`.
pub(crate) fn check_sum(sums: &[u8], name: &str, archive: &[u8]) -> Result<()> {
    ensure!(
        u64::try_from(sums.len()).is_ok_and(|len| len <= SUMS_LIMIT),
        "`{SUMS}` is larger than {SUMS_LIMIT} bytes"
    );
    let sums = std::str::from_utf8(sums).with_context(|| format!("`{SUMS}` is not text"))?;
    let expected = sums
        .lines()
        .find_map(|line| sum_for(line, name))
        .with_context(|| format!("`{SUMS}` has no line for `{name}`"))?;
    let actual = hex(&Sha256::digest(archive));
    ensure!(
        expected.eq_ignore_ascii_case(&actual),
        "the checksum of `{name}` does not match `{SUMS}`"
    );
    Ok(())
}

/// The checksum in `line` when it is for `name`: `<hex>  <name>`, or
/// `<hex> *<name>` for binary mode.
fn sum_for<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let (sum, file) = line.split_once(' ')?;
    let file = file.strip_prefix(' ').or_else(|| file.strip_prefix('*'))?;
    (file == name).then_some(sum)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Takes the one regular file `binary` at the top level out of a gzip tar
/// archive. Nothing is written to disk, so no path in the archive matters.
pub(crate) fn extract(archive: &[u8], binary: &str) -> Result<Vec<u8>> {
    let inflated = Limited::new(GzDecoder::new(archive), INFLATED_LIMIT);
    let mut tar = tar::Archive::new(inflated);
    let mut found = None;
    for entry in tar.entries().context("failed to read the archive")? {
        let entry = entry.context("failed to read the archive")?;
        if !entry.header().entry_type().is_file() || !is_top_level(&entry.path()?, binary) {
            continue;
        }
        ensure!(found.is_none(), "the archive has more than one `{binary}`");
        found = Some(read_binary(entry, binary)?);
    }
    // tar stops at its end marker, but gzip checks its trailer only at the
    // end of the stream, and bytes after the marker count towards the limit.
    io::copy(&mut tar.into_inner(), &mut io::sink()).context("failed to read the archive")?;
    found.with_context(|| format!("the archive has no `{binary}`"))
}

fn read_binary(entry: impl Read, binary: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    entry
        .take(BINARY_LIMIT + 1)
        .read_to_end(&mut bytes)
        .context("failed to read the archive")?;
    ensure!(!bytes.is_empty(), "`{binary}` in the archive is empty");
    ensure!(
        u64::try_from(bytes.len()).is_ok_and(|len| len <= BINARY_LIMIT),
        "`{binary}` in the archive is larger than {BINARY_LIMIT} bytes"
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

/// A reader that fails once more than `limit` bytes were read, so a small
/// archive can't inflate without bound.
struct Limited<R> {
    inner: R,
    left: u64,
}

impl<R> Limited<R> {
    const fn new(inner: R, limit: u64) -> Self {
        Self { inner, left: limit }
    }
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        match u64::try_from(read)
            .ok()
            .and_then(|n| self.left.checked_sub(n))
        {
            Some(left) => {
                self.left = left;
                Ok(read)
            }
            None => Err(io::Error::other(format!(
                "the archive inflates to more than {INFLATED_LIMIT} bytes"
            ))),
        }
    }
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
pub(crate) mod tests {
    use super::*;

    /// Builds a gzip tar archive of `(path, contents)` regular files.
    pub(crate) fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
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

    pub(crate) fn gzip(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    pub(crate) fn sums(name: &str, archive: &[u8]) -> String {
        format!("{}  {name}\n", hex(&Sha256::digest(archive)))
    }

    #[test]
    fn parses_versions_and_tags() {
        assert_eq!(Version::from_tag("v1.2.3"), Version::parse("1.2.3"));
        assert_eq!(Version::parse("1.2.3").unwrap().to_string(), "1.2.3");
        for tag in [
            "1.2.3",
            "v1.2",
            "v1.2.3-rc.1",
            "release-7",
            "",
            "v",
            "v1..3",
        ] {
            assert_eq!(Version::from_tag(tag), None, "{tag}");
        }
        for version in ["v1.2.3", "1.2", "1.2.3.4", "1.+2.3", "1.2.x"] {
            assert_eq!(Version::parse(version), None, "{version}");
        }
        assert!(Version::from_tag("v0.10.0") > Version::from_tag("v0.9.9"));
        assert!(Version::parse("1.0.0") > Version::parse("0.99.99"));
    }

    #[test]
    fn checks_sums() {
        let archive = b"archive";
        let good = sums("holo.tar.gz", archive);
        check_sum(good.as_bytes(), "holo.tar.gz", archive).unwrap();
        let binary_mode = good.replace("  ", " *");
        check_sum(binary_mode.as_bytes(), "holo.tar.gz", archive).unwrap();

        let other = format!("{}\n{}", sums("x.tar.gz", b"x"), good.to_uppercase());
        let err = check_sum(other.as_bytes(), "holo.tar.gz", archive).unwrap_err();
        assert!(
            err.to_string().contains("no line for `holo.tar.gz`"),
            "{err}"
        );

        let err = check_sum(good.as_bytes(), "holo.tar.gz", b"changed").unwrap_err();
        assert!(err.to_string().contains("does not match"), "{err}");

        let big = vec![b'a'; 64 * 1024 + 1];
        let err = check_sum(&big, "holo.tar.gz", archive).unwrap_err();
        assert!(err.to_string().contains("larger than"), "{err}");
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
    fn chooses_assets() {
        let asset = |name: &str| Asset {
            name: name.to_owned(),
            url: format!("https://api.example.com/{name}"),
        };
        let release = Release {
            tag: "v1.0.0".to_owned(),
            assets: vec![asset(SUMS), asset(&archive_name("holo"))],
        };
        let found = assets(&release, "holo").unwrap();
        assert_eq!(found.archive.name, "holo-x86_64-unknown-linux-musl.tar.gz");
        assert_eq!(found.sums.name, SUMS);

        let err = assets(&release, "holo-backup").unwrap_err();
        assert!(
            err.to_string()
                .contains("`holo-backup-x86_64-unknown-linux-musl.tar.gz`"),
            "{err}"
        );
        let no_sums = Release {
            assets: vec![asset(&archive_name("holo"))],
            ..release
        };
        let err = assets(&no_sums, "holo").unwrap_err();
        assert!(err.to_string().contains("`SHA256SUMS`"), "{err}");
    }
}
