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
// This fixture owns external allocations only. Actual channel state and fault
// boundaries are exercised by verify_channel_callbacks.py.
mod channel_callbacks {
    pub struct Channels;
    impl Channels {
        pub const fn new() -> Self {
            Self
        }
        pub fn clear(&mut self) {}
    }
}
impl SysmemPageTree {
    fn retire_native_channels(&mut self) -> Result<(), Unavailable> {
        Ok(())
    }
}
include!("location_oracle.inc");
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
    cache_fail: bool,
    native_cache_fail: bool,
    native_gpu_hold_fail: bool,
    native_gpu_release_fail: bool,
    native_gpu_opens: HashMap<u32, u32>,
    native_gpu_hold_calls: usize,
    native_gpu_release_calls: usize,
    pin_fail: bool,
    vector_fail: bool,
    dma_fail_at: Option<u64>,
    pt_fail_after: Option<usize>,
    pt_allocs: usize,
    epoch_delta: u64,
    peer_caps: u32,
    retiring: Option<u32>,
    spaces: HashMap<(u32, u32), (u32, u64, bool)>,
    next_private: u32,
    private_dup_fail: bool,
    private_dup_pending: bool,
    private_free_fail: bool,
    private_retire_fail: bool,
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
    fn gpu_id_of_minor(&self, minor: u32) -> Option<u32> {
        (minor < 3).then_some(minor + 1)
    }
    fn release(&mut self, minor: u32) -> Option<u32> {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            let count = w
                .native_gpu_opens
                .get_mut(&minor)
                .expect("retained native GPU");
            assert!(*count > 0);
            *count -= 1;
            (*count == 0).then_some(minor + 1)
        })
    }
    fn facts(&self, gpu: u32) -> Option<nv_rs_core::rmapi::gpu::GpuFacts> {
        let boot0 = match gpu {
            1 | 3 => 0x166000a1,
            2 => 0x174000a1,
            4 => 0x130000a1,
            5 => 0x190000a1,
            6 => 0x180000a1,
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
    pub fn stopped_epoch_matches(gpu: u32, epoch: u64) -> bool {
        // Slot-state checks execute separately in the production retirement fixture.
        epoch != 0 && flush_epoch(gpu) == Some(epoch)
    }
}
struct Node {
    gpus: MockGpus,
    classes: Classes,
}
impl Node {
    fn gpu_open(&mut self, minor: u32) -> Result<(), i32> {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.native_gpu_hold_calls += 1;
            if w.native_gpu_hold_fail {
                return Err(-16);
            }
            *w.native_gpu_opens.entry(minor).or_default() += 1;
            Ok(())
        })
    }
}
unsafe fn nv_rs_rmapi_gpu_release(node: *mut Node, minor: u32) -> i32 {
    let fail = WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.native_gpu_release_calls += 1;
        w.native_gpu_release_fail
    });
    if fail {
        return -16;
    }
    unsafe { (*node).gpus.release(minor) };
    0
}
impl Classes {
    // The native class validation itself is exercised by the core RM tests.
    fn external_space_identity(&self, client: u32, handle: u32, gpu: u32) -> Result<u64, NvStatus> {
        WORLD.with(|w| {
            let w = w.borrow();
            let (owner, id, _) = w
                .spaces
                .get(&(client, handle))
                .ok_or(status::INVALID_DEVICE)?;
            if *owner != gpu {
                return Err(nv_rs_core::rmapi::status::OTHER_DEVICE_FOUND);
            }
            Ok(*id)
        })
    }
    fn page_directory(&self, client: u32, handle: u32) -> Option<()> {
        WORLD
            .with(|w| {
                w.borrow()
                    .spaces
                    .get(&(client, handle))
                    .is_some_and(|s| s.2)
            })
            .then_some(())
    }
}
struct KernelOs;
include!("os.inc");
static mut RMAPI_NODE_PTR: *mut Node = ptr::null_mut();
static mut CURRENT_UVM_FILE: usize = 7;
static mut PAGE_TREES: KernelVec<SysmemPageTree> = KernelVec::new();
static mut CURRENT_TREE: *mut SysmemPageTree = ptr::null_mut();
mod rmapi_node {
    use super::*;
    #[derive(Clone, Copy)]
    pub struct PrivateUvmSpace {
        pub client: u32,
        pub handle: u32,
        pub gpu: u32,
        pub epoch: u64,
        pub identity: u64,
    }
    pub unsafe fn uvm_retain_private_space(
        _: i32,
        c: u32,
        h: u32,
        gpu: u32,
        epoch: u64,
        held: &mut Option<PrivateUvmSpace>,
    ) -> NvStatus {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            let (_, identity, _) = w.spaces[&(c, h)];
            w.next_private += 1;
            let handle = w.next_private;
            let client = u32::MAX - 1;
            if !w.private_dup_fail || w.private_dup_pending {
                w.spaces.insert((client, handle), (gpu, identity, false));
                *held = Some(PrivateUvmSpace {
                    client,
                    handle,
                    gpu,
                    epoch,
                    identity,
                });
            }
            if w.private_dup_fail {
                status::INVALID_STATE
            } else {
                status::OK
            }
        })
    }
    pub unsafe fn uvm_private_space_handle(
        h: &PrivateUvmSpace,
        gpu: u32,
        epoch: u64,
        retiring: bool,
    ) -> Result<(u32, u32, u64), NvStatus> {
        if h.gpu != gpu
            || h.epoch != epoch
            || (if retiring {
                ga10x::flush_epoch(gpu)
            } else {
                ga10x::mapping_epoch(gpu)
            }) != Some(epoch)
        {
            return Err(status::INVALID_STATE);
        }
        WORLD.with(|w| {
            let w = w.borrow();
            let (_, identity, _) = w
                .spaces
                .get(&(h.client, h.handle))
                .ok_or(status::INVALID_STATE)?;
            if *identity != h.identity {
                return Err(status::INVALID_STATE);
            }
            Ok((h.client, h.handle, *identity))
        })
    }
    pub unsafe fn uvm_release_private_space(
        held: &mut Option<PrivateUvmSpace>,
        stopped: bool,
    ) -> bool {
        if held.is_none() {
            return true;
        }
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            if w.private_free_fail && !stopped {
                return false;
            }
            let h = held.take().unwrap();
            w.spaces.remove(&(h.client, h.handle));
            true
        })
    }
    pub unsafe fn uvm_retire_private_gpu(_: u32, _: u64, _: bool) -> bool {
        !WORLD.with(|w| w.borrow().private_retire_fail)
    }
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
    pub unsafe fn gpu_id_of_minor(minor: u8) -> Option<u32> {
        (minor < 3).then_some(u32::from(minor) + 1)
    }
    pub unsafe fn pcie_peer_caps(a: u32, b: u32) -> u32 {
        assert!(a != b && a != 0 && b != 0);
        WORLD.with(|w| w.borrow().peer_caps)
    }
    pub unsafe fn set_vaspace_page_directory(
        client: u32,
        handle: u32,
        root: Option<u64>,
    ) -> NvStatus {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            let Some((_, identity, _)) = w.spaces.get(&(client, handle)).copied() else {
                return status::INVALID_STATE;
            };
            for (_, id, bound) in w.spaces.values_mut() {
                if *id == identity {
                    *bound = root.is_some();
                }
            }
            w.events.push(if root.is_some() { "set" } else { "unset" });
            status::OK
        })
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
    pub fn ga10x_cache_evict(gpu: u32, peer: bool) -> Option<bool> {
        assert!(!peer, "current external peer PTEs are uncached");
        event(if gpu == 1 {
            "cache-turing"
        } else {
            "cache-ampere"
        });
        Some(!WORLD.with(|w| w.borrow().cache_fail))
    }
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
fn find_tree_mut(token: u64) -> Option<&'static mut SysmemPageTree> {
    unsafe {
        if CURRENT_TREE.is_null() {
            global_find_tree_mut(token)
        } else {
            CURRENT_TREE.as_mut()
        }
    }
}
fn find_tree(token: u64) -> Option<&'static SysmemPageTree> {
    unsafe {
        if CURRENT_TREE.is_null() {
            global_find_tree(token)
        } else {
            CURRENT_TREE.as_ref()
        }
    }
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
    with_tree_on(video, 1, run);
}
fn with_tree_on(video: bool, gpu: u32, run: impl FnOnce(&mut SysmemPageTree, &mut Node)) {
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
    assert!(tree.init(1, gpu));
    assert_eq!(retain_gpu_registration(0, 1, 11), status::OK);
    assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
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
        w.cache_fail = false;
        w.vector_fail = false;
        w.pin_fail = false;
    });
    assert!(tree.release_external_backing());
    tree.destroy();
    unsafe {
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
    }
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
    for gpu in [1, 2, 3] {
        assert_eq!(
            retain_gpu_registration((gpu - 1) as u8, gpu, u64::from(gpu) + 10),
            status::OK
        );
    }
    for gpu in [1, 3, 2] {
        let mut tree = SysmemPageTree::new();
        assert!(tree.init(u64::from(gpu), gpu));
        unsafe {
            CURRENT_TREE = &mut tree;
        }
        assert_eq!(
            Backend.map_external(
                u64::from(gpu),
                &request(),
                PAGE_2M,
                PAGE_2M,
                0,
                &attrs(),
                u32::MAX
            ),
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
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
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
        assert_eq!(
            retain_gpu_registration((source - 1) as u8, source as u32, source + 10),
            status::OK
        );
        let mut tree = SysmemPageTree::new();
        assert!(tree.init(source, source as u32));
        unsafe {
            CURRENT_TREE = &mut tree;
        }
        assert_eq!(
            Backend.map_external(source, &request(), PAGE_2M, PAGE_2M, 0, &attrs(), u32::MAX),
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
            .filter(|r| r.gpu_id == 2)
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
    assert!(release_gpu_registration(0).is_err());
    assert!(registered_gpu(1, 11).is_some());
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

fn check_address_space_identity() {
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        *w = World::default();
        w.spaces.extend([
            ((1, 100), (1, 900, false)),
            ((2, 200), (1, 900, false)),
            ((1, 101), (2, 901, false)),
            ((1, 102), (1, 902, true)),
        ]);
    });
    let mut node = Node {
        gpus: MockGpus,
        classes: Classes {
            memory: memory::Table::new(),
        },
    };
    unsafe {
        RMAPI_NODE_PTR = &mut node;
        CURRENT_UVM_FILE = 7;
        CURRENT_TREE = ptr::null_mut();
    }
    let mut rm = request();
    rm.client = 1;
    rm.object = 100;
    assert_eq!(
        Backend.create_gpu_va_space(0, &rm),
        Ok(Err(status::INVALID_DEVICE))
    );
    assert_eq!(retain_gpu_registration(0, 1, 11), status::OK);
    assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
    assert_eq!(
        Backend.create_gpu_va_space(1, &rm),
        Ok(Err(nv_rs_core::rmapi::status::OTHER_DEVICE_FOUND))
    );
    let token = Backend.create_gpu_va_space(0, &rm).unwrap().unwrap();
    let root = global_find_tree(token).unwrap().root_phys;
    assert_eq!(
        Backend.create_gpu_va_space(0, &rm),
        Ok(Err(status::INVALID_DEVICE))
    );
    unsafe {
        CURRENT_UVM_FILE = 8;
    }
    assert_eq!(retain_gpu_registration(0, 1, 11), status::OK);
    let mut alias = rm;
    alias.client = 2;
    alias.object = 200;
    assert_eq!(
        Backend.create_gpu_va_space(0, &alias),
        Ok(Err(status::INVALID_DEVICE))
    );
    unsafe {
        CURRENT_UVM_FILE = 7;
    }
    assert_eq!(global_find_tree(token).unwrap().root_phys, root);
    assert_eq!(Backend.set_page_directory(token), Ok(status::OK));
    assert_eq!(
        Backend.create_gpu_va_space(0, &rm),
        Ok(Err(status::INVALID_DEVICE))
    );
    let mut bound = rm;
    bound.object = 102;
    assert_eq!(
        Backend.create_gpu_va_space(0, &bound),
        Ok(Err(status::INVALID_DEVICE))
    );
    // Recycled application handles cannot replace the retained identity. The
    // private alias remains usable and never changes the replacement's directory.
    WORLD.with(|w| *w.borrow_mut().spaces.get_mut(&(1, 100)).unwrap() = (1, 999, false));
    assert_eq!(Backend.set_page_directory(token), Ok(status::OK));
    assert_eq!(
        WORLD.with(|w| w.borrow().spaces[&(1, 100)]),
        (1, 999, false)
    );
    assert_eq!(global_find_tree(token).unwrap().root_phys, root);
    WORLD.with(|w| w.borrow_mut().flush_fail = true);
    assert!(Backend.destroy_gpu_va_space(token).is_err());
    // UNSET succeeded, but failed invalidate still owns the underlying space.
    unsafe {
        CURRENT_UVM_FILE = 8;
    }
    assert_eq!(
        Backend.create_gpu_va_space(0, &alias),
        Ok(Err(status::INVALID_DEVICE))
    );
    unsafe {
        CURRENT_UVM_FILE = 7;
    }
    WORLD.with(|w| w.borrow_mut().flush_fail = false);
    assert_eq!(Backend.destroy_gpu_va_space(token), Ok(()));
    unsafe {
        CURRENT_UVM_FILE = 8;
    }
    let alias_token = Backend.create_gpu_va_space(0, &alias).unwrap().unwrap();
    assert_eq!(Backend.set_page_directory(alias_token), Ok(status::OK));
    assert_eq!(Backend.destroy_gpu_va_space(alias_token), Ok(()));
    for gpu in [1, 2] {
        assert_eq!(
            unsafe { nv_rs_uvm_retire_gpu_locked(gpu, u64::from(gpu) + 10, true) },
            0
        );
    }
    unsafe {
        (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear_and_free();
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
        RMAPI_NODE_PTR = ptr::null_mut();
        CURRENT_UVM_FILE = 7;
    }
    assert!(WORLD.with(|w| w.borrow().allocations.is_empty()));
}

fn check_native_gpu_registration() {
    WORLD.with(|w| *w.borrow_mut() = World::default());
    let mut node = Node {
        gpus: MockGpus,
        classes: Classes {
            memory: memory::Table::new(),
        },
    };
    unsafe {
        assert!((&*ptr::addr_of!(PAGE_TREES)).is_empty());
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
        RMAPI_NODE_PTR = &mut node;
        CURRENT_UVM_FILE = 7;
    }
    let count = || WORLD.with(|w| w.borrow().native_gpu_opens.get(&1).copied().unwrap_or(0));
    WORLD.with(|w| w.borrow_mut().vector_fail = true);
    assert_eq!(retain_gpu_registration(1, 2, 12), status::NO_MEMORY);
    assert_eq!(WORLD.with(|w| w.borrow().native_gpu_hold_calls), 0);
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.vector_fail = false;
        w.native_gpu_hold_fail = true;
    });
    assert_eq!(retain_gpu_registration(1, 2, 12), status::INVALID_STATE);
    assert!(registered_gpu(2, 12).is_none());
    assert_eq!(count(), 0);
    WORLD.with(|w| w.borrow_mut().native_gpu_hold_fail = false);
    assert!(!unsafe { rmapi_node::uvm_retain_native_gpu(0, 2, 12) });
    assert!(!unsafe { rmapi_node::uvm_retain_native_gpu(1, 2, 99) });
    assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
    assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
    assert_eq!(count(), 1);
    assert_eq!(release_gpu_registration(1), Ok(()));
    assert_eq!(count(), 1);
    WORLD.with(|w| w.borrow_mut().native_gpu_release_fail = true);
    assert!(release_gpu_registration(1).is_err());
    assert_eq!(count(), 1);
    assert_eq!(registered_gpu(2, 12).unwrap().references, 1);
    // Failed file cleanup disowns the retained reference, preserving retry
    // storage even though there is no remaining page tree.
    finish_file_gpu_registrations(7, false);
    assert!(registered_gpu(2, 12).is_none());
    assert_eq!(count(), 1);
    assert!(!unsafe { rmapi_node::uvm_release_native_gpu_after_stop(1, 2, 99) });
    assert_eq!(count(), 1);
    // Verified stop uses the exact-epoch native decrement, not a failing
    // second firmware close. Retrying retirement cannot decrement twice.
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 12, true) }, 0);
    assert_eq!(count(), 0);
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 12, true) }, 0);
    assert_eq!(count(), 0);
    WORLD.with(|w| w.borrow_mut().native_gpu_release_fail = false);
    assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
    assert_eq!(count(), 1);
    assert_eq!(release_gpu_registration(1), Ok(()));
    assert_eq!(count(), 0);
    assert!(registered_gpu(2, 12).is_none());
    // Existing legacy/epoch-zero semantics neither acquire nor release a
    // new native reference through this unified-GSP adapter.
    let calls = WORLD.with(|w| {
        (
            w.borrow().native_gpu_hold_calls,
            w.borrow().native_gpu_release_calls,
        )
    });
    assert!(unsafe { rmapi_node::uvm_retain_native_gpu(1, 2, 0) });
    assert!(unsafe { rmapi_node::uvm_release_native_gpu(1, 2, 0) });
    assert_eq!(
        calls,
        WORLD.with(|w| (
            w.borrow().native_gpu_hold_calls,
            w.borrow().native_gpu_release_calls
        ))
    );
    unsafe {
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
        RMAPI_NODE_PTR = ptr::null_mut();
    }
}

