pub mod heap;

pub use crate::arch::memory::AddressSpace;

use alloc::vec::Vec;
use bootloader_api::{info::MemoryRegionKind, BootInfo};
use core::sync::atomic::{AtomicU64, Ordering};
use kernel_core::{PhysicalMemory, Region, PAGE_SIZE};
use spin::Mutex;
use x86_64::VirtAddr;

const MAX_BOOT_REGIONS: usize = 256;
const PMM_REGION_CAPACITY: usize = 512;

pub const HEAP_START: u64 = 0x0000_4444_0000_0000;
pub const HEAP_SIZE: u64 = 2 * 1024 * 1024;
const MMIO_START: u64 = 0x0000_5555_0000_0000;
static NEXT_MMIO: AtomicU64 = AtomicU64::new(MMIO_START);

static PHYSICAL_MEMORY: Mutex<Option<PhysicalMemory<PMM_REGION_CAPACITY>>> = Mutex::new(None);
static PHYSICAL_MEMORY_OFFSET: Mutex<Option<u64>> = Mutex::new(None);

#[derive(Debug)]
pub struct DmaRegion {
    pub physical: u64,
    pub virtual_address: u64,
    pages: u64,
}

impl DmaRegion {
    pub fn keep_reserved(&mut self) {
        self.pages = 0;
    }
}

impl Drop for DmaRegion {
    fn drop(&mut self) {
        if self.pages == 0 {
            return;
        }
        let mut physical = PHYSICAL_MEMORY.lock();
        physical
            .as_mut()
            .expect("physical memory is initialized")
            .free_pages(self.physical, self.pages)
            .expect("driver owns its DMA pages");
    }
}

