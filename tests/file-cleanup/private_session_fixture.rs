//! Actual production session + native RM. Firmware and OS allocations are scripted.
#![allow(dead_code)]
use nv_rs_abi::{CardInfo, NvStatus, PciInfo};
use nv_rs_core::rmapi::slab::{RmAlloc, SlotStorage, VecStorage};
use nv_rs_core::rmapi::{
    client::UserWrites,
    escape,
    gpu::*,
    node::{Call, ControlNode, Step},
    server::{Caller, PRIVATE_CALLER},
    status,
    system::Gpu,
};
use std::{cell::RefCell, collections::HashMap, ffi::c_void, ptr};
mod kernel_vec;
mod ga10x_objects {
    pub mod resources {
        include!("resources_api.inc");
    }
}

#[path = "uvm_private.rs"]
mod private;
use private as private_uvm;
use private::Session;
const ST_INVALID_ARGUMENT: u32 = status::INVALID_ARGUMENT.0;
include!("channel_identity.inc");
type Node = ControlNode<0, 0, Host>;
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
        if WORLD.with(|w| w.borrow().native_oom) {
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
        if WORLD.with(|w| w.borrow().native_oom) {
            return false;
        }
        self.0.push(v);
        true
    }
}
#[derive(Default)]
struct World {
    leases: HashMap<u64, (ga10x_objects::resources::ResourceKey, bool)>,
    next_lease: u64,
    resource_acquire_fail: bool,
    resource_publish_fail: bool,
    resource_release_fail: bool,
    resource_releases: usize,

    directory_result: Option<Result<u32, (i32, bool)>>,
    directory_calls: usize,
    mirrors: HashMap<(u32, u32, u32), (u32, u32, bool)>,
    sources: Vec<(u32, u32, u32)>,
    channel_sources: HashMap<(u32, u32, u32), gsp_route::Source>,
    channel_pins: HashMap<(u32, u32, u32), (u32, u32, gsp_route::Source)>,
    channel_calls: usize,
    channel_fail_at: Option<usize>,
    channel_pending: bool,
    channel_source_live: bool,
    stop_replies: Vec<(bool, bool)>,
    stop_calls: Vec<(bool, bool, bool)>,

