use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read as _, Seek as _, Write};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use rustix::fs::SeekFrom;
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use tar::{Builder, EntryType, Header};
use tracing::warn;

use crate::walk::{self, Entry, Padded};

pub(crate) const HEX_XATTR_PREFIX: &str = "HOLO.xattr.hex.";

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
    snapshot: bool,
    exclude: &ignore::gitignore::Gitignore,
    output: impl Write,
) -> Result<Stats> {
    let source: PathBuf = source.components().collect();
    let meta = fs::symlink_metadata(&source)
        .with_context(|| format!("open app folder {}", source.display()))?;
    ensure!(
        meta.is_dir(),
        "{} must be a real directory",
        source.display()
    );
    let source = source.canonicalize()?;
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
        Entry {
            path: source.clone(),
            meta,
            contents: None,
            mounted: false,
        },
    )?;
    let vanished = walk::read(&source, workers as usize, snapshot, exclude, |entries| {
        for entry in entries {
            let entry = entry?;
            let relative = entry.path.strip_prefix(&source)?.to_path_buf();
            writer.append(&relative, entry)?;
        }
        Ok(())
    })?;
    writer.stats.warnings += vanished;
    let mut output = writer.tar.into_inner()?.finish()?;
    output.flush()?;
    writer.stats.bytes = output.bytes;
    Ok(writer.stats)
}

impl<W: Write> Writer<W> {
    fn append(&mut self, relative: &Path, entry: Entry) -> Result<()> {
        if self.skip_special(&entry) {
            return Ok(());
        }
        let prepared = prepare(&entry);
        let (meta, file, link, pax) = match prepared {
            Ok(prepared) => prepared,
            Err(err) if relative != Path::new(".") && walk::not_found(&err) => {
                self.warning(format_args!("{} removed while read", entry.path.display()));
                return Ok(());
            }
            Err(err) => return Err(err),
        };
        let entry = Entry { meta, ..entry };
        for name in pax.skipped {
            let name = name.escape_ascii();
            self.warning(format_args!(
                "attribute {name} of {} is not backed up: its name holds = or a line feed",
                entry.path.display()
            ));
        }
        for name in pax.vanished {
            self.warning(format_args!(
                "attribute {name} of {} disappeared while read",
                entry.path.display()
            ));
        }
        self.tar.append_pax_extensions(
            pax.records
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_slice())),
        )?;
        let mut header = Header::new_gnu();
        header.set_metadata(&entry.meta);
        header.set_mtime(u64::try_from(entry.meta.mtime()).unwrap_or(0));
        if entry.mounted {
            self.warning(format_args!("skip mount point {}", entry.path.display()));
            header.set_size(0);
            self.tar.append_data(&mut header, relative, io::empty())?;
        } else if let Some(link) = link {
            self.tar.append_link(&mut header, relative, link)?;
        } else if entry.meta.is_dir() {
            self.tar.append_data(&mut header, relative, io::empty())?;
        } else {
            self.append_file(&mut header, relative, &entry, file)?;
        }
        self.stats.files += 1;
        Ok(())
    }

    fn warning(&mut self, message: std::fmt::Arguments<'_>) {
        self.stats.warnings += 1;
        warn!("{message}");
    }

    fn skip_special(&mut self, entry: &Entry) -> bool {
        let ty = entry.meta.file_type();
        if ty.is_file() || ty.is_dir() || ty.is_symlink() {
            return false;
        }
        self.stats.skipped_specials += 1;
        if !ty.is_socket() {
            self.warning(format_args!("skip special file {}", entry.path.display()));
        }
        true
    }

    fn append_file(
        &mut self,
        header: &mut Header,
        relative: &Path,
        entry: &Entry,
        file: Option<File>,
    ) -> Result<()> {
        let inode = (entry.meta.dev(), entry.meta.ino());
        if let Some(first) = self.links.get(&inode).filter(|_| entry.meta.nlink() > 1) {
            header.set_entry_type(EntryType::Link);
            header.set_size(0);
            self.tar.append_link(header, relative, first)?;
            return Ok(());
        }
        let (bytes, changed) = stream_file(&mut self.tar, header, relative, entry, file)?;
        self.stats.bytes_read += bytes;
        if changed {
            self.warning(format_args!("{} changed while read", entry.path.display()));
        }
        if entry.meta.nlink() > 1 {
            self.links.insert(inode, relative.to_path_buf());
        }
        Ok(())
    }
}

struct PaxFields {
    records: Vec<(String, Vec<u8>)>,
    skipped: Vec<Vec<u8>>,
    vanished: Vec<String>,
}