pub fn allocate_dma(pages: u64) -> Option<DmaRegion> {
    let bytes = usize::try_from(pages.checked_mul(PAGE_SIZE)?).ok()?;
    if bytes == 0 || bytes > isize::MAX as usize {
        return None;
    }
    let offset = (*PHYSICAL_MEMORY_OFFSET.lock())?;
    let mut physical = PHYSICAL_MEMORY.lock();
    let pmm = physical.as_mut()?;
    let start = pmm.allocate_pages(pages, 1).ok().flatten()?;
    let Some(virtual_address) = offset.checked_add(start) else {
        pmm.free_pages(start, pages)
            .expect("DMA allocation rollback");
        return None;
    };
    let ptr = VirtAddr::new(virtual_address).as_mut_ptr::<u8>();
    // SAFETY: the allocated pages are uniquely owned and covered by the direct map.
    unsafe { core::ptr::write_bytes(ptr, 0, bytes) };
    Some(DmaRegion {
        physical: start,
        virtual_address,
        pages,
    })
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryStats {
    pub physical_total: u64,
    pub physical_free: u64,
    pub managed_regions: usize,
    pub heap_total: usize,
    pub heap_free: usize,
}

pub fn init(info: &BootInfo) {
    let physical_memory_offset = info
        .physical_memory_offset
        .into_option()
        .expect("physical mapping required");

    let mut regions = [Region::default(); MAX_BOOT_REGIONS];
    let mut count = 0usize;
    for region in info.memory_regions.iter() {
        if region.kind != MemoryRegionKind::Usable {
            continue;
        }
        assert!(
            count < regions.len(),
            "too many usable physical-memory regions"
        );
        regions[count] = Region {
            start: region.start,
            end: region.end,
        };
        count += 1;
    }
    regions[..count].sort_unstable_by_key(|region| region.start);

    let mut pmm = PhysicalMemory::<PMM_REGION_CAPACITY>::new(&regions[..count])
        .expect("invalid physical-memory map");
    let initial_total = pmm.total_bytes();

    #[cfg(feature = "smoke")]
    verify_physical_memory(physical_memory_offset, &mut pmm);

    // Clone and activate a fully owned table tree before adding mappings.
    // The bootloader's page-table frames remain reserved, never freed to PMM.
    crate::arch::memory::take_ownership(physical_memory_offset, &mut pmm);

    let before_heap = pmm.free_bytes();
    let mapping =
        crate::arch::memory::map_heap(physical_memory_offset, &mut pmm, HEAP_START, HEAP_SIZE);
    let consumed = before_heap - pmm.free_bytes();
    assert_eq!(
        consumed / PAGE_SIZE,
        mapping.page_table_and_heap_frames,
        "PMM accounting disagrees with heap mapper"
    );

    heap::KERNEL_ALLOCATOR.init(HEAP_START as usize, HEAP_SIZE as usize);
    #[cfg(feature = "smoke")]
    heap::KERNEL_ALLOCATOR.verify();

    crate::log!(
        "[ok] PMM {} MiB managed in {} regions, {} MiB free\n",
        initial_total / (1024 * 1024),
        pmm.managed_region_count(),
        pmm.free_bytes() / (1024 * 1024)
    );
    crate::log!(
        "[ok] kernel heap {} KiB @ {:#x}, {} pages, RW+NX, guard pages\n",
        HEAP_SIZE / 1024,
        HEAP_START,
        mapping.mapped_pages
    );

    {
        let mut offset = PHYSICAL_MEMORY_OFFSET.lock();
        assert!(offset.is_none(), "physical memory offset initialized twice");
        *offset = Some(physical_memory_offset);
    }

    let mut global = PHYSICAL_MEMORY.lock();
    assert!(global.is_none(), "physical memory initialized twice");
    *global = Some(pmm);
}

pub fn physical_memory_offset() -> Option<u64> {
    *PHYSICAL_MEMORY_OFFSET.lock()
}

pub fn map_mmio(physical: u64, bytes: u64) -> Option<u64> {
    if bytes == 0 {
        return None;
    }

    let physical_page = physical & !(PAGE_SIZE - 1);
    let page_offset = physical - physical_page;
    let span = page_offset.checked_add(bytes)?;
    let pages = span.checked_add(PAGE_SIZE - 1)? / PAGE_SIZE;
    let bytes_rounded = pages.checked_mul(PAGE_SIZE)?;
    let virtual_start = NEXT_MMIO.fetch_add(bytes_rounded, Ordering::SeqCst);
    let offset = (*PHYSICAL_MEMORY_OFFSET.lock())?;

    let mut physical_memory = PHYSICAL_MEMORY.lock();
    let pmm = physical_memory.as_mut()?;
    crate::arch::memory::map_mmio(offset, pmm, virtual_start, physical_page, pages).ok()?;

    virtual_start.checked_add(page_offset)
}

pub fn runtime_diagnostics() -> Option<crate::arch::memory::RuntimeMemoryDiagnostics> {
    let offset = (*PHYSICAL_MEMORY_OFFSET.lock())?;
    Some(crate::arch::memory::runtime_diagnostics(
        offset, HEAP_START, HEAP_SIZE,
    ))
}

use kernel_core::vm::{Access, Map, Protection, VmError};

struct MappedPage {
    address: u64,
    frame: u64,
}

pub struct UserAddressSpace {
    root: kernel_core::page_tables::OwnedRoot,
    pages: alloc::vec::Vec<MappedPage>,
    vm: Map,
}

impl UserAddressSpace {
    pub fn new(kernel_space: AddressSpace) -> Result<Self, &'static str> {
        let offset =
            (*PHYSICAL_MEMORY_OFFSET.lock()).ok_or("physical memory is not initialized")?;
        let mut physical = PHYSICAL_MEMORY.lock();
        let pmm = physical
            .as_mut()
            .ok_or("physical memory manager is not initialized")?;
        let root = crate::arch::memory::create_user_address_space(offset, pmm, kernel_space)?;
        Ok(Self {
            root,
            pages: alloc::vec::Vec::new(),
            vm: Map::new(),
        })
    }

    pub fn handle(&self) -> AddressSpace {
        AddressSpace {
            root: self.root.physical,
        }
    }

    pub fn map_page(
        &mut self,
        address: u64,
        writable: bool,
        executable: bool,
        initial: &[u8],
    ) -> Result<(), &'static str> {
        if self.pages.len() >= 16384 {
            return Err("process physical page limit reached");
        }
        self.pages
            .try_reserve(1)
            .map_err(|_| "user frame tracking allocation failed")?;
        let offset =
            (*PHYSICAL_MEMORY_OFFSET.lock()).ok_or("physical memory is not initialized")?;
        let mut physical = PHYSICAL_MEMORY.lock();
        let pmm = physical
            .as_mut()
            .ok_or("physical memory manager is not initialized")?;
        let frame = crate::arch::memory::map_user_page(
            offset,
            pmm,
            self.handle(),
            address,
            writable,
            executable,
            initial,
        )?;
        self.pages.push(MappedPage { address, frame });
        Ok(())
    }
    pub fn mmap(&mut self, hint: u64, length: u64, bits: u64) -> Result<u64, VmError> {
        self.vm.map(hint, length, Protection::from_bits(bits)?)
    }

    pub fn munmap(&mut self, address: u64, length: u64) -> Result<u64, VmError> {
        let released = self.vm.unmap(address, length)?;
        self.release_pages(released);
        Ok(0)
    }

    pub fn mprotect(&mut self, address: u64, length: u64, bits: u64) -> Result<u64, VmError> {
        let protection = Protection::from_bits(bits)?;
        let range = self.vm.protect(address, length, protection)?;
        let offset = (*PHYSICAL_MEMORY_OFFSET.lock()).expect("physical memory is initialized");
        for page in self
            .pages
            .iter()
            .filter(|page| range.contains(&page.address))
        {
            crate::arch::memory::protect_process_page(
                offset,
                self.handle(),
                page.address,
                protection,
            );
        }
        Ok(0)
    }

    pub fn brk(&mut self, address: u64) -> Result<u64, VmError> {
        let (address, released) = self.vm.set_break(address)?;
        self.release_pages(released);
        Ok(address)
    }

    pub fn resolve_demand_page(&mut self, address: u64, access: Access) -> Result<(), VmError> {
        let protection = self.vm.protection(address).ok_or(VmError::Unmapped)?;
        if !protection.allows(access) {
            return Err(VmError::Invalid);
        }
        let base = address & !(PAGE_SIZE - 1);
        if self.pages.iter().any(|page| page.address == base) {
            return Err(VmError::Invalid);
        }
        self.map_page(
            base,
            protection.allows(Access::Write),
            protection.allows(Access::Execute),
            &[],
        )
        .map_err(|_| VmError::NoSpace)
    }

    fn release_pages(&mut self, released: core::ops::Range<u64>) {
        if released.is_empty() {
            return;
        }
        let offset = (*PHYSICAL_MEMORY_OFFSET.lock()).expect("physical memory is initialized");
        let mut physical = PHYSICAL_MEMORY.lock();
        let pmm = physical.as_mut().expect("physical memory is initialized");
        let root = self.handle();
        self.pages.retain(|page| {
            if !released.contains(&page.address) {
                return true;
            }
            let frame = crate::arch::memory::unmap_process_page(offset, root, page.address);
            assert_eq!(frame, page.frame, "mapping must refer to the tracked frame");
            pmm.free_pages(frame, 1)
                .expect("process owns the unmapped frame");
            false
        });
    }
}

