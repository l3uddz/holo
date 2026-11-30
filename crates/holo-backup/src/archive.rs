use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read as _, Seek as _, Write};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_log::note;
use rustix::fs::SeekFrom;
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use tar::{Builder, EntryType, Header};

use crate::walk::{self, Entry, Padded};

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Stats {
    pub bytes: u64,
    pub bytes_read: u64,
    pub files: u64,
    pub skipped_specials: u64,
    pub warnings: u64,
}

#[derive(Default)]
struct Counter<W> {
    writer: W,
    bytes: u64,
}

impl<W: Write> Write for Counter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.writer.write(bytes)?;
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

struct Writer<W: Write> {
    tar: Builder<W>,
    links: HashMap<(u64, u64), PathBuf>,
    stats: Stats,
}

pub(crate) fn write(
    source: &Path,
    workers: u32,
    exclude: &ignore::gitignore::Gitignore,
    output: impl Write,
) -> Result<Stats> {
    let source = source
        .canonicalize()
        .with_context(|| format!("open app folder {}", source.display()))?;
    let meta = fs::symlink_metadata(&source)?;
    ensure!(meta.is_dir(), "{} is not a directory", source.display());
    ensure!((1..=64).contains(&workers), "invalid archive worker count");
    let mut encoder = zstd::Encoder::new(
        Counter {
            writer: output,
            bytes: 0,
        },
        3,
    )?;
    encoder.include_checksum(true)?;
    encoder.multithread(workers)?;
    let mut writer = Writer {
        tar: Builder::new(encoder),
        links: HashMap::new(),
        stats: Stats::default(),
    };
    writer.append(
        Path::new("./"),
        &Entry {
            path: source.clone(),
            meta,
            contents: None,
        },
    )?;
    walk::read(&source, workers as usize, exclude, |entries| {
        for entry in entries {
            let entry = entry?;
            let relative = entry.path.strip_prefix(&source)?.to_path_buf();
            writer.append(&relative, &entry)?;
        }
        Ok(())
    })?;
    let mut output = writer.tar.into_inner()?.finish()?;
    output.flush()?;
    writer.stats.bytes = output.bytes;
    Ok(writer.stats)
}

impl<W: Write> Writer<W> {
    fn append(&mut self, relative: &Path, entry: &Entry) -> Result<()> {
        if self.skip_special(entry) {
            return Ok(());
        }
        write_pax(&mut self.tar, &entry.path, &entry.meta)?;
        let mut header = Header::new_gnu();
        header.set_metadata(&entry.meta);
        if entry.meta.is_symlink() {
            self.tar
                .append_link(&mut header, relative, fs::read_link(&entry.path)?)?;
        } else if entry.meta.is_dir() {
            self.tar.append_data(&mut header, relative, io::empty())?;
        } else {
            self.append_file(&mut header, relative, entry)?;
        }
        self.stats.files += 1;
        Ok(())
    }

    fn skip_special(&mut self, entry: &Entry) -> bool {
        let ty = entry.meta.file_type();
        if ty.is_file() || ty.is_dir() || ty.is_symlink() {
            return false;
        }
        self.stats.skipped_specials += 1;
        if !ty.is_socket() {
            self.stats.warnings += 1;
            note!("skip special file {}", entry.path.display());
        }
        true
    }

    fn append_file(&mut self, header: &mut Header, relative: &Path, entry: &Entry) -> Result<()> {
        let inode = (entry.meta.dev(), entry.meta.ino());
        if let Some(first) = self.links.get(&inode).filter(|_| entry.meta.nlink() > 1) {
            header.set_entry_type(EntryType::Link);
            header.set_size(0);
            self.tar.append_link(header, relative, first)?;
            return Ok(());
        }
        let (bytes, changed) = stream_file(&mut self.tar, header, relative, entry)?;
        self.stats.bytes_read += bytes;
        if changed {
            self.stats.warnings += 1;
            note!("{} changed while read", entry.path.display());
        }
        if entry.meta.nlink() > 1 {
            self.links.insert(inode, relative.to_path_buf());
        }
        Ok(())
    }
}

