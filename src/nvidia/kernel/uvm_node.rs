//! Kernel FFI for `/dev/nvidia-rs-uvm` (`kernel-open/nvidia/uvm_node.c`),
//! wrapping `nv_rs_core::uvm::va_space::KernelFile` and a 5-level GV100 sysmem
//! GPU page-table walker (`SysmemPageTree`).
use crate::kernel_vec::KernelVec;
use crate::rmapi_node;
use core::ffi::c_void;
use core::{mem, ptr, slice};
use nv_rs_abi::NvStatus;
use nv_rs_core::rmapi::memory::Object as MemoryObject;
use nv_rs_core::uvm::external_map::MappingRange;
use nv_rs_core::uvm::gpu_ops::Unavailable;
use nv_rs_core::uvm::ioctl::{self, MappingAttributes};
use nv_rs_core::uvm::replayable_faults::{CoalescedFault, FaultMapResult, FaultPageMapper};
use nv_rs_core::uvm::status;
use nv_rs_core::uvm::va_space::{
    Backend, ChannelInfo, ChannelResource, ChannelStop, Environment, GpuProperties, KernelFile,
    Protection, RmUserObject, TreeHold, Vma,
};
use nv_rs_core::uvm::{mmu_v2, mmu_v3};

#[cfg(not(nv_rs_edu_guest))]
#[path = "uvm_channel_callbacks.rs"]
mod channel_callbacks;

unsafe extern "C" {
    fn nv_rs_uvm_dev_get(gpu_id: u32) -> *mut c_void;
    fn nv_rs_uvm_dev_put(dev_ptr: *mut c_void);
    fn nv_rs_uvm_alloc_pt_page_for_dev(
        dev_ptr: *mut c_void,
        dma_out: *mut u64,
        cpu_out: *mut *mut c_void,
    ) -> i32;
    fn nv_rs_uvm_free_pt_page_for_dev(dev_ptr: *mut c_void, cpu_ptr: *mut c_void, dma_addr: u64);
    fn nv_rs_uvm_alloc_pt_page(phys_out: *mut u64, cpu_out: *mut *mut c_void) -> i32;
    fn nv_rs_uvm_free_pt_page(cpu_ptr: *mut c_void);
    fn nv_rs_uvm_cpu_to_dma(gpu_id: u32, cpu_ptr: *mut c_void) -> u64;
    fn nv_rs_uvm_fault_poll_start();
    fn nv_rs_uvm_schedule_deferred_drain();
    fn nv_rs_uvm_write64(cpu_ptr: *mut c_void, offset: u32, val: u64);
    fn nv_rs_uvm_write32(cpu_ptr: *mut c_void, offset: u32, val: u32);
    fn nv_rs_uvm_insert_page(vma: *mut c_void, addr: u64, cpu_ptr: *mut c_void) -> i32;
    fn nv_rs_uvm_kvzalloc(size: usize) -> *mut c_void;
    fn nv_rs_uvm_kvfree(ptr: *mut c_void);
    fn nv_rs_rmapi_os_page_dma(gpu_id: u32, token: u64, page_index: u64, dma_out: *mut u64) -> u32;
}

const MAX_RANGES: usize = 4096;
const MAX_CHANNELS: usize = 1024;
const MAX_MANAGED_BYTES: u64 = 256 * 1024 * 1024;
const PAGE_4K: u64 = mmu_v2::PAGE_4K;
const PAGE_2M: u64 = mmu_v2::PAGE_2M;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HugeMapResult {
    Mapped,
    HasSubtable,
    NoMemory,
}

pub type UvmFile = KernelFile<MAX_RANGES, MAX_CHANNELS>;

static EMPTY: UvmFile = UvmFile::new();

fn configured_uvm_abi() -> ioctl::Abi {
    let mut version = [0u8; 64];
    let length = nv_rs_core::rmapi::client::copy_configured_driver_version(&mut version);
    ioctl::Abi::from_configured_version(&version[..length])
}

fn uvm_environment() -> Environment {
    Environment {
        ioctl_abi: configured_uvm_abi(),
        ..Environment::PROPRIETARY_BUILD
    }
}

const EINVAL: i32 = -22;
const ENOSYS: i32 = -38;
const EOPNOTSUPP: i32 = -95;

#[derive(Clone, Copy)]
struct PtPage {
    phys: u64,
    cpu: *mut c_void,
    /// For a directory (levels 0-3): the index in `pages` of the table under each of its
    /// [`SysmemPageTree::child_slots`] slots, 0 for none (index 0 is the root, never a child).
    /// Stock's `uvm_page_directory_t::entries[]` (580.178.04 uvm_mmu.h:166-169), allocated
    /// zeroed with the directory as `allocate_directory` does (uvm_mmu.c:513-535). Null for a
    /// page table (level 4): stock keeps no `entries[]` at the PTE depth either (:528-529).
    children: *mut u32,
    level: u8,
}

/// Frees a directory's child array ([`PtPage::children`]); null is a no-op.
fn free_children(children: *mut u32) {
    if !children.is_null() {
        unsafe { nv_rs_uvm_kvfree(children.cast()) };
    }
}

#[derive(Clone, Copy)]
struct ExternalMapping {
    range: MappingRange,
    memory: MemoryObject,
    owner_epoch: u64,
    /// Cached system memory on Ampere/Ada must be invalidated on its mapping GPU.
    cache_on_unmap: bool,
}

/// Dynamically scaled 5-level GV100 sysmem GPU page-table tree (PDE3 -> PDE2 -> PDE1 -> PDE0 -> 4K PTE). In MMU format
/// version 3 (`v3`) a PDE4 page is the root.
struct SysmemPageTree {
    active: bool,
    v3: bool,
    globals_mapped: bool,
    /// What unconfirmed channel stops made of it: from `hold_gpu_va_space` on, the file's semaphore pools stay
    /// allocated; once kept (`keep_gpu_va_space`) it has token 0, is never destroyed before module unload, and gets or
    /// loses no file-wide mapping (`TreeHold`).
    hold: TreeHold,
    token: u64,
    /// Native RM identity shared across duplicate VA-space handles.
    rm_space_id: u64,
    private_space: Option<rmapi_node::PrivateUvmSpace>,
    /// Directory/cache/TLB/pins are retired; only alias cleanup may remain.
    directory_retired: bool,
    owner: usize,
    gpu_id: u32,
    epoch: u64,
    dev: *mut c_void,
    root_phys: u64,
    /// Every table of the tree, the root first. A table stays until [`Self::destroy`], so a
    /// directory's child index ([`PtPage::children`]) never goes stale.
    pages: KernelVec<PtPage>,
    /// One native allocation pin per entry, installed before any PTE write.
    external: KernelVec<Option<ExternalMapping>>,
    #[cfg(not(nv_rs_edu_guest))]
    channels: channel_callbacks::Channels,
}

impl SysmemPageTree {
    const fn new() -> Self {
        Self {
            active: false,
            v3: false,
            globals_mapped: false,
            hold: TreeHold::Normal,
            token: 0,
            rm_space_id: 0,
            private_space: None,
            directory_retired: false,
            owner: 0,
            gpu_id: 0,
            epoch: 0,
            dev: ptr::null_mut(),
            root_phys: 0,
            pages: KernelVec::new(),
            external: KernelVec::new(),
            #[cfg(not(nv_rs_edu_guest))]
            channels: channel_callbacks::Channels::new(),
        }
    }

    /// A zeroed table at `level`, and for a directory its zeroed child array, allocated
    /// before the table enters `pages`; on any failure both go again.
    fn alloc_page(&mut self, level: u8) -> Option<usize> {
        // the index of every table fits its parent's u32 child slot
        if self.pages.len() >= u32::MAX as usize {
            return None;
        }
        let slots = self.child_slots(level);
        let children = if slots == 0 {
            ptr::null_mut()
        } else {
            let children =
                unsafe { nv_rs_uvm_kvzalloc(slots * mem::size_of::<u32>()) }.cast::<u32>();
            if children.is_null() {
                return None;
            }
            children
        };
        let mut phys = 0u64;
        let mut cpu: *mut c_void = ptr::null_mut();
        if unsafe { nv_rs_uvm_alloc_pt_page_for_dev(self.dev, &mut phys, &mut cpu) } != 0 {
            free_children(children);
            return None;
        }
        let Some(idx) = self.pages.push(PtPage {
            phys,
            cpu,
            children,
            level,
        }) else {
            unsafe { nv_rs_uvm_free_pt_page_for_dev(self.dev, cpu, phys) };
            free_children(children);
            return None;
        };
        Some(idx)
    }

    fn init(&mut self, token: u64, gpu_id: u32) -> bool {
        if self.active && self.token == token {
            return true;
        }
        let Ok(epoch) = (unsafe { rmapi_node::uvm_gpu_epoch(gpu_id) }) else {
            return false;
        };
        self.epoch = epoch;
        self.dev = unsafe { nv_rs_uvm_dev_get(gpu_id) };
        self.v3 = v3_tables(gpu_id);
        if let Some(root) = self.alloc_page(0) {
            self.token = token;
            self.owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
            self.gpu_id = gpu_id;
            self.root_phys = self.pages.as_slice()[root].phys;
            self.active = true;
            true
        } else {
            if !self.dev.is_null() {
                unsafe { nv_rs_uvm_dev_put(self.dev) };
                self.dev = ptr::null_mut();
            }
            false
        }
    }

    /// The PDE3 page for `va`: the root in version 2, and in version 3 the child of the PDE4 root that VA bit 56 picks.
    fn pde3(&self, va: u64) -> Option<usize> {
        if self.v3 {
            self.find_child(0, mmu_v3::va_indices_4k(va).0)
        } else {
            Some(0)
        }
    }

    /// [`Self::pde3`], made if it is not there yet.
    fn pde3_or_alloc(&mut self, va: u64) -> Option<usize> {
        if self.v3 {
            self.find_or_alloc_child(0, mmu_v3::va_indices_4k(va).0, 0)
        } else {
            Some(0)
        }
    }

    /// [`mmu_v2::dir_child_slots`], with the 512 entries a version 3 PDE3 has. The PDE4 root is made as level 0 too.
    fn child_slots(&self, level: u8) -> usize {
        if self.v3 && level == 0 {
            512
        } else {
            mmu_v2::dir_child_slots(level)
        }
    }

    /// `(pde3, pde2, pde1, pde0, pte4k)`: PDE3 has 4 entries in version 2 and 512 in version 3.
    fn indices(&self, va: u64) -> (u16, u16, u16, u16, u16) {
        let (_, i3, i2, i1, i0, ip) = mmu_v3::va_indices_4k(va);
        (if self.v3 { i3 } else { i3 & 3 }, i2, i1, i0, ip)
    }

    fn pde(&self, phys: u64) -> u64 {
        if self.v3 {
            mmu_v3::make_single_pde(Some((phys, false)), false)
        } else {
            mmu_v2::make_single_pde(phys, false)
        }
    }

    fn destroy(&mut self) {
        let dev = self.dev;
        for page in self.pages.iter() {
            if !page.cpu.is_null() {
                unsafe { nv_rs_uvm_free_pt_page_for_dev(dev, page.cpu, page.phys) };
            }
            free_children(page.children);
        }
        self.pages.clear_and_free();
        self.external.clear_and_free();
        #[cfg(not(nv_rs_edu_guest))]
        self.channels.clear();
        if !dev.is_null() {
            unsafe { nv_rs_uvm_dev_put(dev) };
            self.dev = ptr::null_mut();
        }
        self.token = 0;
        self.rm_space_id = 0;
        self.directory_retired = false;
        self.gpu_id = 0;
        self.root_phys = 0;
        self.active = false;
        self.globals_mapped = false;
        self.hold = TreeHold::Normal;
    }

    fn can_map(&self) -> bool {
        self.active
            && self.token != 0
            && self.hold == TreeHold::Normal
            && !self.directory_retired
            && unsafe { rmapi_node::uvm_gpu_epoch(self.gpu_id) == Ok(self.epoch) }
    }

