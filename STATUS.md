# STATUS — SigmaOS-etcher

## State

**Beta** — functional CLI, tested against fixture sysfs and the live host
disk inventory. Not yet exercised against removable media.

## Implemented

- `devices` — whole-disk enumeration from sysfs with model/size/transport/
  rotational/removable/read-only/mount-state columns
- `info` — image validation + kind sniffing (iso9660/gzip/xz/zip/raw)
- `check` — pre-flight verdicts (`ImageTooLarge`, `DeviceMounted`,
  `DeviceReadOnly`, `DeviceNotWritable`, `Ok`)
- `write` — gated behind `--yes`; 4 MiB streaming copy with progress,
  `--sync` fsync, `--verify` byte-compare
- `status` / `doctor` — sysfs + /proc/mounts diagnostics
- Env hooks `SIGMAOS_SYSFS` / `SIGMAOS_PROC` for fixture trees

## Verification

- `cargo test`: 11 tests green (6 unit + 5 integration incl. fixture sysfs
  with partitions/loop devices and a write→verify→corrupt roundtrip)
- `cargo clippy --all-targets --all-features -- -D warnings`: clean
- `cargo fmt --check`: clean
- Live: enumerated real `nvme0n1` (476.9 GiB WD SN740), correctly reported
  mounted `/` and `/boot/efi` partitions and blocked `check`/`write`

## Known limitations

- No decompression of gz/xz images (sniffed but written as-is — decompress
  first)
- Linear byte-stream writes only; no partition-table awareness
- No GUI; no checksum/hash verification (byte-compare only)
- Device node path is always `/dev/<name>` (no custom `--device-node`)

## Next milestones

- Live write test on a sacrificial USB stick
- Optional SHA-256 verify mode
- `dd`-style `bs=`/`seek=`/`count=` controls for advanced users
