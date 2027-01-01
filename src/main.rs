#![forbid(unsafe_code)]
//! sigmaos-etcher — balenaEtcher-style bootable image writer CLI.
//!
//! Commands:
//!   devices                      list whole block devices
//!   info <image>                 inspect image file (kind, size)
//!   check <image> <dev>          pre-flight safety verdicts
//!   write <image> <dev> [--yes] [--verify] [--sync]
//!                                 stream image to device (destructive!)
//!   status                       sysfs/proc availability + device count
//!   doctor                       environment diagnostics

use sigmaos_etcher_lib as etcher;
use std::io::Write;

fn usage() -> ! {
    eprintln!(
        "usage: sigmaos-etcher <command>\n\
         \n\
         commands:\n\
         \x20 devices                    list whole block devices\n\
         \x20 info <image>               inspect image file\n\
         \x20 check <image> <dev>        pre-flight write safety check\n\
         \x20 write <image> <dev>        write image to device\n\
         \x20     --yes                  confirm destructive write\n\
         \x20     --verify               byte-compare after write\n\
         \x20     --sync                 fsync device after write\n\
         \x20 status                     sysfs/proc diagnostics\n\
         \x20 doctor                     environment check"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    let code = match args[0].as_str() {
        "devices" => cmd_devices(),
        "info" => cmd_info(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "write" => cmd_write(&args[1..]),
        "status" => cmd_status(),
        "doctor" => cmd_doctor(),
        "-h" | "--help" | "help" => usage(),
        other => {
            eprintln!("sigmaos-etcher: unknown command '{other}'");
            usage();
        }
    };
    std::process::exit(code);
}

fn cmd_devices() -> i32 {
    let devs = etcher::devices();
    if devs.is_empty() {
        println!("no block devices found");
        return 0;
    }
    println!(
        "{:<12} {:>10} {:<6} {:<7} {:<8} MODEL",
        "DEVICE", "SIZE", "TRANSPORT", "RO", "MOUNTED"
    );
    for d in &devs {
        println!(
            "{:<12} {:>10} {:<6} {:<7} {:<8} {}",
            format!("/dev/{}", d.name),
            etcher::human_bytes(d.size_bytes),
            d.transport,
            if d.read_only { "yes" } else { "no" },
            if d.mounted_parts.is_empty() {
                "no".to_string()
            } else {
                format!("{} part(s)", d.mounted_parts.len())
            },
            d.model
        );
    }
    0
}

fn cmd_info(args: &[String]) -> i32 {
    let Some(img) = args.first() else { usage() };
    match etcher::inspect_image(img) {
        Ok(info) => {
            println!("path:      {}", info.path.display());
            println!(
                "size:      {} ({} bytes)",
                etcher::human_bytes(info.size_bytes),
                info.size_bytes
            );
            println!("kind:      {}", info.kind.label());
            0
        }
        Err(e) => {
            eprintln!("sigmaos-etcher: {e}");
            1
        }
    }
}

fn load_pair(args: &[String]) -> Option<(etcher::ImageInfo, etcher::Device)> {
    if args.len() < 2 {
        usage();
    }
    let image = match etcher::inspect_image(&args[0]) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("sigmaos-etcher: image error: {e}");
            std::process::exit(1);
        }
    };
    let dev = match etcher::find_device(&args[1]) {
        Some(d) => d,
        None => {
            eprintln!("sigmaos-etcher: no whole block device named '{}'", args[1]);
            std::process::exit(1);
        }
    };
    Some((image, dev))
}

fn cmd_check(args: &[String]) -> i32 {
    let Some((image, dev)) = load_pair(args) else {
        return 2;
    };
    let dev_path = format!("/dev/{}", dev.name);
    match etcher::check_write(&dev, &image, &dev_path) {
        etcher::Verdict::Ok => {
            println!("OK: {} -> {}", image.path.display(), dev_path);
            0
        }
        v => {
            println!("BLOCKED: {v:?}");
            if v == etcher::Verdict::DeviceMounted {
                for m in &dev.mounted_parts {
                    println!("  mounted: {m}");
                }
            }
            1
        }
    }
}

