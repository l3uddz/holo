//! `holo system btrfs status`: how the btrfs filesystem of `data_dir` uses
//! its space, read from `/sys/fs/btrfs` as the user.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use holo_log::size;
use holo_sys::mountinfo::{self, Mount};
use serde::Serialize;

const GIB: u64 = 1024 * 1024 * 1024;

/// One block group type, such as data, in `allocation/<type>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Space {
    /// Bytes in chunks of this type.
    allocated: u64,
    /// Bytes in use in those chunks.
    used: u64,
    /// Bytes the chunks take on the devices, twice `allocated` for DUP.
    on_devices: u64,
}

/// The automatic reclaim settings of the data block groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reclaim {
    /// `None` when the kernel has no `bg_reclaim_threshold`.
    threshold: Option<u64>,
    dynamic: bool,
    periodic: bool,
}

/// A loop device's image file.
#[derive(Debug)]
struct Image {
    path: PathBuf,
    /// Apparent size and size on disk, when holo can read them.
    sizes: Option<(u64, u64)>,
}

/// The data/metadata block groups of a btrfs filesystem: separate on normal
/// filesystems, or one combined group on mixed-block-group filesystems.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Groups {
    Separate { data: Space, metadata: Space },
    Mixed(Space),
}

impl Groups {
    /// The space whose unused allocation determines whether a balance helps.
    const fn primary(self) -> Space {
        match self {
            Self::Separate { data, .. } | Self::Mixed(data) => data,
        }
    }

    /// Bytes occupied on devices by data and metadata chunks, without
    /// double-counting mixed block groups.
    const fn on_devices(self) -> u64 {
        match self {
            Self::Separate { data, metadata } => {
                data.on_devices.saturating_add(metadata.on_devices)
            }
            Self::Mixed(mixed) => mixed.on_devices,
        }
    }
}

/// Everything the report shows.
#[derive(Debug)]
struct Report {
    uuid: String,
    mount: Mount,
    data_dir: PathBuf,
    images: Vec<Image>,
    size: u64,
    groups: Groups,
    system: Space,
    reclaim: Reclaim,
    operation: Option<String>,
}

/// Summary of the btrfs filesystem check for `holo system doctor`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Health {
    /// `data_dir` is on btrfs and unallocated space is not low.
    Ok { mount: PathBuf, verdict: String },
    /// `data_dir` is on btrfs and unallocated space is below 10%.
    LowSpace { mount: PathBuf, verdict: String },
    /// `data_dir` is on btrfs, but `/sys/fs/btrfs` could not be read.
    Unreadable { mount: PathBuf },
    /// `data_dir` is on a non-btrfs filesystem.
    NotBtrfs(String),
    /// `data_dir` does not exist or its mount could not be determined.
    Unavailable,
}

/// Checks whether `data_dir` sits on btrfs and whether a balance would help.
pub(crate) fn check_dir(data_dir: &Path) -> Health {
    let Ok(canonical) = fs::canonicalize(data_dir) else {
        return Health::Unavailable;
    };
    if !canonical.is_dir() {
        return Health::Unavailable;
    }
    let Ok(raw) = mountinfo::read() else {
        return Health::Unavailable;
    };
    let mounts = mountinfo::parse(&raw);
    let Some(mount) = mountinfo::containing(&mounts, &canonical) else {
        return Health::Unavailable;
    };
    if mount.fstype != "btrfs" {
        return Health::NotBtrfs(mount.fstype.clone());
    }
    let mount = mount.clone();
    let mount_path = mount.path.clone();
    match read_mount(canonical, mount) {
        Ok(report) => {
            let free = unallocated(&report);
            let text = verdict(report.size, free, report.groups.primary());
            if is_low(report.size, free) {
                Health::LowSpace {
                    mount: report.mount.path,
                    verdict: text,
                }
            } else {
                Health::Ok {
                    mount: report.mount.path,
                    verdict: text,
                }
            }
        }
        Err(_) => Health::Unreadable { mount: mount_path },
    }
}

