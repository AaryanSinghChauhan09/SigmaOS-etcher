#![forbid(unsafe_code)]
//! balenaEtcher-style bootable image writer for SigmaOS.
//!
//! Enumerates whole block devices from sysfs, validates image files by magic
//! sniffing, reports mount state from /proc/mounts, and streams images to a
//! target device with progress and optional byte-for-byte verify. Writing is
//! gated behind an explicit confirmation flag — this tool is destructive.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Block size used for device capacity math (Linux logical block size).
pub const SECTOR_SIZE: u64 = 512;
/// Copy buffer size for image writes.
pub const COPY_BUF: usize = 4 * 1024 * 1024;

fn sysfs_root() -> PathBuf {
    std::env::var("SIGMAOS_SYSFS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/sys"))
}

fn proc_root() -> PathBuf {
    std::env::var("SIGMAOS_PROC")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/proc"))
}

/// A whole block device discovered under `/sys/class/block`.
#[derive(Debug, Clone)]
pub struct Device {
    /// Kernel device name, e.g. `sda`, `nvme0n1`.
    pub name: String,
    /// Capacity in bytes.
    pub size_bytes: u64,
    /// Human-readable model string (may be empty).
    pub model: String,
    /// True for rotational (spinning) media.
    pub rotational: bool,
    /// True when the device reports removable media.
    pub removable: bool,
    /// True when the kernel reports the device read-only.
    pub read_only: bool,
    /// Transport hint: "usb", "nvme", "scsi", "mmc" or "unknown".
    pub transport: String,
    /// Partition nodes of this disk that are mounted, if any.
    pub mounted_parts: Vec<String>,
}

/// Returns true if `name` looks like a whole disk rather than a partition.
///
/// Partition naming differs per bus: `sdX1..`, `vdX1..`, `hdX1..`,
/// `nvmeXnYpN`, `mmcblkXpN`, `xvdXaN`. Whole disks end in a letter or in
/// `nvmeXnY`/`mmcblkX` shapes with no trailing partition digits.
fn is_whole_disk(name: &str) -> bool {
    // Explicit skip-list for virtual/loop devices.
    for prefix in [
        "loop", "ram", "zram", "dm-", "sr", "fd", "md", "nbd", "rbd", "zvol",
    ] {
        if name.starts_with(prefix) {
            return false;
        }
    }
    // sdX / vdX / xvdX / hdX : whole disk ends in a single letter.
    for prefix in ["sd", "vd", "hd", "xvd"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            return rest.len() == 1 && rest.chars().all(|c| c.is_ascii_lowercase());
        }
    }
    // nvmeXnY whole disk; nvmeXnYpN is a partition.
    if let Some(rest) = name.strip_prefix("nvme") {
        return rest.chars().all(|c| c.is_ascii_digit() || c == 'n')
            && rest.contains('n')
            && !rest.contains('p');
    }
    // mmcblkX whole disk; mmcblkXpN is a partition.
    if let Some(rest) = name.strip_prefix("mmcblk") {
        return rest.chars().all(|c| c.is_ascii_digit());
    }
    false
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Parses `/proc/mounts` lines and returns mount sources under `/dev/<dev>`.
fn mounts_for(dev: &str, proc_root: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(proc_root.join("mounts")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(src) = fields.next() else { continue };
        let Some(mount) = fields.next() else { continue };
        let prefix = format!("/dev/{dev}");
        // Match the disk itself or any partition of it (sda1, nvme0n1p2).
        if src == prefix {
            out.push(format!("{src} on {mount}"));
            continue;
        }
        if let Some(rest) = src.strip_prefix(&prefix) {
            let is_part = rest
                .chars()
                .next()
                .map(|c| c.is_ascii_digit() || c == 'p')
                .unwrap_or(false);
            if is_part {
                out.push(format!("{src} on {mount}"));
            }
        }
    }
    out
}