    device_result: u32,
    root_pending: bool,
    device_pending: bool,
    subdevice_result: u32,
    subdevice_pending: bool,
    native_oom_after_device: bool,
    dup_result: u32,
    dup_pending: bool,
    fail_free: bool,
    fail_root: bool,
    epoch_delta: u64,
    stopped: bool,
    retiring: bool,
    calls: Vec<&'static str>,
    heap: HashMap<usize, usize>,
    oom: bool,
    native_oom: bool,
}
thread_local! {static WORLD:RefCell<World>=RefCell::new(World::default());}
#[unsafe(no_mangle)]
extern "C" fn nv_rs_uvm_kvzalloc(size: usize) -> *mut c_void {
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        if w.oom {
            return ptr::null_mut();
        }
        let p = unsafe {
            std::alloc::alloc_zeroed(std::alloc::Layout::from_size_align(size, 8).unwrap())
        };
        w.heap.insert(p as usize, size);
        p.cast()
    })
}
#[unsafe(no_mangle)]
extern "C" fn nv_rs_uvm_kvfree(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    WORLD.with(|w| {
        let size = w.borrow_mut().heap.remove(&(p as usize)).unwrap();
        unsafe {
            std::alloc::dealloc(
                p.cast(),
                std::alloc::Layout::from_size_align(size, 8).unwrap(),
            );
        }
    });
}
#[unsafe(no_mangle)]
extern "C" fn nv_rs_rmapi_os_ctl_fd_owner(fd: i32) -> u64 {
    if fd == 7 {
        0x1007
    } else {
        0
    }
}
#[unsafe(no_mangle)]
extern "C" fn nv_rs_os_tgid() -> u32 {
    42
}
#[unsafe(no_mangle)]
extern "C" fn nv_rs_os_capable_admin() -> bool {
    false
}
type PrivateUvmSpace = private::HeldSpace;
static mut PRIVATE_UVM: Session = Session::new();
static mut RMAPI_NODE_PTR: *mut Node = ptr::null_mut();
include!("caller.inc");
mod ga10x {
    pub fn gsp_enabled() -> bool {
        true
    }
    pub fn mapping_epoch(g: u32) -> Option<u64> {
        (!super::WORLD.with(|w| w.borrow().retiring))
            .then(|| flush_epoch(g))
            .flatten()
    }
    pub fn flush_epoch(g: u32) -> Option<u64> {
        super::WORLD.with(|w| {
            let w = w.borrow();
            (!w.stopped).then_some(u64::from(g) + 10 + w.epoch_delta)
        })
    }
    pub fn stopped_epoch_matches(g: u32, e: u64) -> bool {
        super::WORLD.with(|w| {
            let w = w.borrow();
            w.stopped && e == u64::from(g) + 10 + w.epoch_delta
        })
    }
}
mod gsp_route {
    use super::*;
    pub fn private_uvm_acquire_resources(
        g: u32,
        e: u64,
        c: u32,
        h: u32,
        space: u64,
    ) -> Result<
        (
            crate::ga10x_objects::resources::ResourceKey,
            crate::ga10x_objects::resources::ResourceSet,
        ),
        u32,
    > {
        use crate::ga10x_objects::resources::{ResourceKey, ResourceSet};
        let ch = private_uvm_retained_channel(g, e, c, h).ok_or(status::INVALID_STATE.0)?;
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.calls.push("acquire-resources");
            if w.resource_acquire_fail {
                return Err(status::NO_MEMORY.0);
            }
            assert!(!w
                .leases
                .values()
                .any(|(key, _)| key.client == c && key.retainer == h));
            w.next_lease += 1;
            let key = ResourceKey {
                gpu: g,
                epoch: e,
                client: c,
                retainer: h,
                space,
                lease: w.next_lease,
            };
            let set = ResourceSet {
                lease: key.lease,
                count: 2,
                engine: 1,
                instance: ch.instance,
                space_id: space,
                chid: ch.chid,
                runlist: 3,
                has_group: true,
                group: 0,
                subcontext: None,
            };
            w.leases.insert(key.lease, (key, false));
            Ok((key, set))
        })
    }
    pub fn private_uvm_resources_publishing(
        key: &crate::ga10x_objects::resources::ResourceKey,
    ) -> Result<(), u32> {
        assert_eq!(ga10x::mapping_epoch(key.gpu), Some(key.epoch));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.calls.push("publish-resources");
            if w.resource_publish_fail {
                return Err(status::INVALID_STATE.0);
            }
            let (saved, published) = w.leases.get_mut(&key.lease).unwrap();
            assert_eq!(saved, key);
            *published = true;
            Ok(())
        })
    }
    pub fn private_uvm_release_resources(
        key: &crate::ga10x_objects::resources::ResourceKey,
        evidence: crate::ga10x_objects::resources::Retirement,
    ) -> Result<(), u32> {
        use crate::ga10x_objects::resources::Retirement;
        assert_eq!(ga10x::flush_epoch(key.gpu), Some(key.epoch));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.calls.push("release-resources");
            let (saved, published) = w.leases.get(&key.lease).unwrap();
            assert_eq!(saved, key);
            assert!(
                evidence != Retirement::Uncertain
                    && !(evidence == Retirement::Unpublished && *published)
            );
            if w.resource_release_fail {
                return Err(status::INVALID_STATE.0);
            }
            w.leases.remove(&key.lease);
            w.resource_releases += 1;
            Ok(())
        })
    }

    pub fn ga10x_page_directory(
        g: u32,
        c: u32,
        h: u32,
        space_id: u64,
        root: Option<u64>,
        _: bool,
    ) -> Result<u32, (i32, bool)> {
        assert_eq!(g, GPU);
        assert_eq!(
            unsafe { (&*RMAPI_NODE_PTR).classes.external_space_identity(c, h, g) },
            Ok(space_id)
        );
        // Real native directory ownership must precede firmware publication.
        if let Some(root) = root {
            assert_eq!(
                unsafe {
                    (&*RMAPI_NODE_PTR)
                        .classes
                        .page_directory(c, h)
                        .unwrap()
                        .address
                },
                root
            );
        }
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.directory_calls += 1;
            w.directory_result.unwrap_or(Ok(0))
        })
    }
    #[derive(Clone, Copy)]
    pub struct Source {
        pub space_id: u64,
        pub instance: u64,
        pub chid: u32,
        pub group: u32,
        pub share: u32,
    }
    pub struct Retained {
        pub space_id: u64,
        pub instance: u64,
        pub chid: u32,
        pub client: u32,
        pub channel: u32,
        pub live: bool,
    }
    pub fn private_uvm_channel_source(g: u32, e: u64, c: u32, h: u32) -> Option<Source> {
        if ga10x::mapping_epoch(g) != Some(e) {
            return None;
        }
        WORLD.with(|w| w.borrow().channel_sources.get(&(g, c, h)).copied())
    }
    pub fn private_uvm_duplicate_channel_object(
        g: u32,
        e: u64,
        c: u32,
        p: u32,
        h: u32,
        _sc: u32,
        _sh: u32,
        k: u32,
    ) -> u32 {
        channel_allocate(g, e, c, p, h, k)
    }
    fn channel_allocate(g: u32, e: u64, c: u32, p: u32, h: u32, k: u32) -> u32 {
        assert_eq!(ga10x::mapping_epoch(g), Some(e));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.channel_calls += 1;
            w.calls.push(match k {
                0xa06c => "channel-group",
                0x9067 => "channel-share",
                _ => "channel-retainer",
            });
            let fail = w.channel_fail_at == Some(w.channel_calls);
            if !fail || w.channel_pending {
                w.mirrors.insert((g, c, h), (p, k, fail));
            }
            if fail {
                status::INVALID_STATE.0
            } else {
                0
            }
        })
    }
    pub fn private_uvm_alloc_channel_retainer(
        g: u32,
        e: u64,
        c: u32,
        p: u32,
        h: u32,
        sc: u32,
        sh: u32,
    ) -> u32 {
        let src = private_uvm_channel_source(g, e, sc, sh).unwrap();
        let st = channel_allocate(g, e, c, p, h, 0xc574);
        if private_uvm_object_pending(g, c, p, h, 0xc574).is_some() {
            WORLD.with(|w| {
                w.borrow_mut().channel_pins.insert((g, c, h), (sc, sh, src));
            });
        }
        st
    }
    pub fn private_uvm_retained_channel(g: u32, e: u64, c: u32, h: u32) -> Option<Retained> {
        if ga10x::flush_epoch(g) != Some(e) {
            return None;
        }
        WORLD.with(|w| {
            let w = w.borrow();
            let (sc, sh, s) = *w.channel_pins.get(&(g, c, h))?;
            Some(Retained {
                space_id: s.space_id,
                instance: s.instance,
                chid: s.chid,
                client: sc,
                channel: sh,
                live: w.channel_source_live,
            })
        })
    }
    pub fn private_uvm_stop_channel(
        g: u32,
        e: u64,
        c: u32,
        sub: u32,
        ret: u32,
        inst: u64,
        chid: u32,
        space: u64,
        stop: bool,
        evict: bool,
        immediate: bool,
    ) -> (bool, bool) {
        let pin = private_uvm_retained_channel(g, e, c, ret).unwrap();
        assert_eq!((pin.instance, pin.chid, pin.space_id), (inst, chid, space));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            assert_eq!(w.mirrors.get(&(g, c, sub)).unwrap().1, 0x2080);
            w.stop_calls.push((stop, evict, immediate));
            if w.stop_replies.is_empty() {
                (true, true)
            } else {
                w.stop_replies.remove(0)
            }
        })
    }
    pub fn private_uvm_source_ready(g: u32, e: u64, c: u32, h: u32) -> bool {
        ga10x::mapping_epoch(g) == Some(e)
            && WORLD.with(|w| w.borrow().sources.contains(&(g, c, h)))
    }
    pub fn private_uvm_root_pending(g: u32, c: u32) -> Option<bool> {
        private_uvm_object_pending(g, c, 0, c, 0)
    }
    pub fn private_uvm_object_pending(g: u32, c: u32, p: u32, h: u32, k: u32) -> Option<bool> {
        WORLD.with(|w| {
            w.borrow()
                .mirrors
                .get(&(g, c, h))
                .filter(|m| m.0 == p && m.1 == k)
                .map(|m| m.2)
        })
    }
    pub fn client_pending(c: u32) -> bool {
        WORLD.with(|w| {
            w.borrow()
                .mirrors
                .iter()
                .any(|((_, cl, _), m)| *cl == c && m.2)
        })
    }
    pub fn private_uvm_alloc_device(g: u32, e: u64, c: u32, h: u32) -> u32 {
        assert_eq!(ga10x::mapping_epoch(g), Some(e));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.calls.push("device");
            let (st, rp, dp) = (w.device_result, w.root_pending, w.device_pending);
            if rp || st == 0 || dp {
                w.mirrors.insert((g, c, c), (0, 0, rp));
            }
            if dp || st == 0 {
                w.mirrors.insert((g, c, h), (c, 0x80, dp));
            }
            w.native_oom = w.native_oom_after_device;
            st
        })
    }
    pub fn private_uvm_alloc_subdevice(g: u32, e: u64, c: u32, d: u32, h: u32) -> u32 {
        assert_eq!(ga10x::mapping_epoch(g), Some(e));
        assert_eq!(private_uvm_object_pending(g, c, c, d, 0x80), Some(false));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.calls.push("subdevice");
            let (st, pending) = (w.subdevice_result, w.subdevice_pending);
            if st == 0 || pending {
                w.mirrors.insert((g, c, h), (d, 0x2080, pending));
            }
            st
        })
    }
    pub fn private_uvm_duplicate(g: u32, e: u64, c: u32, d: u32, h: u32, sc: u32, sh: u32) -> u32 {
        assert!(private_uvm_source_ready(g, e, sc, sh));
        assert_eq!(private_uvm_object_pending(g, c, c, d, 0x80), Some(false));
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.calls.push("dup");
            let (st, pending) = (w.dup_result, w.dup_pending);
            if st == 0 || pending {
                w.mirrors.insert((g, c, h), (d, 0x90f1, pending));
            }
            st
        })
    }
    pub fn private_uvm_free_leaf(
        _: &mut nv_rs_core::gpu_nice::GpuNiceTable,
        g: u32,
        e: u64,
        c: u32,
        p: u32,
        h: u32,
        k: u32,
        stop: bool,
    ) -> u32 {
        assert!(if stop {
            ga10x::stopped_epoch_matches(g, e)
        } else {
            ga10x::flush_epoch(g) == Some(e)
        });
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.calls.push(match k {
                0x80 => "free-device",
                0x2080 => "free-subdevice",
                0xa06c => "free-group",
                0x9067 => "free-share",
                0xc574 => "free-retainer",
                _ => "free-va",
            });
            if w.fail_free && !stop {
                return status::INVALID_STATE.0;
            }
            if !stop {
                assert!(!w
                    .leases
                    .values()
                    .any(|(key, _)| key.gpu == g && key.client == c && key.retainer == h));
            } else {
                w.leases
                    .retain(|_, (key, _)| !(key.gpu == g && key.client == c && key.retainer == h));
            }
            let found = w.mirrors.remove(&(g, c, h));
            w.channel_pins.remove(&(g, c, h));
            if !stop {
                assert_eq!(found.map(|m| (m.0, m.1)), Some((p, k)));
            }
            0
        })
    }
    pub fn private_uvm_free_root(
        _: &mut nv_rs_core::gpu_nice::GpuNiceTable,
        g: u32,
        e: u64,
        c: u32,
        stop: bool,
    ) -> u32 {
        assert!(if stop {
            ga10x::stopped_epoch_matches(g, e)
        } else {
            ga10x::flush_epoch(g) == Some(e)
        });
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.calls.push("free-root");
            if (w.fail_free || w.fail_root) && !stop {
                return status::INVALID_STATE.0;
            }
            assert!(!w
                .mirrors
                .iter()
                .any(|((gg, cc, _), m)| *gg == g && *cc == c && m.1 != 0));
            w.mirrors.remove(&(g, c, c));
            0
        })
    }
}
include!("native_helpers.inc");
const GPU: u32 = 0xb300;
fn setup() -> (Box<Node>, Caller, u32, u32) {
    WORLD.with(|w| {
        assert!(w.borrow().heap.is_empty());
        *w.borrow_mut() = World::default();
    });
    let mut n = Box::new(Node::new());
    n.gpus.add(v100(0)).unwrap();
    n.gpu_open(0).unwrap();
    n.gpu_open(0).unwrap();
    let mut user = caller(7, false, 1);
    user.pid = 42;
    let c = root(&mut n, &user);
    let (st, d) = alloc(&mut n, &user, c, CLASS_DEVICE, &device_block(c));
    assert_eq!(st, 0);
    let mut p = [0; 56];
    p[4..8].copy_from_slice(&nv_rs_core::rmapi::vaspace::FLAG_EXTERNALLY_OWNED.to_le_bytes());
    let (st, h) = alloc(&mut n, &user, d, 0x90f1, &p);
    assert_eq!(st, 0);
    WORLD.with(|w| w.borrow_mut().sources.push((GPU, c, h)));
    (n, user, c, h)
}
fn setup_gsp() -> (Box<Node>, Caller, u32, u32) {
    WORLD.with(|w| {
        assert!(w.borrow().heap.is_empty());
        *w.borrow_mut() = World::default();
    });
    let mut n = Box::new(Node::new());
    n.gpus.add(tu116(0)).unwrap();
    n.gpu_open(0).unwrap();
    n.gpu_open(0).unwrap();
    let mut user = caller(7, false, 1);
    user.pid = 42;
    let c = root(&mut n, &user);
    let (st, d) = alloc(&mut n, &user, c, CLASS_DEVICE, &device_block(c));
    assert_eq!(st, 0);
    let mut p = [0; 56];
    p[4..8].copy_from_slice(&nv_rs_core::rmapi::vaspace::FLAG_EXTERNALLY_OWNED.to_le_bytes());
    let (st, h) = alloc(&mut n, &user, d, 0x90f1, &p);
    assert_eq!(st, 0);
    WORLD.with(|w| w.borrow_mut().sources.push((GPU, c, h)));
    (n, user, c, h)
}
fn epoch() -> u64 {
    u64::from(GPU) + 10
}
fn calls() -> Vec<&'static str> {
    WORLD.with(|w| w.borrow().calls.clone())
}
fn finish(s: &mut Session, n: &mut Node) {
    assert_eq!(
        s.retire_gpu(n, GPU, epoch(), WORLD.with(|w| w.borrow().stopped)),
        status::OK
    );
    assert_eq!(s.finish(n), status::OK);
    assert!(WORLD.with(|w| w.borrow().heap.is_empty()));
}
struct Child;
impl nv_rs_core::rmapi::server::Objects for Child {
    fn construct(
        &mut self,
        _: &nv_rs_core::rmapi::server::ObjectRef,
        _: &'static nv_rs_core::resources::ResourceDescriptor,
        _: &mut [u8],
        _: &nv_rs_core::rmapi::server::Scope,
    ) -> NvStatus {
        status::OK
    }
    fn destruct(&mut self, _: &nv_rs_core::rmapi::server::ObjectRef) {}
    fn control(
        &mut self,
        _: &nv_rs_core::rmapi::server::ObjectRef,
        _: &nv_rs_core::rmapi::control_table::ControlMethod,
        _: &mut [u8],
    ) -> NvStatus {
        status::OK
    }
}
fn channel_fixture_setup(grouped: bool) -> (Box<Node>, Caller, u32, u32, u32) {
    let (mut n, user, c, h) = setup_gsp();
    let d = n.classes.find(c, h).unwrap().parent;
    let (group, share) = if grouped {
        let (st, g) = alloc(&mut n, &user, d, 0xa06c, &[0; 0x200]);
        assert_eq!(st, 0);
        let (st, s) = alloc(&mut n, &user, g, 0x9067, &[0; 0x200]);
        assert_eq!(st, 0);
        (g, s)
    } else {
        (0, 0)
    };
    let parent = if grouped { group } else { d };
    let (st, ch) = alloc(&mut n, &user, parent, 0xc46f, &[0; 0x200]);
    assert_eq!(st, 0);
    let id = n.classes.external_space_identity(c, h, GPU).unwrap();
    assert_eq!(channel_external_identity(&n, c, h, GPU), Ok(id));
    assert_eq!(channel_external_identity(&n, c, d, GPU), Ok(0));
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.channel_source_live = true;
        w.channel_sources.insert(
            (GPU, c, ch),
            gsp_route::Source {
                space_id: id,
                instance: 0x40000,
                chid: 9,
                group,
                share,
            },
        );
    });
    (n, user, c, h, ch)
}
fn channel_session_cases() {
    for grouped in [false, true] {
        let (mut n, user, c, h, ch) = channel_fixture_setup(grouped);
        let mut s = Session::new();
        let mut held = None;
        assert_eq!(
            s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
            status::OK
        );
        let token = s
            .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
            .unwrap();
        let identity = s.channel_identity(&n, 7, 8, token, false).unwrap();
        assert_eq!((identity.instance, identity.chid), (0x40000, 9));
        assert!(s.channel_identity(&n, 99, 8, token, false).is_err());
        assert!(s.channel_identity(&n, 7, 99, token, false).is_err());
        assert_eq!(s.release(&mut n, &mut held, false), status::IN_USE);
        assert_eq!(n.close(user.owner), 1);
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.channel_sources.clear();
            w.channel_source_live = false;
        });
        assert!(!s.channel_identity(&n, 7, 8, token, false).unwrap().live);
        WORLD.with(|w| w.borrow_mut().fail_free = true);
        assert_eq!(
            s.release_channel(&mut n, 7, 8, token, false),
            status::INVALID_STATE
        );
        assert!(s.channel_identity(&n, 7, 8, token, false).is_err());
        assert_eq!(s.release(&mut n, &mut held, false), status::INVALID_STATE);
        WORLD.with(|w| w.borrow_mut().fail_free = false);
        assert_eq!(s.release_channel(&mut n, 7, 8, token, false), status::OK);
        assert_eq!(
            s.release_channel(&mut n, 7, 8, token, false),
            status::INVALID_OBJECT_HANDLE
        );
        let cs = calls();
        let at = cs.iter().rposition(|c| *c == "free-retainer").unwrap();
        if grouped {
            assert_eq!(&cs[at..], ["free-retainer", "free-share", "free-group"]);
        }
        assert_eq!(s.release(&mut n, &mut held, false), status::OK);
        finish(&mut s, &mut n);
    }
    for fail_at in 1..=3 {
        for pending in [false, true] {
            let (mut n, user, c, h, ch) = channel_fixture_setup(true);
            let mut s = Session::new();
            let mut held = None;
            assert_eq!(
                s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
                status::OK
            );
            WORLD.with(|w| {
                let mut w = w.borrow_mut();
                w.channel_fail_at = Some(fail_at);
                w.channel_pending = pending;
                w.fail_free = true;
            });
            assert!(s
                .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
                .is_err());
            // No portable token was returned. The retained VA still owns cleanup.
            WORLD.with(|w| {
                let mut w = w.borrow_mut();
                w.fail_free = false;
                w.channel_fail_at = None;
            });
            assert_eq!(s.release(&mut n, &mut held, false), status::OK);
            finish(&mut s, &mut n);
        }
    }
    // Wrong VA, owner and runtime fail without channel publication.
    let (mut n, user, c, h, ch) = channel_fixture_setup(true);
    let mut s = Session::new();
    let mut held = None;
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
        status::OK
    );
    WORLD.with(|w| {
        w.borrow_mut()
            .channel_sources
            .get_mut(&(GPU, c, ch))
            .unwrap()
            .space_id += 1
    });
    assert!(s
        .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
        .is_err());
    assert_eq!(WORLD.with(|w| w.borrow().channel_calls), 0);
    assert_eq!(s.release(&mut n, &mut held, false), status::OK);
    finish(&mut s, &mut n);
    // A native-only child delays final cleanup after confirmed firmware free.
    let (mut n, user, c, h, ch) = channel_fixture_setup(true);
    let mut s = Session::new();
    let mut held = None;
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
        status::OK
    );
    let token = s
        .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
        .unwrap();
    let id = s.channel_identity(&n, 7, 8, token, false).unwrap();
    let mut req = nv_rs_core::rmapi::server::Alloc {
        root: id.client,
        parent: id.retainer,
        new: 0,
        class: 2,
        flags: 0,
    };
    assert_eq!(
        n.server
            .alloc(&PRIVATE_CALLER, &mut req, true, &mut [0; 32], &mut Child),
        status::OK
    );
    assert_eq!(
        s.release_channel(&mut n, 7, 8, token, false),
        status::IN_USE
    );
    let frees = calls().iter().filter(|c| **c == "free-retainer").count();
    assert_eq!(
        n.server
            .free(&PRIVATE_CALLER, id.client, req.new, &mut Child)
            .status,
        status::OK
    );
    assert_eq!(s.release_channel(&mut n, 7, 8, token, false), status::OK);
    assert_eq!(
        calls().iter().filter(|c| **c == "free-retainer").count(),
        frees
    );
    let newer = s
        .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
        .unwrap();
    assert!(newer > token);
    assert!(s.channel_identity(&n, 7, 8, token, false).is_err());
    assert_eq!(s.release_channel(&mut n, 7, 8, newer, false), status::OK);
    assert_eq!(s.release(&mut n, &mut held, false), status::OK);
    finish(&mut s, &mut n);
    // Failure to reserve durable storage happens before channel publication.
    let (mut n, user, c, h, ch) = channel_fixture_setup(false);
    let mut s = Session::new();
    let mut held = None;
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
        status::OK
    );
    WORLD.with(|w| w.borrow_mut().oom = true);
    assert_eq!(
        s.retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch),
        Err(status::NO_MEMORY)
    );
    assert_eq!(WORLD.with(|w| w.borrow().channel_calls), 0);
    WORLD.with(|w| w.borrow_mut().oom = false);
    assert_eq!(s.release(&mut n, &mut held, false), status::OK);
    finish(&mut s, &mut n);
    // An exact stopped runtime may retire abandoned channel records with the VA;
    // a different epoch must not be mistaken for that proof.
    let (mut n, user, c, h, ch) = channel_fixture_setup(true);
    let mut s = Session::new();
    let mut held = None;
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
        status::OK
    );
    let token = s
        .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
        .unwrap();
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.stopped = true;
        w.epoch_delta = 1;
    });
    assert_eq!(
        s.release_channel(&mut n, 7, 8, token, true),
        status::INVALID_STATE
    );
    WORLD.with(|w| w.borrow_mut().epoch_delta = 0);
    assert_eq!(s.release(&mut n, &mut held, true), status::OK);
    finish(&mut s, &mut n);
    // Actual global kernel adapters preserve caller construction and record scope.
    let (mut n, user, c, h, ch) = channel_fixture_setup(false);
    let mut held = None;
    unsafe {
        RMAPI_NODE_PTR = &mut *n;
    }
    assert_eq!(
        unsafe { uvm_retain_private_space(7, c, h, GPU, epoch(), &mut held) },
        status::OK
    );
    let token =
        unsafe { uvm_retain_private_channel(held.as_ref().unwrap(), 7, 8, 7, c, ch) }.unwrap();
    assert_eq!(
        unsafe { uvm_private_channel_identity(7, 8, token, false) }
            .unwrap()
            .instance,
        0x40000
    );
    assert_eq!(unsafe { uvm_private_channel_tree(7, token) }, Some(8));
    assert_eq!(
        unsafe { uvm_stop_private_channel(7, 8, token, false) },
        Ok(nv_rs_core::uvm::channel_stop::ChannelStop::Stopped)
    );
    assert!(!unsafe { uvm_release_private_channel(9, 8, token, false) });
    assert!(unsafe { uvm_release_private_channel(7, 8, token, false) });
    assert!(unsafe { uvm_release_private_space(&mut held, false) });
    assert!(unsafe { uvm_retire_private_gpu(GPU, epoch(), false) });
    assert_eq!(
        unsafe { (&mut *ptr::addr_of_mut!(PRIVATE_UVM)).finish(&mut n) },
        status::OK
    );
    unsafe {
        RMAPI_NODE_PTR = ptr::null_mut();
    }
    let _ = user;
    println!("Private channel Session: Device/TSG parents, source close, owner/tree guards, failed publication/free, child-first retry and failed registration ownership passed");
}
fn channel_stop_retry_cases() {
    use ga10x_objects::resources::Retirement;
    use nv_rs_core::uvm::channel_stop::ChannelStop;
    for native_failure in [false, true] {
        let (mut n, user, c, h, ch) = channel_fixture_setup(true);
        let mut s = Session::new();
        let mut held = None;
        assert_eq!(
            s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
            status::OK
        );
        let t = s
            .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
            .unwrap();
        let id = s.channel_identity(&n, 7, 8, t, false).unwrap();
        s.acquire_resources(&n, 7, 8, t).unwrap();
        assert_eq!(s.publish_resources(&n, 7, 8, t), status::OK);
        assert_eq!(
            s.retire_resources(7, 8, t, Retirement::Unpublished),
            status::IN_USE
        );
        assert_eq!(
            s.retire_resources(7, 8, t, Retirement::Retired),
            status::IN_USE
        );
        assert_eq!(s.channel_tree(7, t), Some(8));
        assert_eq!(s.channel_tree(9, t), None);
        assert!(s.stop_channel(&n, 9, 8, t, false).is_err());
        assert!(s.stop_channel(&n, 7, 9, t, false).is_err());
        WORLD.with(|w| w.borrow_mut().stop_replies = vec![(true, false), (true, true)]);
        assert_eq!(
            s.stop_channel(&n, 7, 8, t, false),
            Ok(ChannelStop::Unconfirmed)
        );
        assert!(s.channel_identity(&n, 7, 8, t, false).is_err());
        assert!(s.channel_identity(&n, 7, 8, t, true).is_ok());
        assert_eq!(s.release_channel(&mut n, 7, 8, t, false), status::IN_USE);
        assert!(s.channel_identity(&n, 7, 8, t, true).is_ok());
        assert_eq!(s.stop_channel(&n, 7, 8, t, true), Ok(ChannelStop::Stopped));
        assert_eq!(
            WORLD.with(|w| w.borrow().stop_calls.clone()),
            [(false, false, false), (true, false, true)]
        );
        // Confirmed stop alone cannot silently discard published mappings.
        assert_eq!(s.release_channel(&mut n, 7, 8, t, false), status::IN_USE);
        WORLD.with(|w| w.borrow_mut().resource_release_fail = true);
        assert_eq!(
            s.retire_resources(7, 8, t, Retirement::Retired),
            status::INVALID_STATE
        );
        assert_eq!(WORLD.with(|w| w.borrow().resource_releases), 0);
        WORLD.with(|w| w.borrow_mut().resource_release_fail = false);
        assert_eq!(s.retire_resources(7, 8, t, Retirement::Retired), status::OK);
        assert_eq!(WORLD.with(|w| w.borrow().resource_releases), 1);
        let mut req = nv_rs_core::rmapi::server::Alloc {
            root: id.client,
            parent: id.retainer,
            new: 0,
            class: 2,
            flags: 0,
        };
        if native_failure {
            assert_eq!(
                n.server
                    .alloc(&PRIVATE_CALLER, &mut req, true, &mut [0; 32], &mut Child),
                status::OK
            );
        } else {
            WORLD.with(|w| w.borrow_mut().fail_free = true);
        }
        assert_ne!(s.release_channel(&mut n, 7, 8, t, false), status::OK);
        assert!(s.channel_identity(&n, 7, 8, t, true).is_err());
        // stop + release retry remains valid after ready=false, including after
        // the c574 firmware mirror/pin was already removed by successful FREE.
        for _ in 0..2 {
            assert_eq!(s.stop_channel(&n, 7, 8, t, true), Ok(ChannelStop::Stopped));
            assert_eq!(s.retire_resources(7, 8, t, Retirement::Retired), status::OK);
            assert_eq!(WORLD.with(|w| w.borrow().resource_releases), 1);
            assert_ne!(s.release_channel(&mut n, 7, 8, t, false), status::OK);
        }
        assert_eq!(WORLD.with(|w| w.borrow().stop_calls.len()), 2);
        WORLD.with(|w| w.borrow_mut().epoch_delta = 1);
        assert!(s.stop_channel(&n, 7, 8, t, true).is_err());
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.epoch_delta = 0;
            w.fail_free = false;
        });
        if native_failure {
            assert_eq!(
                n.server
                    .free(&PRIVATE_CALLER, id.client, req.new, &mut Child)
                    .status,
                status::OK
            );
        }
        assert_eq!(s.release_channel(&mut n, 7, 8, t, false), status::OK);
        assert_eq!(s.channel_tree(7, t), None);
        assert!(s.stop_channel(&n, 7, 8, t, false).is_err());
        assert_eq!(s.release(&mut n, &mut held, false), status::OK);
        finish(&mut s, &mut n);
    }
    // A missing retainer before a stop is never proof. Exact whole-runtime stop
    // remains an independent positive proof, including a non-ready record.
    let (mut n, user, c, h, ch) = channel_fixture_setup(false);
    let mut s = Session::new();
    let mut held = None;
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
        status::OK
    );
    let t = s
        .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
        .unwrap();
    WORLD.with(|w| w.borrow_mut().channel_pins.clear());
    assert!(s.stop_channel(&n, 7, 8, t, false).is_err());
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.stopped = true;
        w.epoch_delta = 1;
    });
    assert!(s.stop_channel(&n, 7, 8, t, false).is_err());
    WORLD.with(|w| w.borrow_mut().epoch_delta = 0);
    assert_eq!(s.stop_channel(&n, 7, 8, t, false), Ok(ChannelStop::Stopped));
    assert_eq!(s.release(&mut n, &mut held, true), status::OK);
    finish(&mut s, &mut n);
    println!("Private Session stop progress: partial stop/evict, native and firmware free failures, repeated stop/release, exact epochs, missing retainer and stale token passed");
}
fn directory_ownership() {
    for boot in [0x1660_00a1, 0x1740_00a1] {
        for result in [
            Ok(0),
            Ok(0x1f),
            Ok(0x65),
            Err((-12, false)),
            Err((-110, false)),
            Err((-5, true)),
            Err((-110, true)),
        ] {
            let (mut n, _, c, h) = setup();
            n.gpus
                .set_facts(GPU, GpuFacts::new(boot, 0x2486_10de, 0, 0xa1))
                .unwrap();
            unsafe {
                RMAPI_NODE_PTR = &mut *n;
            }
            WORLD.with(|w| w.borrow_mut().directory_result = Some(result));
            let st = unsafe { set_vaspace_page_directory_full(c, h, Some(0x80000), 4, true) };
            assert_eq!(st.0, directory_control_status(result));
            let owns = !matches!(result, Err((_, false)));
            assert_eq!(n.classes.page_directory(c, h).is_some(), owns);
            if owns {
                // Neither retry nor replacement may overwrite uncertain ownership.
                let count = WORLD.with(|w| w.borrow().directory_calls);
                assert_eq!(
                    unsafe { set_vaspace_page_directory_full(c, h, Some(0x90000), 4, true) },
                    status::IN_USE
                );
                assert_eq!(WORLD.with(|w| w.borrow().directory_calls), count);
                for unset in [Ok(0x1f), Ok(0x65), Err((-12, false)), Err((-5, true))] {
                    WORLD.with(|w| w.borrow_mut().directory_result = Some(unset));
                    assert_ne!(
                        unsafe { set_vaspace_page_directory_full(c, h, None, 0, false) },
                        status::OK
                    );
                    assert_eq!(n.classes.page_directory(c, h).unwrap().address, 0x80000);
                }
            }
            WORLD.with(|w| w.borrow_mut().directory_result = Some(Ok(0)));
            assert_eq!(
                unsafe { set_vaspace_page_directory_full(c, h, None, 0, false) },
                status::OK
            );
            assert!(n.classes.page_directory(c, h).is_none());
            for (root, entries) in [(0, 4), (0x80001, 4), (0x80000, 0)] {
                let count = WORLD.with(|w| w.borrow().directory_calls);
                assert_eq!(
                    unsafe { set_vaspace_page_directory_full(c, h, Some(root), entries, true) },
                    status::INVALID_ARGUMENT
                );
                assert_eq!(WORLD.with(|w| w.borrow().directory_calls), count);
            }
            unsafe {
                RMAPI_NODE_PTR = ptr::null_mut();
            }
        }
    }
    // Legacy native spaces preserve their no-firmware path.
    let (mut n, _, c, h) = setup();
    unsafe {
        RMAPI_NODE_PTR = &mut *n;
    }
    assert_eq!(
        unsafe { set_vaspace_page_directory_full(c, h, Some(0x80000), 512, true) },
        status::OK
    );
    assert_eq!(
        unsafe { set_vaspace_page_directory_full(c, h, None, 0, false) },
        status::OK
    );
    assert_eq!(WORLD.with(|w| w.borrow().directory_calls), 0);
    unsafe {
        RMAPI_NODE_PTR = ptr::null_mut();
    }
}
fn main() {
    channel_resource_cases();
    directory_ownership();
    channel_session_cases();
    channel_stop_retry_cases();
    let who = unsafe { uvm_rm_caller(7) };
    assert_eq!(
        (who.owner, who.pid, who.admin, who.gpu_access),
        (0x1007, 42, false, 0)
    );
    assert_eq!(unsafe { uvm_rm_caller(-1) }.owner, u64::MAX);
    // The actual kernel adapters use the global session and actual FD-derived caller.
    let (mut n, user, c, h) = setup();
    let mut held = None;
    assert_eq!(
        unsafe { uvm_retain_private_space(7, c, h, GPU, epoch(), &mut held) },
        status::INVALID_STATE
    );
    unsafe {
        RMAPI_NODE_PTR = &mut *n;
    }
    assert_eq!(
        unsafe { uvm_retain_private_space(7, c, h, GPU, epoch(), &mut held) },
        status::OK
    );
    let retained =
        unsafe { uvm_private_space_handle(held.as_ref().unwrap(), GPU, epoch(), false) }.unwrap();
    assert_eq!(n.close(user.owner), 1);
    assert_eq!(
        unsafe { uvm_private_space_handle(held.as_ref().unwrap(), GPU, epoch(), false) },
        Ok(retained)
    );
    assert!(unsafe { uvm_release_private_space(&mut held, false) });
    assert!(unsafe { uvm_retire_private_gpu(GPU, epoch(), false) });
    assert_eq!(
        unsafe { (&mut *ptr::addr_of_mut!(PRIVATE_UVM)).finish(&mut n) },
        status::OK
    );
    unsafe {
        RMAPI_NODE_PTR = ptr::null_mut();
    }
    assert!(WORLD.with(|w| w.borrow().heap.is_empty()));
    // Native policy, durable aliases, original-handle/client close and cached device.
    let (mut n, user, c, h) = setup();
    let mut s = Session::new();
    let mut a = None;
    let mut b = None;
    let stranger = Caller {
        owner: 8,
        pid: 99,
        ..user
    };
    assert_eq!(
        s.retain(&mut n, &stranger, c, h, GPU, epoch(), &mut a),
        status::INSUFFICIENT_PERMISSIONS
    );
    assert!(calls().is_empty());
    assert_eq!(
        s.retain(&mut n, &who, c, h, GPU, epoch(), &mut a),
        status::OK
    );
    assert_eq!(
        s.retain(&mut n, &who, c, h, GPU, epoch(), &mut b),
        status::OK
    );
    assert_eq!(calls(), ["device", "subdevice", "dup", "dup"]);
    let (pc, ph, id) = s
        .resolve(&n, a.as_ref().unwrap(), GPU, epoch(), false)
        .unwrap();
    assert_eq!(
        n.server.may_share(
            &Caller {
                admin: true,
                ..stranger
            },
            pc,
            ph
        ),
        Err(status::INSUFFICIENT_PERMISSIONS)
    );
    assert_eq!(n.close(user.owner), 1);
    assert_eq!(n.gpu_release(0), 0);
    WORLD.with(|w| w.borrow_mut().sources.clear());
    assert_eq!(
        s.resolve(&n, a.as_ref().unwrap(), GPU, epoch(), false),
        Ok((pc, ph, id))
    );
    assert_eq!(s.retire_gpu(&mut n, GPU, epoch(), false), status::OK);
    assert_eq!(calls(), ["device", "subdevice", "dup", "dup"]);
    let dir = nv_rs_core::rmapi::channel::PageDir {
        address: 0x80000,
        entries: 512,
        sysmem: true,
    };
    assert_eq!(n.classes.set_page_directory(pc, ph, Some(dir)), status::OK);
    assert_eq!(s.release(&mut n, &mut a, false), status::IN_USE);
    assert_eq!(n.classes.set_page_directory(pc, ph, None), status::OK);
    WORLD.with(|w| w.borrow_mut().fail_free = true);
    assert_eq!(s.release(&mut n, &mut a, false), status::INVALID_STATE);
    assert!(a.is_some());
    WORLD.with(|w| w.borrow_mut().fail_free = false);
    // A native-only child causes a real native IN_USE after confirmed firmware free.
    let mut req = nv_rs_core::rmapi::server::Alloc {
        root: pc,
        parent: ph,
        new: 0,
        class: 2,
        flags: 0,
    };
    assert_eq!(
        n.server
            .alloc(&PRIVATE_CALLER, &mut req, true, &mut [0; 32], &mut Child),
        status::OK
    );
    assert_eq!(s.release(&mut n, &mut a, false), status::IN_USE);
    let count = calls().len();
    assert!(a.is_some());
    assert_eq!(
        n.server
            .free(&PRIVATE_CALLER, pc, req.new, &mut Child)
            .status,
        status::OK
    );
    assert_eq!(s.release(&mut n, &mut a, false), status::OK);
    assert_eq!(calls().len(), count);
    assert_eq!(s.release(&mut n, &mut b, false), status::OK);
    finish(&mut s, &mut n);
    assert_eq!(n.server.resource_count(), 0);
    // Runtime admission can close while the same retained identity still permits cleanup.
    let (mut n, user, c, h) = setup();
    let mut s = Session::new();
    let mut a = None;
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut a),
        status::OK
    );
    WORLD.with(|w| w.borrow_mut().retiring = true);
    assert!(s
        .resolve(&n, a.as_ref().unwrap(), GPU, epoch(), false)
        .is_err());
    assert!(s
        .resolve(&n, a.as_ref().unwrap(), GPU, epoch(), true)
        .is_ok());
    assert!(s
        .resolve(&n, a.as_ref().unwrap(), GPU, epoch() + 1, true)
        .is_err());
    assert_eq!(s.release(&mut n, &mut a, false), status::OK);
    WORLD.with(|w| w.borrow_mut().fail_root = true);
    assert_eq!(
        s.retire_gpu(&mut n, GPU, epoch(), false),
        status::INVALID_STATE
    );
    let count = calls().iter().filter(|c| **c == "free-device").count();
    assert_eq!(
        s.retire_gpu(&mut n, GPU, epoch(), false),
        status::INVALID_STATE
    );
    assert_eq!(
        calls().iter().filter(|c| **c == "free-device").count(),
        count
    );
    assert_eq!(s.finish(&mut n), status::IN_USE);
    WORLD.with(|w| w.borrow_mut().fail_root = false);
    finish(&mut s, &mut n);
    // Two GPUs use one protected native client but distinct epoch/device caches.
    let (mut n, mut user, c, h) = setup();
    user.gpu_access = 3;
    let mut other = v100(1);
    other.card.gpu_id = GPU + 0x100;
    other.card.pci_info.bus += 1;
    n.gpus.add(other).unwrap();
    n.gpu_open(1).unwrap();
    let mut p = device_block(c);
    p[0..4].copy_from_slice(&1u32.to_le_bytes());
    let (st, d) = alloc(&mut n, &user, c, CLASS_DEVICE, &p);
    assert_eq!(st, 0);
    let mut vp = [0; 56];
    vp[4..8].copy_from_slice(&nv_rs_core::rmapi::vaspace::FLAG_EXTERNALLY_OWNED.to_le_bytes());
    let (st, h2) = alloc(&mut n, &user, d, 0x90f1, &vp);
    assert_eq!(st, 0);
    WORLD.with(|w| w.borrow_mut().sources.push((GPU + 0x100, c, h2)));
    let mut s = Session::new();
    let (mut a, mut b) = (None, None);
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut a),
        status::OK
    );
    assert_eq!(
        s.retain(&mut n, &user, c, h2, GPU + 0x100, epoch() + 0x100, &mut b),
        status::OK
    );
    let ra = s
        .resolve(&n, a.as_ref().unwrap(), GPU, epoch(), false)
        .unwrap();
    let rb = s
        .resolve(&n, b.as_ref().unwrap(), GPU + 0x100, epoch() + 0x100, false)
        .unwrap();
    assert_eq!(ra.0, rb.0);
    assert_eq!(s.release(&mut n, &mut a, false), status::OK);
    assert_eq!(s.retire_gpu(&mut n, GPU, epoch(), false), status::OK);
    assert!(s
        .resolve(&n, b.as_ref().unwrap(), GPU + 0x100, epoch() + 0x100, false)
        .is_ok());
    assert_eq!(s.finish(&mut n), status::IN_USE);
    WORLD.with(|w| w.borrow_mut().stopped = true);
    assert_eq!(
        s.retire_gpu(&mut n, GPU + 0x100, epoch() + 0x100, true),
        status::IN_USE
    );
    assert_eq!(s.release(&mut n, &mut b, true), status::OK);
    assert_eq!(
        s.retire_gpu(&mut n, GPU + 0x100, epoch() + 0x100, true),
        status::OK
    );
    assert_eq!(s.finish(&mut n), status::OK);
    assert!(WORLD.with(|w| w.borrow().heap.is_empty()));
    // Definite and uncertain duplicate failure have different native ownership.
    for pending in [false, true] {
        let (mut n, user, c, h) = setup();
        let mut s = Session::new();
        let before = n.server.resource_count();
        let mut a = None;
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.dup_result = status::INVALID_STATE.0;
            w.dup_pending = pending;
        });
        assert_eq!(
            s.retain(&mut n, &user, c, h, GPU, epoch(), &mut a),
            status::INVALID_STATE
        );
        assert_eq!(a.is_some(), pending);
        assert_eq!(n.server.resource_count(), before + 2 + usize::from(pending));
        if pending {
            assert!(s
                .resolve(&n, a.as_ref().unwrap(), GPU, epoch(), false)
                .is_err());
            assert_eq!(s.release(&mut n, &mut a, false), status::OK);
        }
        finish(&mut s, &mut n);
    }
    // Failed root/device publication remains in the cache and blocks native release
    // until its matching checked cleanup; exact stop requires the original epoch.
    for (rp, dp) in [(false, false), (true, false), (false, true)] {
        let (mut n, user, c, h) = setup();
        let mut s = Session::new();
        let mut a = None;
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.device_result = status::INVALID_STATE.0;
            w.root_pending = rp;
            w.device_pending = dp;
        });
        assert_eq!(
            s.retain(&mut n, &user, c, h, GPU, epoch(), &mut a),
            status::INVALID_STATE
        );
        assert!(a.is_none());
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.fail_free = true;
            w.stopped = true;
            w.epoch_delta = 1;
        });
        assert_eq!(
            s.retire_gpu(&mut n, GPU, epoch(), true),
            status::INVALID_STATE
        );
        WORLD.with(|w| w.borrow_mut().epoch_delta = 0);
        finish(&mut s, &mut n);
    }
    // A native subdevice failure follows the published device, and both
    // definite and ambiguous firmware failures retain native cache ownership.
    for scenario in 0..3 {
        let (mut n, user, c, h) = setup();
        let mut s = Session::new();
        let mut a = None;
        let before = n.server.resource_count();
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.native_oom_after_device = scenario == 0;
            w.subdevice_result = status::INVALID_STATE.0;
            w.subdevice_pending = scenario == 2;
        });
        assert_eq!(
            s.retain(&mut n, &user, c, h, GPU, epoch(), &mut a),
            if scenario == 0 {
                status::INSUFFICIENT_RESOURCES
            } else {
                status::INVALID_STATE
            }
        );
        assert!(a.is_none());
        assert!(!calls().contains(&"dup"));
        assert_eq!(
            n.server.resource_count(),
            before + if scenario == 0 { 1 } else { 2 }
        );
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.native_oom = false;
            w.fail_free = true;
        });
        assert_eq!(
            s.retire_gpu(&mut n, GPU, epoch(), false),
            status::INVALID_STATE
        );
        assert_eq!(s.finish(&mut n), status::IN_USE);
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.fail_free = false;
        });
        finish(&mut s, &mut n);
        assert_eq!(n.server.resource_count(), before);
        assert_eq!(
            calls().iter().filter(|c| **c == "free-subdevice").count(),
            if scenario == 2 { 2 } else { 0 }
        );
    }
    // Native descendants of the cached subdevice retain it and the GPU hold.
    let (mut n, user, c, h) = setup();
    let mut s = Session::new();
    let mut a = None;
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut a),
        status::OK
    );
    let (pc, ph, _) = s
        .resolve(&n, a.as_ref().unwrap(), GPU, epoch(), false)
        .unwrap();
    let pd = n.classes.find(pc, ph).unwrap().parent;
    let sub = WORLD.with(|w| {
        w.borrow()
            .mirrors
            .iter()
            .find_map(|((_, c, h), (p, k, _))| (*c == pc && *p == pd && *k == 0x2080).then_some(*h))
            .unwrap()
    });
    let mut req = nv_rs_core::rmapi::server::Alloc {
        root: pc,
        parent: sub,
        new: 0,
        class: 2,
        flags: 0,
    };
    assert_eq!(
        n.server
            .alloc(&PRIVATE_CALLER, &mut req, true, &mut [0; 32], &mut Child),
        status::OK
    );
    assert_eq!(s.release(&mut n, &mut a, false), status::OK);
    let before = calls().len();
    assert_eq!(s.retire_gpu(&mut n, GPU, epoch(), false), status::IN_USE);
    assert_eq!(calls().len(), before);
    assert_eq!(
        n.server
            .free(&PRIVATE_CALLER, pc, req.new, &mut Child)
            .status,
        status::OK
    );
    finish(&mut s, &mut n);
    assert_eq!(
        &calls()[calls().len() - 3..],
        ["free-subdevice", "free-device", "free-root"]
    );
    // Device-cache allocation fails before native/firmware ownership changes.
    for native in [false, true] {
        let (mut n, user, c, h) = setup();
        let mut s = Session::new();
        let mut a = None;
        let before = n.server.resource_count();
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.oom = !native;
            w.native_oom = native;
        });
        assert_eq!(
            s.retain(&mut n, &user, c, h, GPU, epoch(), &mut a),
            if native {
                status::INSUFFICIENT_RESOURCES
            } else {
                status::NO_MEMORY
            }
        );
        assert!(a.is_none());
        assert_eq!(n.server.resource_count(), before);
        assert!(calls().is_empty());
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.oom = false;
            w.native_oom = false;
        });
        finish(&mut s, &mut n);
    }
    println!("Actual private Session/native RM: caller policy, one cached device, source-client/GPU-file close, pending versus rejected DUP, directory guard, native failure after firmware retirement, failed root/device ownership, exact stop and allocation exhaustion passed");
}