/// Prints the report for the filesystem that holds `data_dir`.
///
/// # Errors
///
/// Fails when `data_dir` does not exist or is not on btrfs, or when the
/// filesystem's allocation files cannot be read.
pub(crate) fn status(data_dir: &Path, out: &mut impl Write, json: bool) -> Result<()> {
    let report = read(data_dir)?;
    if json {
        write_json(&report, out).context("write JSON report")
    } else {
        write(&report, out).context("write the report")
    }
}

#[derive(Serialize)]
struct SpaceJson {
    #[serde(rename = "allocated_bytes")]
    allocated: u64,
    #[serde(rename = "used_bytes")]
    used: u64,
    #[serde(rename = "on_devices_bytes")]
    on_devices: u64,
}

impl From<Space> for SpaceJson {
    fn from(space: Space) -> Self {
        Self {
            allocated: space.allocated,
            used: space.used,
            on_devices: space.on_devices,
        }
    }
}

#[derive(Serialize)]
struct ReclaimJson {
    threshold: Option<u64>,
    dynamic: bool,
    periodic: bool,
}

#[derive(Serialize)]
struct ImageJson<'a> {
    path: &'a Path,
    apparent_bytes: Option<u64>,
    disk_bytes: Option<u64>,
}

#[derive(Serialize)]
struct ReportJson<'a> {
    uuid: &'a str,
    mount_point: &'a Path,
    mount_root: &'a Path,
    data_dir: &'a Path,
    device: &'a Path,
    images: Vec<ImageJson<'a>>,
    size_bytes: u64,
    unallocated_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<SpaceJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<SpaceJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mixed: Option<SpaceJson>,
    system: SpaceJson,
    reclaim: ReclaimJson,
    operation: Option<&'a str>,
    verdict: String,
}

fn write_json(report: &Report, out: &mut impl Write) -> Result<()> {
    let free = unallocated(report);
    let (data, metadata, mixed) = match report.groups {
        Groups::Separate { data, metadata } => (Some(data.into()), Some(metadata.into()), None),
        Groups::Mixed(mixed) => (None, None, Some(mixed.into())),
    };
    let payload = ReportJson {
        uuid: &report.uuid,
        mount_point: &report.mount.path,
        mount_root: &report.mount.root,
        data_dir: &report.data_dir,
        device: &report.mount.source,
        images: report
            .images
            .iter()
            .map(|image| ImageJson {
                path: &image.path,
                apparent_bytes: image.sizes.map(|(apparent, _)| apparent),
                disk_bytes: image.sizes.map(|(_, on_disk)| on_disk),
            })
            .collect(),
        size_bytes: report.size,
        unallocated_bytes: free,
        data,
        metadata,
        mixed,
        system: report.system.into(),
        reclaim: ReclaimJson {
            threshold: report.reclaim.threshold,
            dynamic: report.reclaim.dynamic,
            periodic: report.reclaim.periodic,
        },
        operation: report.operation.as_deref(),
        verdict: verdict(report.size, free, report.groups.primary()),
    };
    serde_json::to_writer_pretty(&mut *out, &payload)?;
    writeln!(out)?;
    Ok(())
}

fn read(data_dir: &Path) -> Result<Report> {
    let data_dir = fs::canonicalize(data_dir)
        .with_context(|| format!("data_dir {} does not exist", data_dir.display()))?;
    let mounts = mountinfo::parse(&mountinfo::read().context("read the mounts")?);
    let mount = mountinfo::containing(&mounts, &data_dir)
        .filter(|mount| mount.fstype == "btrfs")
        .cloned()
        .with_context(|| {
            format!(
                "data_dir {} is not on a btrfs filesystem",
                data_dir.display()
            )
        })?;
    read_mount(data_dir, mount)
}