    fn rm_handle(&self, retiring: bool) -> Result<(u32, u32), NvStatus> {
        if self.epoch != 0 {
            let held = self.private_space.as_ref().ok_or(status::INVALID_STATE)?;
            let (client, handle, identity) = unsafe {
                rmapi_node::uvm_private_space_handle(held, self.gpu_id, self.epoch, retiring)
            }?;
            if identity != self.rm_space_id {
                return Err(status::INVALID_STATE);
            }
            return Ok((client, handle));
        }
        let (client, handle) = ((self.token >> 32) as u32, self.token as u32);
        let (identity, _) = unsafe { rmapi_node::uvm_external_space(self.gpu_id, client, handle) }?;
        if identity != self.rm_space_id {
            return Err(status::INVALID_STATE);
        }
        Ok((client, handle))
    }

    fn source_epoch_matches(&self) -> bool {
        rmapi_node::uvm_flush_epoch_matches(self.gpu_id, self.epoch)
    }

    fn external_slot(&mut self) -> Option<usize> {
        if let Some(slot) = self.external.iter().position(Option::is_none) {
            Some(slot)
        } else {
            self.external.push(None)
        }
    }

    /// The caller has stopped page walks and confirmed the invalidate (or all
    /// devices have stopped). Keep failed ownership records for retry.
    fn release_external_backing(&mut self) -> bool {
        for slot in self.external.iter_mut() {
            if let Some(map) = slot {
                if !unsafe { rmapi_node::release_uvm_memory(&map.memory) } {
                    return false;
                }
                *slot = None;
            }
        }
        true
    }

    /// Before live page-directory retirement. Verified whole-GPU DMA stop uses
    /// release_external_backing directly, with no accesses to a stopped device.
    fn retire_external_cache(&self) -> bool {
        !self.external.iter().flatten().any(|map| map.cache_on_unmap)
            || unsafe { rmapi_node::evict_gpu_cache(self.gpu_id, self.epoch, false) }
    }

    /// R620 external maps have one page size. Preflight all splits before PTE
    /// writes; a middle split needs another allocation pin before mutation.
    fn unmap_external_range(&mut self, base: u64, length: u64) -> Result<NvStatus, Unavailable> {
        for map in self.external.iter().flatten() {
            if let Err(st) = map.range.unmap(base, length) {
                return Ok(st);
            }
        }
        let count = self.external.len();
        for index in 0..count {
            let Some(map) = self.external.as_slice()[index] else {
                continue;
            };
            let plan = match map.range.unmap(base, length) {
                Ok(Some(plan)) => plan,
                Ok(None) => continue,
                Err(st) => return Ok(st),
            };
            if !self.source_epoch_matches() {
                return Err(Unavailable(
                    "external map belongs to a different GPU runtime",
                ));
            }
            if map.cache_on_unmap
                && !unsafe { rmapi_node::evict_gpu_cache(self.gpu_id, self.epoch, false) }
            {
                return Err(Unavailable("external cache invalidation failed"));
            }
            // Reserve the right-hand record and its pin before clearing PTEs.
            // Even a failed invalidate leaves both fragments owned and tracked.
            let extra = if plan.left.is_some() && plan.right.is_some() {
                let Some(slot) = self.external_slot() else {
                    return Ok(status::NO_MEMORY);
                };
                if !unsafe { rmapi_node::clone_uvm_memory(&map.memory) } {
                    return Ok(status::NO_MEMORY);
                }
                Some(slot)
            } else {
                None
            };
            self.unmap_range(plan.removed.start, plan.removed.length());
            if !unsafe { rmapi_node::flush_gpu_tlb(self.gpu_id, self.root_phys) } {
                if extra.is_some() && !unsafe { rmapi_node::release_uvm_memory(&map.memory) } {
                    // The original full range still owns its pin. Track the extra
                    // one separately so even an ownership failure is not forgotten.
                    self.external.as_mut_slice()[extra.unwrap()] = Some(map);
                }
                return Err(Unavailable("external unmap invalidate failed"));
            }
            match (plan.left, plan.right) {
                (Some(left), Some(right)) => {
                    self.external.as_mut_slice()[index] =
                        Some(ExternalMapping { range: left, ..map });
                    self.external.as_mut_slice()[extra.unwrap()] = Some(ExternalMapping {
                        range: right,
                        ..map
                    });
                }
                (Some(range), None) | (None, Some(range)) => {
                    self.external.as_mut_slice()[index] = Some(ExternalMapping { range, ..map });
                }
                (None, None) => {
                    if !unsafe { rmapi_node::release_uvm_memory(&map.memory) } {
                        return Err(Unavailable("external allocation release failed"));
                    }
                    self.external.as_mut_slice()[index] = None;
                }
            }
        }
        Ok(status::OK)
    }

    fn has_small_table(&self, va: u64) -> bool {
        let (i3, i2, i1, i0, _) = self.indices(va);
        self.pde3(va)
            .and_then(|p| self.find_child(p, i3))
            .and_then(|p| self.find_child(p, i2))
            .and_then(|p| self.find_child(p, i1))
            .and_then(|p| self.find_child(p, i0))
            .is_some()
    }

    /// The child-index array of directory `dir`; empty for a page table or an index past the
    /// tree.
    fn children(&self, dir: usize) -> &[u32] {
        match self.pages.as_slice().get(dir) {
            // `alloc_page` gave a directory `child_slots(level)` zeroed entries, kept until
            // `destroy`
            Some(page) if !page.children.is_null() => unsafe {
                slice::from_raw_parts(page.children, self.child_slots(page.level))
            },
            _ => &[],
        }
    }

    /// [`Self::children`], writable.
    fn children_mut(&mut self, dir: usize) -> &mut [u32] {
        match self.pages.as_slice().get(dir) {
            // as in `children`; `&mut self` keeps any other view of the array out
            Some(page) if !page.children.is_null() => unsafe {
                slice::from_raw_parts_mut(page.children, self.child_slots(page.level))
            },
            _ => &mut [],
        }
    }

    /// The table under `slot` of directory `parent`: one read of its child array, as stock's
    /// walk reads `dir->entries[index]` (580.178.04 try_get_ptes, uvm_mmu.c:1444).
    fn find_child(&self, parent: usize, slot: u16) -> Option<usize> {
        mmu_v2::dir_child(self.children(parent), slot, self.pages.len())
    }

    fn find_or_alloc_child(&mut self, parent: usize, slot: u16, level: u8) -> Option<usize> {
        if let Some(i) = self.find_child(parent, slot) {
            return Some(i);
        }
        // no table for a slot the directory does not have
        if usize::from(slot) >= self.children(parent).len() {
            return None;
        }
        let child = self.alloc_page(level)?;
        // the array is the parent's own allocation, which the push of the child into `pages`
        // did not move; `alloc_page` keeps every index below u32::MAX and the root is 0, so
        // this records it (uvm_mmu.c:1465). Were it refused, the table would stay unlinked in
        // `pages` until `destroy`.
        if !mmu_v2::set_dir_child(self.children_mut(parent), slot, child) {
            return None;
        }
        let slice = self.pages.as_slice();
        let child_phys = slice[child].phys;
        let parent_cpu = slice[parent].cpu;
        if level == 4 {
            // PDE0 entries are 16 bytes: low 8 B has IS_PDE (bit 0 = 0 for PDE),
            // upper 8 B points to the 4K PTE table. Clear low 8 B in case a 2M PTE
            // previously lived in this slot.
            let pde = self.pde(child_phys); // the small half is laid out as a single PDE
            let slot_off = u32::from(slot) * 16;
            unsafe {
                nv_rs_uvm_write64(parent_cpu, slot_off, 0);
                nv_rs_uvm_write64(parent_cpu, slot_off + 8, pde);
            }
        } else {
            let pde = self.pde(child_phys);
            unsafe { nv_rs_uvm_write64(parent_cpu, u32::from(slot) * 8, pde) };
        }
        Some(child)
    }

    /// Writes a 2 MiB huge-page PTE directly into PDE0 (depth 3, 16-byte slot:
    /// low 64 bits = PTE with VALID=1/IS_PDE=0, high 64 bits = 0), matching
    /// `uvm_pascal_mmu.c` `page_table_depth_pascal(UVM_PAGE_SIZE_2M) == 3`.
    fn write_pte_2m(&mut self, va: u64, pte: u64) -> HugeMapResult {
        if !self.active || !self.can_map() {
            return HugeMapResult::NoMemory;
        }
        let (i3, i2, i1, i0, _) = self.indices(va);
        let Some(p3) = self.pde3_or_alloc(va) else {
            return HugeMapResult::NoMemory;
        };
        let Some(p2) = self.find_or_alloc_child(p3, i3, 1) else {
            return HugeMapResult::NoMemory;
        };
        let Some(p1) = self.find_or_alloc_child(p2, i2, 2) else {
            return HugeMapResult::NoMemory;
        };
        let Some(p0) = self.find_or_alloc_child(p1, i1, 3) else {
            return HugeMapResult::NoMemory;
        };
        if self.find_child(p0, i0).is_some() {
            return HugeMapResult::HasSubtable;
        }
        let slot_off = u32::from(i0) * 16;
        let p0_cpu = self.pages.as_slice()[p0].cpu;
        #[cfg(not(nv_rs_edu_guest))]
        let pte = crate::gsp_route::ga10x_kind(self.gpu_id, pte);
        unsafe {
            nv_rs_uvm_write64(p0_cpu, slot_off, pte);
            nv_rs_uvm_write64(p0_cpu, slot_off + 8, 0);
        }
        HugeMapResult::Mapped
    }

    fn write_pte_4k(&mut self, va: u64, pte: u64) -> bool {
        if !self.active || !self.can_map() {
            return false;
        }
        let (i3, i2, i1, i0, ip) = self.indices(va);
        let Some(p3) = self.pde3_or_alloc(va) else {
            return false;
        };
        let Some(p2) = self.find_or_alloc_child(p3, i3, 1) else {
            return false;
        };
        let Some(p1) = self.find_or_alloc_child(p2, i2, 2) else {
            return false;
        };
        let Some(p0) = self.find_or_alloc_child(p1, i1, 3) else {
            return false;
        };
        let Some(pt) = self.find_or_alloc_child(p0, i0, 4) else {
            return false;
        };
        let pt_cpu = self.pages.as_slice()[pt].cpu;
        #[cfg(not(nv_rs_edu_guest))]
        let pte = crate::gsp_route::ga10x_kind(self.gpu_id, pte);
        unsafe { nv_rs_uvm_write64(pt_cpu, u32::from(ip) * 8, pte) };
        true
    }

    fn map_page_4k_kind(
        &mut self,
        va: u64,
        phys: u64,
        is_video: bool,
        prot: Protection,
        cached: bool,
        kind: u64,
    ) -> bool {
        self.write_pte_4k(
            va,
            mmu_v2::make_pte_4k_kind(phys, is_video, prot, cached, kind),
        )
    }

    fn map_page_4k(
        &mut self,
        va: u64,
        phys: u64,
        is_video: bool,
        prot: Protection,
        cached: bool,
    ) -> bool {
        self.map_page_4k_kind(va, phys, is_video, prot, cached, mmu_v2::PTE_KIND_PITCH)
    }

    fn map_sked_reflected_4k(&mut self, va: u64) -> bool {
        self.write_pte_4k(va, mmu_v2::make_sked_reflected_pte())
    }

    fn unmap_page_4k(&self, va: u64) {
        if !self.active {
            return;
        }
        let (i3, i2, i1, i0, ip) = self.indices(va);
        if let Some(p2) = self.pde3(va).and_then(|p3| self.find_child(p3, i3)) {
            if let Some(p1) = self.find_child(p2, i2) {
                if let Some(p0) = self.find_child(p1, i1) {
                    if let Some(pt) = self.find_child(p0, i0) {
                        let pt_cpu = self.pages.as_slice()[pt].cpu;
                        unsafe { nv_rs_uvm_write64(pt_cpu, u32::from(ip) * 8, 0) };
                    }
                }
            }
        }
    }

