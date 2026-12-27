//! Integration tests for sigmaos-etcher — sysfs fixture + image roundtrip.

use sigmaos_etcher_lib as etcher;
use std::fs;
use std::sync::Mutex;

/// Serializes env-mutating tests.
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}
impl EnvGuard {
    fn set(vars: &[(&'static str, &str)]) -> Self {
        let saved = vars
            .iter()
            .map(|(k, _)| (*k, std::env::var(k).ok()))
            .collect();
        for (k, v) in vars {
            std::env::set_var(k, v);
        }
        EnvGuard { saved }
    }
}
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

/// Builds a fixture sysfs tree: root/class/block/{dev}/...
fn fixture_sysfs(devs: &[(&str, u64, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let block = dir.path().join("class/block");
    for (name, sectors, model) in devs {
        let d = block.join(name);
        fs::create_dir_all(d.join("queue")).unwrap();
        fs::create_dir_all(d.join("device")).unwrap();
        fs::write(d.join("size"), sectors.to_string()).unwrap();
        fs::write(d.join("queue/rotational"), "0").unwrap();
        fs::write(d.join("device/model"), *model).unwrap();
        fs::write(d.join("device/removable"), "1").unwrap();
        fs::write(d.join("ro"), "0").unwrap();
    }
    dir
}

#[test]
fn devices_from_fixture_sysfs() {
    let _g = ENV_LOCK.lock().unwrap();
    let sys = fixture_sysfs(&[
        ("sda", 1000, "FixtureDisk A"),
        ("sda1", 100, "part"), // partition — must be skipped
        ("nvme0n1", 2000, "NVMe"),
        ("nvme0n1p1", 500, "part"),
        ("loop0", 50, "loop"), // virtual — must be skipped
        ("mmcblk0", 300, "MMC"),
    ]);
    let proc = tempfile::tempdir().unwrap();
    fs::write(proc.path().join("mounts"), "/dev/sda1 / ext4 rw\n").unwrap();
    let _env = EnvGuard::set(&[
        ("SIGMAOS_SYSFS", sys.path().to_str().unwrap()),
        ("SIGMAOS_PROC", proc.path().to_str().unwrap()),
    ]);
    let devs = etcher::devices();
    let names: Vec<&str> = devs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["mmcblk0", "nvme0n1", "sda"]);
    let sda = devs.iter().find(|d| d.name == "sda").unwrap();
    assert_eq!(sda.size_bytes, 1000 * 512);
    assert_eq!(sda.model, "FixtureDisk A");
    assert_eq!(sda.mounted_parts.len(), 1);
    assert!(sda.mounted_parts[0].contains("/dev/sda1"));
}

#[test]
fn find_device_accepts_dev_prefix() {
    let _g = ENV_LOCK.lock().unwrap();
    let sys = fixture_sysfs(&[("sdb", 10, "B")]);
    let proc = tempfile::tempdir().unwrap();
    fs::write(proc.path().join("mounts"), "").unwrap();
    let _env = EnvGuard::set(&[
        ("SIGMAOS_SYSFS", sys.path().to_str().unwrap()),
        ("SIGMAOS_PROC", proc.path().to_str().unwrap()),
    ]);
    assert!(etcher::find_device("sdb").is_some());
    assert!(etcher::find_device("/dev/sdb").is_some());
    assert!(etcher::find_device("sdb1").is_none());
}

#[test]
fn inspect_and_write_roundtrip_via_cli_paths() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("os.iso");
    let mut data = vec![0xABu8; 40000];
    data[32769..32774].copy_from_slice(b"CD001");
    fs::write(&img, &data).unwrap();
    let info = etcher::inspect_image(img.to_str().unwrap()).unwrap();
    assert_eq!(info.kind, etcher::ImageKind::Iso);
    assert_eq!(info.size_bytes, 40000);

    let fake = dir.path().join("target");
    fs::write(&fake, vec![0u8; 40000]).unwrap();
    let mut p = (0u64, 0u64);
    let n = etcher::write_image(
        &info,
        fake.to_str().unwrap(),
        true,
        Some(&mut |w, t| p = (w, t)),
    )
    .unwrap();
    assert_eq!(n, 40000);
    assert_eq!(p, (40000, 40000));
    assert!(etcher::verify_image(&info, fake.to_str().unwrap()).unwrap());
}

#[test]
fn empty_image_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("e.img");
    fs::write(&f, b"").unwrap();
    assert!(etcher::inspect_image(f.to_str().unwrap()).is_err());
}

#[test]
fn human_bytes_format() {
    assert_eq!(etcher::human_bytes(512), "512 B");
    assert_eq!(etcher::human_bytes(2048), "2.0 KiB");
    assert_eq!(etcher::human_bytes(5 * 1024 * 1024 * 1024), "5.0 GiB");
}
