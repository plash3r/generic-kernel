//! Initial x86-64 process stack for Linux ELF images.
use kernel_core::{elf::ElfImage, vfs::Owner};

#[derive(Clone, Copy)]
pub struct Startup<'a> {
    pub path: &'a str,
    // argv omits the final NUL. env includes it to distinguish empty envp.
    pub argv: &'a [u8],
    pub env: &'a [u8],
    pub owner: Owner,
}

pub fn stack(
    image: &ElfImage<'_>,
    bytes: &[u8],
    startup: Startup,
    image_base: u64,
    interpreter_base: u64,
    top: u64,
    page: &mut [u8; 4096],
) -> Result<u64, &'static str> {
    // ElfImage has validated the ELF64 header size, stride and table bounds.
    let offset = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    let end = offset + 56 * count;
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
    let Startup {
        path,
        argv,
        env,
        owner,
    } = startup;
    let base = top - 4096;
    let exec = 4096usize
        .checked_sub(path.len() + 1)
        .ok_or("stack overflow")?;
    page[exec..4095].copy_from_slice(path.as_bytes());
    let arg = exec.checked_sub(argv.len() + 1).ok_or("stack overflow")?;
    page[arg..exec - 1].copy_from_slice(argv);
    let env_offset = arg.checked_sub(env.len()).ok_or("stack overflow")?;
    page[env_offset..arg].copy_from_slice(env);
    let argc = argv.split(|&v| v == 0).count();
    let envc = env.iter().filter(|&&b| b == 0).count();
    let words = [
        3,
        phdr.checked_add(image_base)
            .ok_or("program header address overflow")?,
        4,
        56,
        5,
        count as u64,
        6,
        4096,
        7,
        interpreter_base,
        9,
        image
            .entry()
            .checked_add(image_base)
            .ok_or("entry overflow")?,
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
        base + exec as u64,
        0,
        0,
    ];
    let start = env_offset
        .checked_sub((3 + argc + envc + words.len()) * 8)
        .ok_or("stack overflow")?
        & !15;
    let mut address = base + arg as u64;
    let pointers = argv.split(|&v| v == 0).map(|value| {
        let ptr = address;
        address += value.len() as u64 + 1;
        ptr
    });
    let env_ptrs = env
        .iter()
        .enumerate()
        .filter_map(|(i, _)| (i == 0 || env[i - 1] == 0).then_some(base + (env_offset + i) as u64));
    let entries = core::iter::once(argc as u64)
        .chain(pointers)
        .chain([0])
        .chain(env_ptrs)
        .chain([0])
        .chain(words);
    for (slot, value) in page[start..].chunks_exact_mut(8).zip(entries) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    Ok(base + start as u64)
}