/// Guesses transport from the device's sysfs link target.
fn transport_of(block_dir: &Path) -> String {
    let Ok(target) = fs::read_link(block_dir.join("device")) else {
        return "unknown".to_string();
    };
    let s = target.to_string_lossy();
    if s.contains("/usb") {
        "usb".to_string()
    } else if s.contains("nvme") {
        "nvme".to_string()
    } else if s.contains("mmc") {
        "mmc".to_string()
    } else if s.contains("scsi") || s.contains("ata") || s.contains("host") {
        "scsi".to_string()
    } else {
        "unknown".to_string()
    }
}

/// Enumerates whole block devices under the sysfs root.
pub fn devices() -> Vec<Device> {
    let root = sysfs_root();
    let block = root.join("class/block");
    let Ok(entries) = fs::read_dir(&block) else {
        return Vec::new();
    };
    let proc = proc_root();
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_whole_disk(&name) {
            continue;
        }
        let dir = entry.path();
        let size_sectors = read_trimmed(&dir.join("size"))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let model = dir
            .join("device/model")
            .exists()
            .then(|| read_trimmed(&dir.join("device/model")))
            .flatten()
            .unwrap_or_default();
        let rotational = read_trimmed(&dir.join("queue/rotational"))
            .map(|v| v == "1")
            .unwrap_or(false);
        let removable = read_trimmed(&dir.join("device/removable"))
            .map(|v| v == "1")
            .unwrap_or(false);
        let read_only = read_trimmed(&dir.join("ro"))
            .map(|v| v == "1")
            .unwrap_or(false);
        out.push(Device {
            name: name.clone(),
            size_bytes: size_sectors * SECTOR_SIZE,
            model,
            rotational,
            removable,
            read_only,
            transport: transport_of(&dir),
            mounted_parts: mounts_for(&name, &proc),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Looks up a device by kernel name or `/dev/<name>` path.
pub fn find_device(name: &str) -> Option<Device> {
    let key = name.strip_prefix("/dev/").unwrap_or(name);
    devices().into_iter().find(|d| d.name == key)
}

/// What kind of image a file appears to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    /// ISO9660 filesystem (CD001 at sector 16 offset 32769).
    Iso,
    /// Raw disk image with no strong signature.
    Raw,
    /// gzip-compressed stream.
    Gzip,
    /// xz-compressed stream.
    Xz,
    /// ZIP archive (e.g. some hybrid images).
    Zip,
}

impl ImageKind {
    pub fn label(self) -> &'static str {
        match self {
            ImageKind::Iso => "iso9660",
            ImageKind::Raw => "raw",
            ImageKind::Gzip => "gzip",
            ImageKind::Xz => "xz",
            ImageKind::Zip => "zip",
        }
    }
}

/// Result of inspecting an image file.
#[derive(Debug)]
pub struct ImageInfo {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub kind: ImageKind,
}

/// Validates that `path` is a regular, non-empty file and sniffs its kind.
pub fn inspect_image(path: &str) -> io::Result<ImageInfo> {
    let p = Path::new(path);
    let meta = fs::metadata(p)?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{path} is not a regular file"),
        ));
    }
    if meta.len() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{path} is empty"),
        ));
    }
    let kind = sniff(p, meta.len())?;
    Ok(ImageInfo {
        path: p.to_path_buf(),
        size_bytes: meta.len(),
        kind,
    })
}

fn sniff(path: &Path, size: u64) -> io::Result<ImageKind> {
    let mut f = File::open(path)?;
    let mut head = [0u8; 4];
    f.read_exact(&mut head)?;
    if head == [0x1f, 0x8b, 0x08, 0x00] || head[..2] == [0x1f, 0x8b] {
        return Ok(ImageKind::Gzip);
    }
    if head == [0xfd, b'7', b'z', b'X'] || head == [0xfd, b'7', b'z', b'z'] {
        return Ok(ImageKind::Xz);
    }
    if head == *b"PK\x03\x04" {
        return Ok(ImageKind::Zip);
    }
    // ISO9660 primary volume descriptor: "CD001" at byte offset 32769.
    if size > 32774 {
        f.seek(SeekFrom::Start(32769))?;
        let mut sig = [0u8; 5];
        f.read_exact(&mut sig)?;
        if &sig == b"CD001" {
            return Ok(ImageKind::Iso);
        }
    }
    Ok(ImageKind::Raw)
}

