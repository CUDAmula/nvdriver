//! Actual native callback ledger; scripted Session/GSP, page-table and MMIO boundaries.
#![allow(dead_code)]
use nv_rs_abi::NvStatus;
use nv_rs_core::uvm::va_space::{
    ChannelInfo, ChannelResource, ChannelStop, Protection, RmUserObject, TreeHold,
};
use nv_rs_core::uvm::{external_map::MappingRange, gpu_ops::Unavailable, status};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    ffi::c_void,
    mem, ptr,
};
mod kernel_vec;
use kernel_vec::KernelVec;
mod ga10x_objects {
    pub mod resources {
        include!("resources_api.inc");
    }
}
use ga10x_objects::resources::{Metadata, ResourceKey, ResourceSet, Retirement};
const PAGE_4K: u64 = 4096;
const OWNER: u64 = 7;
const TREE: u64 = 9;
const GPU: u32 = 1;
const EPOCH: u64 = 10;
#[derive(Clone)]
struct State {
    key: ResourceKey,
    set: ResourceSet,
    published: bool,
    stopped: bool,
    retired: bool,
    ready: bool,
}
#[derive(Default)]
struct World {
    allocations: HashMap<usize, usize>,
    states: HashMap<u64, State>,
    next: u64,
    ptes: BTreeMap<u64, u64>,
    events: Vec<&'static str>,
    metadata_fail: bool,
    acquire_fail: bool,
    release_fail: bool,
    retire_fail: bool,
    alloc_fail: bool,
    stop_fail: bool,
    bind_fail: bool,
    publish_fail: bool,
    cache_fail: bool,
    flush_fail: bool,
    epoch_bad: bool,
    map_fail_after: Option<usize>,
    maps: usize,
    descriptor_releases: usize,
    leaf_releases: usize,
    ce: bool,
}
thread_local! { static WORLD: RefCell<World> = RefCell::new(World::default()); }
fn event(s: &'static str) {
    WORLD.with(|w| w.borrow_mut().events.push(s));
}
#[unsafe(no_mangle)]
extern "C" fn nv_rs_uvm_kvzalloc(n: usize) -> *mut c_void {
    if WORLD.with(|w| w.borrow().alloc_fail) {
        return ptr::null_mut();
    }
    let p =
        unsafe { std::alloc::alloc_zeroed(std::alloc::Layout::from_size_align(n, 16).unwrap()) };
    WORLD.with(|w| {
        w.borrow_mut().allocations.insert(p as usize, n);
    });
    p.cast()
}
#[unsafe(no_mangle)]
extern "C" fn nv_rs_uvm_kvfree(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let n = WORLD.with(|w| w.borrow_mut().allocations.remove(&(p as usize)).unwrap());
    unsafe {
        std::alloc::dealloc(
            p.cast(),
            std::alloc::Layout::from_size_align(n, 16).unwrap(),
        );
    }
}
mod rmapi_node {
    use super::*;
    pub struct Identity {
        pub gpu: u32,
        pub epoch: u64,
        pub space_id: u64,
        pub subdevice: u32,
    }
    pub unsafe fn uvm_gpu_epoch(g: u32) -> Result<u64, NvStatus> {
        if g != GPU || WORLD.with(|w| w.borrow().epoch_bad) {
            Err(status::INVALID_STATE)
        } else {
            Ok(EPOCH)
        }
    }
    pub fn uvm_flush_epoch_matches(g: u32, e: u64) -> bool {
        (unsafe { uvm_gpu_epoch(g) }) == Ok(e)
    }
    pub unsafe fn uvm_retain_private_channel(
        _: &(),
        owner: u64,
        tree: u64,
        _: i32,
        _: u32,
        _: u32,
    ) -> Result<u64, NvStatus> {
        assert_eq!((owner, tree), (OWNER, TREE));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.next += 1;
            let token = w.next;
            let key = ResourceKey {
                gpu: GPU,
                epoch: EPOCH,
                client: 200,
                retainer: token as u32,
                space: 30,
                lease: token,
            };
            let set = ResourceSet {
                lease: token,
                count: if w.ce { 0 } else { 2 },
                engine: if w.ce { 2 } else { 1 },
                instance: 0x1000 + token * 4096,
                space_id: 30,
                chid: token as u32,
                runlist: 0,
                has_group: !w.ce,
                group: 1,
                subcontext: None,
            };
            w.states.insert(
                token,
                State {
                    key,
                    set,
                    published: false,
                    stopped: false,
                    retired: false,
                    ready: true,
                },
            );
            Ok(token)
        })
    }
    pub unsafe fn uvm_acquire_private_resources(
        o: u64,
        t: u64,
        c: u64,
    ) -> Result<ResourceSet, NvStatus> {
        if WORLD.with(|w| w.borrow().acquire_fail) {
            return Err(status::NO_MEMORY);
        }
        unsafe { uvm_private_resources(o, t, c, false) }.map(|x| x.1)
    }
    pub unsafe fn uvm_private_resources(
        o: u64,
        t: u64,
        c: u64,
        retiring: bool,
    ) -> Result<(ResourceKey, ResourceSet), NvStatus> {
        if (o, t) != (OWNER, TREE) || unsafe { uvm_gpu_epoch(GPU) } != Ok(EPOCH) {
            return Err(status::INVALID_STATE);
        }
        WORLD.with(|w| {
            let w = w.borrow();
            let s = w.states.get(&c).ok_or(status::INVALID_CHANNEL)?;
            if !s.ready || s.retired || (!retiring && s.stopped) {
                return Err(status::INVALID_STATE);
            }
            Ok((s.key, s.set))
        })
    }
    pub unsafe fn uvm_private_channel_identity(
        o: u64,
        t: u64,
        c: u64,
        r: bool,
    ) -> Result<Identity, NvStatus> {
        unsafe { uvm_private_resources(o, t, c, r) }?;
        Ok(Identity {
            gpu: GPU,
            epoch: EPOCH,
            space_id: 30,
            subdevice: 300,
        })
    }
    pub unsafe fn uvm_publish_private_resources(o: u64, t: u64, c: u64) -> NvStatus {
        if unsafe { uvm_private_resources(o, t, c, false) }.is_err()
            || WORLD.with(|w| w.borrow().publish_fail)
        {
            return status::INVALID_STATE;
        }
        WORLD.with(|w| w.borrow_mut().states.get_mut(&c).unwrap().published = true);
        event("publish");
        status::OK
    }
    pub unsafe fn uvm_stop_private_channel(
        o: u64,
        t: u64,
        c: u64,
        _: bool,
    ) -> Result<ChannelStop, NvStatus> {
        if (o, t) != (OWNER, TREE) || unsafe { uvm_gpu_epoch(GPU) } != Ok(EPOCH) {
            return Err(status::INVALID_STATE);
        }
        event("stop");
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            if w.stop_fail {
                return Ok(ChannelStop::Unconfirmed);
            }
            let s = w.states.get_mut(&c).ok_or(status::INVALID_CHANNEL)?;
            if !s.ready && !s.stopped {
                return Err(status::INVALID_STATE);
            }
            s.stopped = true;
            Ok(ChannelStop::Stopped)
        })
    }
    pub unsafe fn uvm_retire_private_resources(o: u64, t: u64, c: u64, e: Retirement) -> NvStatus {
        assert_eq!((o, t), (OWNER, TREE));
        assert!(e == Retirement::Retired);
        event("retire");
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            let s = w.states.get(&c).unwrap();
            assert!(s.stopped && s.published && !s.retired);
            if w.retire_fail {
                return status::INVALID_STATE;
            }
            if !w
                .states
                .iter()
                .any(|(t, s)| *t != c && s.published && !s.retired)
            {
                assert!(w.ptes.is_empty());
            }
            w.states.get_mut(&c).unwrap().retired = true;
            w.descriptor_releases += 1;
            status::OK
        })
    }
    pub unsafe fn uvm_release_private_channel(o: u64, t: u64, c: u64, _: bool) -> bool {
        assert_eq!((o, t), (OWNER, TREE));
        event("release");
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            let s = w.states.get_mut(&c).unwrap();
            if s.published && !s.retired {
                return false;
            }
            s.ready = false;
            if w.release_fail {
                return false;
            }
            w.states.remove(&c);
            w.leaf_releases += 1;
            true
        })
    }
    pub unsafe fn uvm_external_cache_policy(
        _: u32,
        cached: bool,
    ) -> Result<(bool, bool), NvStatus> {
        Ok((cached, cached))
    }
    pub unsafe fn evict_gpu_cache(_: u32, _: u64, _: bool) -> bool {
        event("cache");
        !WORLD.with(|w| w.borrow().cache_fail)
    }
    pub unsafe fn flush_gpu_tlb(_: u32, _: u64) -> bool {
        event("tlb");
        !WORLD.with(|w| w.borrow().flush_fail)
    }
}
mod gsp_route {
    use super::*;
    pub fn private_uvm_resource_info(key: &ResourceKey, i: usize) -> Result<Metadata, u32> {
        WORLD.with(|w| {
            let w = w.borrow();
            let s = w.states.get(&key.lease).ok_or(status::INVALID_STATE.0)?;
            if s.key != *key || s.retired || !s.ready || w.metadata_fail || i >= s.set.count {
                return Err(status::INVALID_STATE.0);
            }
            let mut m: Metadata = unsafe { mem::zeroed() };
            m.buffer_type = i as u32;
            m.buffer_handle = 100 + i as u64;
            m.alignment = 4096;
            m.page_size = 4096;
            m.contiguous = 1;
            m.aperture = if i == 0 { 1 } else { 2 };
            m.size = if i == 0 { 4096 } else { 0x11b00 };
            m.page_count = m.size.div_ceil(4096);
            Ok(m)
        })
    }
    pub fn private_uvm_resource_span(
        k: &ResourceKey,
        d: u64,
        o: u64,
        n: u64,
    ) -> Result<(u64, bool), u32> {
        let m = private_uvm_resource_info(k, (d - 100) as usize)?;
        if o.checked_add(n).is_none_or(|end| end > m.page_count * 4096) {
            return Err(status::INVALID_ARGUMENT.0);
        }
        Ok((0x100000 + (d - 100) * 0x100000 + o, m.aperture == 1))
    }
    pub fn private_uvm_bind_resources(
        k: &ResourceKey,
        s: u32,
        b: &[(u32, u64)],
    ) -> Result<u32, (i32, bool)> {
        assert_eq!(s, 300);
        event("bind");
        WORLD.with(|w| {
            let w = w.borrow();
            let c = w.states.get(&k.lease).unwrap();
            assert!(c.published);
            assert_eq!(b.len(), c.set.count);
            if w.bind_fail {
                Err((-110, true))
            } else {
                Ok(0)
            }
        })
    }
}
struct SysmemPageTree {
    active: bool,
    token: u64,
    hold: TreeHold,
    directory_retired: bool,
    owner: usize,
    gpu_id: u32,
    epoch: u64,
    rm_space_id: u64,
    root_phys: u64,
    private_space: Option<()>,
    channels: channel_callbacks::Channels,
}
impl SysmemPageTree {
    fn rm_handle(&self, _: bool) -> Result<(u32, u32), NvStatus> {
        if self.private_space.is_some() && self.rm_space_id == 30 {
            Ok((200, 201))
        } else {
            Err(status::INVALID_STATE)
        }
    }
    fn map_page_4k(&mut self, va: u64, pa: u64, _: bool, _: Protection, _: bool) -> bool {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            assert!(w.states.values().any(|s| s.published));
            if w.map_fail_after.is_some_and(|n| w.maps >= n) {
                return false;
            }
            w.maps += 1;
            w.events.push("map");
            assert!(w.ptes.insert(va, pa).is_none());
            true
        })
    }
    fn unmap_range(&self, va: u64, n: u64) {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.events.push("unmap");
            w.ptes.retain(|&v, _| v < va || v >= va + n);
        });
    }
}
include!("tree_guards.inc");
#[path = "uvm_channel_callbacks.rs"]
mod channel_callbacks;
fn tree() -> SysmemPageTree {
    WORLD.with(|w| {
        assert!(w.borrow().allocations.is_empty());
        *w.borrow_mut() = World::default();
    });
    SysmemPageTree {
        active: true,
        token: TREE,
        hold: TreeHold::Normal,
        directory_retired: false,
        owner: OWNER as usize,
        gpu_id: GPU,
        epoch: EPOCH,
        rm_space_id: 30,
        root_phys: 0x1000,
        private_space: Some(()),
        channels: channel_callbacks::Channels::new(),
    }
}
fn retain(t: &mut SysmemPageTree) -> ChannelInfo {
    let mut i: ChannelInfo = unsafe { mem::zeroed() };
    assert_eq!(
        t.retain_native_channel(
            &RmUserObject {
                control_fd: 7,
                client: 100,
                object: 101
            },
            &mut i
        ),
        status::OK
    );
    for r in &mut i.resources[..i.resource_count] {
        r.size = r.size.div_ceil(PAGE_4K) * PAGE_4K;
    }
    i
}
fn mappings(t: &mut SysmemPageTree, i: &ChannelInfo) -> Vec<(u32, u64)> {
    let mut b = Vec::new();
    let mut va = 0x1000000;
    for r in &i.resources[..i.resource_count] {
        assert_eq!(t.map_native_channel_resource(i.token, r, va), status::OK);
        b.push((r.id, va));
        va += r.size;
    }
    b
}
fn finish(t: &mut SysmemPageTree) {
    assert!(t.retire_native_channels().is_ok());
    t.channels.clear();
    WORLD.with(|w| {
        let w = w.borrow();
        assert!(w.states.is_empty() && w.ptes.is_empty() && w.allocations.is_empty());
    });
}
fn main() {
    // Both complete rounded ranges and a shared mapping pinned by another lease.
    let mut t = tree();
    let a = retain(&mut t);
    let b = mappings(&mut t, &a);
    assert_eq!(WORLD.with(|w| w.borrow().ptes.len()), 19);
    assert_eq!(t.bind_native_channel(a.token, &b), status::OK);
    let c = retain(&mut t);
    assert_eq!(t.bind_native_channel(c.token, &b), status::OK);
    assert!(t.release_native_channel(a.token).is_ok());
    WORLD.with(|w| {
        let w = w.borrow();
        assert_eq!(w.states.len(), 1);
        assert_eq!(w.ptes.len(), 19);
        assert_eq!(w.descriptor_releases, 1);
    });
    finish(&mut t);
    // Failed partial map plus failed rollback TLB retains exact range and lease.
    let mut t = tree();
    let a = retain(&mut t);
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.map_fail_after = Some(3);
        w.flush_fail = true;
    });
    assert_eq!(
        t.map_native_channel_resource(a.token, &a.resources[1], 0x1000000),
        status::NO_MEMORY
    );
    assert!(t.release_native_channel(a.token).is_err());
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        assert_eq!(w.descriptor_releases, 0);
        w.flush_fail = false;
    });
    finish(&mut t);
    // Uncertain bind cannot unmap or free before confirmed STOP.
    let mut t = tree();
    let a = retain(&mut t);
    let b = mappings(&mut t, &a);
    WORLD.with(|w| w.borrow_mut().bind_fail = true);
    assert_eq!(t.bind_native_channel(a.token, &b), status::INVALID_STATE);
    assert!(t
        .unmap_native_channel_resource(b[0].1, a.resources[0].size)
        .is_err());
    WORLD.with(|w| w.borrow_mut().stop_fail = true);
    assert!(t.release_native_channel(a.token).is_err());
    assert_eq!(WORLD.with(|w| w.borrow().ptes.len()), 19);
    WORLD.with(|w| w.borrow_mut().stop_fail = false);
    finish(&mut t);
    // Descriptor success followed by leaf FREE failure never decrements twice.
    let mut t = tree();
    let a = retain(&mut t);
    let b = mappings(&mut t, &a);
    assert_eq!(t.bind_native_channel(a.token, &b), status::OK);
    WORLD.with(|w| w.borrow_mut().retire_fail = true);
    assert!(t.release_native_channel(a.token).is_err());
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.retire_fail = false;
        w.release_fail = true;
    });
    for _ in 0..3 {
        assert!(t.release_native_channel(a.token).is_err());
    }
    assert_eq!(WORLD.with(|w| w.borrow().descriptor_releases), 1);
    assert_eq!(
        t.stop_native_channel(a.token, true).unwrap(),
        ChannelStop::Stopped
    );
    WORLD.with(|w| w.borrow_mut().release_fail = false);
    finish(&mut t);
    // Failed retention with no returned token is retried by VA cleanup, without
    // resolving ready identity after unpublished FREE has already begun.
    for acquire in [false, true] {
        let mut t = tree();
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.acquire_fail = acquire;
            w.metadata_fail = !acquire;
            w.release_fail = true;
        });
        let mut info: ChannelInfo = unsafe { mem::zeroed() };
        assert_ne!(
            t.retain_native_channel(
                &RmUserObject {
                    control_fd: 7,
                    client: 100,
                    object: 101
                },
                &mut info
            ),
            status::OK
        );
        assert_eq!(info.token, 0);
        assert!(t.retire_native_channels().is_err());
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.release_fail = false;
            assert!(!w.events.contains(&"stop"));
        });
        finish(&mut t);
    }
    // CE standalone has no buffers/group and still needs STOP before release.
    let mut t = tree();
    WORLD.with(|w| w.borrow_mut().ce = true);
    let a = retain(&mut t);
    assert_eq!(a.resource_count, 0);
    assert_eq!(a.tsg, None);
    assert_eq!(t.bind_native_channel(a.token, &[]), status::OK);
    finish(&mut t);
    // Admission, range and exact descriptor checks have no PTE/RPC side effects.
    for bad in 0..9 {
        let mut t = tree();
        let a = retain(&mut t);
        let mut r = a.resources[0];
        let mut token = a.token;
        let mut va = 0x1000000;
        match bad {
            0 => t.active = false,
            1 => t.hold = TreeHold::Unstopped,
            2 => t.token = 0,
            3 => t.directory_retired = true,
            4 => WORLD.with(|w| w.borrow_mut().epoch_bad = true),
            5 => r.descriptor += 9,
            6 => r.size += 4096,
            7 => token += 999,
            _ => va += 1,
        }
        assert_ne!(t.map_native_channel_resource(token, &r, va), status::OK);
        assert!(WORLD.with(|w| w.borrow().ptes.is_empty()));
        t.active = true;
        t.hold = TreeHold::Normal;
        t.token = TREE;
        t.directory_retired = false;
        WORLD.with(|w| w.borrow_mut().epoch_bad = false);
        finish(&mut t);
    }
    // Cached sysmem unmap failure leaves ownership until retry, and partial
    // ranges never silently remove another mapping.
    let mut t = tree();
    let a = retain(&mut t);
    let b = mappings(&mut t, &a);
    assert!(t.unmap_native_channel_resource(b[1].1, 4096).is_err());
    WORLD.with(|w| w.borrow_mut().cache_fail = true);
    assert!(t.release_native_channel(a.token).is_err());
    assert_eq!(WORLD.with(|w| w.borrow().descriptor_releases), 0);
    WORLD.with(|w| w.borrow_mut().cache_fail = false);
    finish(&mut t);
    // A failed invalidation closes shared-map admission before returning the
    // error. Another retained channel cannot bind against stale translations.
    let mut t = tree();
    let a = retain(&mut t);
    let b = mappings(&mut t, &a);
    let other = retain(&mut t);
    WORLD.with(|w| w.borrow_mut().flush_fail = true);
    assert!(t.unmap_native_channel_resource(b[0].1, 4096).is_err());
    assert_ne!(t.bind_native_channel(other.token, &b), status::OK);
    assert_eq!(WORLD.with(|w| w.borrow().descriptor_releases), 0);
    WORLD.with(|w| w.borrow_mut().flush_fail = false);
    finish(&mut t);
    // No channel is retained if the durable record cannot be reserved.
    let mut t = tree();
    WORLD.with(|w| w.borrow_mut().alloc_fail = true);
    let mut info: ChannelInfo = unsafe { mem::zeroed() };
    assert_eq!(
        t.retain_native_channel(
            &RmUserObject {
                control_fd: 7,
                client: 100,
                object: 101
            },
            &mut info
        ),
        status::NO_MEMORY
    );
    WORLD.with(|w| w.borrow_mut().alloc_fail = false);
    finish(&mut t);
    println!("Actual native channel callbacks: exact admission, canonical descriptors, rounded pages, shared leases, durable partial map/bind failure, STOP/cache/TLB gates, tokenless cleanup and retry without double release passed");
}