    fn unmap_range(&self, base: u64, length: u64) {
        if !self.active {
            return;
        }
        let slice = self.pages.as_slice();
        let mut cur = 0u64;
        while cur < length {
            let va = base + cur;
            if (va & (PAGE_2M - 1)) == 0 && (length - cur) >= PAGE_2M {
                let (i3, i2, i1, i0, _) = self.indices(va);
                if let Some(p2) = self.pde3(va).and_then(|p3| self.find_child(p3, i3)) {
                    if let Some(p1) = self.find_child(p2, i2) {
                        if let Some(p0) = self.find_child(p1, i1) {
                            if let Some(pt) = self.find_child(p0, i0) {
                                let pt_cpu = slice[pt].cpu;
                                for ip in 0..512u32 {
                                    unsafe { nv_rs_uvm_write64(pt_cpu, ip * 8, 0) };
                                }
                            } else {
                                let slot_off = u32::from(i0) * 16;
                                let p0_cpu = slice[p0].cpu;
                                unsafe {
                                    nv_rs_uvm_write64(p0_cpu, slot_off, 0);
                                    nv_rs_uvm_write64(p0_cpu, slot_off + 8, 0);
                                }
                            }
                        }
                    }
                }
                cur += PAGE_2M;
            } else {
                self.unmap_page_4k(va);
                cur += PAGE_4K;
            }
        }
    }
}

#[cfg(not(nv_rs_edu_guest))]
fn v3_tables(gpu_id: u32) -> bool {
    crate::gsp_route::mmu_v3(gpu_id)
}
#[cfg(nv_rs_edu_guest)]
fn v3_tables(_gpu_id: u32) -> bool {
    false
}

static mut PAGE_TREES: KernelVec<SysmemPageTree> = KernelVec::new();

/// Owner of a kept page tree or semaphore pool once its file is gone (`nv_rs_uvm_file_release`): no file has this
/// address, so nothing a later file does finds or reuses them.
const KEPT_OWNER: usize = usize::MAX;

/// True when a page tree of `owner` is held or kept (`hold_gpu_va_space`, `keep_gpu_va_space`): its semaphore pools
/// stay allocated with it.
fn keeps_memory(owner: usize) -> bool {
    let trees = unsafe { &*ptr::addr_of!(PAGE_TREES) };
    trees
        .iter()
        .any(|t| t.active && t.hold.keeps_memory() && t.owner == owner)
}

/// A tree that a mapping made for every GPU VA space of `owner` at once goes into, and its rollback comes out of: not a
/// kept one, which the GPU may still walk as it was kept (`TreeHold::takes_new_mappings`).
fn takes_owner_mappings(tree: &SysmemPageTree, owner: usize) -> bool {
    tree.active && tree.owner == owner && tree.hold.takes_new_mappings()
}

fn find_tree_mut(token: u64) -> Option<&'static mut SysmemPageTree> {
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    trees.iter_mut().find(|t| {
        t.active && t.token == token && t.owner == unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) }
    })
}

fn find_tree(token: u64) -> Option<&'static SysmemPageTree> {
    let trees = unsafe { &*ptr::addr_of!(PAGE_TREES) };
    trees.iter().find(|t| {
        t.active && t.token == token && t.owner == unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) }
    })
}

fn find_tree_by_client_and_gpu_mut(
    client: u32,
    gpu_id: u32,
) -> Option<&'static mut SysmemPageTree> {
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    if let Some(pos) = trees
        .iter()
        .position(|t| t.active && (t.token >> 32) as u32 == client && t.gpu_id == gpu_id)
    {
        return Some(&mut trees.as_mut_slice()[pos]);
    }
    trees
        .iter_mut()
        .find(|t| t.active && (t.token >> 32) as u32 == client)
}

/// Map the peer's BAR1 bus window with uncached system-aperture PTEs and
/// disabled PCIe atomics. All segments use the preflight-selected page size;
/// the owning transaction performs the checked invalidate or rollback.
#[cfg(not(nv_rs_edu_guest))]
#[inline(never)]
fn map_peer_bar1(
    tree: &mut SysmemPageTree,
    base: u64,
    bus: u64,
    length: u64,
    attributes: &MappingAttributes,
    page_size: u64,
) -> NvStatus {
    let (p, _) =
        mmu_v2::decode_external_attrs(attributes.mapping_type, attributes.caching_type, false);
    let p = mmu_v2::peer_protection(p, false);
    let mut cur = 0;
    while cur < length {
        let pte = mmu_v2::make_pte_4k_kind(bus + cur, false, p, false, mmu_v2::PTE_KIND_PITCH);
        let status = write_external_pte(tree, base + cur, pte, page_size);
        if status != status::OK {
            return status;
        }
        cur += page_size;
    }
    status::OK
}

fn write_external_pte(tree: &mut SysmemPageTree, va: u64, pte: u64, page_size: u64) -> NvStatus {
    if page_size == PAGE_2M {
        match tree.write_pte_2m(va, pte) {
            HugeMapResult::Mapped => status::OK,
            HugeMapResult::NoMemory => status::NO_MEMORY,
            HugeMapResult::HasSubtable => status::INVALID_STATE,
        }
    } else if tree.write_pte_4k(va, pte) {
        status::OK
    } else {
        status::NO_MEMORY
    }
}

/// Populate a registered mapping. The caller owns rollback, invalidation and
/// its backing pin, including failures after only a prefix was written.
#[inline(never)]
fn map_external_pages(
    tree: &mut SysmemPageTree,
    slot: usize,
    memory: &RmUserObject,
    offset: u64,
    attributes: &MappingAttributes,
) -> NvStatus {
    use nv_rs_core::rmapi::memory::Backing;
    let map = tree.external.as_slice()[slot].unwrap();
    let (base, length) = (map.range.start, map.range.length());
    let mem_gpu = map.memory.gpu;
    let (is_video, token, allocation_page, kind) = match map.memory.backing {
        Backing::Video {
            offset,
            page,
            pte_kind,
            ..
        } => (true, offset, page, u64::from(pte_kind)),
        Backing::System { pages, .. } | Backing::UserPages { pages, .. } => {
            (false, pages, PAGE_4K, 0)
        }
        _ => return status::INVALID_ARGUMENT,
    };
    let peer = is_video && tree.gpu_id != 0 && tree.gpu_id != mem_gpu;
    let (mut prot, mut cached) = mmu_v2::decode_external_attrs(
        attributes.mapping_type,
        attributes.caching_type,
        is_video && !peer,
    );
    if peer {
        cached = false;
        let nvlink = unsafe {
            rmapi_node::nvlink_link_count(tree.gpu_id, mem_gpu) > 0
                && rmapi_node::nvlink_link_count(mem_gpu, tree.gpu_id) > 0
        };
        prot = mmu_v2::peer_protection(prot, nvlink);
    }
    let kind = if peer {
        mmu_v2::PTE_KIND_PITCH
    } else if attributes.format_type == 1 {
        mmu_v2::PTE_KIND_GENERIC_16BX2
    } else {
        kind
    };
    if !is_video {
        let mut cur = 0;
        while cur < length {
            let mut dma = 0;
            if unsafe {
                nv_rs_rmapi_os_page_dma(tree.gpu_id, token, (offset + cur) / PAGE_4K, &mut dma)
            } != 0
            {
                return status::INVALID_ARGUMENT;
            }
            if !tree.map_page_4k_kind(base + cur, dma, false, prot, cached, kind) {
                return status::NO_MEMORY;
            }
            cur += PAGE_4K;
        }
        return status::OK;
    }
    let mut page_size = if (allocation_page | base | length | offset) & (PAGE_2M - 1) == 0 {
        PAGE_2M
    } else {
        PAGE_4K
    };
    let mut peer_id = None;
    let preflight = unsafe {
        rmapi_node::visit_video_range(
            memory.client,
            memory.object,
            offset,
            length,
            |cur, phys, len| {
                if (cur | phys | len) & (PAGE_4K - 1) != 0 {
                    return Err(status::INVALID_ARGUMENT);
                }
                if (cur | phys | len) & (PAGE_2M - 1) != 0 {
                    page_size = PAGE_4K;
                }
                if peer {
                    #[cfg(not(nv_rs_edu_guest))]
                    if let Some(route) =
                        crate::gsp_route::ga10x_peer_bar1(tree.gpu_id, mem_gpu, phys, len)
                    {
                        let bus = route?;
                        if bus & (PAGE_4K - 1) != 0 {
                            return Err(status::INVALID_ADDRESS);
                        }
                        if bus & (PAGE_2M - 1) != 0 {
                            page_size = PAGE_4K;
                        }
                        return Ok(());
                    }
                    if peer_id.is_none() {
                        peer_id = Some(
                            rmapi_node::ensure_p2p_peer_id(tree.gpu_id, mem_gpu)
                                .ok_or(status::INVALID_STATE)?,
                        );
                    }
                }
                Ok(())
            },
        )
    };
    if let Err(st) = preflight {
        return st;
    }
    if page_size == PAGE_2M {
        let mut cur = 0;
        while cur < length {
            if tree.has_small_table(base + cur) {
                page_size = PAGE_4K;
                break;
            }
            cur += PAGE_2M;
        }
    }
    tree.external.as_mut_slice()[slot]
        .as_mut()
        .unwrap()
        .range
        .page_size = page_size;
    let result = unsafe {
        rmapi_node::visit_video_range(
            memory.client,
            memory.object,
            offset,
            length,
            |cur, phys, len| {
                #[cfg(not(nv_rs_edu_guest))]
                if peer {
                    if let Some(route) =
                        crate::gsp_route::ga10x_peer_bar1(tree.gpu_id, mem_gpu, phys, len)
                    {
                        let st =
                            map_peer_bar1(tree, base + cur, route?, len, attributes, page_size);
                        return if st == status::OK { Ok(()) } else { Err(st) };
                    }
                }
                let pid = if peer {
                    peer_id.ok_or(status::INVALID_STATE)?
                } else {
                    0
                };
                let mut seg_off = 0;
                while seg_off < len {
                    let pte = if peer {
                        mmu_v2::make_pte_peer_4k_kind(phys + seg_off, pid, prot, cached, kind)
                    } else {
                        mmu_v2::make_pte_4k_kind(phys + seg_off, true, prot, cached, kind)
                    };
                    let st = write_external_pte(tree, base + cur + seg_off, pte, page_size);
                    if st != status::OK {
                        return Err(st);
                    }
                    seg_off += page_size;
                }
                Ok(())
            },
        )
    };
    result.err().unwrap_or(status::OK)
}

/// Maps all 4 KiB pages of the 3 global GR circular buffers into `tree`.
/// On OOM, unmaps every page mapped during this attempt and returns `false` so
/// the caller can fail the bind while leaving `tree.globals_mapped = false` for retry.
#[inline(never)]
fn map_global_ctx_buffers(tree: &mut SysmemPageTree, globals: &[(u64, u64, u64); 3]) -> bool {
    for (buf_idx, &(va, phys, size)) in globals.iter().enumerate() {
        if va != 0 && phys != 0 && size != 0 {
            let pages = size / PAGE_4K;
            for i in 0..pages {
                if !tree.map_page_4k(
                    va + i * PAGE_4K,
                    phys + i * PAGE_4K,
                    true,
                    Protection::ReadWriteAtomic,
                    true,
                ) {
                    for j in 0..i {
                        tree.unmap_page_4k(va + j * PAGE_4K);
                    }
                    for &(prev_va, prev_phys, prev_size) in &globals[..buf_idx] {
                        if prev_va != 0 && prev_phys != 0 && prev_size != 0 {
                            for j in 0..(prev_size / PAGE_4K) {
                                tree.unmap_page_4k(prev_va + j * PAGE_4K);
                            }
                        }
                    }
                    return false;
                }
            }
        }
    }
    true
}

fn alloc_tree(
    token: u64,
    gpu_id: u32,
    rm_space_id: u64,
) -> Result<&'static mut SysmemPageTree, NvStatus> {
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    // RM rejects registering one underlying space in multiple UVM VA spaces.
    // Returning an existing tree would let duplicate cleanup destroy its owner.
    if rm_space_id == 0
        || trees
            .iter()
            .any(|t| t.active && (t.rm_space_id == rm_space_id || t.token == token))
    {
        return Err(status::INVALID_DEVICE);
    }
    let pos = if let Some(pos) = trees.iter().position(|t| !t.active) {
        pos
    } else {
        trees.push(SysmemPageTree::new()).ok_or(status::NO_MEMORY)?
    };
    let slice = trees.as_mut_slice();
    if slice[pos].init(token, gpu_id) {
        slice[pos].rm_space_id = rm_space_id;
        Ok(&mut slice[pos])
    } else {
        Err(status::NO_MEMORY)
    }
}

#[derive(Clone, Copy)]
struct SemPool {
    active: bool,
    owner: usize,
    base: u64,
    length: u64,
}

