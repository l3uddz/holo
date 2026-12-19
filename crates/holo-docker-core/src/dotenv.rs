//! The stack's `.env` file, which may hold secrets.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context as _, Result};
use tracing::warn;

/// Reads `KEY=VALUE` pairs. Lines that cannot be parsed are skipped with a
/// warning; their contents (which may hold secrets) are never shown.
///
/// # Errors
///
/// Fails if `path` is a dangling symlink or cannot be read.
pub fn read(path: &Path) -> Result<HashMap<String, String>> {
    let iter = match dotenvy::from_path_iter(path) {
        Ok(iter) => iter,
        Err(dotenvy::Error::Io(err)) if err.kind() == ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                anyhow::bail!("{} is a link to a missing file", path.display());
            }
            return Ok(HashMap::new());
        }
        Err(dotenvy::Error::Io(err)) => {
            return Err(err).with_context(|| format!("failed to read {}", path.display()));
        }
        Err(_) => anyhow::bail!("failed to read {}", path.display()),
    };
    let mut values = HashMap::new();
    let mut skipped = 0_usize;
    for item in iter {
        match item {
            Ok((key, value)) => {
                values.insert(key, value);
            }
            // A read error repeats forever (a directory, for example).
            Err(dotenvy::Error::Io(err)) => {
                return Err(err).with_context(|| format!("failed to read {}", path.display()));
            }
            Err(_) => skipped += 1,
        }
    }
    if skipped > 0 {
        warn!(
            "ignored {skipped} line(s) of {} that could not be parsed",
            path.display()
        );
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn skips_unparsable_lines_and_reads_a_missing_file_as_empty() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join(".env");
        fs::write(&path, "# c\nA=1\nBROKEN='secret\nB=\"two\"\n").unwrap();
        let values = read(&path).unwrap();
        assert_eq!(values.get("A").map(String::as_str), Some("1"));
        assert!(!values.contains_key("BROKEN"));
        assert!(read(&tmp.path().join("absent")).unwrap().is_empty());
    }

    #[test]
    fn a_directory_is_an_error() {
        let tmp = TempDir::new().unwrap();
        let err = read(tmp.path()).unwrap_err();
        assert!(err.to_string().contains("failed to read"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_is_an_error() {
        let tmp = TempDir::new().unwrap();
        let link = tmp.path().join(".env");
        std::os::unix::fs::symlink(tmp.path().join("missing"), &link).unwrap();
        let err = read(&link).unwrap_err().to_string();
        assert!(err.contains("is a link to a missing file"), "{err}");
    }
}