fn prepare(entry: &Entry) -> Result<(Metadata, Option<File>, Option<PathBuf>, PaxFields)> {
    let path = &entry.path;
    let file = (entry.meta.is_file() && entry.contents.is_none() && !entry.mounted)
        .then(|| walk::open_file(path))
        .transpose()?;
    let meta = file
        .as_ref()
        .map_or_else(|| Ok(entry.meta.clone()), File::metadata)?;
    ensure!(
        meta.file_type() == entry.meta.file_type(),
        "{} changed type while read",
        path.display()
    );
    let link = meta.is_symlink().then(|| fs::read_link(path)).transpose()?;
    let pax = pax_fields(path, &meta)?;
    Ok((meta, file, link, pax))
}

fn stream_file(
    tar: &mut Builder<impl Write>,
    header: &mut Header,
    relative: &Path,
    entry: &Entry,
    file: Option<File>,
) -> Result<(u64, bool)> {
    let size = entry.meta.len();
    let (read, expected) = if let Some(bytes) = &entry.contents {
        (
            append_regular(tar, header, relative, bytes.as_slice(), size)?,
            size,
        )
    } else {
        let mut file = file.context("archive file was not opened")?;
        let sparse_extents = if walk::sparse(&entry.meta) {
            extents(&file, size)?
        } else {
            None
        };
        append_sparse_or_regular(
            tar,
            header,
            relative,
            &mut file,
            sparse_extents.as_deref(),
            size,
        )?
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

fn append_sparse_or_regular(
    tar: &mut Builder<impl Write>,
    header: &mut Header,
    relative: &Path,
    file: &mut File,
    extents: Option<&[Extent]>,
    size: u64,
) -> Result<(u64, u64)> {
    if let Some(extents) = extents.filter(|extents| extents_aligned(extents)) {
        append_sparse(tar, header, relative, file, extents, size)
    } else {
        file.rewind()?;
        Ok((append_regular(tar, header, relative, file, size)?, size))
    }
}

fn extents_aligned(extents: &[Extent]) -> bool {
    let Some(last_data) = extents.iter().rposition(|extent| extent.length > 0) else {
        return true;
    };
    extents[..last_data]
        .iter()
        .all(|extent| extent.length.is_multiple_of(512))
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
    if !extents_aligned(&extents) {
        return Ok(None);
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

const XATTR_ATTEMPTS: usize = 8;

fn pax_fields(path: &Path, meta: &Metadata) -> Result<PaxFields> {
    let mtime = precise_time(meta.mtime(), meta.mtime_nsec());
    let names = list_xattr_names(path)?;
    let atime = precise_time(meta.atime(), meta.atime_nsec());
    let mut records = vec![
        ("mtime".to_owned(), mtime.into_bytes()),
        ("atime".to_owned(), atime.into_bytes()),
    ];
    let mut skipped = Vec::new();
    let mut vanished = Vec::new();
    for name in names.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        if name.contains(&b'=') || name.contains(&b'\n') {
            skipped.push(name.to_vec());
            continue;
        }
        let text = std::str::from_utf8(name).context("invalid attribute name")?;
        let Some(value) = read_xattr_value(path, text)? else {
            vanished.push(text.to_owned());
            continue;
        };
        // The tar reader splits PAX records at line feeds.
        if value.contains(&b'\n') {
            records.push((format!("{HEX_XATTR_PREFIX}{text}"), hex_bytes(&value)));
        } else {
            records.push((format!("SCHILY.xattr.{text}"), value));
        }
    }
    Ok(PaxFields {
        records,
        skipped,
        vanished,
    })
}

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
    anyhow::bail!(
        "extended attributes of {} kept changing while read",
        path.display()
    )
}

pub(crate) fn read_xattr_value(
    path: &Path,
    name: impl AsRef<std::ffi::OsStr>,
) -> Result<Option<Vec<u8>>> {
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
            Err(Errno::NODATA) => return Ok(None),
            Err(err) => return Err(err).with_context(&label),
        };
        let mut value = vec![0; size];
        match read(value.as_mut_slice()) {
            Ok(count) => {
                value.truncate(count);
                return Ok(Some(value));
            }
            Err(Errno::RANGE) => {}
            Err(Errno::NODATA) => return Ok(None),
            Err(err) => return Err(err).with_context(&label),
        }
    }
    anyhow::bail!("{} kept growing while read", label())
}

