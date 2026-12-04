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
#[path = "uvm_private.rs"]
mod private;
use private::Session;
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
    mirrors: HashMap<(u32, u32, u32), (u32, u32, bool)>,
    sources: Vec<(u32, u32, u32)>,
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
                _ => "free-va",
            });
            if w.fail_free && !stop {
                return status::INVALID_STATE.0;
            }
            let found = w.mirrors.remove(&(g, c, h));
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
fn main() {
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