fn read_mount(data_dir: PathBuf, mount: Mount) -> Result<Report> {
    let root = sys_root().join("fs/btrfs");
    let device = device_name(&mount.source);
    let uuid = filesystem(&root, &device)?;
    let fs_dir = root.join(&uuid);
    let devices = fs_dir.join("devices");
    let allocation = fs_dir.join("allocation");
    let mixed_dir = allocation.join("mixed");
    let (groups, reclaim) = if mixed_dir.is_dir() {
        (Groups::Mixed(space(&mixed_dir)?), reclaim(&mixed_dir))
    } else {
        (
            Groups::Separate {
                data: space(&allocation.join("data"))?,
                metadata: space(&allocation.join("metadata"))?,
            },
            reclaim(&allocation.join("data")),
        )
    };
    Ok(Report {
        images: images(&devices)?,
        size: device_sizes(&devices)?,
        groups,
        system: space(&allocation.join("system"))?,
        reclaim,
        operation: operation(&fs_dir),
        uuid,
        mount,
        data_dir,
    })
}

/// The root of sysfs. Debug builds read `HOLO_TEST_SYSFS` in its place.
fn sys_root() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOLO_TEST_SYSFS") {
        return PathBuf::from(path);
    }
    PathBuf::from("/sys")
}

/// The kernel's name of the block device `source`, such as `dm-1` for a
/// `/dev/mapper` link.
fn device_name(source: &Path) -> String {
    let resolved = fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    resolved
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// The UUID of the filesystem under `root` (`/sys/fs/btrfs`) that has the
/// device `device`.
fn filesystem(root: &Path, device: &str) -> Result<String> {
    let entries = fs::read_dir(root).with_context(|| format!("read {}", root.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("read {}", root.display()))?;
        if !device.is_empty() && entry.path().join("devices").join(device).exists() {
            return Ok(entry.file_name().to_string_lossy().into_owned());
        }
    }
    bail!(
        "no btrfs filesystem under {} has the device {device}",
        root.display()
    )
}

fn read_number(path: &Path) -> Result<u64> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    text.trim()
        .parse()
        .with_context(|| format!("{} holds no number", path.display()))
}

fn space(dir: &Path) -> Result<Space> {
    Ok(Space {
        allocated: read_number(&dir.join("total_bytes"))?,
        used: read_number(&dir.join("bytes_used"))?,
        on_devices: read_number(&dir.join("disk_total"))?,
    })
}

/// The total size of the devices, from their `size` in 512-byte sectors.
fn device_sizes(devices: &Path) -> Result<u64> {
    let mut total = 0_u64;
    for entry in fs::read_dir(devices).with_context(|| format!("read {}", devices.display()))? {
        let entry = entry.with_context(|| format!("read {}", devices.display()))?;
        let sectors = read_number(&entry.path().join("size"))?;
        total = total.saturating_add(sectors.saturating_mul(512));
    }
    Ok(total)
}

/// The image files of the devices that are loop devices.
fn images(devices: &Path) -> Result<Vec<Image>> {
    let mut images = Vec::new();
    for entry in fs::read_dir(devices).with_context(|| format!("read {}", devices.display()))? {
        let entry = entry.with_context(|| format!("read {}", devices.display()))?;
        let Ok(backing) = fs::read_to_string(entry.path().join("loop/backing_file")) else {
            continue;
        };
        let path = PathBuf::from(backing.trim_end_matches('\n'));
        let sizes = fs::metadata(&path)
            .ok()
            .map(|meta| (meta.len(), meta.blocks().saturating_mul(512)));
        images.push(Image { path, sizes });
    }
    images.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(images)
}

fn reclaim(data: &Path) -> Reclaim {
    let flag = |name: &str| read_number(&data.join(name)).is_ok_and(|value| value == 1);
    Reclaim {
        threshold: read_number(&data.join("bg_reclaim_threshold")).ok(),
        dynamic: flag("dynamic_reclaim"),
        periodic: flag("periodic_reclaim"),
    }
}

/// The running exclusive operation, such as `balance`, if any.
fn operation(fs_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(fs_dir.join("exclusive_operation")).ok()?;
    let operation = text.trim();
    (!operation.is_empty() && operation != "none").then(|| operation.to_owned())
}