impl SemPool {
    const fn empty() -> Self {
        Self {
            active: false,
            owner: 0,
            base: 0,
            length: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct SemPage {
    cpu: *mut c_void,
    pool: u32,
    index: u32,
}

impl SemPage {
    const fn empty() -> Self {
        Self {
            cpu: ptr::null_mut(),
            pool: u32::MAX,
            index: 0,
        }
    }
}

struct SemaphorePoolTable {
    pools: KernelVec<SemPool>,
    pages: KernelVec<SemPage>,
}

impl SemaphorePoolTable {
    const fn new() -> Self {
        Self {
            pools: KernelVec::new(),
            pages: KernelVec::new(),
        }
    }

    fn find_pool(&self, owner: usize, base: u64) -> Option<usize> {
        self.pools
            .iter()
            .position(|p| p.active && p.owner == owner && p.base == base)
    }

    fn alloc(&mut self, owner: usize, base: u64, length: u64) -> NvStatus {
        let count = (length / PAGE_4K) as usize;
        if count == 0 || count > u32::MAX as usize {
            return status::INVALID_ARGUMENT;
        }
        let pool_idx = if let Some(idx) = self.pools.iter().position(|p| !p.active) {
            idx
        } else {
            let Some(idx) = self.pools.push(SemPool::empty()) else {
                return status::NO_MEMORY;
            };
            idx
        };
        let pool_id = pool_idx as u32;
        let mut search = 0usize;
        for allocated in 0..count {
            let mut _phys = 0u64;
            let mut cpu: *mut c_void = ptr::null_mut();
            if unsafe { nv_rs_uvm_alloc_pt_page(&mut _phys, &mut cpu) } != 0 {
                self.free_pool_pages(pool_id);
                return status::NO_MEMORY;
            }
            let entry = SemPage {
                cpu,
                pool: pool_id,
                index: allocated as u32,
            };
            let existing_len = self.pages.len();
            let mut placed = false;
            if search < existing_len {
                let slice = self.pages.as_mut_slice();
                while search < existing_len {
                    if slice[search].pool == u32::MAX {
                        slice[search] = entry;
                        search += 1;
                        placed = true;
                        break;
                    }
                    search += 1;
                }
            }
            if !placed {
                if self.pages.push(entry).is_none() {
                    unsafe { nv_rs_uvm_free_pt_page(cpu) };
                    self.free_pool_pages(pool_id);
                    return status::NO_MEMORY;
                }
                search = self.pages.len();
            }
        }
        self.pools.as_mut_slice()[pool_idx] = SemPool {
            active: true,
            owner,
            base,
            length,
        };
        status::OK
    }

    fn free_pool_pages(&mut self, pool_idx: u32) {
        for slot in self.pages.iter_mut() {
            if slot.pool == pool_idx {
                if !slot.cpu.is_null() {
                    unsafe { nv_rs_uvm_free_pt_page(slot.cpu) };
                }
                *slot = SemPage::empty();
            }
        }
    }

    fn free(&mut self, owner: usize, base: u64) {
        if let Some(pool_idx) = self.find_pool(owner, base) {
            self.free_pool_pages(pool_idx as u32);
            self.pools.as_mut_slice()[pool_idx] = SemPool::empty();
        }
    }

    /// Instead of `free` while a held or kept page tree may map the pool: its pages stay, owned by no file.
    fn disown(&mut self, owner: usize, base: u64) {
        if let Some(pool_idx) = self.find_pool(owner, base) {
            self.pools.as_mut_slice()[pool_idx].owner = KEPT_OWNER;
        }
    }

    fn disown_all_for_owner(&mut self, owner: usize) {
        for pool in self.pools.iter_mut() {
            if pool.active && pool.owner == owner {
                pool.owner = KEPT_OWNER;
            }
        }
    }

    fn free_all_for_owner(&mut self, owner: usize) {
        for pool_idx in 0..self.pools.len() {
            if self.pools.as_slice()[pool_idx].active
                && self.pools.as_slice()[pool_idx].owner == owner
            {
                self.free_pool_pages(pool_idx as u32);
                self.pools.as_mut_slice()[pool_idx] = SemPool::empty();
            }
        }
    }

    fn destroy_all(&mut self) {
        for slot in self.pages.iter() {
            if !slot.cpu.is_null() {
                unsafe { nv_rs_uvm_free_pt_page(slot.cpu) };
            }
        }
        self.pages.clear_and_free();
        self.pools.clear_and_free();
    }
}

static mut SEM_POOLS: SemaphorePoolTable = SemaphorePoolTable::new();
static mut CURRENT_MMAP_VMA: *mut c_void = ptr::null_mut();
static mut CURRENT_UVM_FILE: usize = 0;

/// A registration belongs to one UVM file and one GPU runtime. The temporary
/// retain on a duplicate REGISTER is balanced without retiring existing maps.
/// All accesses hold RM-node then UVM locks, like PAGE_TREES.
#[derive(Clone, Copy)]
struct GpuRegistration {
    owner: usize,
    minor: u8,
    gpu_id: u32,
    epoch: u64,
    references: u32,
}

static mut GPU_REGISTRATIONS: KernelVec<Option<GpuRegistration>> = KernelVec::new();

fn registered_gpu(gpu_id: u32, epoch: u64) -> Option<GpuRegistration> {
    let owner = unsafe { CURRENT_UVM_FILE };
    if owner == 0 || owner == KEPT_OWNER {
        return None;
    }
    unsafe {
        (&*ptr::addr_of!(GPU_REGISTRATIONS))
            .iter()
            .flatten()
            .find(|r| {
                r.owner == owner && r.gpu_id == gpu_id && r.epoch == epoch && r.references != 0
            })
            .copied()
    }
}

/// Pure topology admission under RM-node then UVM locks. Both native opens are
/// already retained by this file; current epochs exclude retired/replaced or
/// quarantined runtimes. Pair caps also require both checked full BAR1 windows,
/// raw DMA addressing and configured peer policy, never just a large BAR size.
fn registered_bar1_peers(gpu_a: u8, gpu_b: u8) -> bool {
    if gpu_a == gpu_b {
        return false;
    }
    let lookup = |minor| unsafe {
        let gpu_id = rmapi_node::gpu_id_of_minor(minor)?;
        let epoch = rmapi_node::uvm_gpu_epoch(gpu_id).ok()?;
        if epoch == 0 {
            return None;
        }
        registered_gpu(gpu_id, epoch).filter(|r| r.minor == minor)
    };
    let (Some(a), Some(b)) = (lookup(gpu_a), lookup(gpu_b)) else {
        return false;
    };
    if a.gpu_id == b.gpu_id {
        return false;
    }
    let caps = unsafe { rmapi_node::pcie_peer_caps(a.gpu_id, b.gpu_id) };
    caps & (1 << 13) != 0 && caps & 3 != 0
}

fn disable_registered_peer_access(gpu_a: u8, gpu_b: u8) -> Result<(), Unavailable> {
    let owner = unsafe { CURRENT_UVM_FILE };
    if owner == 0 || owner == KEPT_OWNER {
        return Err(Unavailable("peer disable requires a live UVM file"));
    }
    let lookup = |minor| unsafe {
        (&*ptr::addr_of!(GPU_REGISTRATIONS))
            .iter()
            .flatten()
            .find(|r| r.owner == owner && r.minor == minor && r.references != 0)
            .copied()
    };
    let a = lookup(gpu_a).ok_or(Unavailable("peer source registration is missing"))?;
    let b = lookup(gpu_b).ok_or(Unavailable("peer target registration is missing"))?;
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    for tree in trees.iter_mut().filter(|t| t.active && t.owner == owner) {
        let target = if tree.gpu_id == a.gpu_id && tree.epoch == a.epoch {
            b
        } else if tree.gpu_id == b.gpu_id && tree.epoch == b.epoch {
            a
        } else {
            continue;
        };
        for index in 0..tree.external.len() {
            let Some(map) = tree.external.as_slice()[index] else {
                continue;
            };
            if map.memory.gpu == target.gpu_id
                && map.owner_epoch == target.epoch
                && matches!(
                    map.memory.backing,
                    nv_rs_core::rmapi::memory::Backing::Video { .. }
                )
                && tree.unmap_external_range(map.range.start, map.range.length())? != status::OK
            {
                return Err(Unavailable("peer mapping retirement was not confirmed"));
            }
        }
    }
    Ok(())
}

fn retain_gpu_registration(minor: u8, gpu_id: u32, epoch: u64) -> NvStatus {
    let owner = unsafe { CURRENT_UVM_FILE };
    if owner == 0
        || owner == KEPT_OWNER
        || gpu_id == 0
        || usize::from(minor) >= nv_rs_core::uvm::va_space::MAX_GPUS
    {
        return status::INVALID_DEVICE;
    }
    let registrations = unsafe { &mut *ptr::addr_of_mut!(GPU_REGISTRATIONS) };
    for registration in registrations.iter_mut().flatten() {
        if registration.owner == owner && registration.minor == minor {
            if registration.gpu_id != gpu_id || registration.epoch != epoch {
                return status::INVALID_STATE;
            }
            let Some(references) = registration.references.checked_add(1) else {
                return status::NO_MEMORY;
            };
            registration.references = references;
            return status::OK;
        }
    }
    // Reserve failure storage before taking a native open reference. Duplicate
    // logical retains above share the one native reference of this file/GPU.
    let position = if let Some(position) = registrations.iter().position(Option::is_none) {
        position
    } else {
        let Some(position) = registrations.push(None) else {
            return status::NO_MEMORY;
        };
        position
    };
    if !unsafe { rmapi_node::uvm_retain_native_gpu(minor, gpu_id, epoch) } {
        return status::INVALID_STATE;
    }
    registrations.as_mut_slice()[position] = Some(GpuRegistration {
        owner,
        minor,
        gpu_id,
        epoch,
        references: 1,
    });
    status::OK
}

fn release_gpu_registration(minor: u8) -> Result<(), Unavailable> {
    let owner = unsafe { CURRENT_UVM_FILE };
    if owner == 0 || owner == KEPT_OWNER {
        return Err(Unavailable("GPU release requires a live UVM file"));
    }
    let registrations = unsafe { &mut *ptr::addr_of_mut!(GPU_REGISTRATIONS) };
    let Some(slot) = registrations.iter_mut().find(|slot| {
        slot.is_some_and(|registration| registration.owner == owner && registration.minor == minor)
    }) else {
        // A completed global runtime retirement may have removed this entry.
        return Ok(());
    };
    let registration = slot.as_mut().unwrap();
    if registration.references > 1 {
        registration.references -= 1;
        return Ok(());
    }
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    for tree in trees
        .iter_mut()
        .filter(|tree| tree.active && tree.owner == owner)
    {
        if tree.gpu_id == registration.gpu_id && tree.epoch == registration.epoch {
            // A held/kept tree can survive core remove_gpu_va_space. Its source
            // registration stays until the runtime confirms whole-GPU stop.
            return Err(Unavailable("registered GPU still owns a page tree"));
        }
        for index in 0..tree.external.len() {
            let Some(map) = tree.external.as_slice()[index] else {
                continue;
            };
            if map.memory.gpu == registration.gpu_id && map.owner_epoch == registration.epoch {
                if tree.unmap_external_range(map.range.start, map.range.length())? != status::OK {
                    return Err(Unavailable("incoming GPU mapping could not be retired"));
                }
            }
        }
    }
    if !unsafe {
        rmapi_node::uvm_release_native_gpu(
            registration.minor,
            registration.gpu_id,
            registration.epoch,
        )
    } {
        return Err(Unavailable("native GPU reference could not be retired"));
    }
    *slot = None;
    Ok(())
}

fn finish_file_gpu_registrations(owner: usize, kept: bool) {
    let registrations = unsafe { &mut *ptr::addr_of_mut!(GPU_REGISTRATIONS) };
    for slot in registrations.iter_mut() {
        if let Some(registration) = slot.as_mut().filter(|r| r.owner == owner) {
            if kept
                || !unsafe {
                    rmapi_node::uvm_release_native_gpu(
                        registration.minor,
                        registration.gpu_id,
                        registration.epoch,
                    )
                }
            {
                // Never attach abandoned references to a reused file address.
                registration.owner = KEPT_OWNER;
            } else {
                *slot = None;
            }
        }
    }
}

fn valid(file: *mut UvmFile) -> bool {
    !file.is_null() && (file as usize).is_multiple_of(mem::align_of::<UvmFile>())
}

/// Kernel UVM backend bridging `va_space::KernelFile` to the 5-level GV100 sysmem page tree
/// and the RM API node.
struct KernelUvmBackend;

impl Backend for KernelUvmBackend {
    fn retain_gpu(
        &mut self,
        uuid: &[u8; 16],
        rm: &RmUserObject,
    ) -> Result<Result<GpuProperties, NvStatus>, Unavailable> {
        if rm.control_fd >= 0 && rm.client != 0 && rm.object != 0 {
            let st =
                unsafe { rmapi_node::uvm_may_use_rm_object(rm.control_fd, rm.client, rm.object) };
            if st != status::OK {
                return Ok(Err(st));
            }
        }
        let Some((minor, gpu_id)) = (unsafe { rmapi_node::lookup_gpu_by_uuid(uuid) }) else {
            return Ok(Err(NvStatus(0x12))); // NV_ERR_GPU_UUID_NOT_FOUND
        };
        let epoch = match unsafe { rmapi_node::uvm_gpu_epoch(gpu_id) } {
            Ok(epoch) => epoch,
            Err(st) => return Ok(Err(st)),
        };
        let st = retain_gpu_registration(minor, gpu_id, epoch);
        if st != status::OK {
            return Ok(Err(st));
        }
        let arch = unsafe { rmapi_node::gpu_arch_of_minor(minor) };
        Ok(Ok(GpuProperties::for_arch(minor, *uuid, arch)))
    }

    fn release_gpu(&mut self, gpu: u8) -> Result<(), Unavailable> {
        release_gpu_registration(gpu)
    }

    fn registered_bar1_peers(&self, gpu_a: u8, gpu_b: u8) -> bool {
        registered_bar1_peers(gpu_a, gpu_b)
    }

    fn disable_peer_access(&mut self, gpu_a: u8, gpu_b: u8) -> Result<(), Unavailable> {
        disable_registered_peer_access(gpu_a, gpu_b)
    }

    fn create_gpu_va_space(
        &mut self,
        gpu: u8,
        rm: &RmUserObject,
    ) -> Result<Result<u64, NvStatus>, Unavailable> {
        let st = unsafe { rmapi_node::uvm_may_use_rm_object(rm.control_fd, rm.client, rm.object) };
        if st != status::OK {
            return Ok(Err(st));
        }
        let token = (u64::from(rm.client) << 32) | u64::from(rm.object);
        let Some(gpu_id) = (unsafe { rmapi_node::gpu_id_of_minor(gpu) }) else {
            return Ok(Err(status::INVALID_DEVICE));
        };
        let epoch = match unsafe { rmapi_node::uvm_gpu_epoch(gpu_id) } {
            Ok(epoch) => epoch,
            Err(st) => return Ok(Err(st)),
        };
        if registered_gpu(gpu_id, epoch).is_none_or(|r| r.minor != gpu) {
            return Ok(Err(status::INVALID_DEVICE));
        }
        let (rm_space_id, bound) =
            match unsafe { rmapi_node::uvm_external_space(gpu_id, rm.client, rm.object) } {
                Ok(identity) => identity,
                Err(st) => return Ok(Err(st)),
            };
        if bound {
            return Ok(Err(status::INVALID_DEVICE));
        }
        let tree = match alloc_tree(token, gpu_id, rm_space_id) {
            Ok(tree) => tree,
            Err(st) => return Ok(Err(st)),
        };
        if epoch != 0 {
            let st = unsafe {
                rmapi_node::uvm_retain_private_space(
                    rm.control_fd,
                    rm.client,
                    rm.object,
                    gpu_id,
                    epoch,
                    &mut tree.private_space,
                )
            };
            if st != status::OK {
                if tree.private_space.is_some() {
                    // Keep the original owner until file release disowns it.
                    // Otherwise semaphore/registration cleanup would miss it.
                    tree.hold = TreeHold::Kept;
                    tree.token = 0;
                } else {
                    tree.destroy();
                }
                return Ok(Err(st));
            }
        }
        Ok(Ok(token))
    }

    fn set_page_directory(&mut self, gpu_va_space: u64) -> Result<NvStatus, Unavailable> {
        let Some(tree) = find_tree(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if tree.root_phys == 0 || !tree.can_map() {
            return Ok(status::INVALID_STATE);
        }
        let (client, handle) = match tree.rm_handle(false) {
            Ok(pair) => pair,
            Err(st) => return Ok(st),
        };
        Ok(unsafe { rmapi_node::set_vaspace_page_directory(client, handle, Some(tree.root_phys)) })
    }

    fn destroy_gpu_va_space(&mut self, gpu_va_space: u64) -> Result<(), Unavailable> {
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(());
        };
        if !tree.source_epoch_matches() {
            return Err(Unavailable("page tree belongs to a different GPU runtime"));
        }
        #[cfg(not(nv_rs_edu_guest))]
        if tree.epoch != 0 {
            tree.retire_native_channels()?;
        }
        if !tree.directory_retired {
            let (client, handle) = tree
                .rm_handle(true)
                .map_err(|_| Unavailable("retained RM address space is unavailable"))?;
            if !tree.retire_external_cache() {
                return Err(Unavailable("page-tree cache retirement failed"));
            }
            let st = unsafe { rmapi_node::set_vaspace_page_directory(client, handle, None) };
            if st != status::OK {
                return Err(Unavailable("page-directory unset was not confirmed"));
            }
            if let Some(tree) = find_tree_mut(gpu_va_space) {
                if !unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) } {
                    return Err(Unavailable("page-tree retirement invalidate failed"));
                }
                if !tree.release_external_backing() {
                    return Err(Unavailable("page-tree allocation release failed"));
                }
                tree.directory_retired = true;
            }
        }
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            if !unsafe { rmapi_node::uvm_release_private_space(&mut tree.private_space, false) } {
                return Err(Unavailable("private RM alias retirement failed"));
            }
            tree.destroy();
        }
        Ok(())
    }