fn check_mapping_eligibility() {
    for video in [false, true] {
        with_tree(video, |tree, node| {
            let map =
                |mask| Backend.map_external(1, &request(), PAGE_2M, PAGE_4K, 0, &attrs(), mask);
            assert_eq!(
                map(0),
                Ok(if video {
                    status::INVALID_DEVICE
                } else {
                    status::OK
                })
            );
            assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_4K), Ok(status::OK));
            if video {
                assert_eq!(map(1 << 2), Ok(status::INVALID_DEVICE));
            }
            assert_eq!(map(1 << 1), Ok(status::OK));
            assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_4K), Ok(status::OK));
            // Even system memory needs its actual owning GPU registered here.
            unsafe {
                for r in (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).iter_mut() {
                    if r.is_some_and(|r| r.gpu_id == 2) {
                        *r = None;
                    }
                }
            }
            assert_eq!(map(u32::MAX), Ok(status::INVALID_DEVICE));
            unsafe {
                CURRENT_UVM_FILE = 8;
            }
            assert_eq!(retain_gpu_registration(1, 2, 12), status::OK);
            unsafe {
                CURRENT_UVM_FILE = 7;
            }
            assert_eq!(map(u32::MAX), Ok(status::INVALID_DEVICE));
            assert!(tree.external.iter().flatten().next().is_none());
            let mut obj = node.classes.memory.remove(1, 2).unwrap();
            assert!(!node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
            obj.gpu = 1;
            node.classes.memory.insert(obj).unwrap();
            assert_eq!(map(0), Ok(status::OK)); // local allocation requires no peer bit
            assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_4K), Ok(status::OK));
            finish_file_gpu_registrations(7, false);
            assert_eq!(map(u32::MAX), Ok(status::INVALID_DEVICE));
        });
    }
}

