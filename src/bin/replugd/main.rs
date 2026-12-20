//! Arch early-boot USB root recovery.
mod profile;
mod watch;

use anyhow::{Result, bail, ensure};
use profile::Profile;
use std::{env, fs, io, path::Path};

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    match (args.next().as_deref(), args.next()) {
        (Some("check"), None) => {
            let profile = discover(false)?;
            println!(
                "Supported USB layout, {} volumes, reported write-through cache.",
                profile.volumes.len()
            );
            println!("Hardware durability and exclusive custody require separate verification.");
        }
        (Some(mode @ ("profile" | "trial-profile")), None) => {
            let profile = discover(mode == "trial-profile")?;
            println!("{}", serde_json::to_string_pretty(&profile)?);
        }
        (Some("rules"), None) => print_rules()?,
        (Some("status"), None) => println!("{}", fs::read_to_string("/run/usb-root/state")?.trim()),
        (Some("watch"), None) => start_watcher()?,
        (Some("monitor"), None) => watch::monitor()?,
        _ => bail!(
            "usage: replugd check | profile | trial-profile | rules | status | watch | monitor"
        ),
    }
    Ok(())
}

fn has_disk_swap() -> Result<bool> {
    Ok(fs::read_to_string("/proc/swaps")?
        .lines()
        .skip(1)
        .any(|line| !line.starts_with("/dev/zram")))
}

fn discover(for_trial: bool) -> Result<Profile> {
    let (profile, disk) = Profile::discover()?;
    if has_disk_swap()? {
        // The trial entry disables disk swap on a future boot only.
        ensure!(
            for_trial,
            "disk-backed swap is active. Use zram only on a protected boot"
        );
        eprintln!("Building for a future boot only. Verify swap again after reboot.");
    }
    ensure!(
        fs::read_to_string(disk.join("queue/write_cache"))?.trim() == "write through",
        "volatile write cache, automatic recovery refused"
    );
    Ok(profile)
}

fn print_rules() -> Result<()> {
    let profile: Profile = serde_json::from_reader(io::stdin())?;
    profile.validate()?;
    println!(
        r#"SUBSYSTEM=="block", KERNEL=="sd*", IMPORT{{cmdline}}="usbroot", ENV{{usbroot}}=="1", ATTRS{{serial}}=="{}", ENV{{SYSTEMD_READY}}="0", ENV{{UDISKS_IGNORE}}="1", OPTIONS+="link_priority=-100""#,
        profile.serial
    );
    println!(
        r#"SUBSYSTEM=="block", KERNEL=="dm-*", ENV{{DM_NAME}}=="usbroot-link|usbroot-disk", ENV{{UDISKS_IGNORE}}="1", OPTIONS+="link_priority=-100""#
    );
    Ok(())
}

fn validate_boot(cmdline: &str) -> Result<bool> {
    let has = |flag: &str| cmdline.split_whitespace().any(|arg| arg == flag);
    for flag in [
        "root=/dev/mapper/usbroot-root",
        "usbroot=1",
        "systemd.gpt_auto=no",
        "noresume",
    ] {
        ensure!(has(flag), "missing {flag}");
    }
    let trial = has("usbroot.trial=1");
    if trial {
        for flag in ["fstab=no", "systemd.swap=no"] {
            ensure!(has(flag), "missing {flag}");
        }
    }
    Ok(trial)
}

fn start_watcher() -> Result<()> {
    ensure!(
        rustix::process::geteuid().is_root() && Path::new("/etc/initrd-release").exists(),
        "watch requires the boot initramfs"
    );
    let trial = validate_boot(&fs::read_to_string("/proc/cmdline")?)?;
    let profile: Profile = serde_json::from_slice(&fs::read("/etc/usb-root.json")?)?;
    profile.validate()?;
    if trial {
        ensure!(!has_disk_swap()?, "unexpected swap in initrd");
        // Preserve the unit and rules across switch_root for this boot only.
        fs::create_dir_all("/run/systemd/system")?;
        fs::create_dir_all("/run/udev/rules.d")?;
        fs::copy(
            "/usr/lib/systemd/system/usb-root.service",
            "/run/systemd/system/usb-root.service",
        )?;
        fs::copy(
            "/etc/udev/rules.d/99-usb-root.rules",
            "/run/udev/rules.d/99-usb-root.rules",
        )?;
    }
    watch::run(profile)
}

#[cfg(test)]
mod tests {
    use super::validate_boot;

    #[test]
    fn trial_requires_all_boot_guards() {
        let normal = "root=/dev/mapper/usbroot-root usbroot=1 systemd.gpt_auto=no noresume";
        assert!(!validate_boot(normal).unwrap());
        let trial = format!("{normal} usbroot.trial=1 fstab=no systemd.swap=no");
        assert!(validate_boot(&trial).unwrap());
        for flag in normal
            .split_whitespace()
            .chain(["fstab=no", "systemd.swap=no"])
        {
            assert!(validate_boot(&trial.replace(flag, "")).is_err(), "{flag}");
        }
    }
}
