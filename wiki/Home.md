# SigmaOS-etcher

balenaEtcher-style bootable image/ISO writer for SigmaOS

**Status:** Beta · stability `beta` · rust · GPL-3.0-or-later

## Component Contract

- **Provides:** `device-enumeration`, `image-validation`, `safe-write`, `write-verify`, `block-device-info`
- **Depends on:** none declared
- **Test evidence:** `cargo test: 11 tests green (6 unit + 5 integration) on fixture sysfs; clippy -D warnings clean`
- **Next milestone:** Live USB-write e2e on removable media; GUI frontend

## Overview

balenaEtcher-style bootable image/ISO writer for SigmaOS — a safe, CLI-first
tool for writing disk images (ISOs, raw `.img`, compressed streams) to whole
block devices.

## Features

- **Whole-disk enumeration** from `/sys/class/block`: skips partitions
  (`sda1`, `nvme0n1p1`), loop/ram/dm virtual devices; reports size, model,
  transport (usb/nvme/scsi/mmc), rotational flag, read-only flag.
- **Mount awareness** from `/proc/mounts`: any partition of a target disk
  being mounted blocks the write (unless you bypass the checks yourself).
- **Image sniffing**: detects ISO9660 (`CD001` at offset 32769), gzip, xz,
  ZIP, or raw images; rejects empty/non-file inputs.
- **Pre-flight verdicts**: `check` reports `ImageTooLarge`, `DeviceMounted`,
  `DeviceReadOnly`, `DeviceNotWritable` before touching anything.
- **Destructive-write gate**: `write` refuses without `--yes`.
- **Streaming writer**: pure-Rust 4 MiB copy loop with progress reporting,
  optional `--sync` (fsync) and `--verify` (byte-for-byte re-read compare).

## Usage

```sh
sigmaos-etcher devices                 # list whole disks
sigmaos-etcher info os.iso             # inspect image
sigmaos-etcher check os.iso /dev/sdb   # pre-flight checks
sigmaos-etcher write os.iso sdb --yes --verify --sync
sigmaos-etcher status                  # sysfs/proc diagnostics
sigmaos-etcher doctor                  # environment check
```

## Safety model

Writing a disk image **destroys all data** on the target. etcher enforces:

1. Target must be a *whole disk* — partition names are rejected.
2. Target must not have mounted partitions.
3. Image must fit on the device.
4. `--yes` is mandatory for `write`.

Device writes still require root (or appropriate capabilities); permission
errors surface as `DeviceNotWritable`.

## Configuration

Environment overrides (mainly for tests/fixtures):

- `SIGMAOS_SYSFS` — sysfs root (default `/sys`)
- `SIGMAOS_PROC` — proc root (default `/proc`)

## Development

```sh
cargo build
cargo test          # 11 tests: unit + fixture-sysfs integration
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
```

## Known limitations

- No decompression — `.gz`/`.xz` images are identified but must be
  decompressed before writing (write the raw stream yourself or use `zcat`).
- No partition-table-aware "hybrid" handling; writes are linear byte streams.
- No GUI; progress is a stderr percentage line.
- Verify compares only the image length, not trailing device bytes.

## See Also

- `SigmaOS-trim` — filesystem discard/trim operations on block devices
- `SigmaOS-simple-scan` — scanner device enumeration (same sysfs pattern)

## Links

- [Repository](https://github.com/AaryanSinghChauhan09/SigmaOS-etcher)
- [README](../README.md) · [AGENTS](../AGENTS.md) · [COMPONENT.toml](../COMPONENT.toml)
- [SigmaOS Fleet Registry](https://github.com/AaryanSinghChauhan09/SigmaOS)
- [SigmaOS Documentation](https://github.com/AaryanSinghChauhan09/SigmaOS/wiki)