fn check_peer_disable() {
    WORLD.with(|w| *w.borrow_mut() = World::default());
    let mut node = Node {
        gpus: MockGpus,
        classes: Classes {
            memory: memory::Table::new(),
        },
    };
    node.classes.memory.insert(object(true)).unwrap();
    let mut local = object(true);
    local.gpu = 1;
    local.handle = 3;
    node.classes.memory.insert(local).unwrap();
    let mut sys = object(false);
    sys.handle = 4;
    node.classes.memory.insert(sys).unwrap();
    unsafe {
        RMAPI_NODE_PTR = &mut node;
    }
    for owner in [7, 8] {
        unsafe {
            CURRENT_UVM_FILE = owner;
        }
        for gpu in [1, 2] {
            assert_eq!(
                retain_gpu_registration((gpu - 1) as u8, gpu, u64::from(gpu) + 10),
                status::OK
            );
        }
    }
    for (owner, source) in [(7, 1), (7, 2), (8, 1)] {
        unsafe {
            CURRENT_UVM_FILE = owner;
        }
        let mut tree = SysmemPageTree::new();
        assert!(tree.init(source, source as u32));
        unsafe {
            CURRENT_TREE = &mut tree;
        }
        let mut rm = request();
        if source == 2 {
            rm.object = 3;
        }
        assert_eq!(
            Backend.map_external(source, &rm, PAGE_2M, PAGE_2M, 0, &attrs(), u32::MAX),
            Ok(status::OK)
        );
        if owner == 7 && source == 1 {
            rm.object = 3;
            assert_eq!(
                Backend.map_external(source, &rm, 2 * PAGE_2M, PAGE_2M, 0, &attrs(), 0),
                Ok(status::OK)
            );
            rm.object = 4;
            assert_eq!(
                Backend.map_external(source, &rm, 3 * PAGE_2M, PAGE_4K, 0, &attrs(), 0),
                Ok(status::OK)
            );
        }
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
            .collect::<Vec<_>>()
    };
    assert_eq!(maps(), [3, 1, 1]);
    WORLD.with(|w| w.borrow_mut().flush_fail = true);
    assert!(Backend.disable_peer_access(0, 1).is_err());
    assert_eq!(maps(), [3, 1, 1]);
    WORLD.with(|w| w.borrow_mut().flush_fail = false);
    assert_eq!(Backend.disable_peer_access(0, 1), Ok(()));
    assert_eq!(maps(), [2, 0, 1]); // local, sysmem and another file's peer survive
    assert_eq!(Backend.disable_peer_access(0, 1), Ok(()));
    for gpu in [2, 1] {
        assert_eq!(
            unsafe { nv_rs_uvm_retire_gpu_locked(gpu, u64::from(gpu) + 10, true) },
            0
        );
    }
    unsafe {
        (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear_and_free();
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
        RMAPI_NODE_PTR = ptr::null_mut();
    }
    assert!(WORLD.with(|w| w.borrow().allocations.is_empty()));
}

fn check_vendor_location_policy() {
    for [registered, video, local, peer, expected] in VENDOR_LOCATION_CASES {
        with_tree(video != 0, |tree, node| {
            let owner = if local != 0 { 1 } else { 2 };
            if local != 0 {
                let mut obj = node.classes.memory.remove(1, 2).unwrap();
                obj.gpu = owner;
                node.classes.memory.insert(obj).unwrap();
            }
            if registered == 0 {
                unsafe {
                    for slot in (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).iter_mut() {
                        if slot.is_some_and(|r| r.gpu_id == owner) {
                            *slot = None;
                        }
                    }
                }
            }
            let result = Backend.map_external(
                1,
                &request(),
                PAGE_2M,
                PAGE_4K,
                0,
                &attrs(),
                if peer != 0 { 1 << 1 } else { 0 },
            );
            assert_eq!(
                result,
                Ok(NvStatus(expected)),
                "vendor policy: registered={registered}, video={video}, local={local}, peer={peer}"
            );
            if expected == 0 {
                assert_eq!(
                    tree.external.iter().flatten().next().unwrap().memory.gpu,
                    owner
                );
            } else {
                assert!(tree.external.iter().flatten().next().is_none());
            }
        });
    }
}

fn check_native_cache_release() {
    with_tree(false, |_, node| {
        let object = node.classes.memory.find_mut(1, 2).unwrap();
        if let Backing::System {
            gpu_cacheable,
            kernel_mapped,
            ..
        } = &mut object.backing
        {
            *gpu_cacheable = true;
            *kernel_mapped = true;
        }
        let object = *object;
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.native_cache_fail = true;
            w.pin_fail = true;
            w.vector_fail = true;
        });
        assert!(!node
            .classes
            .memory
            .retire_object(1, 2, &mut KernelOs, false));
        assert!(node.classes.memory.find(1, 2).is_none());
        assert!(node
            .classes
            .memory
            .has_backing_ref(object.gpu, object.backing));
        assert!(node.classes.memory.has_system_orphan(42));
        assert_eq!(events(), ["flush_gpu_cache"]);
        WORLD.with(|w| w.borrow_mut().native_cache_fail = false);
        assert!(node
            .classes
            .memory
            .retry_system_orphans(&mut KernelOs, |_| false));
        assert_eq!(
            events(),
            [
                "flush_gpu_cache",
                "flush_gpu_cache",
                "kernel_unmap",
                "free_pages"
            ]
        );
        assert!(!node
            .classes
            .memory
            .has_backing_ref(object.gpu, object.backing));
    });
    with_tree(false, |tree, node| {
        let object = node.classes.memory.find_mut(1, 2).unwrap();
        if let Backing::System {
            gpu_cacheable,
            kernel_mapped,
            ..
        } = &mut object.backing
        {
            *gpu_cacheable = true;
            *kernel_mapped = true;
        }
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, PAGE_4K, 0, &attrs(), u32::MAX),
            Ok(status::OK)
        );
        let object = node.classes.memory.remove(1, 2).unwrap();
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.native_cache_fail = true;
            w.pin_fail = true;
            w.vector_fail = true;
            w.events.clear();
        });
        assert!(tree.unmap_external_range(PAGE_2M, PAGE_4K).is_err());
        assert_eq!(raw_small_pte(tree, PAGE_2M), 0);
        assert_eq!(tree.external.iter().flatten().count(), 1);
        assert!(node
            .classes
            .memory
            .has_backing_ref(object.gpu, object.backing));
        assert!(!events().contains(&"kernel_unmap"));
        assert!(!events().contains(&"free_pages"));
        WORLD.with(|w| w.borrow_mut().native_cache_fail = false);
        assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_4K), Ok(status::OK));
        assert!(!node
            .classes
            .memory
            .has_backing_ref(object.gpu, object.backing));
        assert!(tree.external.iter().flatten().next().is_none());
        assert_eq!(events().iter().filter(|e| **e == "free_pages").count(), 1);
    });
}