fn channel_resource_cases() {
    use ga10x_objects::resources::Retirement;
    // Rejection before lease acquisition, then saved ownership on success.
    for fail_publication in [false, true] {
        let (mut n, user, c, h, ch) = channel_fixture_setup(true);
        let mut s = Session::new();
        let mut held = None;
        assert_eq!(
            s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
            status::OK
        );
        let t = s
            .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
            .unwrap();
        WORLD.with(|w| w.borrow_mut().resource_acquire_fail = true);
        assert_eq!(s.acquire_resources(&n, 7, 8, t), Err(status::NO_MEMORY));
        assert!(WORLD.with(|w| w.borrow().leases.is_empty()));
        WORLD.with(|w| w.borrow_mut().resource_acquire_fail = false);
        let set = s.acquire_resources(&n, 7, 8, t).unwrap();
        let (key, saved) = s.channel_resources(&n, 7, 8, t, false).unwrap();
        assert_eq!(set, saved);
        assert_eq!(key.lease, set.lease);
        assert_eq!(s.acquire_resources(&n, 7, 8, t), Err(status::IN_USE));
        for (owner, tree, token) in [(9, 8, t), (7, 9, t), (7, 8, t + 1)] {
            assert!(s.channel_resources(&n, owner, tree, token, false).is_err());
            assert_ne!(s.publish_resources(&n, owner, tree, token), status::OK);
            assert_ne!(
                s.retire_resources(owner, tree, token, Retirement::Retired),
                status::OK
            );
        }
        assert_eq!(
            s.retire_resources(7, 8, t, Retirement::Uncertain),
            status::IN_USE
        );
        if fail_publication {
            WORLD.with(|w| w.borrow_mut().resource_publish_fail = true);
            assert_eq!(s.publish_resources(&n, 7, 8, t), status::INVALID_STATE);
        }
        // No PTE/PROMOTE was permitted; no STOP needed for the lease. A failed
        // descriptor release must block c574 FREE and remain retryable.
        WORLD.with(|w| w.borrow_mut().resource_release_fail = true);
        let before = calls();
        assert_eq!(
            s.release_channel(&mut n, 7, 8, t, false),
            status::INVALID_STATE
        );
        assert!(!calls()[before.len()..].contains(&"free-retainer"));
        assert_eq!(WORLD.with(|w| w.borrow().leases.len()), 1);
        assert!(s.channel_identity(&n, 7, 8, t, true).is_err());
        // Failed portable registration may discard the channel token. A VA
        // teardown must still find and retry the unpublished lease record.
        if fail_publication {
            assert_eq!(s.release(&mut n, &mut held, false), status::INVALID_STATE);
            assert!(held.is_some());
            assert!(!calls()[before.len()..].contains(&"free-retainer"));
        }
        WORLD.with(|w| w.borrow_mut().resource_release_fail = false);
        if !fail_publication {
            assert_eq!(s.release_channel(&mut n, 7, 8, t, false), status::OK);
        }
        assert_eq!(s.release(&mut n, &mut held, false), status::OK);
        assert_eq!(WORLD.with(|w| w.borrow().resource_releases), 1);
        assert!(held.is_none());
        finish(&mut s, &mut n);
    }
    // Published leases survive an unrelated epoch. Exact whole-runtime stop
    // retires the arena without looking up/releasing a key in another runtime.
    let (mut n, user, c, h, ch) = channel_fixture_setup(false);
    let mut s = Session::new();
    let mut held = None;
    assert_eq!(
        s.retain(&mut n, &user, c, h, GPU, epoch(), &mut held),
        status::OK
    );
    let t = s
        .retain_channel(&mut n, &user, held.as_ref().unwrap(), 7, 8, c, ch)
        .unwrap();
    s.acquire_resources(&n, 7, 8, t).unwrap();
    assert_eq!(s.publish_resources(&n, 7, 8, t), status::OK);
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.stopped = true;
        w.epoch_delta = 1;
    });
    let before = calls();
    assert_eq!(
        s.release_channel(&mut n, 7, 8, t, true),
        status::INVALID_STATE
    );
    assert_eq!(calls(), before);
    WORLD.with(|w| w.borrow_mut().epoch_delta = 0);
    assert_eq!(s.release(&mut n, &mut held, true), status::OK);
    assert_eq!(WORLD.with(|w| w.borrow().resource_releases), 0);
    assert!(!calls()[before.len()..].contains(&"release-resources"));
    finish(&mut s, &mut n);
    // Actual global adapters retain the same scope and publication ordering.
    let (mut n, _user, c, h, ch) = channel_fixture_setup(true);
    let mut held = None;
    unsafe {
        RMAPI_NODE_PTR = &mut *n;
    }
    assert_eq!(
        unsafe { uvm_retain_private_space(7, c, h, GPU, epoch(), &mut held) },
        status::OK
    );
    let t = unsafe { uvm_retain_private_channel(held.as_ref().unwrap(), 7, 8, 7, c, ch) }.unwrap();
    let set = unsafe { uvm_acquire_private_resources(7, 8, t) }.unwrap();
    assert_eq!(
        unsafe { uvm_private_resources(7, 8, t, false) }.unwrap().1,
        set
    );
    assert_eq!(
        unsafe { uvm_publish_private_resources(7, 8, t) },
        status::OK
    );
    assert!(!unsafe { uvm_release_private_channel(7, 8, t, false) });
    assert_eq!(
        unsafe { uvm_stop_private_channel(7, 8, t, true) },
        Ok(nv_rs_core::uvm::channel_stop::ChannelStop::Stopped)
    );
    assert_eq!(
        unsafe { uvm_retire_private_resources(7, 8, t, Retirement::Retired) },
        status::OK
    );
    assert!(unsafe { uvm_release_private_channel(7, 8, t, false) });
    assert!(unsafe { uvm_release_private_space(&mut held, false) });
    assert!(unsafe { uvm_retire_private_gpu(GPU, epoch(), false) });
    assert_eq!(
        unsafe { (&mut *ptr::addr_of_mut!(PRIVATE_UVM)).finish(&mut n) },
        status::OK
    );
    unsafe {
        RMAPI_NODE_PTR = ptr::null_mut();
    }
    println!("Actual Session descriptor ownership: durable acquisition, exact scope/runtime, publication, unpublished rollback, explicit retirement, failure/retry, no double release and stopped-arena cleanup passed");
}
