use bootloader::DiskImageBuilder;
use std::{env, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let usage = "usage: generic-image {uefi|bios} KERNEL INITRAMFS OUTPUT";
    let mode = args.next().ok_or(usage)?;
    let kernel = PathBuf::from(args.next().ok_or(usage)?);
    let ramdisk = PathBuf::from(args.next().ok_or(usage)?);
    let output = PathBuf::from(args.next().ok_or(usage)?);
    if args.next().is_some() {
        return Err(usage.into());
    }
    if !kernel.is_file() || !ramdisk.is_file() {
        return Err("kernel ELF and initramfs must exist".into());
    }
    if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }

    let mut image = DiskImageBuilder::new(kernel);
    image.set_ramdisk(ramdisk);
    match mode.to_str() {
        Some("uefi") => image.create_uefi_image(&output)?,
        Some("bios") => image.create_bios_image(&output)?,
        _ => return Err(usage.into()),
    }

    println!("{}", output.display());
    Ok(())
}
