//! Safe Linux extended-attribute readers shared by restore and `btrfs nocow`.

use std::ffi::OsStr;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use rustix::io::Errno;

const XATTR_ATTEMPTS: usize = 8;

/// Lists all extended-attribute names on `path` without following symlinks,
/// returning the NUL-separated raw buffer (or empty when unsupported).
pub(crate) fn list_xattr_names(path: &Path) -> Result<Vec<u8>> {
    for _ in 0..XATTR_ATTEMPTS {
        let size = match rustix::fs::llistxattr_query(path) {
            Ok(size) => size,
            Err(Errno::NOTSUP) => return Ok(Vec::new()),
            Err(err) => {
                return Err(err).with_context(|| format!("list attributes of {}", path.display()));
            }
        };
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut names = vec![0; size];
        match rustix::fs::llistxattr(path, names.as_mut_slice()) {
            Ok(count) => {
                names.truncate(count);
                return Ok(names);
            }
            Err(Errno::RANGE) => {}
            Err(Errno::NOTSUP) => return Ok(Vec::new()),
            Err(err) => {
                return Err(err).with_context(|| format!("list attributes of {}", path.display()));
            }
        }
    }
    bail!(
        "extended attributes of {} kept changing while read",
        path.display()
    )
}

/// Reads extended attribute `name` from `path` without following symlinks,
/// returning `Ok(None)` if the attribute does not exist or vanished.
pub(crate) fn read_xattr_value(path: &Path, name: impl AsRef<OsStr>) -> Result<Option<Vec<u8>>> {
    let name = name.as_ref();
    read_xattr_with(
        || rustix::fs::lgetxattr_query(path, name),
        |buf| rustix::fs::lgetxattr(path, name, buf),
        || format!("attribute {} of {}", name.to_string_lossy(), path.display()),
    )
}

fn read_xattr_with(
    mut query: impl FnMut() -> std::result::Result<usize, Errno>,
    mut read: impl FnMut(&mut [u8]) -> std::result::Result<usize, Errno>,
    label: impl Fn() -> String,
) -> Result<Option<Vec<u8>>> {
    for _ in 0..XATTR_ATTEMPTS {
        let size = match query() {
            Ok(size) => size,
            Err(Errno::NODATA | Errno::NOTSUP) => return Ok(None),
            Err(err) => return Err(err).with_context(&label),
        };
        let mut value = vec![0; size];
        match read(value.as_mut_slice()) {
            Ok(count) => {
                value.truncate(count);
                return Ok(Some(value));
            }
            Err(Errno::RANGE) => {}
            Err(Errno::NODATA | Errno::NOTSUP) => return Ok(None),
            Err(err) => return Err(err).with_context(&label),
        }
    }
    bail!("{} kept growing while read", label())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rustix::fs::XattrFlags;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn round_trips_and_handles_missing_xattr() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("sample");
        fs::write(&file, b"hello").unwrap();
        assert_eq!(read_xattr_value(&file, "user.absent").unwrap(), None);

        if rustix::fs::lsetxattr(&file, "user.holo_test", b"val", XattrFlags::empty()).is_ok() {
            let names = list_xattr_names(&file).unwrap();
            assert!(
                names.split(|&b| b == 0).any(|n| n == b"user.holo_test"),
                "{names:?}"
            );
            assert_eq!(
                read_xattr_value(&file, "user.holo_test").unwrap(),
                Some(b"val".to_vec())
            );
        }
    }

    #[test]
    fn xattr_read_retries_erange_and_skips_enodata() {
        let mut attempts = 0;
        let value = read_xattr_with(
            || {
                attempts += 1;
                Ok(if attempts == 1 { 2 } else { 5 })
            },
            |buf| {
                if buf.len() < 5 {
                    Err(Errno::RANGE)
                } else {
                    buf[..5].copy_from_slice(b"hello");
                    Ok(5)
                }
            },
            || "attribute user.test of /app/file".to_owned(),
        )
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(value.as_deref(), Some(b"hello".as_slice()));

        assert_eq!(
            read_xattr_with(|| Err(Errno::NODATA), |_| Ok(0), || "x".to_owned()).unwrap(),
            None
        );
        assert_eq!(
            read_xattr_with(|| Ok(4), |_| Err(Errno::NODATA), || "x".to_owned()).unwrap(),
            None
        );

        let mut tries = 0;
        let err = read_xattr_with(
            || {
                tries += 1;
                Ok(4)
            },
            |_| Err(Errno::RANGE),
            || "attribute user.grow of /app/file".to_owned(),
        )
        .unwrap_err();
        assert_eq!(tries, XATTR_ATTEMPTS);
        assert!(err.to_string().contains("kept growing"), "{err}");
    }
}
