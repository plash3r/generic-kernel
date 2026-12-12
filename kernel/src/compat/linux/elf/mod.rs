//! Initial x86-64 process stack for static ET_EXEC images.
use kernel_core::{elf::ElfImage, vfs::Owner};

pub fn stack(
    image: &ElfImage<'_>,
    bytes: &[u8],
    name: &str,
    owner: Owner,
    top: u64,
    page: &mut [u8; 4096],
) -> Result<u64, &'static str> {
    // ElfImage has validated the ELF64 header size, stride and table bounds.
    let offset = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    let end = offset + 56 * count;
    for header in bytes[offset..end].chunks_exact(56) {
        if matches!(u32::from_le_bytes(header[..4].try_into().unwrap()), 2 | 3) {
            return Err("dynamic Linux ELF unsupported");
        }
    }
    let phdr = image
        .segments()
        .iter()
        .find_map(|s| {
            let start = (s.file_data.as_ptr() as usize).checked_sub(bytes.as_ptr() as usize)?;
            if !s.readable || start > offset || start + s.file_data.len() < end {
                return None;
            }
            s.virtual_address.checked_add((offset - start) as u64)
        })
        .ok_or("Linux program headers must be mapped")?;
    let arg = page
        .len()
        .checked_sub(name.len() + 1)
        .ok_or("argument too long")?;
    page[arg..4095].copy_from_slice(name.as_bytes());
    let base = top - 4096;
    let argv0 = base + arg as u64;
    let argc = name.split('\0').count();
    let env = b"PATH=/bin";
    let env_offset = arg.checked_sub(env.len() + 1).ok_or("stack overflow")?;
    page[env_offset..arg - 1].copy_from_slice(env);
    let words = [
        0, // argv terminator
        base + env_offset as u64,
        0, // envp terminator
        3,
        phdr,
        4,
        56,
        5,
        count as u64,
        6,
        4096,
        7,
        0,
        9,
        image.entry(),
        11,
        owner.uid as u64,
        12,
        owner.uid as u64,
        13,
        owner.gid as u64,
        14,
        owner.gid as u64,
        23,
        0,
        31,
        argv0,
        0,
        0,
    ];
    let start = env_offset
        .checked_sub((1 + argc + words.len()) * 8)
        .ok_or("stack overflow")?
        & !15;
    let mut address = argv0;
    let pointers = name.split('\0').map(|value| {
        let ptr = address;
        address += value.len() as u64 + 1;
        ptr
    });
    let entries = core::iter::once(argc as u64).chain(pointers).chain(words);
    for (slot, value) in page[start..].chunks_exact_mut(8).zip(entries) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    Ok(base + start as u64)
}