impl Drop for UserAddressSpace {
    fn drop(&mut self) {
        let offset = (*PHYSICAL_MEMORY_OFFSET.lock()).expect("physical memory is initialized");
        let mut physical = PHYSICAL_MEMORY.lock();
        let pmm = physical.as_mut().expect("physical memory is initialized");
        crate::arch::memory::destroy_user_address_space(offset, pmm, self.root);
        for page in &self.pages {
            pmm.free_pages(page.frame, 1)
                .expect("process owned every user frame");
        }
    }
}

pub fn activate_address_space(address_space: AddressSpace) -> Result<(), &'static str> {
    crate::arch::memory::activate_address_space(address_space)
}

pub fn active_address_space() -> AddressSpace {
    AddressSpace {
        root: crate::arch::memory::active_root(),
    }
}

pub fn validate_user_range(
    address: u64,
    length: usize,
    writable: bool,
) -> Result<(), &'static str> {
    if length == 0 {
        return Ok(());
    }

    let offset = (*PHYSICAL_MEMORY_OFFSET.lock()).ok_or("physical memory is not initialized")?;
    if crate::arch::memory::user_range_accessible(offset, address, length, writable) {
        return Ok(());
    }

    let access = if writable {
        Access::Write
    } else {
        Access::Read
    };
    let Some(last) = address
        .checked_add(length as u64 - 1)
        .filter(|&end| end < (1 << 39))
    else {
        return Err("invalid userspace buffer");
    };
    for page in (address & !(PAGE_SIZE - 1)..=last).step_by(PAGE_SIZE as usize) {
        if !crate::arch::memory::user_range_accessible(offset, page, 1, writable)
            && !crate::process::resolve_demand_page(page, access)
        {
            break;
        }
    }

    if !crate::arch::memory::user_range_accessible(offset, address, length, writable) {
        return Err(if writable {
            "invalid userspace write buffer"
        } else {
            "invalid userspace read buffer"
        });
    }
    Ok(())
}