fn stream_file(
    tar: &mut Builder<impl Write>,
    header: &mut Header,
    relative: &Path,
    entry: &Entry,
) -> Result<(u64, bool)> {
    let size = entry.meta.len();
    let (read, expected) = if let Some(bytes) = &entry.contents {
        (
            append_regular(tar, header, relative, bytes.as_slice(), size)?,
            size,
        )
    } else {
        let mut file = walk::open_file(&entry.path)?;
        if walk::sparse(&entry.meta)
            && let Some(extents) = extents(&file, size)?
        {
            append_sparse(tar, header, relative, &mut file, &extents, size)?
        } else {
            file.rewind()?;
            (append_regular(tar, header, relative, file, size)?, size)
        }
    };
    let changed = read != expected
        || fs::symlink_metadata(&entry.path).map_or(true, |meta| {
            (
                meta.len(),
                meta.dev(),
                meta.ino(),
                meta.mtime(),
                meta.mtime_nsec(),
            ) != (
                size,
                entry.meta.dev(),
                entry.meta.ino(),
                entry.meta.mtime(),
                entry.meta.mtime_nsec(),
            )
        });
    Ok((read, changed))
}

fn append_regular(
    tar: &mut Builder<impl Write>,
    header: &mut Header,
    relative: &Path,
    reader: impl io::Read,
    size: u64,
) -> Result<u64> {
    let mut padded = Padded {
        reader,
        left: size,
        read: 0,
    };
    tar.append_data(header, relative, &mut padded)?;
    Ok(padded.read)
}

#[derive(Clone, Copy)]
struct Extent {
    offset: u64,
    length: u64,
}

fn extents(file: &File, size: u64) -> Result<Option<Vec<Extent>>> {
    let mut pos = 0;
    let mut extents = Vec::new();
    while pos < size {
        let offset = match rustix::fs::seek(file, SeekFrom::Data(pos)) {
            Ok(offset) if offset < size => offset,
            Ok(_) | Err(Errno::NXIO) => break,
            Err(Errno::INVAL | Errno::NOTSUP) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        pos = rustix::fs::seek(file, SeekFrom::Hole(offset))?.min(size);
        ensure!(pos > offset, "invalid sparse file extent");
        extents.push(Extent {
            offset,
            length: pos - offset,
        });
    }
    if pos < size || extents.is_empty() {
        extents.push(Extent {
            offset: size,
            length: 0,
        });
    }
    Ok(Some(extents))
}

fn append_sparse(
    tar: &mut Builder<impl Write>,
    header: &mut Header,
    relative: &Path,
    file: &mut File,
    extents: &[Extent],
    size: u64,
) -> Result<(u64, u64)> {
    let stored = extents.iter().map(|extent| extent.length).sum();
    header.set_entry_type(EntryType::GNUSparse);
    // append_writer counts the GNU extension blocks too, so write an explicit
    // header and let append_data pad the combined stream instead.
    header.set_size(stored);
    let gnu = header.as_gnu_mut().context("expected a GNU header")?;
    gnu.set_real_size(size);
    gnu.set_is_extended(extents.len() > gnu.sparse.len());
    set_extents(&mut gnu.sparse, extents);
    let extensions = sparse_extensions(extents.get(gnu.sparse.len()..).unwrap_or_default());
    let mut data = SparseReader {
        file,
        extents: extents.iter(),
        current: None,
        read: 0,
    };
    tar.append_data(header, relative, extensions.as_slice().chain(&mut data))?;
    Ok((data.read, stored))
}

fn set_extents(headers: &mut [tar::GnuSparseHeader], extents: &[Extent]) {
    for (header, extent) in headers.iter_mut().zip(extents) {
        header.set_offset(extent.offset);
        header.set_length(extent.length);
    }
}

fn sparse_extensions(extents: &[Extent]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let count = tar::GnuExtSparseHeader::new().sparse.len();
    for (i, chunk) in extents.chunks(count).enumerate() {
        let mut header = tar::GnuExtSparseHeader::new();
        header.set_is_extended((i + 1) * count < extents.len());
        set_extents(&mut header.sparse, chunk);
        bytes.extend_from_slice(header.as_bytes());
    }
    bytes
}

struct SparseReader<'a> {
    file: &'a mut File,
    extents: std::slice::Iter<'a, Extent>,
    current: Option<u64>,
    read: u64,
}

