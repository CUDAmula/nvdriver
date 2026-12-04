//! Real page tables, native memory pins and external-map transactions; scripted hardware.
#![allow(dead_code)]
use nv_rs_abi::NvStatus;
use nv_rs_core::rmapi::memory::{
    self, Backing, MappingContext, Object as MemoryObject, OsMemory, OsToken,
};
use nv_rs_core::rmapi::slab::{RmAlloc, SlotStorage, VecStorage};
use nv_rs_core::uvm::external_map::MappingRange;
use nv_rs_core::uvm::gpu_ops::Unavailable;
use nv_rs_core::uvm::ioctl::MappingAttributes;
use nv_rs_core::uvm::va_space::{GpuProperties, Protection, RmUserObject, TreeHold};
use nv_rs_core::uvm::{mmu_v2, mmu_v3, status};
use std::{cell::RefCell, collections::HashMap, ffi::c_void, mem, ptr, slice};
mod kernel_vec;
use kernel_vec::KernelVec;
const PAGE_4K: u64 = 4096;
const PAGE_2M: u64 = 2 * 1024 * 1024;
const KEPT_OWNER: usize = usize::MAX;
#[derive(Clone, Copy, PartialEq, Eq)]
enum HugeMapResult {
    Mapped,
    HasSubtable,
    NoMemory,
}
#[derive(Default)]
struct World {
    events: Vec<&'static str>,
    allocations: HashMap<usize, usize>,
    flush_fail: bool,
    pin_fail: bool,
    vector_fail: bool,
    dma_fail_at: Option<u64>,
    pt_fail_after: Option<usize>,
    pt_allocs: usize,
    epoch_delta: u64,
    retiring: Option<u32>,
}
thread_local! { static WORLD:RefCell<World>=RefCell::new(World::default()); }
fn event(e: &'static str) {
    WORLD.with(|w| w.borrow_mut().events.push(e));
}
fn events() -> Vec<&'static str> {
    WORLD.with(|w| w.borrow().events.clone())
}
struct Host;
struct Slots<T>(Vec<Option<T>>);
struct Values<T>(Vec<T>);
impl RmAlloc for Host {
    type Slots<T> = Slots<T>;
    type Vec<T> = Values<T>;
}
impl<T> SlotStorage<T> for Slots<T> {
    const EMPTY: Self = Self(Vec::new());
    fn as_slice(&self) -> &[Option<T>] {
        &self.0
    }
    fn as_mut_slice(&mut self) -> &mut [Option<T>] {
        &mut self.0
    }
    fn push_none(&mut self) -> Option<usize> {
        if WORLD.with(|w| w.borrow().pin_fail) {
            return None;
        }
        let i = self.0.len();
        self.0.push(None);
        Some(i)
    }
}
impl<T> VecStorage<T> for Values<T> {
    const EMPTY: Self = Self(Vec::new());
    fn as_slice(&self) -> &[T] {
        &self.0
    }
    fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.0
    }
    fn clear(&mut self) {
        self.0.clear();
    }
    fn try_push(&mut self, v: T) -> bool {
        self.0.push(v);
        true
    }
}
struct Classes {
    memory: memory::Table<Host>,
}
struct MockGpus;
impl MockGpus {
    fn facts(&self, gpu: u32) -> Option<nv_rs_core::rmapi::gpu::GpuFacts> {
        let boot0 = match gpu {
            1 | 3 => 0x166000a1,
            2 => 0x174000a1,
            4 => 0x130000a1,
            _ => return None,
        };
        Some(nv_rs_core::rmapi::gpu::GpuFacts::new(boot0, 0, 0, 0))
    }
}
mod ga10x {
    use super::*;
    pub fn gsp_enabled() -> bool {
        true
    }
    pub fn mapping_epoch(gpu: u32) -> Option<u64> {
        if WORLD.with(|w| w.borrow().retiring) == Some(gpu) {
            None
        } else {
            flush_epoch(gpu)
        }
    }
    pub fn flush_epoch(gpu: u32) -> Option<u64> {
        Some(u64::from(gpu) + 10 + WORLD.with(|w| w.borrow().epoch_delta))
    }
}
struct Node {
    gpus: MockGpus,
    classes: Classes,
}
struct KernelOs;
include!("os.inc");
static mut RMAPI_NODE_PTR: *mut Node = ptr::null_mut();
static mut CURRENT_UVM_FILE: usize = 7;
static mut PAGE_TREES: KernelVec<SysmemPageTree> = KernelVec::new();
static mut CURRENT_TREE: *mut SysmemPageTree = ptr::null_mut();
mod rmapi_node {
    use super::*;
    include!("rm.inc");
    pub unsafe fn flush_gpu_tlb(_: u32, _: u64) -> bool {
        event("flush");
        !WORLD.with(|w| w.borrow().flush_fail)
    }
    pub unsafe fn uvm_may_use_rm_object(_: i32, _: u32, _: u32) -> NvStatus {
        status::OK
    }
    pub unsafe fn lookup_gpu_by_uuid(uuid: &[u8; 16]) -> Option<(u8, u32)> {
        (*uuid == [2; 16]).then_some((1, 2))
    }
    pub unsafe fn gpu_arch_of_minor(_: u8) -> u32 {
        0x170
    }
    pub unsafe fn nvlink_link_count(_: u32, _: u32) -> u32 {
        0
    }
    pub unsafe fn ensure_p2p_peer_id(_: u32, _: u32) -> Option<u8> {
        Some(0)
    }
}
mod gsp_route {
    use super::*;
    pub fn ga10x_kind(_: u32, p: u64) -> u64 {
        p
    }
    pub fn ga10x_peer_bar1(_: u32, _: u32, phys: u64, _: u64) -> Option<Result<u64, NvStatus>> {
        Some(Ok(0x100000000 + phys))
    }
}
fn v3_tables(_: u32) -> bool {
    false
}
fn find_tree_mut(_: u64) -> Option<&'static mut SysmemPageTree> {
    unsafe { CURRENT_TREE.as_mut() }
}
struct Backend;
include!("uvm.inc");
unsafe fn nv_rs_uvm_dev_get(_: u32) -> *mut c_void {
    ptr::without_provenance_mut(1)
}
unsafe fn nv_rs_uvm_dev_put(_: *mut c_void) {}
#[unsafe(no_mangle)]
unsafe extern "C" fn nv_rs_uvm_kvzalloc(size: usize) -> *mut c_void {
    if WORLD.with(|w| w.borrow().vector_fail) {
        return ptr::null_mut();
    }
    let layout = std::alloc::Layout::from_size_align(size, 8).unwrap();
    let p = unsafe { std::alloc::alloc_zeroed(layout) };
    WORLD.with(|w| w.borrow_mut().allocations.insert(p as usize, size));
    p.cast()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nv_rs_uvm_kvfree(p: *mut c_void) {
    let size = WORLD.with(|w| w.borrow_mut().allocations.remove(&(p as usize)).unwrap());
    unsafe {
        std::alloc::dealloc(
            p.cast(),
            std::alloc::Layout::from_size_align(size, 8).unwrap(),
        )
    };
}
unsafe fn nv_rs_uvm_alloc_pt_page_for_dev(
    _: *mut c_void,
    dma: *mut u64,
    cpu: *mut *mut c_void,
) -> i32 {
    let fail = WORLD.with(|w| {
        let mut w = w.borrow_mut();
        let i = w.pt_allocs;
        w.pt_allocs += 1;
        w.pt_fail_after.is_some_and(|n| i >= n)
    });
    if fail {
        return -12;
    }
    unsafe {
        let p = nv_rs_uvm_kvzalloc(4096);
        *cpu = p;
        *dma = p as u64;
        if p.is_null() {
            -12
        } else {
            0
        }
    }
}
unsafe fn nv_rs_uvm_free_pt_page_for_dev(_: *mut c_void, p: *mut c_void, _: u64) {
    unsafe { nv_rs_uvm_kvfree(p) }
}
unsafe fn nv_rs_uvm_write64(p: *mut c_void, off: u32, v: u64) {
    event("pte");
    unsafe { p.byte_add(off as usize).cast::<u64>().write(v) }
}
unsafe fn nv_rs_uvm_write32(p: *mut c_void, off: u32, v: u32) {
    unsafe { p.byte_add(off as usize).cast::<u32>().write(v) }
}
unsafe fn nv_rs_rmapi_os_page_dma(_: u32, _: u64, page: u64, out: *mut u64) -> u32 {
    if WORLD.with(|w| w.borrow().dma_fail_at == Some(page)) {
        return 1;
    }
    unsafe {
        *out = 0x20000000 + page * PAGE_4K;
    }
    0
}
fn object(video: bool) -> MemoryObject {
    MemoryObject {
        client: 1,
        handle: 2,
        gpu: 2,
        size: 3 * PAGE_2M,
        p2p: 0,
        duped: false,
        backing: if video {
            Backing::Video {
                offset: 0,
                bytes: 3 * PAGE_2M,
                page: PAGE_2M,
                pte_kind: 0,
                scatter_id: 0,
            }
        } else {
            Backing::System {
                pages: 42,
                contiguous: false,
                cache: 0,
                gpu_cacheable: false,
                kernel_mapped: false,
            }
        },
    }
}
fn request() -> RmUserObject {
    RmUserObject {
        control_fd: 1,
        client: 1,
        object: 2,
    }
}
fn attrs() -> MappingAttributes {
    MappingAttributes {
        gpu_uuid: [0; 16],
        mapping_type: 0,
        caching_type: 0,
        format_type: 0,
        element_bits: 0,
        compression_type: 0,
    }
}
fn with_tree(video: bool, run: impl FnOnce(&mut SysmemPageTree, &mut Node)) {
    WORLD.with(|w| *w.borrow_mut() = World::default());
    let mut node = Node {
        gpus: MockGpus,
        classes: Classes {
            memory: memory::Table::new(),
        },
    };
    node.classes.memory.insert(object(video)).unwrap();
    let mut tree = SysmemPageTree::new();
    unsafe {
        RMAPI_NODE_PTR = &mut node;
        CURRENT_TREE = &mut tree;
    }
    assert!(tree.init(1, 1));
    assert_eq!(unsafe { rmapi_node::uvm_gpu_epoch(0) }, Ok(0));
    assert_eq!(unsafe { rmapi_node::uvm_gpu_epoch(4) }, Ok(0));
    assert_eq!(
        unsafe { rmapi_node::uvm_gpu_epoch(999) },
        Err(status::INVALID_DEVICE)
    );
    run(&mut tree, &mut node);
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.flush_fail = false;
        w.vector_fail = false;
        w.pin_fail = false;
    });
    assert!(tree.release_external_backing());
    tree.destroy();
    assert!(WORLD.with(|w| w.borrow().allocations.is_empty()));
    unsafe {
        RMAPI_NODE_PTR = ptr::null_mut();
        CURRENT_TREE = ptr::null_mut();
    }
}
fn raw_pde(tree: &SysmemPageTree, va: u64) -> u64 {
    let (i3, i2, i1, i0, _) = tree.indices(va);
    let p2 = tree.find_child(tree.pde3(va).unwrap(), i3).unwrap();
    let p1 = tree.find_child(p2, i2).unwrap();
    let p0 = tree.find_child(p1, i1).unwrap();
    unsafe {
        tree.pages.as_slice()[p0]
            .cpu
            .byte_add(usize::from(i0) * 16)
            .cast::<u64>()
            .read()
    }
}
fn raw_small_pte(tree: &SysmemPageTree, va: u64) -> u64 {
    let (i3, i2, i1, i0, ip) = tree.indices(va);
    let p2 = tree.find_child(tree.pde3(va).unwrap(), i3).unwrap();
    let p1 = tree.find_child(p2, i2).unwrap();
    let p0 = tree.find_child(p1, i1).unwrap();
    let pt = tree.find_child(p0, i0).unwrap();
    unsafe {
        tree.pages.as_slice()[pt]
            .cpu
            .byte_add(usize::from(ip) * 8)
            .cast::<u64>()
            .read()
    }
}
fn check_peer_graph_retirement() {
    WORLD.with(|w| *w.borrow_mut() = World::default());
    let mut node = Node {
        gpus: MockGpus,
        classes: Classes {
            memory: memory::Table::new(),
        },
    };
    node.classes.memory.insert(object(true)).unwrap();
    unsafe {
        RMAPI_NODE_PTR = &mut node;
        CURRENT_UVM_FILE = 7;
    }
    for gpu in [1, 3, 2] {
        let mut tree = SysmemPageTree::new();
        assert!(tree.init(u64::from(gpu), gpu));
        unsafe {
            CURRENT_TREE = &mut tree;
        }
        assert_eq!(
            Backend.map_external(u64::from(gpu), &request(), PAGE_2M, PAGE_2M, 0, &attrs()),
            Ok(status::OK)
        );
        if gpu == 3 {
            tree.hold = TreeHold::Kept;
            tree.owner = usize::MAX;
            tree.token = 0;
        }
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES)).push(tree).unwrap();
        }
    }
    unsafe {
        CURRENT_TREE = ptr::null_mut();
    }
    let obj = node.classes.memory.remove(1, 2).unwrap();
    WORLD.with(|w| w.borrow_mut().flush_fail = true);
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 12, false) }, -16);
    let maps = || unsafe {
        (&*ptr::addr_of!(PAGE_TREES))
            .iter()
            .map(|t| t.external.iter().flatten().count())
            .sum::<usize>()
    };
    assert_eq!(maps(), 3);
    assert!(node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
    WORLD.with(|w| w.borrow_mut().flush_fail = false);
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 99, true) }, 0);
    assert_eq!(maps(), 3); // an old/wrong epoch cannot consume a replacement
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 12, false) }, 0);
    assert_eq!(maps(), 1); // own mappings remain until DMA stop
    assert!(node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 12, true) }, 0);
    assert_eq!(maps(), 0);
    assert!(!node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
    for gpu in [1, 3] {
        assert_eq!(
            unsafe { nv_rs_uvm_retire_gpu_locked(gpu, u64::from(gpu) + 10, true) },
            0
        );
    }
    unsafe {
        (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear_and_free();
        RMAPI_NODE_PTR = ptr::null_mut();
    }
    assert!(WORLD.with(|w| w.borrow().allocations.is_empty()));
}
fn check_file_owner_lookup() {
    let mut node = Node {
        gpus: MockGpus,
        classes: Classes {
            memory: memory::Table::new(),
        },
    };
    unsafe {
        RMAPI_NODE_PTR = &mut node;
    }

    for owner in [7, 8] {
        unsafe {
            CURRENT_UVM_FILE = owner;
        }
        let mut tree = SysmemPageTree::new();
        assert!(tree.init(99, 1));
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES)).push(tree).unwrap();
        }
    }
    for owner in [7, 8] {
        unsafe {
            CURRENT_UVM_FILE = owner;
        }
        assert_eq!(global_find_tree_mut(99).unwrap().owner, owner);
    }
    unsafe {
        CURRENT_UVM_FILE = 0;
    }
    assert!(global_find_tree_mut(99).is_none());
    unsafe {
        for t in (&mut *ptr::addr_of_mut!(PAGE_TREES)).iter_mut() {
            t.destroy();
        }
        (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear_and_free();
        CURRENT_UVM_FILE = 7;
        RMAPI_NODE_PTR = ptr::null_mut();
    }
    assert!(WORLD.with(|w| w.borrow().allocations.is_empty()));
}
fn check_file_gpu_registrations() {
    WORLD.with(|w| *w.borrow_mut() = World::default());
    let mut node = Node {
        gpus: MockGpus,
        classes: Classes {
            memory: memory::Table::new(),
        },
    };
    node.classes.memory.insert(object(true)).unwrap();
    unsafe {
        RMAPI_NODE_PTR = &mut node;
        CURRENT_UVM_FILE = 7;
    }
    WORLD.with(|w| w.borrow_mut().vector_fail = true);
    assert_eq!(retain_gpu_registration(1, 2, 12), status::NO_MEMORY);
    WORLD.with(|w| w.borrow_mut().vector_fail = false);
    assert_eq!(retain_gpu_registration(32, 2, 12), status::INVALID_DEVICE);
    assert_eq!(
        Backend
            .retain_gpu(&[2; 16], &request())
            .unwrap()
            .unwrap()
            .id,
        1
    );
    assert_eq!(retain_gpu_registration(1, 2, 13), status::INVALID_STATE);
    WORLD.with(|w| w.borrow_mut().retiring = Some(2));
    assert_eq!(
        Backend
            .retain_gpu(&[2; 16], &request())
            .unwrap()
            .unwrap_err(),
        status::INVALID_STATE
    );
    WORLD.with(|w| w.borrow_mut().retiring = None);
    unsafe {
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).as_mut_slice()[0]
            .as_mut()
            .unwrap()
            .references = u32::MAX;
    }
    assert_eq!(retain_gpu_registration(1, 2, 12), status::NO_MEMORY);
    unsafe {
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).as_mut_slice()[0]
            .as_mut()
            .unwrap()
            .references = 1;
    }
    assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
    for (owner, source) in [(7, 1), (8, 3)] {
        unsafe {
            CURRENT_UVM_FILE = owner;
        }
        if owner == 8 {
            assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
        }
        let mut tree = SysmemPageTree::new();
        assert!(tree.init(source, source as u32));
        unsafe {
            CURRENT_TREE = &mut tree;
        }
        assert_eq!(
            Backend.map_external(source, &request(), PAGE_2M, PAGE_2M, 0, &attrs()),
            Ok(status::OK)
        );
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES)).push(tree).unwrap();
        }
    }
    unsafe {
        CURRENT_UVM_FILE = 7;
        CURRENT_TREE = ptr::null_mut();
    }
    let maps = || unsafe {
        (&*ptr::addr_of!(PAGE_TREES))
            .iter()
            .map(|t| t.external.iter().flatten().count())
            .sum::<usize>()
    };
    let refs = || unsafe {
        (&*ptr::addr_of!(GPU_REGISTRATIONS))
            .iter()
            .flatten()
            .map(|r| r.references)
            .sum::<u32>()
    };
    // Duplicate REGISTER cleanup drops only the temporary reference.
    assert_eq!(Backend.release_gpu(1), Ok(()));
    assert_eq!(refs(), 2);
    assert_eq!(maps(), 2);
    WORLD.with(|w| w.borrow_mut().flush_fail = true);
    assert!(release_gpu_registration(1).is_err());
    assert_eq!(refs(), 2);
    assert_eq!(maps(), 2);
    WORLD.with(|w| w.borrow_mut().flush_fail = false);
    assert_eq!(release_gpu_registration(1), Ok(()));
    assert_eq!(refs(), 1);
    assert_eq!(maps(), 1); // the other file still owns its incoming mapping
    finish_file_gpu_registrations(8, true);
    unsafe {
        let tree = &mut (&mut *ptr::addr_of_mut!(PAGE_TREES)).as_mut_slice()[1];
        tree.owner = KEPT_OWNER;
        tree.token = 0;
        tree.hold = TreeHold::Kept;
        CURRENT_UVM_FILE = 8;
    }
    // Reusing a file address cannot acquire or release the abandoned reference.
    assert_eq!(release_gpu_registration(1), Ok(()));
    assert_eq!(refs(), 1);
    assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
    assert_eq!(refs(), 2);
    finish_file_gpu_registrations(8, false);
    assert_eq!(refs(), 1);
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 12, false) }, 0);
    assert_eq!(maps(), 0);
    assert_eq!(refs(), 1); // retained until verified whole-GPU stop
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 99, true) }, 0);
    assert_eq!(refs(), 1);
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 12, true) }, 0);
    assert_eq!(refs(), 0);
    // A kept source tree also retains its own final registration.
    unsafe {
        CURRENT_UVM_FILE = 7;
    }
    assert_eq!(retain_gpu_registration(0, 1, 11), status::OK);
    assert!(release_gpu_registration(0).is_err());
    assert_eq!(refs(), 1);
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(1, 11, true) }, 0);
    assert_eq!(refs(), 0);
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(3, 13, true) }, 0);
    unsafe {
        (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear_and_free();
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
        RMAPI_NODE_PTR = ptr::null_mut();
    }
    assert!(WORLD.with(|w| w.borrow().allocations.is_empty()));
}