pub fn copy_to_user(address: u64, data: &[u8], maximum: usize) -> Result<(), &'static str> {
    if data.len() > maximum {
        return Err("userspace buffer exceeds syscall limit");
    }
    validate_user_range(address, data.len(), true)?;
    if data.is_empty() {
        return Ok(());
    }

    // SAFETY: the complete destination range was verified present,
    // USER_ACCESSIBLE and writable in the active process page tables.
    unsafe {
        core::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, data.len());
    }
    Ok(())
}

pub fn copy_from_user(
    address: u64,
    length: usize,
    maximum: usize,
) -> Result<Vec<u8>, &'static str> {
    if length > maximum {
        return Err("userspace buffer exceeds syscall limit");
    }
    if length == 0 {
        return Ok(Vec::new());
    }

    validate_user_range(address, length, false)?;

    let mut data = Vec::with_capacity(length);
    // SAFETY: every page in the range was verified PRESENT + USER_ACCESSIBLE
    // in the currently active process CR3. Syscall entry masks interrupts and
    // Generic is single-CPU, so the mapping cannot change during this copy.
    unsafe {
        let source = core::slice::from_raw_parts(address as *const u8, length);
        data.extend_from_slice(source);
    }
    Ok(data)
}

pub fn stats() -> MemoryStats {
    let physical = PHYSICAL_MEMORY.lock();
    let Some(pmm) = physical.as_ref() else {
        return MemoryStats::default();
    };

    MemoryStats {
        physical_total: pmm.total_bytes(),
        physical_free: pmm.free_bytes(),
        managed_regions: pmm.managed_region_count(),
        heap_total: heap::KERNEL_ALLOCATOR.total_bytes(),
        heap_free: heap::KERNEL_ALLOCATOR.free_bytes(),
    }
}

#[cfg(feature = "smoke")]
fn verify_physical_memory(
    physical_memory_offset: u64,
    pmm: &mut PhysicalMemory<PMM_REGION_CAPACITY>,
) {
    let first = pmm
        .allocate_frame()
        .expect("PMM allocation error")
        .expect("no usable RAM");
    let second = pmm
        .allocate_frame()
        .expect("PMM allocation error")
        .expect("insufficient usable RAM");
    assert_ne!(first, second);

    for physical in [first, second] {
        let virtual_address = physical_memory_offset
            .checked_add(physical)
            .expect("physical direct-map address overflow");
        let ptr = VirtAddr::new(virtual_address).as_mut_ptr::<u8>();

        // SAFETY: the bootloader direct-maps physical memory and the PMM has
        // removed this unique frame from the free set for the duration of test.
        unsafe {
            core::ptr::write_bytes(ptr, 0, PAGE_SIZE as usize);
            core::ptr::write_volatile(ptr, 0xa5);
            assert_eq!(core::ptr::read_volatile(ptr), 0xa5);
            core::ptr::write_volatile(ptr, 0);
        }
    }

    pmm.free_pages(second, 1)
        .expect("failed to return PMM smoke frame");
    pmm.free_pages(first, 1)
        .expect("failed to return PMM smoke frame");

    crate::log!(
        "[ok] physical frames {:#x}, {:#x}, allocate/free/coalesce\n",
        first,
        second
    );
}
