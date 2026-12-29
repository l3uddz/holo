//! The mounts of `/proc/self/mountinfo`.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};

/// One line of mountinfo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// Where it is mounted.
    pub path: PathBuf,
    /// The folder of the filesystem that is mounted there, `/` for its top.
    pub root: PathBuf,
    /// The filesystem type, such as `btrfs`.
    pub fstype: String,
    /// The mount source, such as `/dev/loop0`.
    pub source: PathBuf,
    /// Whether the mount or the filesystem has `user_subvol_rm_allowed`.
    pub user_delete: bool,
}

/// Reads `/proc/self/mountinfo`. Debug builds read `HOLO_TEST_MOUNTINFO`
/// in its place when it is set.
///
/// # Errors
///
/// Fails when the file cannot be read.
pub fn read() -> io::Result<Vec<u8>> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOLO_TEST_MOUNTINFO") {
        return fs::read(path);
    }
    fs::read("/proc/self/mountinfo")
}

/// The mounts of mountinfo `input`, skipping lines it cannot parse.
#[must_use]
pub fn parse(input: &[u8]) -> Vec<Mount> {
    input
        .split(|&b| b == b'\n')
        .filter_map(parse_line)
        .collect()
}

/// The deepest mount whose mount point contains `path`.
#[must_use]
pub fn containing<'m>(mounts: &'m [Mount], path: &Path) -> Option<&'m Mount> {
    mounts
        .iter()
        .filter(|mount| path.starts_with(&mount.path))
        .max_by_key(|mount| mount.path.components().count())
}

fn parse_line(line: &[u8]) -> Option<Mount> {
    let fields: Vec<_> = line
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty())
        .collect();
    let root = fields.get(3)?;
    let mount = fields.get(4)?;
    let opts = fields.get(5)?;
    let end = 6 + fields.get(6..)?.iter().position(|field| *field == b"-")?;
    let fstype = fields.get(end + 1)?;
    let source = fields.get(end + 2)?;
    let super_opts = fields.get(end + 3)?;
    let allows = |options: &[u8]| {
        options
            .split(|&b| b == b',')
            .any(|option| option == b"user_subvol_rm_allowed")
    };
    Some(Mount {
        path: path(mount),
        root: path(root),
        fstype: String::from_utf8_lossy(&unescape(fstype)).into_owned(),
        source: path(source),
        user_delete: allows(opts) || allows(super_opts),
    })
}

fn path(field: &[u8]) -> PathBuf {
    PathBuf::from(OsString::from_vec(unescape(field)))
}

fn unescape(mut input: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Some((&first, rest)) = input.split_first() {
        if let [
            b'\\',
            a @ b'0'..=b'3',
            b @ b'0'..=b'7',
            c @ b'0'..=b'7',
            tail @ ..,
        ] = input
        {
            bytes.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
            input = tail;
        } else {
            bytes.push(first);
            input = rest;
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn proptest_mountinfo_preserves_octal_escaped_path_bytes(
            bytes in proptest::collection::vec(1u8..=255, 1..64),
        ) {
            use std::fmt::Write as _;

            let mut line = String::from("2 1 0:2 / /mnt/");
            for byte in &bytes {
                write!(line, "\\{byte:03o}").unwrap();
            }
            line.push_str(" rw - btrfs /dev/loop0 rw\n");
            let mounts = parse(line.as_bytes());
            assert_eq!(mounts.len(), 1);
            assert_eq!(
                mounts[0].path.as_os_str().as_encoded_bytes(),
                [b"/mnt/", &bytes[..]].concat()
            );
        }

        #[test]
        fn proptest_deepest_mount_wins_regardless_of_order_and_sibling_prefix(
            parts in proptest::collection::vec("[a-z]{1,8}", 1..8),
            reverse in proptest::bool::ANY,
        ) {
            let base = format!("/data/{}", parts.join("/"));
            let table = format!(
                "1 0 0:1 / /data rw - ext4 disk rw\n2 1 0:2 / {base} rw - btrfs volume rw\n"
            );
            let mut mounts = parse(table.as_bytes());
            if reverse {
                mounts.reverse();
            }
            let inside = PathBuf::from(format!("{base}/cache"));
            let sibling = PathBuf::from(format!("{base}-old/cache"));
            assert_eq!(containing(&mounts, &inside).unwrap().path, Path::new(&base));
            assert_eq!(containing(&mounts, &sibling).unwrap().path, Path::new("/data"));
        }
    }

    #[test]
    fn parses_every_field_and_keeps_escaped_characters() {
        let mounts = parse(
            b"98 35 0:40 /apps /app/cache\\040files\\134sub rw,noatime shared:31 - btrfs /dev/loop0 rw,user_subvol_rm_allowed,subvolid=256\n\
              20 10 0:7 / /tmp rw - tmpfs tmpfs rw\n\
              broken line\n",
        );
        assert_eq!(
            mounts,
            [
                Mount {
                    path: PathBuf::from("/app/cache files\\sub"),
                    root: PathBuf::from("/apps"),
                    fstype: "btrfs".to_owned(),
                    source: PathBuf::from("/dev/loop0"),
                    user_delete: true,
                },
                Mount {
                    path: PathBuf::from("/tmp"),
                    root: PathBuf::from("/"),
                    fstype: "tmpfs".to_owned(),
                    source: PathBuf::from("tmpfs"),
                    user_delete: false,
                },
            ]
        );
    }

    #[test]
    fn the_deepest_mount_holds_the_path() {
        let mounts = parse(
            b"1 0 0:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:2 / /opt rw - btrfs /dev/loop0 rw\n3 1 0:3 / /optional rw - tmpfs tmpfs rw\n",
        );
        let found = |path: &str| containing(&mounts, Path::new(path)).map(|m| m.fstype.clone());
        assert_eq!(found("/opt/app").as_deref(), Some("btrfs"));
        assert_eq!(found("/opt").as_deref(), Some("btrfs"));
        assert_eq!(found("/optional/x").as_deref(), Some("tmpfs"));
        assert_eq!(found("/srv").as_deref(), Some("ext4"));
    }

    #[test]
    fn the_option_counts_on_the_mount_or_the_filesystem() {
        let mounts = parse(b"1 0 0:1 / /a rw,user_subvol_rm_allowed - btrfs /dev/x rw\n");
        assert!(mounts[0].user_delete);
    }

    #[test]
    fn separator_search_starts_after_mount_options() {
        let mounts = parse(b"1 0 0:1 - - rw shared:1 - btrfs /dev/loop0 rw\n");
        assert_eq!(
            mounts,
            [Mount {
                path: PathBuf::from("-"),
                root: PathBuf::from("-"),
                fstype: "btrfs".to_owned(),
                source: PathBuf::from("/dev/loop0"),
                user_delete: false,
            }]
        );
    }
}