    fn hold_gpu_va_space(&mut self, gpu_va_space: u64) -> Result<(), Unavailable> {
        // A channel in it was not confirmed stopped and may still reach what this tree maps: from now on the file's
        // semaphore pools stay allocated (`semaphore_pool_free`, `nv_rs_uvm_file_release`).
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            if tree.hold == TreeHold::Normal {
                tree.hold = TreeHold::Unstopped;
            }
        }
        Ok(())
    }

    fn keep_gpu_va_space(&mut self, gpu_va_space: u64) -> Result<(), Unavailable> {
        // A channel in it was not confirmed stopped, so the GPU may still walk this tree and reach what it maps: no
        // UNSET, unmap or free, as for a failed UNSET above. Token 0 (no RM client handle is 0) keeps any later
        // lookup or `alloc_tree` from finding it again; `Kept` keeps the file's semaphore pools and every file-wide
        // mapping out of it.
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            tree.token = 0;
            tree.hold = TreeHold::Kept;
        }
        Ok(())
    }

    fn map_external(
        &mut self,
        gpu_va_space: u64,
        memory: &RmUserObject,
        base: u64,
        length: u64,
        offset: u64,
        attributes: &MappingAttributes,
        enabled_peers: u32,
    ) -> Result<NvStatus, Unavailable> {
        let st = unsafe {
            rmapi_node::uvm_may_use_rm_object(memory.control_fd, memory.client, memory.object)
        };
        if st != status::OK {
            return Ok(st);
        }
        let range = match MappingRange::new(base, length, PAGE_4K) {
            Ok(range) => range,
            Err(st) => return Ok(st),
        };
        if offset & (PAGE_4K - 1) != 0 {
            return Ok(status::INVALID_ADDRESS);
        }
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if !tree.can_map() {
            return Ok(status::INVALID_STATE);
        }
        if registered_gpu(tree.gpu_id, tree.epoch).is_none() {
            return Ok(status::INVALID_DEVICE);
        }
        // Includes retained failed attempts which the core never published.
        let st = tree.unmap_external_range(base, length)?;
        if st != status::OK {
            return Ok(st);
        }
        let Some(slot) = tree.external_slot() else {
            return Ok(status::NO_MEMORY);
        };
        let Some((is_video, owner_gpu, _, _, _)) =
            (unsafe { rmapi_node::lookup_memory(memory.client, memory.object) })
        else {
            return Ok(status::INVALID_ARGUMENT);
        };
        let owner_epoch = match unsafe { rmapi_node::uvm_gpu_epoch(owner_gpu) } {
            Ok(epoch) => epoch,
            Err(st) => return Ok(st),
        };
        let Some(owner) = registered_gpu(owner_gpu, owner_epoch) else {
            return Ok(status::INVALID_DEVICE);
        };
        if is_video && owner_gpu != tree.gpu_id && enabled_peers & (1u32 << owner.minor) == 0 {
            return Ok(status::INVALID_DEVICE);
        }
        // Keep this consistent with map_external_pages: peer VRAM is forced
        // uncached; local VRAM requires neither of these sysmem operations.
        let (_, cached) =
            mmu_v2::decode_external_attrs(attributes.mapping_type, attributes.caching_type, false);
        let (cache_on_map, cache_on_unmap) = match unsafe {
            rmapi_node::uvm_external_cache_policy(tree.gpu_id, !is_video && cached)
        } {
            Ok(policy) => policy,
            Err(st) => return Ok(st),
        };
        let object = match unsafe { rmapi_node::retain_uvm_memory(memory.client, memory.object) } {
            Ok(object) => object,
            Err(st) => return Ok(st),
        };
        tree.external.as_mut_slice()[slot] = Some(ExternalMapping {
            range,
            memory: object,
            owner_epoch,
            cache_on_unmap,
        });
        let mut st = if offset
            .checked_add(length)
            .is_none_or(|end| end > object.size)
        {
            status::INVALID_ARGUMENT
        } else if cache_on_map
            && !unsafe { rmapi_node::evict_gpu_cache(tree.gpu_id, tree.epoch, false) }
        {
            status::INVALID_STATE
        } else {
            map_external_pages(tree, slot, memory, offset, attributes)
        };
        if st == status::OK && !unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) } {
            st = status::INVALID_STATE;
        }
        if st != status::OK {
            // Clear the entire attempted range, even if failure occurred inside
            // the current segment or before a sysmem DMA lookup completed.
            let cleanup = tree.unmap_external_range(base, length)?;
            if cleanup != status::OK {
                return Ok(cleanup);
            }
        }
        Ok(st)
    }

    fn unmap_external(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            tree.unmap_external_range(base, length)
        } else {
            Ok(status::OK)
        }
    }

    fn retain_channel(
        &mut self,
        _gpu_va_space: u64,
        _channel: &RmUserObject,
    ) -> Result<Result<ChannelInfo, NvStatus>, Unavailable> {
        Err(Unavailable("use retain_channel_into"))
    }

    fn retain_channel_into(
        &mut self,
        gpu_va_space: u64,
        channel: &RmUserObject,
        out: &mut ChannelInfo,
    ) -> Result<NvStatus, Unavailable> {
        let st = unsafe {
            rmapi_node::uvm_may_use_rm_object(channel.control_fd, channel.client, channel.object)
        };
        if st != status::OK {
            return Ok(st);
        }
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if !tree.can_map() {
            return Ok(status::INVALID_STATE);
        }
        #[cfg(not(nv_rs_edu_guest))]
        if tree.epoch != 0 {
            return Ok(tree.retain_native_channel(channel, out));
        }
        let (runlist_id, group_id, _chid, _inst_addr, ctx_vram, ctx_size) =
            match unsafe { rmapi_node::lookup_channel(channel.client, channel.object) } {
                Ok(found) => found,
                Err(st) => return Ok(st),
            };
        // channel_alloc already wrote the exact GV100 PDB words (0x200..0x20c, 0x298, 0x2a0..)
        // via channel_image::PdbWords using the PageDir committed in set_page_directory.
        out.token = (u64::from(channel.client) << 32) | u64::from(channel.object);
        out.runlist_id = runlist_id;
        out.tsg = Some(group_id);
        if runlist_id == 0 && ctx_vram != 0 && ctx_size != 0 {
            out.resources[0] = ChannelResource {
                id: 0,
                descriptor: ctx_vram,
                alignment: PAGE_4K,
                size: ctx_size,
                page_size: PAGE_4K,
            };
            out.resource_count = 1;
        } else {
            out.resource_count = 0;
        }
        Ok(status::OK)
    }

    fn map_channel_resource_for(
        &mut self,
        channel: u64,
        gpu_va_space: u64,
        resource: &ChannelResource,
        va: u64,
    ) -> Result<NvStatus, Unavailable> {
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        #[cfg(not(nv_rs_edu_guest))]
        if tree.epoch != 0 {
            return Ok(tree.map_native_channel_resource(channel, resource, va));
        }
        let _ = channel;
        self.map_channel_resource(gpu_va_space, resource, va)
    }

    #[inline(never)]
    fn map_channel_resource(
        &mut self,
        gpu_va_space: u64,
        resource: &ChannelResource,
        va: u64,
    ) -> Result<NvStatus, Unavailable> {
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        if !tree.can_map() || tree.epoch != 0 || resource.descriptor == 0 || resource.size == 0 {
            return Ok(status::INVALID_STATE);
        }
        // bit 63 of a GA10x resource address marks system memory (the FECS event buffer)
        let (descriptor, video) = (
            resource.descriptor & !(1u64 << 63),
            resource.descriptor >> 63 == 0,
        );
        let pages = resource.size / PAGE_4K;
        for i in 0..pages {
            if !tree.map_page_4k(
                va + i * PAGE_4K,
                descriptor + i * PAGE_4K,
                video,
                Protection::ReadWriteAtomic,
                true,
            ) {
                return Ok(status::NO_MEMORY);
            }
        }
        Ok(
            if unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) } {
                status::OK
            } else {
                status::INVALID_STATE
            },
        )
    }

    fn unmap_channel_resource(
        &mut self,
        gpu_va_space: u64,
        va: u64,
        size: u64,
    ) -> Result<(), Unavailable> {
        if let Some(tree) = find_tree_mut(gpu_va_space) {
            #[cfg(not(nv_rs_edu_guest))]
            if tree.epoch != 0 {
                return tree.unmap_native_channel_resource(va, size);
            }
            for i in 0..(size / PAGE_4K) {
                tree.unmap_page_4k(va + i * PAGE_4K);
            }
            if !unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) } {
                return Err(Unavailable("channel unmap invalidate failed"));
            }
        } else {
            return Err(Unavailable("channel page tree is missing"));
        }
        Ok(())
    }

    fn bind_channel(
        &mut self,
        channel: u64,
        resources: &[(u32, u64)],
    ) -> Result<NvStatus, Unavailable> {
        #[cfg(not(nv_rs_edu_guest))]
        if let Some(token) = unsafe {
            rmapi_node::uvm_private_channel_tree(*ptr::addr_of!(CURRENT_UVM_FILE) as u64, channel)
        } {
            let tree =
                find_tree_mut(token).ok_or(Unavailable("private channel page tree is missing"))?;
            return Ok(tree.bind_native_channel(channel, resources));
        }
        let client = (channel >> 32) as u32;
        let handle = channel as u32;
        let gpu_id = match unsafe { rmapi_node::channel_gpu_id(client, handle) } {
            Ok(id) => id,
            Err(st) => return Ok(st),
        };
        if unsafe { rmapi_node::uvm_gpu_epoch(gpu_id) } != Ok(0) {
            return Ok(status::INVALID_STATE);
        }
        if let Some(tree) = find_tree_by_client_and_gpu_mut(client, gpu_id) {
            // Map the 3 global GR circular buffers (BUNDLE_CB, PAGEPOOL, ATTRIBUTE_CB)
            // referenced by the saved golden context image once per V2 VA space, before
            // promoting the channel context so OOM leaves channel state untouched and
            // fails the current bind while preserving retry on a later bind.
            if !resources.is_empty() && !tree.globals_mapped {
                let globals = unsafe { rmapi_node::global_ctx_buffers_phys(gpu_id) };
                if !map_global_ctx_buffers(tree, &globals) {
                    unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
                    return Ok(status::NO_MEMORY);
                }
                tree.globals_mapped = true;
            }
        }
        let (st, gpu_id) = unsafe { rmapi_node::bind_channel_context(client, handle, resources) };
        if let Some(tree) = find_tree_by_client_and_gpu_mut(client, gpu_id) {
            unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        }
        Ok(st)
    }

    fn stop_channel(&mut self, channel: u64, immediate: bool) -> Result<ChannelStop, Unavailable> {
        #[cfg(not(nv_rs_edu_guest))]
        if let Some(token) = unsafe {
            rmapi_node::uvm_private_channel_tree(*ptr::addr_of!(CURRENT_UVM_FILE) as u64, channel)
        } {
            let tree =
                find_tree_mut(token).ok_or(Unavailable("private channel page tree is missing"))?;
            return tree.stop_native_channel(channel, immediate);
        }
        let client = (channel >> 32) as u32;
        let handle = channel as u32;
        let gpu = unsafe { rmapi_node::channel_gpu_id(client, handle) }
            .map_err(|_| Unavailable("channel has no retained identity"))?;
        if unsafe { rmapi_node::uvm_gpu_epoch(gpu) } != Ok(0) {
            return Err(Unavailable(
                "native channel has no private retention record",
            ));
        }
        Ok(unsafe { rmapi_node::stop_channel_context(client, handle, immediate) })
    }

    fn release_channel(&mut self, channel: u64) -> Result<(), Unavailable> {
        #[cfg(not(nv_rs_edu_guest))]
        if let Some(token) = unsafe {
            rmapi_node::uvm_private_channel_tree(*ptr::addr_of!(CURRENT_UVM_FILE) as u64, channel)
        } {
            let tree =
                find_tree_mut(token).ok_or(Unavailable("private channel page tree is missing"))?;
            return tree.release_native_channel(channel);
        }
        let gpu = unsafe { rmapi_node::channel_gpu_id((channel >> 32) as u32, channel as u32) }
            .map_err(|_| Unavailable("channel has no retained release identity"))?;
        if unsafe { rmapi_node::uvm_gpu_epoch(gpu) } != Ok(0) {
            return Err(Unavailable(
                "native release has no private retention record",
            ));
        }
        Ok(())
    }

    #[inline(never)]
    fn semaphore_pool_alloc(&mut self, base: u64, length: u64) -> Result<NvStatus, Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
        Ok(table.alloc(owner, base, length))
    }

    fn semaphore_pool_map_kernel(&mut self, _base: u64, _gpu: u8) -> Result<NvStatus, Unavailable> {
        Ok(status::OK)
    }

    #[inline(never)]
    fn semaphore_pool_map_user(
        &mut self,
        base: u64,
        gpu_va_space: u64,
        protection: Protection,
        cached: bool,
    ) -> Result<NvStatus, Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &*ptr::addr_of!(SEM_POOLS) };
        let Some(pool_idx) = table.find_pool(owner, base) else {
            return Ok(status::INVALID_ADDRESS);
        };
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        for slot in table.pages.iter() {
            if slot.pool == pool_idx as u32 {
                let va = base + u64::from(slot.index) * PAGE_4K;
                let dma = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, slot.cpu) };
                if dma == 0 || !tree.map_page_4k(va, dma, false, protection, cached) {
                    return Ok(status::NO_MEMORY);
                }
            }
        }
        unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        Ok(status::OK)
    }

    fn semaphore_pool_unmap_user(
        &mut self,
        base: u64,
        gpu_va_space: u64,
    ) -> Result<(), Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &*ptr::addr_of!(SEM_POOLS) };
        if let Some(pool_idx) = table.find_pool(owner, base) {
            let length = table.pools.as_slice()[pool_idx].length;
            if let Some(tree) = find_tree(gpu_va_space) {
                for i in 0..(length / PAGE_4K) {
                    tree.unmap_page_4k(base + i * PAGE_4K);
                }
                unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
            }
        }
        Ok(())
    }

    fn semaphore_pool_map_cpu(&mut self, base: u64) -> Result<NvStatus, Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let vma = unsafe { *ptr::addr_of!(CURRENT_MMAP_VMA) };
        if vma.is_null() {
            return Ok(status::INVALID_STATE);
        }
        let table = unsafe { &*ptr::addr_of!(SEM_POOLS) };
        let Some(pool_idx) = table.find_pool(owner, base) else {
            return Ok(status::INVALID_ADDRESS);
        };
        for slot in table.pages.iter() {
            if slot.pool == pool_idx as u32 {
                let va = base + u64::from(slot.index) * PAGE_4K;
                if unsafe { nv_rs_uvm_insert_page(vma, va, slot.cpu) } != 0 {
                    return Ok(status::NO_MEMORY);
                }
            }
        }
        Ok(status::OK)
    }

    fn semaphore_pool_free(&mut self, base: u64) -> Result<(), Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(SEM_POOLS) };
        // a held or kept page tree (`hold_gpu_va_space`, `keep_gpu_va_space`) may still map the pool for a channel
        // that was not confirmed stopped
        if keeps_memory(owner) {
            table.disown(owner, base);
        } else {
            table.free(owner, base);
        }
        Ok(())
    }

    fn map_sked_reflected(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        let pages = length / PAGE_4K;
        for i in 0..pages {
            if !tree.map_sked_reflected_4k(base + i * PAGE_4K) {
                return Ok(status::NO_MEMORY);
            }
        }
        unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        Ok(status::OK)
    }

    fn unmap_sked_reflected(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<(), Unavailable> {
        if let Some(tree) = find_tree(gpu_va_space) {
            for i in 0..(length / PAGE_4K) {
                tree.unmap_page_4k(base + i * PAGE_4K);
            }
            unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        }
        Ok(())
    }

    #[inline(never)]
    fn managed_map_cpu_gpu(&mut self, base: u64, length: u64) -> Result<NvStatus, Unavailable> {
        if length == 0 || !length.is_multiple_of(PAGE_4K) || length > MAX_MANAGED_BYTES {
            return Ok(status::NO_MEMORY);
        }
        let vma = unsafe { *ptr::addr_of!(CURRENT_MMAP_VMA) };
        if vma.is_null() {
            return Ok(status::INVALID_STATE);
        }
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
        let slot_idx = if let Some(idx) = table.iter().position(|e| !e.active && !e.pending_free) {
            idx
        } else {
            let Some(idx) = table.push(ManagedRange::empty()) else {
                return Ok(status::NO_MEMORY);
            };
            idx
        };
        let pages = (length / PAGE_4K) as usize;
        let ptr_array = unsafe {
            nv_rs_uvm_kvzalloc(pages.saturating_mul(mem::size_of::<*mut c_void>()))
                .cast::<*mut c_void>()
        };
        if ptr_array.is_null() {
            return Ok(status::NO_MEMORY);
        }
        let on_demand = unsafe { rmapi_node::is_replayable_fault_buffer_enabled() };
        let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
        let mut allocated = 0usize;
        let mut failed = false;
        for i in 0..pages {
            let mut phys = 0u64;
            let mut cpu: *mut c_void = ptr::null_mut();
            if unsafe { nv_rs_uvm_alloc_pt_page(&mut phys, &mut cpu) } != 0 {
                failed = true;
                break;
            }
            unsafe { ptr::write(ptr_array.add(i), cpu) };
            allocated = i + 1;
            let va = base + (i as u64) * PAGE_4K;
            if unsafe { nv_rs_uvm_insert_page(vma, va, cpu) } != 0 {
                failed = true;
                break;
            }
            if !on_demand {
                for tree in trees.iter_mut() {
                    if takes_owner_mappings(tree, owner) {
                        let dma = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
                        if dma == 0
                            || !tree.map_page_4k(va, dma, false, Protection::ReadWriteAtomic, false)
                        {
                            failed = true;
                            break;
                        }
                    }
                }
            }
            if failed {
                break;
            }
        }
        if failed {
            // A published prefix may still be reachable. Transfer ownership to
            // the reserved slot before clearing PTEs, and use the same checked
            // retirement as a complete range. A busy RM lock or failed flush
            // leaves the slot pending rather than freeing pages before the flush.
            let slot = &mut table.as_mut_slice()[slot_idx];
            *slot = ManagedRange {
                active: true,
                pending_free: false,
                owner,
                base,
                pages: allocated as u32,
                cpu_pages: ptr_array,
            };
            free_managed_range_slot(slot, false);
            return Ok(status::NO_MEMORY);
        }
        if !on_demand {
            for tree in trees.iter() {
                if takes_owner_mappings(tree, owner) {
                    if !unsafe { rmapi_node::flush_gpu_tlb_trylock(tree.gpu_id, tree.root_phys) } {
                        TLB_FLUSH_PENDING.store(true, core::sync::atomic::Ordering::Release);
                    }
                }
            }
        }
        table.as_mut_slice()[slot_idx] = ManagedRange {
            active: true,
            pending_free: false,
            owner,
            base,
            pages: pages as u32,
            cpu_pages: ptr_array,
        };
        if on_demand {
            unsafe { nv_rs_uvm_fault_poll_start() };
        }
        Ok(status::OK)
    }

    fn managed_unmap(&mut self, base: u64) -> Result<(), Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
        if let Some(slot) = table
            .iter_mut()
            .find(|e| e.active && e.owner == owner && e.base == base)
        {
            free_managed_range_slot(slot, false);
        }
        Ok(())
    }

    fn semaphore_pool_release(&mut self, addr: u64, payload: u32) -> Result<NvStatus, Unavailable> {
        let owner = unsafe { *ptr::addr_of!(CURRENT_UVM_FILE) };
        let table = unsafe { &*ptr::addr_of!(SEM_POOLS) };
        let Some(pool_idx) = table.pools.iter().position(|p| {
            p.active && p.owner == owner && addr >= p.base && addr + 4 <= p.base + p.length
        }) else {
            return Ok(status::INVALID_ADDRESS);
        };
        let rel = addr - table.pools.as_slice()[pool_idx].base;
        let page_idx = (rel / PAGE_4K) as u32;
        let page_off = (rel % PAGE_4K) as u32;
        for slot in table.pages.iter() {
            if slot.pool == pool_idx as u32 && slot.index == page_idx && !slot.cpu.is_null() {
                unsafe { nv_rs_uvm_write32(slot.cpu, page_off, payload) };
                return Ok(status::OK);
            }
        }
        Ok(status::INVALID_ADDRESS)
    }

    #[inline(never)]
    fn managed_prefetch_gpu(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<NvStatus, Unavailable> {
        if length == 0 {
            return Ok(status::OK);
        }
        let Some(tree) = find_tree_mut(gpu_va_space) else {
            return Ok(status::INVALID_STATE);
        };
        let table = unsafe { &*ptr::addr_of!(MANAGED_RANGES) };
        let tree_owner = tree.owner;
        let pages = length / PAGE_4K;
        for i in 0..pages {
            let Some(va) = i.checked_mul(PAGE_4K).and_then(|d| base.checked_add(d)) else {
                return Ok(status::INVALID_ADDRESS);
            };
            let Some(range) = table.iter().find(|r| {
                r.active
                    && (tree_owner == 0 || r.owner == tree_owner)
                    && va >= r.base
                    && va < r.base.saturating_add(u64::from(r.pages) * PAGE_4K)
            }) else {
                return Ok(status::INVALID_ADDRESS);
            };
            let page_idx = ((va - range.base) / PAGE_4K) as usize;
            if range.cpu_pages.is_null() || page_idx >= range.pages as usize {
                return Ok(status::INVALID_ADDRESS);
            }
            let cpu = unsafe { ptr::read(range.cpu_pages.add(page_idx)) };
            if cpu.is_null() {
                return Ok(status::INVALID_ADDRESS);
            }
            let phys = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
            if phys == 0 {
                return Ok(status::INVALID_ADDRESS);
            }
            if !tree.map_page_4k(va, phys, false, Protection::ReadWriteAtomic, false) {
                return Ok(status::NO_MEMORY);
            }
        }
        unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        Ok(status::OK)
    }

    #[inline(never)]
    fn managed_unmap_gpu(
        &mut self,
        gpu_va_space: u64,
        base: u64,
        length: u64,
    ) -> Result<(), Unavailable> {
        if length == 0 {
            return Ok(());
        }
        if let Some(tree) = find_tree(gpu_va_space) {
            tree.unmap_range(base, length);
            unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) };
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct ManagedRange {
    active: bool,
    pending_free: bool,
    owner: usize,
    base: u64,
    pages: u32,
    cpu_pages: *mut *mut c_void,
}

impl ManagedRange {
    const fn empty() -> Self {
        Self {
            active: false,
            pending_free: false,
            owner: 0,
            base: 0,
            pages: 0,
            cpu_pages: ptr::null_mut(),
        }
    }
}

static mut MANAGED_RANGES: KernelVec<ManagedRange> = KernelVec::new();
static TLB_FLUSH_PENDING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn free_managed_backing_pages(pages: usize, ptr_array: *mut *mut c_void) {
    if !ptr_array.is_null() {
        for i in 0..pages {
            let cpu = unsafe { ptr::read(ptr_array.add(i)) };
            if !cpu.is_null() {
                unsafe { nv_rs_uvm_free_pt_page(cpu) };
            }
        }
        unsafe { nv_rs_uvm_kvfree(ptr_array.cast()) };
    }
}

fn drain_deferred_tlb_and_frees(rmapi_lock_held: bool) {
    let ranges = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
    let has_pending_free = ranges.iter().any(|s| s.pending_free);
    let need_flush =
        TLB_FLUSH_PENDING.load(core::sync::atomic::Ordering::Acquire) || has_pending_free;
    if !need_flush {
        return;
    }
    let trees = unsafe { &*ptr::addr_of!(PAGE_TREES) };
    let mut all_flushed = true;
    for tree in trees.iter() {
        if tree.active {
            let flushed = if rmapi_lock_held {
                unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) }
            } else {
                unsafe { rmapi_node::flush_gpu_tlb_trylock(tree.gpu_id, tree.root_phys) }
            };
            if !flushed {
                all_flushed = false;
            }
        }
    }
    if !all_flushed {
        TLB_FLUSH_PENDING.store(true, core::sync::atomic::Ordering::Release);
        return;
    }
    TLB_FLUSH_PENDING.store(false, core::sync::atomic::Ordering::Release);
    for slot in ranges.iter_mut() {
        if slot.pending_free {
            free_managed_backing_pages(slot.pages as usize, slot.cpu_pages);
            *slot = ManagedRange::empty();
        }
    }
}