/// Safety verdict for writing `image` to `dev`.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Safe to proceed.
    Ok,
    /// Image is larger than the device.
    ImageTooLarge,
    /// Device has mounted partitions.
    DeviceMounted,
    /// Device is read-only at the kernel level.
    DeviceReadOnly,
    /// Device node cannot be opened for writing.
    DeviceNotWritable,
}

/// Checks all preconditions for a write without performing it.
pub fn check_write(dev: &Device, image: &ImageInfo, device_path: &str) -> Verdict {
    if dev.read_only {
        return Verdict::DeviceReadOnly;
    }
    if image.size_bytes > dev.size_bytes {
        return Verdict::ImageTooLarge;
    }
    if !dev.mounted_parts.is_empty() {
        return Verdict::DeviceMounted;
    }
    match OpenOptions::new().write(true).open(device_path) {
        Ok(_) => Verdict::Ok,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Verdict::DeviceNotWritable,
        Err(_) => Verdict::DeviceNotWritable,
    }
}

/// Progress callback for `write_image`: bytes written so far and total.
pub type ProgressFn<'a> = dyn FnMut(u64, u64) + 'a;

/// Streams `image` onto `device_path`, reporting progress.
///
/// Does NOT fsync by default; pass `sync: true` to flush to stable storage.
/// Returns the number of bytes written.
pub fn write_image(
    image: &ImageInfo,
    device_path: &str,
    sync: bool,
    mut progress: Option<&mut ProgressFn<'_>>,
) -> io::Result<u64> {
    let mut src = File::open(&image.path)?;
    let mut dst = OpenOptions::new()
        .write(true)
        .open(device_path)
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("cannot open {device_path} for writing (need root?): {e}"),
            )
        })?;
    let mut buf = vec![0u8; COPY_BUF];
    let mut written = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
        written += n as u64;
        if let Some(cb) = progress.as_deref_mut() {
            cb(written, image.size_bytes);
        }
    }
    if sync {
        dst.sync_all()?;
    }
    Ok(written)
}