fn write(report: &Report, out: &mut impl Write) -> io::Result<()> {
    let mut lines = vec![
        ("filesystem", report.uuid.clone()),
        ("mounted at", mounted_at(&report.mount)),
        ("data_dir", data_dir_line(report)),
        ("device", report.mount.source.display().to_string()),
    ];
    lines.extend(
        report
            .images
            .iter()
            .map(|image| ("image file", image_line(image))),
    );
    lines.push(("size", size_line(report)));
    match report.groups {
        Groups::Separate { data, metadata } => {
            lines.push(("data", space_line(data)));
            lines.push(("metadata", space_line(metadata)));
        }
        Groups::Mixed(mixed) => {
            lines.push(("mixed", space_line(mixed)));
        }
    }
    lines.push(("reclaim", reclaim_line(report.reclaim)));
    if let Some(operation) = &report.operation {
        lines.push(("operation", format!("{operation} running")));
    }
    lines.push((
        "verdict",
        verdict(report.size, unallocated(report), report.groups.primary()),
    ));
    let width = lines
        .iter()
        .map(|(label, _)| label.len())
        .max()
        .unwrap_or(0);
    for (label, value) in lines {
        writeln!(out, "{label:width$}  {value}")?;
    }
    Ok(())
}

fn mounted_at(mount: &Mount) -> String {
    if mount.root == Path::new("/") {
        mount.path.display().to_string()
    } else {
        format!(
            "{} (subvolume {})",
            mount.path.display(),
            mount.root.display()
        )
    }
}

fn data_dir_line(report: &Report) -> String {
    let top = report.data_dir == report.mount.path && report.mount.root == Path::new("/");
    if top {
        format!("{}, the top of the filesystem", report.data_dir.display())
    } else {
        format!(
            "{}, inside the filesystem; reclaim and balance act on all of it",
            report.data_dir.display()
        )
    }
}

fn image_line(image: &Image) -> String {
    match image.sizes {
        Some((apparent, on_disk)) => format!(
            "{}: {} on disk, {} in size",
            image.path.display(),
            size(on_disk),
            size(apparent)
        ),
        None => image.path.display().to_string(),
    }
}

/// The space that no chunk uses, counting DUP chunks twice.
fn unallocated(report: &Report) -> u64 {
    let chunks = report
        .groups
        .on_devices()
        .saturating_add(report.system.on_devices);
    report.size.saturating_sub(chunks)
}

fn size_line(report: &Report) -> String {
    format!(
        "{}, {} unallocated",
        size(report.size),
        size(unallocated(report))
    )
}

fn space_line(space: Space) -> String {
    format!(
        "{} used of {} allocated",
        size(space.used),
        size(space.allocated)
    )
}

fn reclaim_line(reclaim: Reclaim) -> String {
    // With dynamic reclaim on, the kernel shows the threshold it
    // calculates, not a fixed one, so dynamic comes first.
    let base = match reclaim.threshold {
        None => return "not supported by this kernel".to_owned(),
        Some(_) if reclaim.dynamic => "dynamic".to_owned(),
        Some(threshold) if threshold > 0 => format!("on at {threshold}%"),
        Some(_) => return "off".to_owned(),
    };
    if reclaim.periodic {
        format!("{base}, periodic")
    } else {
        base
    }
}

fn is_low(size_bytes: u64, unallocated: u64) -> bool {
    u128::from(unallocated) * 10 < u128::from(size_bytes)
}