fn cmd_write(args: &[String]) -> i32 {
    let mut yes = false;
    let mut verify = false;
    let mut sync = false;
    let mut pos = Vec::new();
    for a in args {
        match a.as_str() {
            "--yes" => yes = true,
            "--verify" => verify = true,
            "--sync" => sync = true,
            _ => pos.push(a.clone()),
        }
    }
    let Some((image, dev)) = load_pair(&pos) else {
        return 2;
    };
    let dev_path = format!("/dev/{}", dev.name);
    match etcher::check_write(&dev, &image, &dev_path) {
        etcher::Verdict::Ok => {}
        v => {
            eprintln!("sigmaos-etcher: write blocked: {v:?}");
            for m in &dev.mounted_parts {
                eprintln!("  mounted: {m}");
            }
            return 1;
        }
    }
    if !yes {
        eprintln!(
            "sigmaos-etcher: refusing to write {} to {} without --yes\n\
             \x20 this DESTROYS all data on the device",
            image.path.display(),
            dev_path
        );
        return 1;
    }
    eprintln!(
        "writing {} ({}) -> {} ({})",
        image.path.display(),
        etcher::human_bytes(image.size_bytes),
        dev_path,
        etcher::human_bytes(dev.size_bytes)
    );
    let mut last_pct = -1i64;
    let result = etcher::write_image(
        &image,
        &dev_path,
        sync,
        Some(&mut |written, total| {
            let pct = (written.saturating_mul(100) / total.max(1)) as i64;
            if pct != last_pct {
                last_pct = pct;
                eprint!(
                    "\r  {:>3}%  {} / {}",
                    pct,
                    etcher::human_bytes(written),
                    etcher::human_bytes(total)
                );
                let _ = std::io::stderr().flush();
            }
        }),
    );
    eprintln!();
    match result {
        Ok(n) => {
            println!("wrote {} bytes", n);
            if verify {
                eprint!("verifying... ");
                let _ = std::io::stderr().flush();
                match etcher::verify_image(&image, &dev_path) {
                    Ok(true) => println!("OK"),
                    Ok(false) => {
                        eprintln!(
                            "\nsigmaos-etcher: VERIFY FAILED — device contents differ from image"
                        );
                        return 1;
                    }
                    Err(e) => {
                        eprintln!("\nsigmaos-etcher: verify error: {e}");
                        return 1;
                    }
                }
            }
            0
        }
        Err(e) => {
            eprintln!("sigmaos-etcher: write failed: {e}");
            1
        }
    }
}

fn cmd_status() -> i32 {
    let sysfs = std::env::var("SIGMAOS_SYSFS").unwrap_or_else(|_| "/sys".into());
    let proc = std::env::var("SIGMAOS_PROC").unwrap_or_else(|_| "/proc".into());
    println!(
        "sysfs:  {} {}",
        sysfs,
        if std::path::Path::new(&sysfs).join("class/block").exists() {
            "(ok)"
        } else {
            "(missing)"
        }
    );
    println!(
        "proc:   {} {}",
        proc,
        if std::path::Path::new(&proc).join("mounts").exists() {
            "(ok)"
        } else {
            "(missing)"
        }
    );
    let devs = etcher::devices();
    println!("devices: {} whole disk(s)", devs.len());
    0
}

fn cmd_doctor() -> i32 {
    let mut ok = true;
    let sysfs_ok =
        std::path::Path::new(&std::env::var("SIGMAOS_SYSFS").unwrap_or_else(|_| "/sys".into()))
            .join("class/block")
            .exists();
    println!(
        "[{}] sysfs class/block",
        if sysfs_ok {
            "ok"
        } else {
            ok = false;
            "FAIL"
        }
    );
    let proc_ok =
        std::path::Path::new(&std::env::var("SIGMAOS_PROC").unwrap_or_else(|_| "/proc".into()))
            .join("mounts")
            .exists();
    println!(
        "[{}] /proc/mounts",
        if proc_ok {
            "ok"
        } else {
            ok = false;
            "FAIL"
        }
    );
    let devs = etcher::devices();
    println!("[ok] {} whole block device(s) enumerated", devs.len());
    let writable = devs.iter().filter(|d| !d.read_only).count();
    println!("[ok] {writable} writable-capable device(s)");
    if ok {
        0
    } else {
        1
    }
}