/// Re-reads `device_path` and byte-compares against `image` for `size` bytes.
pub fn verify_image(image: &ImageInfo, device_path: &str) -> io::Result<bool> {
    let mut src = File::open(&image.path)?;
    let mut dst = File::open(device_path)?;
    let mut a = vec![0u8; COPY_BUF];
    let mut b = vec![0u8; COPY_BUF];
    loop {
        let na = src.read(&mut a)?;
        let nb = dst.read(&mut b)?;
        if na != nb || a[..na] != b[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

/// Human-readable byte count.
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_disk_names() {
        for ok in ["sda", "sdb", "vda", "xvda", "hda", "nvme0n1", "mmcblk0"] {
            assert!(is_whole_disk(ok), "{ok} should be a disk");
        }
        for no in [
            "sda1",
            "sda2",
            "nvme0n1p1",
            "mmcblk0p1",
            "loop0",
            "ram0",
            "dm-0",
            "sr0",
            "nvme0n1p2",
        ] {
            assert!(!is_whole_disk(no), "{no} should not be a disk");
        }
    }

    #[test]
    fn mount_prefix_matching() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("mounts"),
            "/dev/sda1 /boot ext4 rw\n/dev/nvme0n1p2 / ext4 rw\n/dev/sdb /mnt/x vfat rw\n",
        )
        .unwrap();
        // mounts_for reads proc_root.join("mounts"); point it at fixture.
        let mounts = mounts_for("sda", dir.path());
        assert_eq!(mounts.len(), 1);
        assert!(mounts[0].starts_with("/dev/sda1"));
        assert!(mounts_for("nvme0n1", dir.path()).len() == 1);
        assert!(mounts_for("sdb", dir.path()).len() == 1);
        assert!(mounts_for("sdc", dir.path()).is_empty());
    }

    #[test]
    fn image_inspect_rejects_empty_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.img");
        fs::write(&empty, b"").unwrap();
        assert!(inspect_image(empty.to_str().unwrap()).is_err());
        assert!(inspect_image("/nonexistent/x.img").is_err());
    }

    #[test]
    fn image_kind_sniffing() {
        let dir = tempfile::tempdir().unwrap();
        // ISO: "CD001" at offset 32769.
        let iso = dir.path().join("os.iso");
        let mut data = vec![0u8; 40000];
        data[32769..32774].copy_from_slice(b"CD001");
        fs::write(&iso, &data).unwrap();
        assert_eq!(
            inspect_image(iso.to_str().unwrap()).unwrap().kind,
            ImageKind::Iso
        );
        // gzip
        let gz = dir.path().join("a.gz");
        fs::write(&gz, [0x1f, 0x8b, 0x08, 0x00]).unwrap();
        assert_eq!(
            inspect_image(gz.to_str().unwrap()).unwrap().kind,
            ImageKind::Gzip
        );
        // raw
        let raw = dir.path().join("r.img");
        fs::write(&raw, vec![0u8; 1024]).unwrap();
        assert_eq!(
            inspect_image(raw.to_str().unwrap()).unwrap().kind,
            ImageKind::Raw
        );
    }

    #[test]
    fn write_and_verify_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("img.bin");
        let payload: Vec<u8> = (0..COPY_BUF + 123).map(|i| (i % 251) as u8).collect();
        fs::write(&img_path, &payload).unwrap();
        let dev_path = dir.path().join("fakeblock");
        fs::write(&dev_path, vec![0u8; payload.len()]).unwrap();
        let info = inspect_image(img_path.to_str().unwrap()).unwrap();
        let mut seen = (0u64, 0u64);
        let n = write_image(
            &info,
            dev_path.to_str().unwrap(),
            true,
            Some(&mut |w, t| {
                seen = (w, t);
            }),
        )
        .unwrap();
        assert_eq!(n as usize, payload.len());
        assert_eq!(seen, (payload.len() as u64, payload.len() as u64));
        assert!(verify_image(&info, dev_path.to_str().unwrap()).unwrap());
        // Corrupt one byte → verify must fail.
        let mut f = OpenOptions::new().write(true).open(&dev_path).unwrap();
        f.seek(SeekFrom::Start(10)).unwrap();
        f.write_all(&[0xAA]).unwrap();
        drop(f);
        assert!(!verify_image(&info, dev_path.to_str().unwrap()).unwrap());
    }

    #[test]
    fn check_write_verdicts() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("i.img");
        fs::write(&img_path, vec![7u8; 100]).unwrap();
        let info = inspect_image(img_path.to_str().unwrap()).unwrap();
        let mut dev = Device {
            name: "sdz".into(),
            size_bytes: 1000,
            model: String::new(),
            rotational: false,
            removable: true,
            read_only: false,
            transport: "usb".into(),
            mounted_parts: vec![],
        };
        let devfile = dir.path().join("sdz");
        fs::write(&devfile, vec![0u8; 1000]).unwrap();
        let dp = devfile.to_str().unwrap();
        assert_eq!(check_write(&dev, &info, dp), Verdict::Ok);
        dev.size_bytes = 50;
        assert_eq!(check_write(&dev, &info, dp), Verdict::ImageTooLarge);
        dev.size_bytes = 1000;
        dev.read_only = true;
        assert_eq!(check_write(&dev, &info, dp), Verdict::DeviceReadOnly);
        dev.read_only = false;
        dev.mounted_parts = vec!["/dev/sdz1 on /mnt".into()];
        assert_eq!(check_write(&dev, &info, dp), Verdict::DeviceMounted);
    }
}