impl io::Read for SparseReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if self.current.is_none() {
            let Some(extent) = self.extents.next() else {
                return Ok(0);
            };
            self.file.seek(io::SeekFrom::Start(extent.offset))?;
            self.current = Some(extent.length);
        }
        let mut padded = Padded {
            reader: &mut *self.file,
            left: self.current.unwrap_or_default(),
            read: 0,
        };
        let n = padded.read(bytes)?;
        self.read += padded.read;
        self.current = (padded.left > 0).then_some(padded.left);
        Ok(n)
    }
}

fn write_pax(tar: &mut Builder<impl Write>, path: &Path, meta: &Metadata) -> Result<()> {
    let mtime = precise_time(meta.mtime(), meta.mtime_nsec());
    let list = match rustix::fs::llistxattr_query(path) {
        Ok(size) => size,
        Err(Errno::NOTSUP) => 0,
        Err(err) => {
            return Err(err).with_context(|| format!("list attributes of {}", path.display()));
        }
    };
    let mut names = vec![0; list];
    if list > 0 {
        let count = rustix::fs::llistxattr(path, names.as_mut_slice())?;
        names.truncate(count);
    }
    let atime = precise_time(meta.atime(), meta.atime_nsec());
    let mut attrs = vec![
        ("mtime".to_owned(), mtime.into_bytes()),
        ("atime".to_owned(), atime.into_bytes()),
    ];
    for name in names.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        let text = std::str::from_utf8(name).context("invalid attribute name")?;
        let size = rustix::fs::lgetxattr_query(path, text)?;
        let mut value = vec![0; size];
        let count = rustix::fs::lgetxattr(path, text, value.as_mut_slice())?;
        value.truncate(count);
        attrs.push((format!("SCHILY.xattr.{text}"), value));
    }
    tar.append_pax_extensions(
        attrs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_slice())),
    )?;
    Ok(())
}