fn hex_bytes(value: &[u8]) -> Vec<u8> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex = Vec::with_capacity(value.len() * 2);
    for &byte in value {
        hex.push(DIGITS[usize::from(byte >> 4)]);
        hex.push(DIGITS[usize::from(byte & 0x0f)]);
    }
    hex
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
            false,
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
    fn skips_attribute_names_that_break_pax_records() {
        use crate::extract::{Owner, Remap, unpack};

        let dir = tempdir().unwrap();
        let app = dir.path().join("app");
        fs::create_dir(&app).unwrap();
        let path = app.join("file");
        fs::write(&path, b"sample").unwrap();
        for name in ["user.a=b", "user.a\nb", "user.ok"] {
            rustix::fs::lsetxattr(&path, name, b"value", XattrFlags::empty()).unwrap();
        }
        let mut bytes = Vec::new();
        let stats = write(
            &app,
            1,
            false,
            &ignore::gitignore::Gitignore::empty(),
            &mut bytes,
        )
        .unwrap();
        assert_eq!(stats.warnings, 2);

        let mut tar = tar::Archive::new(zstd::Decoder::new(bytes.as_slice()).unwrap());
        let mut entry = tar.entries().unwrap().nth(1).unwrap().unwrap();
        assert_eq!(entry.path().unwrap(), Path::new("file"));
        let attributes: Vec<_> = entry
            .pax_extensions()
            .unwrap()
            .unwrap()
            .map(|record| record.unwrap().key().unwrap().to_owned())
            .filter(|key| key.starts_with("SCHILY.xattr.") || key.starts_with(HEX_XATTR_PREFIX))
            .collect();
        assert_eq!(attributes, ["SCHILY.xattr.user.ok"]);

        let owner = Owner {
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
        };
        let dest = dir.path().join("dest");
        unpack(
            bytes.as_slice(),
            &dest,
            Remap {
                from: owner,
                to: owner,
            },
        )
        .unwrap();
        let restored = dest.join("file");
        let mut names = [0; 128];
        let size = rustix::fs::llistxattr(&restored, names.as_mut_slice()).unwrap();
        let user_names: Vec<_> = names[..size]
            .split(|&byte| byte == 0)
            .filter(|name| name.starts_with(b"user."))
            .collect();
        assert_eq!(user_names, [b"user.ok"]);
        let mut value = [0; 16];
        let size = rustix::fs::lgetxattr(&restored, "user.ok", value.as_mut_slice()).unwrap();
        assert_eq!(&value[..size], b"value");
    }

    #[test]
    fn vanished_entries_write_no_dangling_pax_header() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("gone");
        fs::write(&path, b"sample").unwrap();
        let meta = fs::symlink_metadata(&path).unwrap();
        fs::remove_file(&path).unwrap();
        // Unbuffered entries fail the open. Buffered entries reach xattr
        // collection, where a removed path also reports ENOENT.
        for contents in [None, Some(b"sample".to_vec())] {
            let mut writer = Writer {
                tar: Builder::new(Vec::new()),
                links: HashMap::new(),
                stats: Stats::default(),
            };
            writer
                .append(
                    Path::new("gone"),
                    Entry {
                        path: path.clone(),
                        meta: meta.clone(),
                        contents,
                        mounted: false,
                    },
                )
                .unwrap();
            assert_eq!(writer.stats.warnings, 1);
            assert_eq!(writer.stats.files, 0);
            let bytes = writer.tar.into_inner().unwrap();
            assert!(bytes.iter().all(|&byte| byte == 0));
        }
    }

    #[test]
    fn the_helper_refuses_a_symlinked_source() {
        let dir = tempdir().unwrap();
        let link = dir.path().join("outside");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        let mut output = Vec::new();
        assert!(
            write(
                &link,
                1,
                false,
                &ignore::gitignore::Gitignore::empty(),
                &mut output
            )
            .is_err()
        );
        assert_eq!(output, [] as [u8; 0]);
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
    fn sparse_file_round_trips_across_two_continuation_blocks() {
        use crate::extract::{Owner, Remap, unpack};

        let dir = tempdir().unwrap();
        let app = dir.path().join("app");
        fs::create_dir(&app).unwrap();
        let source = app.join("sparse");
        write_fragmented_sparse(&source);
        let mut stream = Vec::new();
        write(
            &app,
            1,
            false,
            &ignore::gitignore::Gitignore::empty(),
            &mut stream,
        )
        .unwrap();

        let owner = Owner {
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
        };
        let dest = dir.path().join("dest");
        unpack(
            stream.as_slice(),
            &dest,
            Remap {
                from: owner,
                to: owner,
            },
        )
        .unwrap();
        assert_sparse_copy(&source, &dest.join("sparse"));
    }

    fn write_fragmented_sparse(path: &Path) {
        let mut file = File::create(path).unwrap();
        // GNU tar fits four extents in the main header and 21 per continuation block.
        for marker in 1_u8..=26 {
            file.seek(io::SeekFrom::Start(u64::from(marker) * 128 * 1024))
                .unwrap();
            file.write_all(&[marker]).unwrap();
        }
        file.sync_all().unwrap();
        let size = file.metadata().unwrap().len();
        assert_eq!(extents(&file, size).unwrap().unwrap().len(), 26);
    }

    fn assert_sparse_copy(source: &Path, restored: &Path) {
        assert!(walk::sparse(&fs::metadata(restored).unwrap()));
        assert_eq!(fs::read(restored).unwrap(), fs::read(source).unwrap());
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
        let source = app.join("sparse-extended");
        write_fragmented_sparse(&source);
        let archive = dir.path().join("app.tar.zst");
        write(
            &app,
            2,
            false,
            &ignore::gitignore::Gitignore::empty(),
            File::create(&archive).unwrap(),
        )
        .unwrap();
        let out = std::process::Command::new("tar")
            .args(["--zstd", "-tf"])
            .arg(&archive)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let listing = String::from_utf8(out.stdout).unwrap();
        assert!(listing.lines().any(|name| name == "sparse"), "{listing}");

        let out = std::process::Command::new("tar")
            .args(["--zstd", "-xf"])
            .arg(archive)
            .arg("-C")
            .arg(dir.path())
            .arg("sparse-extended")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_sparse_copy(&source, &dir.path().join("sparse-extended"));
    }

    #[test]
    fn extents_aligned_checks_every_non_final_data_extent() {
        let e = |offset, length| Extent { offset, length };
        assert!(extents_aligned(&[]));
        assert!(extents_aligned(&[e(4096, 0)]));
        assert!(extents_aligned(&[e(0, 100), e(4096, 0)]));
        assert!(extents_aligned(&[e(0, 512), e(4096, 50)]));
        assert!(extents_aligned(&[e(0, 4096), e(8192, 100), e(16384, 0)]));
        assert!(!extents_aligned(&[e(0, 100), e(4096, 50)]));
        assert!(!extents_aligned(&[e(0, 512), e(4096, 100), e(8192, 512)]));
        assert!(!extents_aligned(&[
            e(0, 512),
            e(4096, 513),
            e(8192, 1),
            e(16384, 0)
        ]));
    }

    #[test]
    fn unaligned_sparse_extents_fall_back_to_regular_and_round_trip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("unaligned.bin");
        let mut expected = vec![0_u8; 4096 + 50];
        expected[..100].fill(0xAA);
        expected[4096..].fill(0xBB);
        fs::write(&path, &expected).unwrap();

        let mut source = File::open(&path).unwrap();
        // Seek away from 0 to prove the fallback rewinds before streaming.
        source.seek(io::SeekFrom::Start(42)).unwrap();
        let meta = source.metadata().unwrap();
        let size = meta.len();

        let mut compressed = Vec::new();
        {
            let mut encoder = zstd::stream::write::Encoder::new(&mut compressed, 1).unwrap();
            let mut tar = Builder::new(&mut encoder);
            let mut header = Header::new_gnu();
            header.set_metadata(&meta);
            header.set_size(size);
            let unaligned = [
                Extent {
                    offset: 0,
                    length: 100,
                },
                Extent {
                    offset: 4096,
                    length: 50,
                },
            ];
            let (read, expected_read) = append_sparse_or_regular(
                &mut tar,
                &mut header,
                Path::new("unaligned.bin"),
                &mut source,
                Some(&unaligned),
                size,
            )
            .unwrap();
            assert_eq!((read, expected_read), (size, size));
            tar.finish().unwrap();
            drop(tar);
            encoder.finish().unwrap();
        }

        // Emitted archive uses a regular tar header, never GNUSparse.
        let mut raw_tar =
            tar::Archive::new(zstd::stream::read::Decoder::new(compressed.as_slice()).unwrap());
        let kinds: Vec<_> = raw_tar
            .entries()
            .unwrap()
            .map(|entry| entry.unwrap().header().entry_type())
            .collect();
        assert_eq!(kinds, vec![EntryType::Regular]);

        let owner = crate::extract::Owner {
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
        };
        let remap = crate::extract::Remap {
            from: owner,
            to: owner,
        };
        crate::extract::verify(compressed.as_slice(), remap).unwrap();
        let dest = dir.path().join("restored");
        crate::extract::unpack(compressed.as_slice(), &dest, remap).unwrap();
        assert_eq!(fs::read(dest.join("unaligned.bin")).unwrap(), expected);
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

        // Vanished attribute during query or read returns Ok(None).
        assert_eq!(
            read_xattr_with(|| Err(Errno::NODATA), |_| Ok(0), || "x".to_owned()).unwrap(),
            None
        );
        assert_eq!(
            read_xattr_with(|| Ok(4), |_| Err(Errno::NODATA), || "x".to_owned()).unwrap(),
            None
        );

        // Unbounded ERANGE fails after XATTR_ATTEMPTS.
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
