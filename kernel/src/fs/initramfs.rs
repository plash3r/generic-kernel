pub fn boot_archive(info: &bootloader_api::BootInfo) -> Option<&'static [u8]> {
    let address = info.ramdisk_addr.into_option()?;
    let len = usize::try_from(info.ramdisk_len).ok()?;
    if address == 0 || len == 0 || len > isize::MAX as usize {
        return None;
    }
    address.checked_add(len as u64)?;
    // SAFETY: the bootloader gives the virtual address of its ramdisk mapping.
    // The PMM excludes bootloader-owned frames and the kernel never mutates them.
    Some(unsafe { core::slice::from_raw_parts(address as *const u8, len) })
}