fn free_managed_range_slot(slot: &mut ManagedRange, rmapi_lock_held: bool) {
    if !slot.active {
        return;
    }
    let owner = slot.owner;
    let pages = slot.pages as usize;
    let ptr_array = slot.cpu_pages;
    let base = slot.base;
    let trees = unsafe { &*ptr::addr_of!(PAGE_TREES) };
    let total_len = (pages as u64).saturating_mul(PAGE_4K);
    // 1. Unmap both 4 KiB and 2 MiB THP PDE0 entries before flushing TLB.
    for tree in trees.iter() {
        if tree.active && tree.owner == owner {
            tree.unmap_range(base, total_len);
        }
    }
    // 2. Flush GPU TLBs before returning backing host pages to Linux.
    let mut all_flushed = true;
    for tree in trees.iter() {
        if tree.active && tree.owner == owner {
            let flushed = if rmapi_lock_held {
                unsafe { rmapi_node::flush_gpu_tlb(tree.gpu_id, tree.root_phys) }
            } else {
                unsafe { rmapi_node::flush_gpu_tlb_trylock(tree.gpu_id, tree.root_phys) }
            };
            if !flushed {
                all_flushed = false;
            }
        }
    }
    // 3. Free backing host pages only after GPU TLB invalidation has completed.
    //    On lock contention or an unconfirmed invalidate, keep ownership in
    //    this slot (allocation-free) until a later confirmed flush.
    if all_flushed || ptr_array.is_null() {
        free_managed_backing_pages(pages, ptr_array);
        *slot = ManagedRange::empty();
    } else {
        TLB_FLUSH_PENDING.store(true, core::sync::atomic::Ordering::Release);
        slot.active = false;
        slot.pending_free = true;
        slot.owner = 0;
        slot.base = 0;
        unsafe { nv_rs_uvm_schedule_deferred_drain() };
    }
}

