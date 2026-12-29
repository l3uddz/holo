//! Release versions, assets, checksums and bounded archive reads.

use std::fmt;
use std::io::{self, Read};

use anyhow::{Context as _, Result, ensure};
use sha2::{Digest as _, Sha256};

/// The checksum file of every release.
const SUMS: &str = "SHA256SUMS";

/// The largest `SHA256SUMS` holo reads.
pub const SUMS_LIMIT: u64 = 64 * 1024;

/// A version as `MAJOR.MINOR.PATCH`, ordered by number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// Parses a bare `MAJOR.MINOR.PATCH`, such as an installed version.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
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
    pub fn from_tag(tag: &str) -> Option<Self> {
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
pub struct Asset {
    /// The asset name.
    pub name: String,
    /// The API download URL.
    pub url: String,
}

/// The latest release of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The release tag.
    pub tag: String,
    /// Assets published with the release.
    pub assets: Vec<Asset>,
}

/// An archive and its checksum file.
#[derive(Debug, PartialEq, Eq)]
pub struct Assets<'a> {
    /// The archive asset.
    pub archive: &'a Asset,
    /// The checksum asset.
    pub sums: &'a Asset,
}

/// Finds the named archive and `SHA256SUMS` in `release`.
///
/// # Errors
///
/// Returns an error if either asset is missing.
pub fn assets<'a>(release: &'a Release, name: &str) -> Result<Assets<'a>> {
    let find = |name: &str| {
        release
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .with_context(|| format!("release {} has no asset `{name}`", release.tag))
    };
    Ok(Assets {
        archive: find(name)?,
        sums: find(SUMS)?,
    })
}

/// Checks the SHA-256 of `archive` against its line in `sums`.
///
/// # Errors
///
/// Returns an error if the checksum file is invalid or the checksum differs.
pub fn check_sum(sums: &[u8], name: &str, archive: &[u8]) -> Result<()> {
    let expected = expected_sum(sums, name)?;
    verify_sum(&expected, name, archive)
}

/// Reads the expected SHA-256 hex digest for `name` from `sums`.
///
/// # Errors
///
/// Returns an error if `sums` exceeds [`SUMS_LIMIT`], is not UTF-8, or has
/// no entry for `name`.
pub fn expected_sum(sums: &[u8], name: &str) -> Result<String> {
    ensure!(
        u64::try_from(sums.len()).is_ok_and(|len| len <= SUMS_LIMIT),
        "`{SUMS}` is larger than {SUMS_LIMIT} bytes"
    );
    let sums = std::str::from_utf8(sums).with_context(|| format!("`{SUMS}` is not text"))?;
    sums.lines()
        .find_map(|line| sum_for(line, name))
        .map(str::to_owned)
        .with_context(|| format!("`{SUMS}` has no line for `{name}`"))
}

/// Checks the SHA-256 of `archive` against an expected digest from [`expected_sum`].
///
/// # Errors
///
/// Returns an error if the digest of `archive` differs from `expected`.
pub fn verify_sum(expected: &str, name: &str, archive: &[u8]) -> Result<()> {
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

/// A reader that fails once more than `limit` bytes were read, so a small
/// archive can't inflate without bound.
pub struct Limited<R> {
    inner: R,
    left: u64,
    limit: u64,
}

impl<R> Limited<R> {
    /// Wraps an archive stream with a limit in bytes.
    pub const fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            left: limit,
            limit,
        }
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
                "the archive inflates to more than {} bytes",
                self.limit
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sums(name: &str, archive: &[u8]) -> String {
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

    proptest::proptest! {
        #[test]
        fn proptest_checksums_select_the_exact_asset_and_reject_changed_content(
            stem in "[a-z0-9_-]{1,20}", bytes in proptest::collection::vec(0..=255u8, 1..256),
            binary in proptest::bool::ANY,
        ) {
            let name = format!("{stem}.tar.gz");
            let mut changed = bytes.clone();
            changed[0] ^= 1;
            let mut list = sums(&format!("{name}.old"), &changed);
            list.push_str(&sums(&name, &bytes));
            if binary {
                list = list.replace("  ", " *");
            }

            check_sum(list.as_bytes(), &name, &bytes).unwrap();
            assert!(check_sum(list.as_bytes(), &name, &changed).is_err());
        }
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

        let mut exact = good.into_bytes();
        exact.resize(65_536, b'\n');
        check_sum(&exact, "holo.tar.gz", archive).unwrap();

        let big = vec![b'a'; 65_537];
        let err = check_sum(&big, "holo.tar.gz", archive).unwrap_err();
        assert!(err.to_string().contains("larger than"), "{err}");
    }

    #[test]
    fn chooses_assets() {
        let asset = |name: &str| Asset {
            name: name.to_owned(),
            url: format!("https://api.example.com/{name}"),
        };
        let release = Release {
            tag: "v1.0.0".to_owned(),
            assets: vec![asset(SUMS), asset("holo.tar.gz")],
        };
        let found = assets(&release, "holo.tar.gz").unwrap();
        assert_eq!(found.archive.name, "holo.tar.gz");
        assert_eq!(found.sums.name, SUMS);

        let err = assets(&release, "holo-backup.tar.gz").unwrap_err();
        assert!(err.to_string().contains("`holo-backup.tar.gz`"), "{err}");
        let no_sums = Release {
            assets: vec![asset("holo.tar.gz")],
            ..release
        };
        let err = assets(&no_sums, "holo.tar.gz").unwrap_err();
        assert!(err.to_string().contains("`SHA256SUMS`"), "{err}");
    }
}