fn check_external_cache() {
    let mut cached = attrs();
    cached.caching_type = 2;
    for gpu in [1, 2] {
        with_tree_on(true, gpu, |tree, _| {
            WORLD.with(|w| w.borrow_mut().cache_fail = true);
            assert_eq!(
                Backend.map_external(1, &request(), PAGE_2M, PAGE_2M, 0, &cached, u32::MAX),
                Ok(status::OK)
            );
            assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_2M), Ok(status::OK));
            assert!(!events().iter().any(|e| e.starts_with("cache-")));
        });
    }
    with_tree(false, |tree, _| {
        for (gpu, policy) in [
            (1, (true, false)),
            (2, (false, true)),
            (4, (false, false)),
            (5, (false, true)),
        ] {
            assert_eq!(
                unsafe { rmapi_node::uvm_external_cache_policy(gpu, true) },
                Ok(policy)
            );
            assert_eq!(
                unsafe { rmapi_node::uvm_external_cache_policy(gpu, false) },
                Ok((false, false))
            );
        }
        assert_eq!(
            unsafe { rmapi_node::uvm_external_cache_policy(6, true) },
            Err(status::NOT_SUPPORTED)
        );
        assert_eq!(
            unsafe { rmapi_node::uvm_external_cache_policy(999, true) },
            Err(status::INVALID_DEVICE)
        );
        let before = events();
        assert!(!unsafe { rmapi_node::evict_gpu_cache(1, 999, false) });
        assert_eq!(events(), before);
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, PAGE_4K, 0, &cached, u32::MAX),
            Ok(status::OK)
        );
        let trace = events();
        assert!(
            trace.iter().position(|e| *e == "cache-turing").unwrap()
                < trace.iter().position(|e| *e == "pte").unwrap()
        );
        WORLD.with(|w| w.borrow_mut().events.clear());
        assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_4K), Ok(status::OK));
        assert!(!events().contains(&"cache-turing"));
    });
    // Map failure never publishes a live PTE; a failed rollback remains tracked.
    for rollback_fails in [false, true] {
        with_tree(false, |tree, node| {
            WORLD.with(|w| {
                let mut w = w.borrow_mut();
                w.cache_fail = true;
                w.flush_fail = rollback_fails;
            });
            let result =
                Backend.map_external(1, &request(), PAGE_2M, PAGE_4K, 0, &cached, u32::MAX);
            if rollback_fails {
                assert!(result.is_err());
            } else {
                assert_eq!(result, Ok(status::INVALID_STATE));
            }
            assert_eq!(
                tree.external.iter().flatten().count(),
                usize::from(rollback_fails)
            );
            let obj = node.classes.memory.remove(1, 2).unwrap();
            assert_eq!(
                node.classes.memory.has_backing_ref(obj.gpu, obj.backing),
                rollback_fails
            );
            assert!(!events().contains(&"pte"));
            WORLD.with(|w| w.borrow_mut().flush_fail = false);
            assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_4K), Ok(status::OK));
        });
    }
    // Ampere failure preserves PTEs, the whole span and the original backing pin,
    // before a middle-split reservation or a live directory removal can happen.
    with_tree_on(false, 2, |tree, node| {
        tree.rm_space_id = 900;
        tree.private_space = Some(rmapi_node::PrivateUvmSpace {
            client: 0,
            handle: 1,
            gpu: 2,
            epoch: 12,
            identity: 900,
        });
        WORLD.with(|w| {
            w.borrow_mut().spaces.insert((0, 1), (2, 900, true));
        });
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_4K, 0, &cached, u32::MAX),
            Ok(status::OK)
        );
        assert!(!events().contains(&"cache-ampere"));
        let pte = raw_small_pte(tree, PAGE_2M + PAGE_4K);
        let obj = node.classes.memory.remove(1, 2).unwrap();
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.cache_fail = true;
            w.events.clear();
        });
        assert!(tree
            .unmap_external_range(PAGE_2M + PAGE_4K, PAGE_4K)
            .is_err());
        assert_eq!(events(), ["cache-ampere"]);
        assert_eq!(raw_small_pte(tree, PAGE_2M + PAGE_4K), pte);
        assert_eq!(tree.external.iter().flatten().count(), 1);
        assert!(node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
        assert!(Backend.destroy_gpu_va_space(1).is_err());
        assert!(tree.active);
        assert!(!events().contains(&"unset"));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.cache_fail = false;
            w.events.clear();
        });
        assert_eq!(
            tree.unmap_external_range(PAGE_2M + PAGE_4K, PAGE_4K),
            Ok(status::OK)
        );
        assert_eq!(tree.external.iter().flatten().count(), 2);
        let trace = events();
        assert_eq!(trace[0], "cache-ampere");
        assert!(
            trace.iter().position(|e| *e == "pte").unwrap()
                < trace.iter().position(|e| *e == "flush").unwrap()
        );
        WORLD.with(|w| w.borrow_mut().events.clear());
        assert_eq!(Backend.destroy_gpu_va_space(1), Ok(()));
        let trace = events();
        assert_eq!(trace[0], "cache-ampere");
        assert!(
            trace.iter().position(|e| *e == "unset").unwrap()
                < trace.iter().position(|e| *e == "free_pages").unwrap()
        );
        assert_eq!(trace.iter().filter(|e| **e == "free_pages").count(), 1);
        assert!(!node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
    });
    // Verified whole-GPU stop already closes the DMA lifetime: no stopped MMIO.
    with_tree_on(false, 2, |tree, node| {
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, PAGE_4K, 0, &cached, u32::MAX),
            Ok(status::OK)
        );
        let obj = node.classes.memory.remove(1, 2).unwrap();
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES))
                .push(mem::replace(tree, SysmemPageTree::new()))
                .unwrap();
            CURRENT_TREE = ptr::null_mut();
        }
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.cache_fail = true;
            w.events.clear();
        });
        assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(2, 12, true) }, 0);
        assert!(!events().contains(&"cache-ampere"));
        assert!(!node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear_and_free();
            CURRENT_TREE = tree;
        }
    });
}