/// Whether a balance would help: only when unallocated space is below
/// 10 % of the size, since unused space in chunks costs no disk space once
/// it is trimmed, and only with at least 1 GiB of unused data chunks.
fn verdict(size_bytes: u64, unallocated: u64, data: Space) -> String {
    let slack = data.allocated.saturating_sub(data.used);
    if !is_low(size_bytes, unallocated) {
        "no balance needed".to_owned()
    } else if slack >= GIB {
        format!(
            "unallocated space is low; a balance can return {} of unused data chunks",
            size(slack)
        )
    } else {
        "the filesystem is nearly full; a balance would not help".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(allocated: u64, used: u64) -> Space {
        Space {
            allocated,
            used,
            on_devices: allocated,
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_balance_advice_changes_at_ten_percent_even_for_large_devices(
            capacity in 2 * GIB..=u64::MAX,
        ) {
            let threshold = capacity.div_ceil(10);
            let chunks = data(GIB, 0);
            assert_eq!(verdict(capacity, threshold, chunks), "no balance needed");
            assert!(verdict(capacity, threshold - 1, chunks).contains("a balance can return"));
            assert!(
                verdict(capacity, threshold - 1, data(GIB, 1)).contains("a balance would not help")
            );
        }
    }

    #[test]
    fn verdict_needs_low_space_and_a_gib_of_unused_chunks() {
        assert_eq!(
            verdict(20 * GIB, GIB, data(16 * GIB, 10 * GIB)),
            "unallocated space is low; a balance can return 6.0 GiB of unused data chunks"
        );
        assert_eq!(
            verdict(20 * GIB, GIB, data(16 * GIB, 31 * GIB / 2)),
            "the filesystem is nearly full; a balance would not help"
        );
        // Plenty of unallocated space: unused chunks cost nothing once trimmed.
        assert_eq!(
            verdict(256 * GIB, 247 * GIB, data(7 * GIB, 2 * GIB)),
            "no balance needed"
        );
        // Exactly 10 % unallocated is not low.
        assert_eq!(
            verdict(20 * GIB, 2 * GIB, data(16 * GIB, 10 * GIB)),
            "no balance needed"
        );
    }

    #[test]
    fn reclaim_line_names_each_mode() {
        let line = |threshold, dynamic, periodic| {
            reclaim_line(Reclaim {
                threshold,
                dynamic,
                periodic,
            })
        };
        assert_eq!(line(None, false, false), "not supported by this kernel");
        assert_eq!(line(Some(0), false, true), "off");
        assert_eq!(line(Some(50), false, false), "on at 50%");
        assert_eq!(line(Some(50), false, true), "on at 50%, periodic");
        assert_eq!(line(Some(0), true, false), "dynamic");
        assert_eq!(line(Some(0), true, true), "dynamic, periodic");
        // The threshold that dynamic reclaim calculated.
        assert_eq!(line(Some(50), true, false), "dynamic");
        assert_eq!(line(Some(50), true, true), "dynamic, periodic");
    }

    #[test]
    fn device_names_follow_links() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("dm-1");
        fs::write(&target, "").unwrap();
        let link = dir.path().join("vg0-opt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(device_name(&link), "dm-1");
        assert_eq!(device_name(Path::new("/nonexistent/loop7")), "loop7");
    }

    #[test]
    fn filesystem_rejects_empty_device_and_matches_present_device() {
        let dir = tempfile::tempdir().unwrap();
        let uuid = "11111111-2222-3333-4444-555555555555";
        fs::create_dir_all(dir.path().join(uuid).join("devices/sda1")).unwrap();
        assert_eq!(filesystem(dir.path(), "sda1").unwrap(), uuid);
        assert!(filesystem(dir.path(), "").is_err());
    }

    #[test]
    fn data_dir_line_distinguishes_top_mount_from_subvolume_and_subdir() {
        let make = |data_dir: &str, mount_path: &str, mount_root: &str| Report {
            uuid: "u".to_owned(),
            mount: Mount {
                path: PathBuf::from(mount_path),
                root: PathBuf::from(mount_root),
                fstype: "btrfs".to_owned(),
                source: PathBuf::from("/dev/sda1"),
                user_delete: false,
            },
            data_dir: PathBuf::from(data_dir),
            size: 0,
            groups: Groups::Mixed(data(0, 0)),
            system: data(0, 0),
            reclaim: Reclaim {
                threshold: None,
                dynamic: false,
                periodic: false,
            },
            operation: None,
            images: Vec::new(),
        };
        assert!(data_dir_line(&make("/opt", "/opt", "/")).contains("the top of the filesystem"));
        assert!(data_dir_line(&make("/opt", "/opt", "/@opt")).contains("inside the filesystem"));
        assert!(data_dir_line(&make("/opt/apps", "/opt", "/")).contains("inside the filesystem"));
    }
}