fn main() {
    check_peer_graph_retirement();
    check_file_owner_lookup();
    check_file_gpu_registrations();
    // Real 2 MiB leaf: invalid partial split performs no write/flush; aligned
    // middle split retains two pins after the user's original handle closes.
    with_tree(true, |tree, node| {
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_2M, 0, &attrs()),
            Ok(status::OK)
        );
        assert_eq!(
            tree.external.as_slice()[0].unwrap().range.page_size,
            PAGE_2M
        );
        assert_ne!(raw_pde(tree, 2 * PAGE_2M), 0);
        let before = events().len();
        assert_eq!(
            tree.unmap_external_range(PAGE_2M + 4096, 4096),
            Ok(status::INVALID_ADDRESS)
        );
        assert_eq!(events().len(), before);
        let obj = node.classes.memory.remove(1, 2).unwrap();
        assert!(node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
        assert_eq!(
            tree.unmap_external_range(2 * PAGE_2M, PAGE_2M),
            Ok(status::OK)
        );
        assert_eq!(raw_pde(tree, 2 * PAGE_2M), 0);
        assert_ne!(raw_pde(tree, PAGE_2M), 0);
        assert_ne!(raw_pde(tree, 3 * PAGE_2M), 0);
        assert_eq!(tree.external.iter().flatten().count(), 2);
        assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_2M), Ok(status::OK));
        assert!(node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
        assert_eq!(
            tree.unmap_external_range(3 * PAGE_2M, PAGE_2M),
            Ok(status::OK)
        );
        assert!(!node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
    });
    // Failed invalidate keeps the original span and allocation; retry releases
    // system pages once, after the flush, even without a live user handle.
    with_tree(false, |tree, node| {
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_4K, 0, &attrs()),
            Ok(status::OK)
        );
        let obj = node.classes.memory.remove(1, 2).unwrap();
        WORLD.with(|w| w.borrow_mut().flush_fail = true);
        assert!(tree
            .unmap_external_range(PAGE_2M + PAGE_4K, PAGE_4K)
            .is_err());
        assert_eq!(tree.external.iter().flatten().count(), 1);
        assert_eq!(
            tree.external.as_slice()[0].unwrap().range.length(),
            3 * PAGE_4K
        );
        assert!(node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
        assert!(!events().contains(&"free_pages"));
        WORLD.with(|w| w.borrow_mut().flush_fail = false);
        assert_eq!(
            tree.unmap_external_range(PAGE_2M, 3 * PAGE_4K),
            Ok(status::OK)
        );
        let e = events();
        assert_eq!(e.iter().filter(|&&s| s == "free_pages").count(), 1);
        assert!(
            e.iter().rposition(|&s| s == "flush").unwrap()
                < e.iter().position(|&s| s == "free_pages").unwrap()
        );
    });
    // Failed sysmem DMA lookup after a prefix: failed cleanup is retained and
    // a later overlapping map must retire it before publishing a replacement.
    with_tree(false, |tree, node| {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.dma_fail_at = Some(1);
            w.flush_fail = true;
        });
        assert!(Backend
            .map_external(1, &request(), PAGE_2M, 3 * PAGE_4K, 0, &attrs())
            .is_err());
        assert_eq!(tree.external.iter().flatten().count(), 1);
        assert!(node
            .classes
            .memory
            .has_backing_ref(2, object(false).backing));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.dma_fail_at = None;
            w.flush_fail = false;
        });
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_4K, 0, &attrs()),
            Ok(status::OK)
        );
        assert_eq!(tree.external.iter().flatten().count(), 1);
    });
    // Existing small tables choose uniform 4 KiB mappings rather than silently
    // mixing leaf sizes. A valid small-page unmap really clears that PTE.
    with_tree(true, |tree, _| {
        assert!(tree.map_page_4k(PAGE_2M, 0x1000, true, Protection::ReadWrite, false));
        tree.unmap_range(PAGE_2M, PAGE_2M);
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_2M, 0, &attrs()),
            Ok(status::OK)
        );
        assert_eq!(
            tree.external.as_slice()[0].unwrap().range.page_size,
            PAGE_4K
        );
        assert_ne!(raw_small_pte(tree, PAGE_2M + PAGE_4K), 0);
        assert_eq!(
            tree.unmap_external_range(PAGE_2M + PAGE_4K, PAGE_4K),
            Ok(status::OK)
        );
        assert_eq!(raw_small_pte(tree, PAGE_2M + PAGE_4K), 0);
        assert_ne!(raw_small_pte(tree, PAGE_2M), 0);
        assert_ne!(raw_small_pte(tree, PAGE_2M + 2 * PAGE_4K), 0);
    });
    // Pin/record OOM and page-table OOM cannot publish an unowned PTE.
    with_tree(true, |tree, _| {
        WORLD.with(|w| w.borrow_mut().vector_fail = true);
        let before = events().len();
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, PAGE_2M, 0, &attrs()),
            Ok(status::NO_MEMORY)
        );
        assert_eq!(events().len(), before);
        assert_eq!(tree.external.iter().flatten().count(), 0);
    });
    with_tree(true, |tree, _| {
        WORLD.with(|w| w.borrow_mut().pin_fail = true);
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, PAGE_2M, 0, &attrs()),
            Ok(status::NO_MEMORY)
        );
        assert_eq!(tree.external.iter().flatten().count(), 0);
    });
    with_tree(false, |tree, node| {
        WORLD.with(|w| w.borrow_mut().pt_fail_after = Some(5));
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M - PAGE_4K, 3 * PAGE_4K, 0, &attrs()),
            Ok(status::NO_MEMORY)
        );
        assert_eq!(tree.external.iter().flatten().count(), 0);
        let obj = node.classes.memory.remove(1, 2).unwrap();
        assert!(!node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
    });
    with_tree(true, |tree, _| {
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_2M, 0, &attrs()),
            Ok(status::OK)
        );
        WORLD.with(|w| w.borrow_mut().pin_fail = true);
        let before = events().len();
        assert_eq!(
            tree.unmap_external_range(2 * PAGE_2M, PAGE_2M),
            Ok(status::NO_MEMORY)
        );
        assert_eq!(events().len(), before);
        assert_ne!(raw_pde(tree, 2 * PAGE_2M), 0);
        assert_eq!(tree.external.iter().flatten().count(), 1);
    });
    // Old runtime identities and retirement admission cannot modify PTEs.
    with_tree(true, |tree, _| {
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, PAGE_2M, 0, &attrs()),
            Ok(status::OK)
        );
        let before = events().len();
        WORLD.with(|w| w.borrow_mut().epoch_delta = 100);
        assert_eq!(
            Backend.map_external(1, &request(), 2 * PAGE_2M, PAGE_2M, 0, &attrs()),
            Ok(status::INVALID_STATE)
        );
        assert!(tree.unmap_external_range(PAGE_2M, PAGE_2M).is_err());
        assert!(!tree.write_pte_4k(PAGE_2M, 1));
        assert_eq!(events().len(), before);
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.epoch_delta = 0;
            w.retiring = Some(2);
        });
        assert_eq!(
            Backend.map_external(1, &request(), 2 * PAGE_2M, PAGE_2M, 0, &attrs()),
            Ok(status::INVALID_STATE)
        );
        WORLD.with(|w| w.borrow_mut().retiring = Some(1));
        assert_eq!(
            Backend.map_external(1, &request(), 2 * PAGE_2M, PAGE_2M, 0, &attrs()),
            Ok(status::INVALID_STATE)
        );
        assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_2M), Ok(status::OK));
        WORLD.with(|w| w.borrow_mut().retiring = None);
    });
    println!("external mapping production fixtures passed: pins, close-before-unmap, real 2M/4K walker, split, invalidate failure/retry, partial DMA/PT failure, allocation OOM, overlapping replacement, incoming graph/kept-tree retirement, runtime identity, file ownership and registration retain/release/abandonment");
}