fn main() {
    check_automatic_bar1_admission();
    check_private_tree_ownership();
    check_native_cache_release();
    check_external_cache();
    check_vendor_location_policy();
    check_address_space_identity();
    check_mapping_eligibility();
    check_peer_disable();
    check_peer_graph_retirement();
    check_file_owner_lookup();
    check_file_gpu_registrations();
    check_native_gpu_registration();
    // Real 2 MiB leaf: invalid partial split performs no write/flush; aligned
    // middle split retains two pins after the user's original handle closes.
    with_tree(true, |tree, node| {
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_2M, 0, &attrs(), u32::MAX),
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
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_4K, 0, &attrs(), u32::MAX),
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
            .map_external(1, &request(), PAGE_2M, 3 * PAGE_4K, 0, &attrs(), u32::MAX)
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
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_4K, 0, &attrs(), u32::MAX),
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
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_2M, 0, &attrs(), u32::MAX),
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
            Backend.map_external(1, &request(), PAGE_2M, PAGE_2M, 0, &attrs(), u32::MAX),
            Ok(status::NO_MEMORY)
        );
        assert_eq!(events().len(), before);
        assert_eq!(tree.external.iter().flatten().count(), 0);
    });
    with_tree(true, |tree, _| {
        WORLD.with(|w| w.borrow_mut().pin_fail = true);
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, PAGE_2M, 0, &attrs(), u32::MAX),
            Ok(status::NO_MEMORY)
        );
        assert_eq!(tree.external.iter().flatten().count(), 0);
    });
    with_tree(false, |tree, node| {
        WORLD.with(|w| w.borrow_mut().pt_fail_after = Some(5));
        assert_eq!(
            Backend.map_external(
                1,
                &request(),
                PAGE_2M - PAGE_4K,
                3 * PAGE_4K,
                0,
                &attrs(),
                u32::MAX
            ),
            Ok(status::NO_MEMORY)
        );
        assert_eq!(tree.external.iter().flatten().count(), 0);
        let obj = node.classes.memory.remove(1, 2).unwrap();
        assert!(!node.classes.memory.has_backing_ref(obj.gpu, obj.backing));
    });
    with_tree(true, |tree, _| {
        assert_eq!(
            Backend.map_external(1, &request(), PAGE_2M, 3 * PAGE_2M, 0, &attrs(), u32::MAX),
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
            Backend.map_external(1, &request(), PAGE_2M, PAGE_2M, 0, &attrs(), u32::MAX),
            Ok(status::OK)
        );
        let before = events().len();
        WORLD.with(|w| w.borrow_mut().epoch_delta = 100);
        assert_eq!(
            Backend.map_external(1, &request(), 2 * PAGE_2M, PAGE_2M, 0, &attrs(), u32::MAX),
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
            Backend.map_external(1, &request(), 2 * PAGE_2M, PAGE_2M, 0, &attrs(), u32::MAX),
            Ok(status::INVALID_STATE)
        );
        WORLD.with(|w| w.borrow_mut().retiring = Some(1));
        assert_eq!(
            Backend.map_external(1, &request(), 2 * PAGE_2M, PAGE_2M, 0, &attrs(), u32::MAX),
            Ok(status::INVALID_STATE)
        );
        assert_eq!(tree.unmap_external_range(PAGE_2M, PAGE_2M), Ok(status::OK));
        WORLD.with(|w| w.borrow_mut().retiring = None);
    });
    println!("external mapping production fixtures passed: pins, close-before-unmap, real 2M/4K walker, split, invalidate failure/retry, partial DMA/PT failure, allocation OOM, overlapping replacement, incoming graph/kept-tree retirement, runtime identity, registration retain/release/abandonment, RM VA-space aliases, peer disable, 16 actual NVIDIA location-policy cases, Turing map/Ampere unmap cache ordering, failed-cache retention, stopped-runtime cache bypass, and native final-pin/orphan cache-failure retention under allocation failure");
}