fn free_managed_ranges_for_owner(owner: usize, rmapi_lock_held: bool) {
    let table = unsafe { &mut *ptr::addr_of_mut!(MANAGED_RANGES) };
    for slot in table.iter_mut() {
        if slot.active && slot.owner == owner {
            free_managed_range_slot(slot, rmapi_lock_held);
        }
    }
}

/// On-demand `FaultPageMapper` bridging GV100 replayable MMU faults to `MANAGED_RANGES`
/// and active `PAGE_TREES`.
struct ManagedFaultMapper {
    faulting_gpu_id: u32,
}

impl FaultPageMapper for ManagedFaultMapper {
    fn set_faulting_gpu(&mut self, gpu_id: u32) {
        self.faulting_gpu_id = gpu_id;
    }

    fn map_fault_page(&mut self, fault: &CoalescedFault) -> FaultMapResult {
        let va = fault.page_va;
        let table = unsafe { &*ptr::addr_of!(MANAGED_RANGES) };
        let trees_ro = unsafe { &*ptr::addr_of!(PAGE_TREES) };
        let Some(range) = table.iter().find(|r| {
            r.active
                && va >= r.base
                && va < r.base.saturating_add(u64::from(r.pages) * PAGE_4K)
                && trees_ro.iter().any(|t| {
                    t.active
                        && (self.faulting_gpu_id == 0 || t.gpu_id == self.faulting_gpu_id)
                        && (r.owner == 0 || t.owner == 0 || t.owner == r.owner)
                })
        }) else {
            return FaultMapResult::Cancel;
        };
        let page_idx = ((va - range.base) / PAGE_4K) as usize;
        if range.cpu_pages.is_null() || page_idx >= range.pages as usize {
            return FaultMapResult::Cancel;
        }
        let cpu = unsafe { ptr::read(range.cpu_pages.add(page_idx)) };
        if cpu.is_null() {
            return FaultMapResult::Cancel;
        }
        let aligned_va_opt =
            nv_rs_core::uvm::replayable_faults::coalesce_2m_pmd_base(va, range.base, range.pages);

        let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
        let mut mapped_any = false;
        let mut mapped_faulting = false;
        let mut target_pdb = 0u64;
        let mut active_trees = 0u32;
        for tree in trees.iter_mut() {
            if !tree.active {
                continue;
            }
            if self.faulting_gpu_id != 0 && tree.gpu_id != self.faulting_gpu_id {
                continue;
            }
            if range.owner != 0 && tree.owner != 0 && tree.owner != range.owner {
                continue;
            }
            {
                active_trees += 1;
                let is_faulting = self.faulting_gpu_id != 0 && tree.gpu_id == self.faulting_gpu_id;
                // Finding A (integrated / unified-memory THP preservation): if the
                // faulting VA lies inside a 2 MiB-aligned sub-range whose 512 backing
                // pages are DMA-contiguous and 2 MiB-aligned on this GPU, install a single
                // 2 MiB PDE0 entry instead of splitting into 512 x 4 KiB PTEs.
                if let Some(aligned_va) = aligned_va_opt {
                    let base_idx = ((aligned_va - range.base) / PAGE_4K) as usize;
                    let base_cpu = unsafe { ptr::read(range.cpu_pages.add(base_idx)) };
                    if !base_cpu.is_null() {
                        let base_dma = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, base_cpu) };
                        if base_dma != 0 && (base_dma & (PAGE_2M - 1)) == 0 {
                            let mut contiguous = true;
                            for i in 1..512usize {
                                let c = unsafe { ptr::read(range.cpu_pages.add(base_idx + i)) };
                                if c.is_null()
                                    || unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, c) }
                                        != base_dma + (i as u64) * PAGE_4K
                                {
                                    contiguous = false;
                                    break;
                                }
                            }
                            if contiguous {
                                let pte = mmu_v2::make_pte_4k_kind(
                                    base_dma,
                                    false,
                                    Protection::ReadWriteAtomic,
                                    false,
                                    mmu_v2::PTE_KIND_PITCH,
                                );
                                if tree.write_pte_2m(aligned_va, pte) == HugeMapResult::Mapped {
                                    mapped_any = true;
                                    if is_faulting {
                                        mapped_faulting = true;
                                    }
                                    target_pdb = tree.root_phys;
                                    continue;
                                }
                            }
                        }
                    }
                }
                let dma = unsafe { nv_rs_uvm_cpu_to_dma(tree.gpu_id, cpu) };
                if dma != 0 && tree.map_page_4k(va, dma, false, Protection::ReadWriteAtomic, false)
                {
                    mapped_any = true;
                    if is_faulting {
                        mapped_faulting = true;
                    }
                    target_pdb = tree.root_phys;
                }
            }
        }
        let ok = if self.faulting_gpu_id != 0 {
            mapped_faulting
        } else {
            mapped_any
        };
        if !ok {
            return FaultMapResult::Cancel;
        }
        let pdb_phys = if active_trees == 1 { target_pdb } else { 0 };
        FaultMapResult::Mapped { pdb_phys }
    }
}

