//! Native process virtual address ranges, independent of page table mechanics.

use crate::PAGE_SIZE;
use alloc::vec::Vec;
use core::ops::Range;

pub const HEAP_BASE: u64 = 0x0800_0000;
pub const MAP_BASE: u64 = 0x1000_0000;
pub const MAP_END: u64 = 0x7000_0000;
const MAX_REGIONS: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Protection(u8);

impl Protection {
    const READ: u8 = 1;
    const WRITE: u8 = 2;
    const EXECUTE: u8 = 4;
    pub const READ_WRITE: Self = Self(Self::READ | Self::WRITE);

    pub fn from_bits(bits: u64) -> Result<Self, VmError> {
        // With baseline x86 paging a writable or executable user page is readable.
        if bits > 7 || bits & 6 == 6 || (bits != 0 && bits & 1 == 0) {
            return Err(VmError::Invalid);
        }
        Ok(Self(bits as u8))
    }

    pub fn without_write(self) -> Self {
        Self(self.0 & !Self::WRITE)
    }

    pub fn allows(self, access: Access) -> bool {
        let bit = match access {
            Access::Read => Self::READ,
            Access::Write => Self::WRITE,
            Access::Execute => Self::EXECUTE,
        };
        self.0 & bit != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Read,
    Write,
    Execute,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VmError {
    Invalid,
    NoSpace,
    Unmapped,
}

#[derive(Clone, Debug)]
struct Region<B> {
    pages: Range<u64>,
    protection: Protection,
    backing: Option<B>,
}

pub struct Map<B = ()> {
    regions: Vec<Region<B>>,
    program_break: u64,
}

impl<B: Clone + PartialEq> Map<B> {
    pub const fn new() -> Self {
        Self {
            regions: Vec::new(),
            program_break: HEAP_BASE,
        }
    }

    pub fn try_clone(&self) -> Result<Self, VmError> {
        let mut regions = Vec::new();
        regions
            .try_reserve_exact(self.regions.len())
            .map_err(|_| VmError::NoSpace)?;
        regions.extend(self.regions.iter().cloned());
        Ok(Self {
            regions,
            program_break: self.program_break,
        })
    }

    pub fn protection(&self, address: u64) -> Option<Protection> {
        if (HEAP_BASE..page_end(self.program_break).unwrap()).contains(&address) {
            return Some(Protection::READ_WRITE);
        }
        self.regions
            .iter()
            .find(|region| region.pages.contains(&address))
            .map(|region| region.protection)
    }

    pub fn map(&mut self, hint: u64, length: u64, protection: Protection) -> Result<u64, VmError> {
        self.map_backed(hint, length, protection, |_| None)
    }

    pub fn backing_at(&self, address: u64) -> Option<&B> {
        self.regions
            .iter()
            .find(|region| region.pages.contains(&address))
            .and_then(|region| region.backing.as_ref())
    }

    pub fn intersects_backing(
        &self,
        start: u64,
        length: u64,
        predicate: impl Fn(&B) -> bool,
    ) -> Result<bool, VmError> {
        let range = mapping_range(start, length)?;
        Ok(self.regions.iter().any(|region| {
            overlaps(&region.pages, &range) && region.backing.as_ref().is_some_and(&predicate)
        }))
    }

    pub fn any_backing(&self, predicate: impl Fn(&B) -> bool) -> bool {
        self.regions
            .iter()
            .any(|region| region.backing.as_ref().is_some_and(&predicate))
    }

    pub fn map_backed(
        &mut self,
        hint: u64,
        length: u64,
        protection: Protection,
        backing: impl FnOnce(u64) -> Option<B>,
    ) -> Result<u64, VmError> {
        if length == 0 {
            return Err(VmError::Invalid);
        }
        let length = page_end(length).ok_or(VmError::Invalid)?;
        let mut start = hint & !(PAGE_SIZE - 1);
        if start < MAP_BASE
            || start.checked_add(length).is_none_or(|end| end > MAP_END)
            || self
                .regions
                .iter()
                .any(|region| overlaps(&region.pages, &(start..start + length)))
        {
            start = MAP_BASE;
            for region in &self.regions {
                if length <= region.pages.start - start {
                    break;
                }
                start = region.pages.end;
            }
        }
        let end = start
            .checked_add(length)
            .filter(|&end| end <= MAP_END)
            .ok_or(VmError::NoSpace)?;
        if self.regions.len() == MAX_REGIONS {
            return Err(VmError::NoSpace);
        }
        self.regions.try_reserve(1).map_err(|_| VmError::NoSpace)?;
        let index = self
            .regions
            .partition_point(|region| region.pages.start < start);
        self.regions.insert(
            index,
            Region {
                pages: start..end,
                protection,
                backing: backing(start),
            },
        );
        Ok(start)
    }

    /// Prepare the replacement off to the side. Allocation failure must leave
    /// both the old map and the caller's resident page table entries intact.
    pub fn replace(
        &mut self,
        start: u64,
        length: u64,
        protection: Protection,
        backing: Option<B>,
    ) -> Result<Range<u64>, VmError> {
        let range = mapping_range(start, length)?;
        let mut next = self.try_clone()?;
        next.unmap(start, length)?;
        let placed = next.map_backed(start, length, protection, |_| backing)?;
        if placed != start {
            return Err(VmError::NoSpace);
        }
        *self = next;
        Ok(range)
    }

    pub fn unmap(&mut self, start: u64, length: u64) -> Result<Range<u64>, VmError> {
        let range = mapping_range(start, length)?;
        self.change(range.clone(), None)?;
        Ok(range)
    }

    pub fn protect(
        &mut self,
        start: u64,
        length: u64,
        protection: Protection,
    ) -> Result<Range<u64>, VmError> {
        let range = mapping_range(start, length)?;
        self.change(range.clone(), Some(protection))?;
        Ok(range)
    }

    fn change(
        &mut self,
        change: Range<u64>,
        protection: Option<Protection>,
    ) -> Result<(), VmError> {
        if protection.is_some() {
            let mut covered = change.start;
            for region in self
                .regions
                .iter()
                .filter(|region| overlaps(&region.pages, &change))
            {
                if covered < region.pages.start {
                    return Err(VmError::Unmapped);
                }
                covered = region.pages.end;
            }
            if covered < change.end {
                return Err(VmError::Unmapped);
            }
        }

        let mut updated = Vec::new();
        updated
            .try_reserve_exact(self.regions.len() + 2)
            .map_err(|_| VmError::NoSpace)?;
        for region in &self.regions {
            if !overlaps(&region.pages, &change) {
                merge(
                    &mut updated,
                    region.pages.clone(),
                    region.protection,
                    &region.backing,
                );
                continue;
            }
            merge(
                &mut updated,
                region.pages.start..change.start.min(region.pages.end),
                region.protection,
                &region.backing,
            );
            if let Some(protection) = protection {
                merge(
                    &mut updated,
                    region.pages.start.max(change.start)..region.pages.end.min(change.end),
                    protection,
                    &region.backing,
                );
            }
            merge(
                &mut updated,
                change.end.max(region.pages.start)..region.pages.end,
                region.protection,
                &region.backing,
            );
        }
        if updated.len() > MAX_REGIONS {
            return Err(VmError::NoSpace);
        }
        self.regions = updated;
        Ok(())
    }

    pub fn set_break(&mut self, address: u64) -> Result<(u64, Range<u64>), VmError> {
        if address == 0 {
            return Ok((self.program_break, 0..0));
        }
        if !(HEAP_BASE..=MAP_BASE).contains(&address) {
            return Err(VmError::Invalid);
        }
        let released = page_end(address).unwrap()..page_end(self.program_break).unwrap();
        self.program_break = address;
        Ok((address, released))
    }
}

fn merge<B: Clone + PartialEq>(
    output: &mut Vec<Region<B>>,
    pages: Range<u64>,
    protection: Protection,
    backing: &Option<B>,
) {
    if pages.is_empty() {
        return;
    }
    if let Some(last) = output.last_mut() {
        if last.protection == protection
            && last.pages.end == pages.start
            && &last.backing == backing
        {
            last.pages.end = pages.end;
            return;
        }
    }
    output.push(Region {
        pages,
        protection,
        backing: backing.clone(),
    });
}

fn mapping_range(start: u64, length: u64) -> Result<Range<u64>, VmError> {
    if start % PAGE_SIZE != 0 || length == 0 || start < MAP_BASE {
        return Err(VmError::Invalid);
    }
    let end = start
        .checked_add(length)
        .and_then(page_end)
        .filter(|&end| end <= MAP_END)
        .ok_or(VmError::Invalid)?;
    Ok(start..end)
}

fn page_end(value: u64) -> Option<u64> {
    value
        .checked_add(PAGE_SIZE - 1)
        .map(|aligned| aligned & !(PAGE_SIZE - 1))
}

fn overlaps(left: &Range<u64>, right: &Range<u64>) -> bool {
    left.start < right.end && right.start < left.end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_mapping_splits_backing_and_rejects_invalid_ranges_atomically() {
        let mut map = Map::new();
        let rw = Protection::READ_WRITE;
        let rx = Protection::from_bits(5).unwrap();
        let base = map.map_backed(0, 3 * PAGE_SIZE, rw, |_| Some(1)).unwrap();
        let mid = base + PAGE_SIZE;
        assert_eq!(map.replace(mid, 1, rx, Some(2)), Ok(mid..mid + PAGE_SIZE));
        assert_eq!(map.replace(mid + 1, 1, rw, None), Err(VmError::Invalid));
        assert_eq!(map.replace(mid, u64::MAX, rw, None), Err(VmError::Invalid));
        assert_eq!(map.backing_at(base), Some(&1));
        assert_eq!(map.backing_at(mid), Some(&2));
        assert_eq!(map.protection(mid), Some(rx));
        assert_eq!(map.backing_at(mid + PAGE_SIZE), Some(&1));
        map.replace(mid, PAGE_SIZE, rw, None).unwrap();
        assert_eq!(map.backing_at(mid), None);
        assert_eq!(map.protection(mid), Some(rw));
    }

    #[test]
    fn splits_protection_and_reuses_unmapped_holes() {
        let mut map: Map = Map::new();
        let base = map.map(0, 3 * PAGE_SIZE, Protection::READ_WRITE).unwrap();
        let read = Protection::from_bits(1).unwrap();
        map.protect(base + PAGE_SIZE, 1, read).unwrap();
        assert_eq!(map.protection(base), Some(Protection::READ_WRITE));
        assert_eq!(map.protection(base + PAGE_SIZE), Some(read));
        assert_eq!(
            map.protection(base + 2 * PAGE_SIZE),
            Some(Protection::READ_WRITE)
        );

        map.unmap(base + PAGE_SIZE, PAGE_SIZE).unwrap();
        assert_eq!(map.protection(base + PAGE_SIZE), None);
        assert_eq!(
            map.protect(base, 3 * PAGE_SIZE, read),
            Err(VmError::Unmapped)
        );
        assert_eq!(map.protection(base), Some(Protection::READ_WRITE));
        assert_eq!(map.map(0, PAGE_SIZE, read).unwrap(), base + PAGE_SIZE);
    }

    #[test]
    fn forked_metadata_keeps_independent_ranges_and_break() {
        let mut parent: Map = Map::new();
        let base = parent.map(0, PAGE_SIZE, Protection::READ_WRITE).unwrap();
        parent.set_break(HEAP_BASE + PAGE_SIZE).unwrap();

        let mut child = parent.try_clone().unwrap();
        child.unmap(base, PAGE_SIZE).unwrap();
        child.set_break(HEAP_BASE).unwrap();

        assert_eq!(parent.protection(base), Some(Protection::READ_WRITE));
        assert_eq!(parent.set_break(0).unwrap().0, HEAP_BASE + PAGE_SIZE);
        assert_eq!(child.protection(base), None);
        assert_eq!(child.set_break(0).unwrap().0, HEAP_BASE);
    }

    #[test]
    fn splitting_a_backed_region_preserves_its_mapping_origin() {
        let mut map = Map::new();
        let base = map
            .map_backed(0, 3 * PAGE_SIZE, Protection::READ_WRITE, Some)
            .unwrap();
        let read = Protection::from_bits(1).unwrap();
        map.protect(base + PAGE_SIZE, PAGE_SIZE, read).unwrap();
        assert_eq!(map.backing_at(base + PAGE_SIZE), Some(&base));

        map.unmap(base, 2 * PAGE_SIZE).unwrap();
        assert_eq!(map.backing_at(base + PAGE_SIZE), None);
        assert_eq!(map.backing_at(base + 2 * PAGE_SIZE), Some(&base));
        assert!(map
            .intersects_backing(base + PAGE_SIZE, 2 * PAGE_SIZE, |origin| *origin == base)
            .unwrap());
    }

    #[test]
    fn break_shrinks_only_complete_pages_and_lookup_obeys_permissions() {
        let mut map: Map = Map::new();
        assert_eq!(map.set_break(0).unwrap().0, HEAP_BASE);
        map.set_break(HEAP_BASE + 2 * PAGE_SIZE + 1).unwrap();
        let (_, released) = map.set_break(HEAP_BASE + PAGE_SIZE - 4).unwrap();
        assert_eq!(released, HEAP_BASE + PAGE_SIZE..HEAP_BASE + 3 * PAGE_SIZE);
        assert_eq!(map.protection(HEAP_BASE + PAGE_SIZE), None);
        assert!(map.protection(HEAP_BASE).unwrap().allows(Access::Write));
        assert!(!map.protection(HEAP_BASE).unwrap().allows(Access::Execute));
        assert_eq!(Protection::from_bits(7), Err(VmError::Invalid));
        assert_eq!(
            map.map(MAP_END, u64::MAX, Protection::READ_WRITE),
            Err(VmError::Invalid)
        );
    }
}