fn check_private_tree_ownership() {
    for pending in [false, true] {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            *w = World::default();
            w.spaces.insert((1, 100), (1, 900, false));
            w.private_dup_fail = true;
            w.private_dup_pending = pending;
        });
        let mut node = Node {
            gpus: MockGpus,
            classes: Classes {
                memory: memory::Table::new(),
            },
        };
        unsafe {
            RMAPI_NODE_PTR = &mut node;
            CURRENT_UVM_FILE = 7;
            CURRENT_TREE = ptr::null_mut();
        }
        assert_eq!(retain_gpu_registration(0, 1, 11), status::OK);
        let mut rm = request();
        rm.client = 1;
        rm.object = 100;
        assert_eq!(
            Backend.create_gpu_va_space(0, &rm),
            Ok(Err(status::INVALID_STATE))
        );
        let active = unsafe {
            (&*ptr::addr_of!(PAGE_TREES))
                .iter()
                .filter(|t| t.active)
                .count()
        };
        assert_eq!(active, usize::from(pending));
        if pending {
            let tree = unsafe {
                (&*ptr::addr_of!(PAGE_TREES))
                    .iter()
                    .find(|t| t.active)
                    .unwrap()
            };
            assert!(
                tree.token == 0
                    && tree.owner == 7
                    && tree.hold == TreeHold::Kept
                    && tree.private_space.is_some()
            );
            assert!(release_gpu_registration(0).is_err());
            finish_file_gpu_registrations(7, true);
            assert!(unsafe {
                (&*ptr::addr_of!(GPU_REGISTRATIONS))
                    .iter()
                    .flatten()
                    .all(|r| r.owner == KEPT_OWNER)
            });
        } else {
            assert_eq!(release_gpu_registration(0), Ok(()));
        }
        assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(1, 11, true) }, 0);
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear_and_free();
            (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
            RMAPI_NODE_PTR = ptr::null_mut();
        }
        assert!(WORLD.with(|w| w.borrow().allocations.is_empty()));
    }
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        *w = World::default();
        w.spaces.insert((1, 100), (1, 900, false));
    });
    let mut node = Node {
        gpus: MockGpus,
        classes: Classes {
            memory: memory::Table::new(),
        },
    };
    unsafe {
        RMAPI_NODE_PTR = &mut node;
        CURRENT_UVM_FILE = 7;
        CURRENT_TREE = ptr::null_mut();
    }
    assert_eq!(retain_gpu_registration(0, 1, 11), status::OK);
    let mut rm = request();
    rm.client = 1;
    rm.object = 100;
    let token = Backend.create_gpu_va_space(0, &rm).unwrap().unwrap();
    assert_eq!(Backend.set_page_directory(token), Ok(status::OK));
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.spaces.remove(&(1, 100));
        w.private_free_fail = true;
        w.events.clear();
    });
    assert!(Backend.destroy_gpu_va_space(token).is_err());
    let tree = global_find_tree(token).unwrap();
    assert!(tree.directory_retired && tree.private_space.is_some() && !tree.can_map());
    assert_eq!(Backend.set_page_directory(token), Ok(status::INVALID_STATE));
    assert_eq!(events().iter().filter(|e| **e == "unset").count(), 1);
    WORLD.with(|w| w.borrow_mut().private_free_fail = false);
    assert_eq!(Backend.destroy_gpu_va_space(token), Ok(()));
    assert_eq!(events().iter().filter(|e| **e == "unset").count(), 1);
    // A failed cached-device cleanup preserves the native GPU count, even after
    // every page tree is already gone. Verified stop can retry that remainder.
    WORLD.with(|w| w.borrow_mut().private_retire_fail = true);
    assert!(release_gpu_registration(0).is_err());
    assert!(registered_gpu(1, 11).is_some());
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(1, 11, true) }, -16);
    WORLD.with(|w| w.borrow_mut().private_retire_fail = false);
    assert_eq!(unsafe { nv_rs_uvm_retire_gpu_locked(1, 11, true) }, 0);
    unsafe {
        (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear_and_free();
        (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).clear_and_free();
        RMAPI_NODE_PTR = ptr::null_mut();
    }
    assert!(WORLD.with(|w| w.borrow().allocations.is_empty()));
    println!("Private UVM tree integration: rejected/uncertain creation, retained original owner, kept GPU reference, original handle close, alias-free retry without repeated directory retirement and cache-release failure passed");
}

