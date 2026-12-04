//! External-allocation range splitting, following R620 uvm_ext_gpu_map_split.
//! A split preserves the allocation reference and must align to the mapping's
//! actual page size. Invalid boundaries must be rejected before changing PTEs.
use super::status;
use nv_rs_abi::NvStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappingRange {
    pub start: u64,
    /// Inclusive; avoids an overflowing exclusive end.
    pub end: u64,
    pub page_size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnmapPlan {
    pub removed: MappingRange,
    pub left: Option<MappingRange>,
    pub right: Option<MappingRange>,
}

impl MappingRange {
    pub fn new(start: u64, length: u64, page_size: u64) -> Result<Self, NvStatus> {
        if page_size < 4096
            || !page_size.is_power_of_two()
            || length == 0
            || start & (page_size - 1) != 0
            || length & (page_size - 1) != 0
        {
            return Err(status::INVALID_ADDRESS);
        }
        let end = start
            .checked_add(length - 1)
            .ok_or(status::INVALID_ADDRESS)?;
        Ok(Self {
            start,
            end,
            page_size,
        })
    }

    pub fn length(self) -> u64 {
        self.end - self.start + 1
    }

    pub fn unmap(self, base: u64, length: u64) -> Result<Option<UnmapPlan>, NvStatus> {
        let end = length
            .checked_sub(1)
            .and_then(|n| base.checked_add(n))
            .ok_or(status::INVALID_ADDRESS)?;
        let start = self.start.max(base);
        let end = self.end.min(end);
        if start > end {
            return Ok(None);
        }
        if start & (self.page_size - 1) != 0 || end & (self.page_size - 1) != self.page_size - 1 {
            return Err(status::INVALID_ADDRESS);
        }
        Ok(Some(UnmapPlan {
            removed: Self { start, end, ..self },
            left: if self.start < start {
                Some(Self {
                    end: start - 1,
                    ..self
                })
            } else {
                None
            },
            right: if end < self.end {
                Some(Self {
                    start: end + 1,
                    ..self
                })
            } else {
                None
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_mapping_rejects_partial_pages_but_allows_aligned_split() {
        let m = MappingRange::new(0x200000, 0x600000, 0x200000).unwrap();
        for (base, len) in [
            (0x201000, 0x1000),
            (0x200000, 0x1000),
            (0x7ff000, 0x1000),
            (0x400000, 0x201000),
        ] {
            assert_eq!(m.unmap(base, len), Err(status::INVALID_ADDRESS));
        }
        let p = m.unmap(0x400000, 0x200000).unwrap().unwrap();
        assert_eq!(
            p.left.unwrap(),
            MappingRange::new(0x200000, 0x200000, 0x200000).unwrap()
        );
        assert_eq!(
            p.right.unwrap(),
            MappingRange::new(0x600000, 0x200000, 0x200000).unwrap()
        );
        assert_eq!(p.removed.length(), 0x200000);
    }
    #[test]
    fn small_pages_trim_split_cover_and_ignore_disjoint_ranges() {
        let m = MappingRange::new(0x1000, 0x4000, 0x1000).unwrap();
        assert_eq!(m.unmap(0x10000, 0x1000), Ok(None));
        let p = m.unmap(0x2000, 0x1000).unwrap().unwrap();
        assert_eq!(p.left.unwrap().length(), 0x1000);
        assert_eq!(p.right.unwrap().length(), 0x2000);
        let p = m.unmap(0, 0x10000).unwrap().unwrap();
        assert!(p.left.is_none() && p.right.is_none());
        assert_eq!(p.removed, m);
        assert!(m.unmap(0x1000, 0x2000).unwrap().unwrap().left.is_none());
        assert!(m.unmap(0x3000, 0x2000).unwrap().unwrap().right.is_none());
    }
    #[test]
    fn invalid_and_overflowing_ranges_are_rejected_without_wrapping() {
        for (base, len, size) in [
            (0, 0, 4096),
            (1, 4096, 4096),
            (0, 4097, 4096),
            (0, 4096, 3),
            (u64::MAX - 4095, 8192, 4096),
        ] {
            assert_eq!(
                MappingRange::new(base, len, size),
                Err(status::INVALID_ADDRESS)
            );
        }
        let m = MappingRange::new(u64::MAX - 4095, 4096, 4096).unwrap();
        assert_eq!(m.unmap(m.start, 4096).unwrap().unwrap().removed, m);
        assert_eq!(m.unmap(m.start, 8192), Err(status::INVALID_ADDRESS));
        assert_eq!(m.unmap(m.start, 0), Err(status::INVALID_ADDRESS));
    }
}