/// Services pending GV100 replayable MMU faults under `nv_rs_uvm_lock`.
/// Returns the raw fault packet count serviced in this pass.
///
/// # Safety
/// Caller holds `nv_rs_uvm_lock`; `pages_mapped_out` and `replays_out` are optional writable pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_service_replayable_faults(
    pages_mapped_out: *mut u32,
    replays_out: *mut u32,
    cancelled_gpu_id_out: *mut u32,
    cancelled_inst_ptr_out: *mut u64,
    cancelled_va_out: *mut u64,
) -> u32 {
    unsafe {
        if !cancelled_gpu_id_out.is_null() {
            ptr::write(cancelled_gpu_id_out, 0);
        }
        if !cancelled_inst_ptr_out.is_null() {
            ptr::write(cancelled_inst_ptr_out, 0);
        }
        if !cancelled_va_out.is_null() {
            ptr::write(cancelled_va_out, 0);
        }
        let mut mapper = ManagedFaultMapper { faulting_gpu_id: 0 };
        if let Some((summary, cancelled_gpu_id)) =
            rmapi_node::service_replayable_faults(&mut mapper)
        {
            if !pages_mapped_out.is_null() {
                ptr::write(pages_mapped_out, summary.pages_mapped);
            }
            if !replays_out.is_null() {
                ptr::write(
                    replays_out,
                    u32::from(
                        summary.replay_issued
                            != nv_rs_core::uvm::replayable_faults::ReplayType::None,
                    ),
                );
            }
            if let Some(fatal) = summary.first_cancelled {
                if !cancelled_gpu_id_out.is_null() {
                    ptr::write(cancelled_gpu_id_out, cancelled_gpu_id);
                }
                if !cancelled_inst_ptr_out.is_null() {
                    ptr::write(cancelled_inst_ptr_out, fatal.inst_ptr);
                }
                if !cancelled_va_out.is_null() {
                    ptr::write(cancelled_va_out, fatal.page_va);
                }
            }
            summary.raw_fetched
        } else {
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_rs_uvm_file_size() -> usize {
    mem::size_of::<UvmFile>()
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_rs_uvm_file_align() -> usize {
    mem::align_of::<UvmFile>()
}

/// # Safety
/// `file` is exclusive writable storage of `nv_rs_uvm_file_size()` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_init(file: *mut UvmFile) -> i32 {
    unsafe {
        if !valid(file) {
            return EINVAL;
        }
        let src = ptr::addr_of!(EMPTY).cast::<mem::MaybeUninit<u8>>();
        let dst = file.cast::<mem::MaybeUninit<u8>>();
        for i in 0..mem::size_of::<UvmFile>() {
            ptr::write_volatile(dst.add(i), ptr::read_volatile(src.add(i)));
        }
        0
    }
}

/// Returns 0 and writes `size` for a known UVM ioctl, 1 for `UVM_DEINITIALIZE` (no copy),
/// or `-ENOSYS` for an unknown command.
///
/// # Safety
/// `size` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_route_size(command: u32, size: *mut usize) -> i32 {
    unsafe {
        if size.is_null() {
            return EINVAL;
        }
        if command == ioctl::UVM_DEINITIALIZE {
            ptr::write(size, 0);
            return 1;
        }
        match ioctl::route_for_abi(command, configured_uvm_abi()) {
            Some(route) => {
                ptr::write(size, route.size);
                0
            }
            None => ENOSYS,
        }
    }
}

/// # Safety
/// `file` was initialized; `block` holds `length` bytes; `mm_other` is either null or
/// another initialized `UvmFile` distinct from `file`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_ioctl(
    file: *mut UvmFile,
    command: u32,
    block: *mut u8,
    length: usize,
    mm_same: bool,
    mm_other: *mut UvmFile,
) -> i32 {
    unsafe {
        if !valid(file) || (block.is_null() && length != 0) {
            return EINVAL;
        }
        drain_deferred_tlb_and_frees(true);
        let slice = if length == 0 {
            &mut []
        } else {
            slice::from_raw_parts_mut(block, length)
        };
        let other = if !mm_other.is_null() && valid(mm_other) && mm_other != file {
            Some(&mut *mm_other)
        } else {
            None
        };
        let mut backend = KernelUvmBackend;
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = file as usize;
        let rc = match (&mut *file).ioctl(
            &uvm_environment(),
            &mut backend,
            command,
            slice,
            mm_same,
            other,
        ) {
            Ok(rc) => rc,
            Err(_) => EOPNOTSUPP,
        };
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
        rc
    }
}

/// # Safety
/// `offset` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_route_status_offset(command: u32, offset: *mut usize) -> i32 {
    unsafe {
        if offset.is_null() {
            return EINVAL;
        }
        match ioctl::route_for_abi(command, configured_uvm_abi()) {
            Some(route) => {
                ptr::write(offset, route.status);
                0
            }
            None => ENOSYS,
        }
    }
}

/// # Safety
/// `file` was initialized; `vma` is the kernel `struct vm_area_struct *`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_mmap(
    file: *mut UvmFile,
    vma: *mut c_void,
    start: u64,
    end: u64,
    offset: u64,
    shared_rw: bool,
    same_mm: bool,
) -> i32 {
    unsafe {
        if !valid(file) || vma.is_null() {
            return EINVAL;
        }
        *ptr::addr_of_mut!(CURRENT_MMAP_VMA) = vma;
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = file as usize;
        let mut backend = KernelUvmBackend;
        let desc = Vma {
            start,
            end,
            offset,
            shared_rw,
            same_mm,
        };
        let rc = match (&mut *file).mmap(&uvm_environment(), &mut backend, &desc) {
            Ok(rc) => rc,
            Err(_) => EOPNOTSUPP,
        };
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
        *ptr::addr_of_mut!(CURRENT_MMAP_VMA) = ptr::null_mut();
        rc
    }
}

/// # Safety
/// `file` was initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_vma_closed(file: *mut UvmFile, start: u64) {
    unsafe {
        if !valid(file) {
            return;
        }
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = file as usize;
        let mut backend = KernelUvmBackend;
        (&mut *file).vma_closed(&mut backend, start);
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
    }
}

/// # Safety
/// `file` was initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_file_release(file: *mut UvmFile) {
    unsafe {
        if !valid(file) {
            return;
        }
        let owner = file as usize;
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = owner;
        let mut backend = KernelUvmBackend;
        if (&mut *file).release(&mut backend).is_err() {
            // The file storage is about to disappear. Keep every remaining
            // tree and its semaphore backing, with no reusable file/RM token.
            // External backing pins and registrations follow the kept trees.
            let trees = &mut *ptr::addr_of_mut!(PAGE_TREES);
            for tree in trees.iter_mut() {
                if tree.active && tree.owner == owner {
                    tree.token = 0;
                    tree.hold = TreeHold::Kept;
                }
            }
        }
        let pools = &mut *ptr::addr_of_mut!(SEM_POOLS);
        let kept = keeps_memory(owner);
        if kept {
            // a held or kept page tree may still map them (`hold_gpu_va_space`, `keep_gpu_va_space`)
            pools.disown_all_for_owner(owner);
        } else {
            pools.free_all_for_owner(owner);
        }
        // managed pages go only once unmapped from every tree of the file, a kept one included
        free_managed_ranges_for_owner(owner, true);
        if kept {
            let trees = &mut *ptr::addr_of_mut!(PAGE_TREES);
            for tree in trees.iter_mut() {
                if tree.active && tree.hold == TreeHold::Kept && tree.owner == owner {
                    tree.owner = KEPT_OWNER;
                }
            }
        }
        finish_file_gpu_registrations(owner, kept);
        drain_deferred_tlb_and_frees(true);
        *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
    }
}

/// Drains any pending GPU TLB flushes and deferred managed-range page frees
/// scheduled when `vma_closed` contended on `nv_rs_rmapi_lock`.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_node_lock` followed by `nv_rs_uvm_lock`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_drain_deferred_frees() {
    drain_deferred_tlb_and_frees(true);
}

/// Runtime retirement, called under RM-node then UVM locks. Before stop,
/// revoke incoming mappings on other GPUs (including kept/abandoned trees).
/// After verified whole-runtime DMA stop, its own trees can release backing
/// without touching the stopped GPU. Errors keep the target's C/PCI ownership.
///
/// # Safety
/// Caller holds both locks. `stopped` requires the runtime's verified DMA-stop
/// result; an absent runtime or all-ones MMIO is not sufficient evidence.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_retire_gpu_locked(
    gpu_id: u32,
    epoch: u64,
    stopped: bool,
) -> i32 {
    if epoch == 0 {
        return -16;
    }
    let trees = unsafe { &mut *ptr::addr_of_mut!(PAGE_TREES) };
    let mut result = 0;
    for tree in trees.iter_mut() {
        if !tree.active {
            continue;
        }
        if tree.gpu_id == gpu_id && tree.epoch == epoch {
            if stopped {
                if tree.release_external_backing()
                    && unsafe {
                        rmapi_node::uvm_release_private_space(&mut tree.private_space, true)
                    }
                {
                    tree.destroy();
                } else {
                    result = -16;
                }
            }
            continue;
        }
        for index in 0..tree.external.len() {
            let Some(map) = tree.external.as_slice()[index] else {
                continue;
            };
            if map.memory.gpu == gpu_id
                && map.owner_epoch == epoch
                && tree.unmap_external_range(map.range.start, map.range.length()) != Ok(status::OK)
            {
                result = -16;
            }
        }
    }
    if stopped && result == 0 && !unsafe { rmapi_node::uvm_retire_private_gpu(gpu_id, epoch, true) }
    {
        result = -16;
    }
    if stopped && result == 0 {
        let registrations = unsafe { &mut *ptr::addr_of_mut!(GPU_REGISTRATIONS) };
        for slot in registrations.iter_mut() {
            if let Some(registration) = slot.filter(|r| r.gpu_id == gpu_id && r.epoch == epoch) {
                if unsafe {
                    rmapi_node::uvm_release_native_gpu_after_stop(registration.minor, gpu_id, epoch)
                } {
                    *slot = None;
                } else {
                    result = -16;
                }
            }
        }
    }
    result
}

/// Releases all dynamically allocated UVM kernel slabs on module unload.
///
/// # Safety
/// Caller holds `nv_rs_rmapi_node_lock` followed by `nv_rs_uvm_lock` after
/// deregistering `/dev/nvidia-rs-uvm` and stopping fault polling.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nv_rs_uvm_node_cleanup() {
    unsafe {
        // Channel callbacks can retain failed registrations which the portable
        // file never published. Retire them before any file-wide pool can go.
        #[cfg(not(nv_rs_edu_guest))]
        for tree in (&mut *ptr::addr_of_mut!(PAGE_TREES)).iter_mut() {
            if tree.active && tree.epoch != 0 && tree.retire_native_channels().is_err() {
                return;
            }
        }
        let ranges = &mut *ptr::addr_of_mut!(MANAGED_RANGES);
        for slot in ranges.iter_mut() {
            free_managed_range_slot(slot, true);
        }
        drain_deferred_tlb_and_frees(true);
        ranges.clear_and_free();

        (&mut *ptr::addr_of_mut!(SEM_POOLS)).destroy_all();

        let trees = &mut *ptr::addr_of_mut!(PAGE_TREES);
        for tree in trees.iter_mut() {
            if tree.active {
                if !tree.retire_external_cache()
                    || !tree.release_external_backing()
                    || !rmapi_node::uvm_release_private_space(&mut tree.private_space, false)
                {
                    return;
                }
                tree.destroy();
            } else {
                for page in tree.pages.iter() {
                    free_children(page.children);
                }
                tree.pages.clear_and_free();
            }
        }
        trees.clear_and_free();
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
    }
}