fn check_automatic_bar1_admission() {
    with_tree(true, |_tree, _node| {
        assert!(!registered_bar1_peers(0, 1));
        for caps in [0, 3, 1 << 13, (1 << 13) | 1, (1 << 13) | 2, (1 << 13) | 3] {
            WORLD.with(|w| w.borrow_mut().peer_caps = caps);
            let expected = caps & (1 << 13) != 0 && caps & 3 != 0;
            assert_eq!(registered_bar1_peers(0, 1), expected);
            assert_eq!(registered_bar1_peers(1, 0), expected);
        }
        assert!(!registered_bar1_peers(0, 0));
        assert!(!registered_bar1_peers(0, 31));
        assert!(!registered_bar1_peers(0, 2)); // Valid minor, not retained in this file.
        WORLD.with(|w| w.borrow_mut().retiring = Some(1));
        assert!(!registered_bar1_peers(0, 1));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.retiring = None;
            w.epoch_delta = 1;
        });
        assert!(!registered_bar1_peers(0, 1));
        WORLD.with(|w| w.borrow_mut().epoch_delta = 0);
        unsafe {
            let original_owner = CURRENT_UVM_FILE;
            for owner in [0, KEPT_OWNER, original_owner + 1] {
                CURRENT_UVM_FILE = owner;
                assert!(!registered_bar1_peers(0, 1));
            }
            CURRENT_UVM_FILE = original_owner;
            let registrations = ptr::addr_of_mut!(GPU_REGISTRATIONS);
            let old = (&*registrations).as_slice()[1].unwrap();
            for replacement in [
                None,
                Some(GpuRegistration {
                    references: 0,
                    ..old
                }),
                Some(GpuRegistration {
                    epoch: old.epoch + 1,
                    ..old
                }),
                Some(GpuRegistration { minor: 2, ..old }),
                Some(GpuRegistration {
                    owner: KEPT_OWNER,
                    ..old
                }),
            ] {
                (&mut *registrations).as_mut_slice()[1] = replacement;
                assert!(!registered_bar1_peers(0, 1));
            }
            (&mut *registrations).as_mut_slice()[1] = Some(old);
        }
        assert!(registered_bar1_peers(0, 1));
    });
    println!("Actual native automatic BAR1 admission: exact file/native epoch/registration/caps and refusal cases passed");
}