fn precise_time(seconds: i64, nanos: i64) -> String {
    if seconds < 0 && nanos > 0 {
        format!("-{}.{:09}", -(seconds + 1), 1_000_000_000 - nanos)
    } else {
        format!("{seconds}.{nanos:09}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::fs::Timespec;
    use rustix::fs::{AtFlags, CWD, Mode, Timestamps, XattrFlags};
    use std::os::unix::net::UnixListener;
    use tempfile::tempdir;

    fn fixture(dir: &Path) {
        fs::write(dir.join("file"), b"hello").unwrap();
        fs::hard_link(dir.join("file"), dir.join("hard")).unwrap();
        std::os::unix::fs::symlink("file", dir.join("sym")).unwrap();
        fs::create_dir(dir.join("folder")).unwrap();
        rustix::fs::lsetxattr(
            dir.join("file"),
            "user.sample",
            b"test",
            XattrFlags::empty(),
        )
        .unwrap();
        rustix::fs::lsetxattr(
            dir.join("folder"),
            "user.sample",
            b"test",
            XattrFlags::empty(),
        )
        .unwrap();
        let time = Timespec {
            tv_sec: 123,
            tv_nsec: 45,
        };
        rustix::fs::utimensat(
            CWD,
            dir.join("file"),
            &Timestamps {
                last_access: time,
                last_modification: time,
            },
            AtFlags::empty(),
        )
        .unwrap();
        File::create(dir.join("sparse"))
            .unwrap()
            .set_len(2_000_000)
            .unwrap();
        rustix::fs::mkfifoat(CWD, dir.join("fifo"), Mode::RUSR).unwrap();
    }

    #[test]
    fn preserves_members_and_metadata_and_skips_specials() {
        let dir = tempdir().unwrap();
        fixture(dir.path());
        let _socket = UnixListener::bind(dir.path().join("socket")).unwrap();
        let mut bytes = Vec::new();
        let stats = write(
            dir.path(),
            2,
            &ignore::gitignore::Gitignore::empty(),
            &mut bytes,
        )
        .unwrap();
        assert_eq!(stats.skipped_specials, 2);
        assert_eq!(stats.warnings, 1);
        assert_eq!(stats.bytes, bytes.len() as u64);
        let read = zstd::Decoder::new(bytes.as_slice()).unwrap();
        let mut tar = tar::Archive::new(read);
        let mut entries = tar.entries().unwrap();
        let root = entries.next().unwrap().unwrap();
        assert_eq!(root.path().unwrap(), Path::new("."));
        assert!(root.header().entry_type().is_dir());
        check_archive_entries(entries);
    }

    fn check_archive_entries(entries: tar::Entries<'_, impl io::Read>) {
        let mut hard_links = 0;
        let mut attributes = 0;
        let mut sizes = Vec::new();
        for entry in entries {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            hard_links += usize::from(entry.header().entry_type().is_hard_link());
            attributes += check_member_metadata(&mut entry, &path);
            if path == Path::new("sparse") {
                assert_eq!(entry.header().entry_type(), EntryType::GNUSparse);
                sizes.push(io::copy(&mut entry, &mut io::sink()).unwrap());
            }
        }
        assert_eq!(hard_links, 1);
        assert_eq!(attributes, 3);
        assert_eq!(sizes, [2_000_000]);
    }

    fn check_member_metadata(entry: &mut tar::Entry<'_, impl io::Read>, path: &Path) -> usize {
        let pax: HashMap<_, _> = entry
            .pax_extensions()
            .unwrap()
            .unwrap()
            .map(|record| {
                let record = record.unwrap();
                (
                    record.key().unwrap().to_owned(),
                    record.value_bytes().to_vec(),
                )
            })
            .collect();
        match path.to_str().unwrap() {
            "file" | "hard" => {
                assert_eq!(pax["mtime"], b"123.000000045");
                assert_eq!(pax["SCHILY.xattr.user.sample"], b"test");
                1
            }
            "folder" => {
                assert_eq!(pax["SCHILY.xattr.user.sample"], b"test");
                1
            }
            _ => 0,
        }
    }

    #[test]
    fn a_changed_size_keeps_the_next_header_aligned() {
        let mut tar = Builder::new(Vec::new());
        let mut header = Header::new_gnu();
        header.set_size(4);
        assert_eq!(
            append_regular(
                &mut tar,
                &mut header,
                Path::new("small"),
                b"hi".as_slice(),
                4
            )
            .unwrap(),
            2
        );
        assert_eq!(
            append_regular(
                &mut tar,
                &mut header,
                Path::new("big"),
                b"hello!".as_slice(),
                4
            )
            .unwrap(),
            4
        );
        let bytes = tar.into_inner().unwrap();
        let mut archive = tar::Archive::new(bytes.as_slice());
        let entries: Vec<_> = archive
            .entries()
            .unwrap()
            .map(|entry| {
                let mut bytes = Vec::new();
                entry.unwrap().read_to_end(&mut bytes).unwrap();
                bytes
            })
            .collect();
        assert_eq!(entries, [b"hi\0\0", b"hell"]);
    }

    #[test]
    fn gnu_tar_reads_the_archive_when_installed() {
        if std::process::Command::new("zstd")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempdir().unwrap();
        let app = dir.path().join("app");
        fs::create_dir(&app).unwrap();
        fixture(&app);
        let archive = dir.path().join("app.tar.zst");
        write(
            &app,
            2,
            &ignore::gitignore::Gitignore::empty(),
            File::create(&archive).unwrap(),
        )
        .unwrap();
        let out = std::process::Command::new("tar")
            .args(["--zstd", "-tf"])
            .arg(archive)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let listing = String::from_utf8(out.stdout).unwrap();
        assert!(listing.lines().any(|name| name == "sparse"), "{listing}");
    }
}
