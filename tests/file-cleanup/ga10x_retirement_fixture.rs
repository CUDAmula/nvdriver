//! Execute production retirement methods; mock only their external boundaries.
//! The event trace observes actual release ordering, including retained failures.
#![allow(dead_code)]
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::{cell::RefCell, ffi::c_void, ptr};
const EBUSY: i32 = -16;
unsafe fn nv_rs_pci_dsn(_: *mut c_void) -> u64 {
    99
}
unsafe fn nv_rs_pci_gpu_id(_: *mut c_void) -> u32 {
    7
}
unsafe fn nv_rs_rmapi_node_lock() {
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        assert!(!w.locked);
        w.locked = true;
    });
}
unsafe fn nv_rs_rmapi_node_unlock() {
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        assert!(w.locked);
        w.locked = false;
    });
}
unsafe fn nv_rs_uvm_retire_gpu(gpu: u32, epoch: u64, stopped: bool) -> i32 {
    if stopped {
        assert!(stopped_epoch_matches(gpu, epoch));
    }
    event(if stopped {
        "uvm-after-stop"
    } else {
        "uvm-incoming"
    });
    WORLD.with(|w| {
        let w = w.borrow();
        if (stopped && w.uvm_finish_fail) || (!stopped && w.uvm_begin_fail) {
            -16
        } else {
            0
        }
    })
}
mod rmapi_node {
    pub unsafe fn ga10x_clear_peer_window(_: u32) {
        super::event("peer-window-disabled");
    }
}
mod gsp_route {
    pub fn forget_gpu(_: u32, _: Option<()>) {
        assert!(super::WORLD.with(|w| w.borrow().locked));
        super::event("mirrors-forgotten");
    }
}

const GSP: u32 = 0x110000;
const SEC2: u32 = 0x840000;
const RV: u32 = 0x1000;
#[derive(Default)]
struct World {
    events: Vec<&'static str>,
    locked: bool,
    pci_status: i32,
    hbm_ok: bool,
    fmc_reset_ok: bool,
    uvm_begin_fail: bool,
    uvm_finish_fail: bool,
}
thread_local! { static WORLD: RefCell<World> = RefCell::new(World::default()); }
fn event(e: &'static str) {
    WORLD.with(|w| w.borrow_mut().events.push(e));
}
fn events() -> Vec<&'static str> {
    WORLD.with(|w| w.borrow().events.clone())
}
fn reset_world() {
    WORLD.with(|w| {
        *w.borrow_mut() = World {
            hbm_ok: true,
            fmc_reset_ok: true,
            ..Default::default()
        }
    });
}
fn busy_us(_: u32) {}
fn poll_sleep(_: u32, mut predicate: impl FnMut() -> bool) -> bool {
    predicate()
}
struct PciRegIo(*mut c_void);
unsafe fn nv_rs_pci_quiesce_dma(_: *mut c_void) -> i32 {
    event("pci-drain");
    WORLD.with(|w| w.borrow().pci_status)
}
mod nv_rs_core {
    pub mod gpu {
        pub mod hbm_clock {
            pub const PROFILE_GA100: () = ();
            pub struct HbmCoeff(pub u32);
            pub fn restore_hbm_for_profile(
                _: &mut crate::PciRegIo,
                _: &(),
                _: HbmCoeff,
                _: fn(u32),
            ) -> bool {
                crate::event("hbm-restore");
                crate::WORLD.with(|w| w.borrow().hbm_ok)
            }
        }
        pub mod gsp_boot {
            pub fn reset_gsp_falcon_gh100(_: &mut crate::PciRegIo) -> Result<(), i32> {
                crate::event("fmc-reset");
                if crate::WORLD.with(|w| w.borrow().fmc_reset_ok) {
                    Ok(())
                } else {
                    Err(-5)
                }
            }
        }
    }
}
mod gmcapi {
    pub const CMD_GSP_SUSPEND: u32 = 0x20;
}
mod function {
    pub const UNLOADING_GUEST_DRIVER: u32 = 47;
}
#[derive(Clone, Copy, PartialEq)]
enum GspAbiVersion {
    R620,
    Legacy,
}
struct Release(GspAbiVersion);
impl Release {
    fn abi(&self) -> GspAbiVersion {
        self.0
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Family {
    Turing,
    Ampere,
    Fsp,
}
mod fsp {
    pub fn boots_through_fsp(family: super::Family) -> bool {
        family == super::Family::Fsp
    }
    pub fn program_sysmem_flush(_: &mut super::PciRegIo, value: u64) -> Result<(), i32> {
        assert_eq!(value, 0);
        super::event("flush-zero");
        Ok(())
    }
}
mod fw {
    pub enum BooterUnloadOutcome {
        Clean,
        MailboxError(u32),
        Wpr2StillUp { lo: u32, hi: u32 },
    }
    pub fn classify_booter_unload(m0: u32, lo: u32, hi: u32) -> BooterUnloadOutcome {
        if m0 != 0 {
            BooterUnloadOutcome::MailboxError(m0)
        } else if hi >> 4 != 0 {
            BooterUnloadOutcome::Wpr2StillUp { lo, hi }
        } else {
            BooterUnloadOutcome::Clean
        }
    }
}
struct Buffer {
    live: bool,
}
struct Image {
    buf: Buffer,
}
struct Dma {
    name: &'static str,
    fail: usize,
    open: bool,
}
impl Dma {
    unsafe fn force_close(&mut self) -> Result<(), i32> {
        assert!(self.open, "double DMA close");
        if self.fail != 0 {
            self.fail -= 1;
            event("dma-close-failed");
            return Err(-5);
        }
        self.open = false;
        event(self.name);
        Ok(())
    }
}
struct Ga10xGsp {
    pci: *mut c_void,
    admission_hold: bool,
    retire_unload_failed: bool,
    dma_quiesced: bool,
    dma_open: bool,
    dma: Dma,
    bus_master: bool,
    running: bool,
    ga100_hbm_baseline: u32,
    release: Release,
    fw_family: Family,
    frts_started: bool,
    booter_unload: Image,
    fwsec_sb: Image,
    sysmem_flush: Buffer,
    readable: bool,
    suspend_result: Result<(u32, usize), i32>,
    mailbox: u32,
    wpr_hi: u32,
    booter_result: Result<(u32, u32), i32>,
    booter_clears_wpr: bool,
    gsp_reset_ok: bool,
    sec2_reset_ok: bool,
    fmc: bool,
    halted: bool,
    os_live: bool,
}
impl Ga10xGsp {
    fn new(family: Family) -> Self {
        Self {
            pci: ptr::null_mut(),
            admission_hold: false,
            retire_unload_failed: false,
            dma_quiesced: false,
            dma_open: true,
            dma: Dma {
                name: "firmware-free",
                fail: 0,
                open: true,
            },
            bus_master: true,
            running: true,
            ga100_hbm_baseline: 0,
            release: Release(GspAbiVersion::R620),
            fw_family: family,
            frts_started: true,
            booter_unload: Image {
                buf: Buffer { live: true },
            },
            fwsec_sb: Image {
                buf: Buffer { live: true },
            },
            sysmem_flush: Buffer { live: true },
            readable: true,
            suspend_result: Ok((0, 0)),
            mailbox: 0x80000000,
            wpr_hi: 0,
            booter_result: Ok((0, 0)),
            booter_clears_wpr: true,
            gsp_reset_ok: true,
            sec2_reset_ok: true,
            fmc: false,
            halted: true,
            os_live: true,
        }
    }
    fn rd(&self, address: u32) -> u32 {
        if !self.readable {
            return u32::MAX;
        }
        match address {
            0 => 0x1234,
            0x1fa828 => self.wpr_hi,
            a if a == GSP + 0x040 => self.mailbox,
            a if a == GSP + RV + 0x388 => {
                if self.halted {
                    0x10
                } else {
                    0x80
                }
            }
            _ => 0,
        }
    }
    fn frd(&self, base: u32, offset: u32) -> u32 {
        self.rd(base + offset)
    }
    fn wr(&self, _: u32, value: u32) {
        assert_eq!(value, 0);
        event("flush-zero");
    }
    fn error(&self, _: &[u8], _: u64, _: u64, _: u64, _: u64) {}
    fn note(&self, _: &[u8], _: u64, _: u64, _: u64, _: u64) {}
    fn turing(&self) -> bool {
        self.fw_family == Family::Turing
    }
    fn is_fmc_boot(&self) -> bool {
        self.fmc
    }
    fn push_gmc(&mut self, command: u32, args: &[u32], flags: u32) -> Result<(), i32> {
        assert_eq!(command, gmcapi::CMD_GSP_SUSPEND);
        assert_eq!(args, [0]);
        assert_eq!(flags, 0);
        event("suspend-gmc");
        self.suspend_result.map(|_| ())
    }
    fn rpc(&mut self, command: u32, args: &[u8], reply: &mut [u8]) -> Result<(u32, usize), i32> {
        assert_eq!(command, function::UNLOADING_GUEST_DRIVER);
        assert_eq!(args, [0; 8]);
        assert!(reply.is_empty());
        event("suspend-rpc");
        self.suspend_result
    }
    fn reset(&mut self, base: u32) -> Result<(), i32> {
        let ok = if base == GSP {
            event("gsp-reset");
            self.gsp_reset_ok
        } else {
            assert_eq!(base, SEC2);
            event("sec2-reset");
            self.sec2_reset_ok
        };
        if ok {
            Ok(())
        } else {
            Err(-5)
        }
    }
    fn run(&mut self, kind: u32, _: u32, _: u32, _: Option<u32>) -> Result<(u32, u32), i32> {
        if kind == 1 {
            event("booter-unload");
            if self.booter_clears_wpr {
                self.wpr_hi = 0;
            }
            self.booter_result
        } else {
            assert_eq!(kind, 2);
            event("fwsec-sb");
            Ok((0, 0))
        }
    }
    fn release_os(&mut self) {
        if self.os_live {
            self.os_live = false;
            event("os-free");
        }
    }
}
struct FiniStatus {
    dma_closed: bool,
    pending_hbm_baseline: u32,
}
struct SysPool {
    open: bool,
    dma: Dma,
}
struct Memory;
impl Memory {
    fn fini(&mut self) {
        event("vram-arena-forget");
    }
}
struct Ga10xGpu {
    pci: *mut c_void,
    gsp: *mut Ga10xGsp,
    sys: SysPool,
    mem: Memory,
    scratch: *mut u8,
}
struct Heap<T>(Box<T>);
impl<T> Heap<T> {
    fn get(&mut self) -> &mut T {
        &mut self.0
    }
    fn into_raw(mut self) -> *mut T {
        let p: *mut T = &mut *self.0;
        std::mem::forget(self);
        p
    }
    unsafe fn from_raw(p: *mut T) -> Option<Self> {
        if p.is_null() {
            None
        } else {
            Some(Self(unsafe { Box::from_raw(p) }))
        }
    }
}
impl<T> Drop for Heap<T> {
    fn drop(&mut self) {
        event("gsp-heap-free");
    }
}
mod ga10x_events {
    pub fn stop(_: &mut super::Ga10xGpu) {
        super::event("stop-events");
    }
}
mod ga10x_gsp {
    pub fn retry_ga100_hbm_baseline_restore(_: *mut super::c_void, _: u32) -> bool {
        super::event("hbm-retry");
        super::WORLD.with(|w| w.borrow().hbm_ok)
    }
    pub fn error(_: *mut super::c_void, _: &[u8], _: u64, _: u64, _: u64, _: u64) {}
    pub fn free(p: *mut u8) {
        if !p.is_null() {
            drop(unsafe { Box::from_raw(p) });
            super::event("scratch-free");
        }
    }
}
include!("ga10x_retirement_production.inc");
fn no_backing_released() {
    for e in [
        "firmware-free",
        "pool-free",
        "vram-arena-forget",
        "gsp-heap-free",
        "scratch-free",
        "os-free",
    ] {
        assert!(!events().contains(&e), "unexpected {e} in {:?}", events());
    }
}
fn count(e: &str) -> usize {
    events().iter().filter(|&&s| s == e).count()
}
fn new_gpu(gsp: Ga10xGsp) -> Ga10xGpu {
    Ga10xGpu {
        pci: ptr::null_mut(),
        gsp: Box::into_raw(Box::new(gsp)),
        sys: SysPool {
            open: true,
            dma: Dma {
                name: "pool-free",
                fail: 0,
                open: true,
            },
        },
        mem: Memory,
        scratch: Box::into_raw(Box::new(0)),
    }
}
// Test-harness disposal, only after the retained-state assertions; no driver recovery claim.
fn discard_fixture(g: Ga10xGpu) {
    if !g.gsp.is_null() {
        drop(unsafe { Box::from_raw(g.gsp) });
    }
    if !g.scratch.is_null() {
        drop(unsafe { Box::from_raw(g.scratch) });
    }
}
fn install_slot(index: usize, id: u32, pci: usize, gsp: Ga10xGsp) -> *mut Ga10xGpu {
    assert!(reserve_cache_lifetime(id));
    record_cache_stop(id, false);
    let mut g = new_gpu(gsp);
    g.pci = pci as *mut c_void;
    let p = Box::into_raw(Box::new(g));
    let s = &SLOTS[index];
    assert_eq!(s.state.load(Ordering::Acquire), FREE);
    s.gpu.store(p, Ordering::Release);
    s.gpu_id.store(id, Ordering::Release);
    s.pci_token.store(pci, Ordering::Release);
    s.dma_leaked.store(false, Ordering::Release);
    s.pending_hbm_baseline.store(0, Ordering::Release);
    s.epoch.store(reserve_epoch().unwrap(), Ordering::Release);
    s.retiring.store(false, Ordering::Release);
    s.uvm_pending.store(false, Ordering::Release);
    s.cache_stopped.store(false, Ordering::Release);
    s.state.store(ACTIVE, Ordering::Release);
    p
}
fn discard_slot(index: usize) {
    let s = &SLOTS[index];
    let p = s.gpu.swap(ptr::null_mut(), Ordering::AcqRel);
    if !p.is_null() {
        discard_fixture(*unsafe { Box::from_raw(p) });
    }
    s.state.store(FREE, Ordering::Release);
    s.pci_token.store(0, Ordering::Release);
    s.dma_leaked.store(false, Ordering::Release);
    s.pending_hbm_baseline.store(0, Ordering::Release);
}
fn check_peer_retirement_gate() {
    reset_world();
    let held = install_slot(0, 7, 0x1000, Ga10xGsp::new(Family::Turing));
    let epoch = mapping_epoch(7).unwrap();
    assert!(!stopped_epoch_matches(7, epoch));
    assert!(!stopped_epoch_matches(7, 0));
    assert!(!cache_stop_confirmed(7));
    assert!(!cache_stop_confirmed(999));
    WORLD.with(|w| w.borrow_mut().uvm_begin_fail = true);
    assert_eq!(end(7), Err(EBUSY));
    assert_eq!(SLOTS[0].state.load(Ordering::Acquire), ACTIVE);
    assert_eq!(SLOTS[0].gpu.load(Ordering::Acquire), held);
    assert_eq!(mapping_epoch(7), None);
    assert_eq!(flush_epoch(7), Some(epoch));
    assert_eq!(count("peer-window-disabled"), 0);
    no_backing_released();
    assert!(!cache_stop_confirmed(7));
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.uvm_begin_fail = false;
        w.uvm_finish_fail = true;
    });
    assert_eq!(end(7), Err(EBUSY));
    assert_eq!(SLOTS[0].state.load(Ordering::Acquire), QUARANTINED);
    assert!(SLOTS[0].uvm_pending.load(Ordering::Acquire));
    assert!(cache_stop_confirmed(7));
    assert!(stopped_epoch_matches(7, epoch));
    assert!(!stopped_epoch_matches(7, epoch + 1));
    assert!(!stopped_epoch_matches(8, epoch));
    assert_eq!(SLOTS[0].pci_token.load(Ordering::Acquire), 0x1000);
    let trace = events();
    assert!(
        trace.iter().position(|&e| e == "uvm-incoming").unwrap()
            < trace
                .iter()
                .position(|&e| e == "peer-window-disabled")
                .unwrap()
    );
    assert!(
        trace.iter().position(|&e| e == "pci-drain").unwrap()
            < trace.iter().position(|&e| e == "uvm-after-stop").unwrap()
    );
    WORLD.with(|w| w.borrow_mut().uvm_finish_fail = false);
    assert_eq!(end(7), Ok(()));
    assert_eq!(count("pool-free"), 1);
    assert_eq!(flush_epoch(7), None);
    assert!(!stopped_epoch_matches(7, epoch));
    assert!(cache_stop_confirmed(7));
    install_slot(0, 7, 0x1000, Ga10xGsp::new(Family::Ampere));
    assert!(!cache_stop_confirmed(7));
    assert_ne!(mapping_epoch(7), Some(epoch));
    assert!(!stopped_epoch_matches(7, epoch));
    assert_eq!(end(7), Ok(()));
    NEXT_EPOCH.store(u64::MAX, Ordering::Release);
    assert_eq!(reserve_epoch(), None);
    NEXT_EPOCH.store(1000, Ordering::Release);
}

fn check_bar_admission_hold() {
    reset_world();
    let mut gsp = Ga10xGsp::new(Family::Turing);
    gsp.admission_hold = true;
    let owner = install_slot(0, 7, 0x1000, gsp);
    let slot = &SLOTS[0];
    slot.state.store(QUARANTINED, Ordering::Release);
    slot.dma_leaked.store(true, Ordering::Release);
    let epoch = slot.epoch.load(Ordering::Acquire);
    for _ in 0..3 {
        assert_eq!(end(7), Err(EBUSY));
        assert_eq!(
            unsafe { nv_rs_ga10x_retry_retire(0x1000 as *mut c_void) },
            EBUSY
        );
        assert_eq!(unsafe { (*owner).teardown() }, (true, 0));
        assert!(!unsafe { (*(*owner).gsp).fini() }.dma_closed);
        assert!(
            events().is_empty(),
            "held admission must not stop/reset/drain/free"
        );
        assert_eq!(slot.gpu.load(Ordering::Acquire), owner);
        assert_eq!(slot.epoch.load(Ordering::Acquire), epoch);
        assert_eq!(slot.pci_token.load(Ordering::Acquire), 0x1000);
        assert_eq!(slot.state.load(Ordering::Acquire), QUARANTINED);
        assert!(!cache_stop_confirmed(7));
        assert!(!stopped_epoch_matches(7, epoch));
    }
    discard_slot(0); // Mock-only disposal, never driver recovery.
}
fn check_slot_retirement() {
    reset_world();
    let p = install_slot(0, 7, 0x1000, Ga10xGsp::new(Family::Ampere));
    WORLD.with(|w| w.borrow_mut().pci_status = -110);
    assert_eq!(
        unsafe { nv_rs_ga10x_retry_retire(0x1000 as *mut c_void) },
        EBUSY
    );
    let s = &SLOTS[0];
    assert_eq!(s.state.load(Ordering::Acquire), QUARANTINED);
    assert_eq!(s.gpu.load(Ordering::Acquire), p);
    assert_eq!(s.pci_token.load(Ordering::Acquire), 0x1000);
    assert_eq!(count("mirrors-forgotten"), 0);
    no_backing_released();
    let calls = count("pci-drain");
    assert_eq!(
        unsafe { nv_rs_ga10x_retry_retire(0x2000 as *mut c_void) },
        -19
    );
    assert_eq!(count("pci-drain"), calls);
    assert!(!WORLD.with(|w| w.borrow().locked));
    WORLD.with(|w| w.borrow_mut().pci_status = 0);
    assert_eq!(
        unsafe { nv_rs_ga10x_retry_retire(0x1000 as *mut c_void) },
        0
    );
    assert_eq!(s.state.load(Ordering::Acquire), FREE);
    assert!(s.gpu.load(Ordering::Acquire).is_null());
    assert_eq!(s.pci_token.load(Ordering::Acquire), 0);
    assert_eq!(count("mirrors-forgotten"), 1);
    assert_eq!(
        unsafe { nv_rs_ga10x_retry_retire(0x1000 as *mut c_void) },
        -2
    );
    assert_eq!(count("mirrors-forgotten"), 1);
    reset_world();
    install_slot(0, 7, 0x1000, Ga10xGsp::new(Family::Turing));
    let mut second = Ga10xGsp::new(Family::Ampere);
    second.readable = false;
    let held = install_slot(1, 8, 0x2000, second);
    assert_eq!(end_all(), Err(EBUSY));
    assert_eq!(SLOTS[0].state.load(Ordering::Acquire), FREE);
    assert_eq!(SLOTS[1].gpu.load(Ordering::Acquire), held);
    assert_eq!(end_all(), Err(EBUSY));
    assert_eq!(count("pool-free"), 1);
    discard_slot(1);
    for state in [BOOTING, ENDING] {
        reset_world();
        s.gpu_id.store(7, Ordering::Release);
        s.state.store(state, Ordering::Release);
        assert_eq!(end(7), Err(EBUSY));
        assert_eq!(s.state.load(Ordering::Acquire), state);
        no_backing_released();
        discard_slot(0);
    }
    reset_world();
    s.gpu_id.store(7, Ordering::Release);
    s.state.store(ACTIVE, Ordering::Release);
    assert_eq!(end(7), Err(EBUSY));
    assert!(s.dma_leaked.load(Ordering::Acquire));
    discard_slot(0);
    reset_world();
    s.state.store(QUARANTINED, Ordering::Release);
    s.gpu_id.store(7, Ordering::Release);
    s.pending_hbm_baseline.store(0x456, Ordering::Release);
    s.pci_token.store(0x1000, Ordering::Release);
    WORLD.with(|w| w.borrow_mut().hbm_ok = false);
    assert_eq!(end(7), Err(EBUSY));
    assert_eq!(s.pending_hbm_baseline.load(Ordering::Acquire), 0x456);
    assert_eq!(s.pci_token.load(Ordering::Acquire), 0x1000);
    WORLD.with(|w| w.borrow_mut().hbm_ok = true);
    assert_eq!(end(7), Ok(()));
    assert_eq!(s.state.load(Ordering::Acquire), FREE);
    assert_eq!(s.pending_hbm_baseline.load(Ordering::Acquire), 0);
    assert_eq!(unsafe { nv_rs_ga10x_retry_retire(ptr::null_mut()) }, -22);
}
fn check_cache_lifetime_history() {
    reset_world();
    assert!(reserve_cache_lifetime(42));
    assert!(!cache_stop_confirmed(42));
    record_cache_stop(42, true);
    assert!(cache_stop_confirmed(42));
    install_slot(0, 42, 0x3000, Ga10xGsp::new(Family::Turing));
    // Even a stale recorded stop cannot override an active/booting/uncertain slot.
    record_cache_stop(42, true);
    assert!(!cache_stop_confirmed(42));
    SLOTS[0].state.store(BOOTING, Ordering::Release);
    assert!(!cache_stop_confirmed(42));
    SLOTS[0].state.store(QUARANTINED, Ordering::Release);
    assert!(!cache_stop_confirmed(42));
    SLOTS[0].state.store(ACTIVE, Ordering::Release);
    assert_eq!(end(42), Ok(()));
    assert!(cache_stop_confirmed(42));
    install_slot(0, 43, 0x4000, Ga10xGsp::new(Family::Ampere));
    assert!(cache_stop_confirmed(42)); // Runtime slot reuse preserves old backing evidence.
    assert!(!cache_stop_confirmed(43));
    assert_eq!(end(43), Ok(()));
    let used = CACHE_LIFETIMES
        .iter()
        .filter(|e| e.load(Ordering::Acquire) != 0)
        .count();
    let mut added = 0;
    for id in 100..100 + CACHE_OWNERS as u32 {
        added += usize::from(reserve_cache_lifetime(id));
    }
    assert_eq!(added + used, CACHE_OWNERS);
    assert!(!reserve_cache_lifetime(999));
    assert!(reserve_cache_lifetime(42));
    assert!(cache_stop_confirmed(42));
}

fn main() {
    check_peer_retirement_gate();
    // Successful Turing and Ampere release: firmware halt/reset -> PCI drain ->
    // firmware context -> private pool -> CPU arena metadata -> heap/scratch.
    for family in [Family::Turing, Family::Ampere] {
        reset_world();
        let mut g = new_gpu(Ga10xGsp::new(family));
        assert_eq!(g.teardown(), (false, 0));
        let trace = events();
        let pos = |e| trace.iter().position(|&s| s == e).unwrap();
        for (a, b) in [
            ("stop-events", "suspend-gmc"),
            ("gsp-reset", "pci-drain"),
            ("sec2-reset", "pci-drain"),
            ("pci-drain", "firmware-free"),
            ("firmware-free", "pool-free"),
            ("pool-free", "vram-arena-forget"),
            ("vram-arena-forget", "gsp-heap-free"),
            ("gsp-heap-free", "scratch-free"),
        ] {
            assert!(pos(a) < pos(b), "{trace:?}");
        }
        assert!(g.gsp.is_null() && g.scratch.is_null() && !g.sys.open);
        discard_fixture(g);
    }
    // Ambiguous submissions and absent acknowledgement stay latched even if a
    // later call can see a stale/success mailbox; neither PCI nor DMA is freed.
    for (abi, result, mailbox) in [
        (GspAbiVersion::R620, Err(-110), 0x80000000),
        (GspAbiVersion::Legacy, Ok((0x65, 0)), 0x80000000),
        (GspAbiVersion::R620, Ok((0, 0)), 0),
    ] {
        reset_world();
        let mut g = Ga10xGsp::new(Family::Ampere);
        g.release = Release(abi);
        g.suspend_result = result;
        g.mailbox = mailbox;
        assert!(!g.fini().dma_closed);
        assert!(g.retire_unload_failed);
        g.suspend_result = Ok((0, 0));
        g.mailbox = 0x80000000;
        assert!(!g.fini().dma_closed);
        no_backing_released();
        assert_eq!(count("pci-drain"), 0);
        assert_eq!(count("suspend-gmc") + count("suspend-rpc"), 1);
    }
    reset_world();
    let mut g = new_gpu(Ga10xGsp::new(Family::Turing));
    unsafe {
        (*g.gsp).readable = false;
    }
    let before = (g.gsp, g.scratch);
    assert_eq!(g.teardown(), (true, 0));
    no_backing_released();
    assert_eq!((g.gsp, g.scratch), before);
    assert!(g.sys.open);
    discard_fixture(g);
    // Checked PCI/readback/drain failures retain both whole contexts and CPU
    // ownership. A subsequent verified drain can retire each exactly once.
    for error in [-5, -110, -19] {
        reset_world();
        WORLD.with(|w| w.borrow_mut().pci_status = error);
        let mut g = new_gpu(Ga10xGsp::new(Family::Ampere));
        let before = (g.gsp, g.scratch);
        assert_eq!(g.teardown(), (true, 0));
        no_backing_released();
        assert_eq!((g.gsp, g.scratch), before);
        assert!(g.sys.open);
        WORLD.with(|w| w.borrow_mut().pci_status = 0);
        assert_eq!(g.teardown(), (false, 0));
        assert_eq!(count("suspend-gmc"), 1);
        assert_eq!(count("pci-drain"), 2);
        assert_eq!(count("firmware-free"), 1);
        assert_eq!(count("pool-free"), 1);
        discard_fixture(g);
    }
    reset_world();
    let mut g = new_gpu(Ga10xGsp::new(Family::Ampere));
    unsafe {
        (*g.gsp).dma.fail = 1;
    }
    assert_eq!(g.teardown(), (true, 0));
    assert!(g.sys.open && !g.gsp.is_null());
    assert_eq!(count("pool-free"), 0);
    assert_eq!(count("vram-arena-forget"), 0);
    assert_eq!(g.teardown(), (false, 0));
    assert_eq!(count("pci-drain"), 1);
    assert_eq!(count("firmware-free"), 1);
    assert_eq!(count("pool-free"), 1);
    discard_fixture(g);
    reset_world();
    let mut g = new_gpu(Ga10xGsp::new(Family::Turing));
    g.sys.dma.fail = 1;
    assert_eq!(g.teardown(), (true, 0));
    assert!(!g.gsp.is_null() && !g.scratch.is_null());
    assert!(g.sys.open);
    assert_eq!(count("vram-arena-forget"), 0);
    assert_eq!(count("gsp-heap-free"), 0);
    assert_eq!(g.teardown(), (false, 0));
    assert_eq!(count("pci-drain"), 1);
    assert_eq!(count("firmware-free"), 1);
    assert_eq!(count("pool-free"), 1);
    discard_fixture(g);
    // Reset / booter failures are not a stop proof even with suspend acknowledged.
    for kind in 0..5 {
        reset_world();
        let mut g = Ga10xGsp::new(Family::Ampere);
        match kind {
            0 => g.gsp_reset_ok = false,
            1 => g.sec2_reset_ok = false,
            2 => {
                g.wpr_hi = 0x100;
                g.booter_result = Err(-5);
            }
            3 => {
                g.wpr_hi = 0x100;
                g.booter_result = Ok((7, 0));
            }
            _ => {
                g.wpr_hi = 0x100;
                g.booter_clears_wpr = false;
            }
        }
        assert!(!g.fini().dma_closed);
        no_backing_released();
        assert_eq!(count("pci-drain"), 0);
    }
    // Pre-FRTS cleanup still requires a verified PCI drain.
    reset_world();
    let mut g = Ga10xGsp::new(Family::Turing);
    g.running = false;
    g.frts_started = false;
    assert!(g.fini().dma_closed);
    assert_eq!(count("gsp-reset"), 0);
    assert_eq!(count("pci-drain"), 1);
    // Preserve baseline status independently of DMA ownership; no implicit reset.
    reset_world();
    WORLD.with(|w| w.borrow_mut().hbm_ok = false);
    let mut s = Ga10xGsp::new(Family::Ampere);
    s.ga100_hbm_baseline = 0x456;
    let mut g = new_gpu(s);
    assert_eq!(g.teardown(), (false, 0x456));
    discard_fixture(g);
    for (family, fmc) in [(Family::Fsp, false), (Family::Ampere, true)] {
        reset_world();
        let mut g = Ga10xGsp::new(family);
        g.fmc = fmc;
        assert!(g.fini().dma_closed);
        assert_eq!(count("pci-drain"), 1);
    }
    reset_world();
    let mut g = Ga10xGsp::new(Family::Fsp);
    g.halted = false;
    assert!(!g.fini().dma_closed);
    no_backing_released();
    reset_world();
    WORLD.with(|w| w.borrow_mut().fmc_reset_ok = false);
    let mut g = Ga10xGsp::new(Family::Ampere);
    g.fmc = true;
    assert!(!g.fini().dma_closed);
    no_backing_released();
    reset_world();
    let mut pool = SysPool {
        open: false,
        dma: Dma {
            name: "pool-free",
            open: false,
            fail: 0,
        },
    };
    assert!(unsafe { pool.close_after_dma_stop() });
    assert!(events().is_empty());
    check_slot_retirement();
    check_bar_admission_hold();
    check_cache_lifetime_history();
    println!("GA10x production retirement: success ordering, suspend transport/status/ack latches, BAR0 loss, PCI failures/retry, firmware/pool close retry, reset/booter failures, pre-FRTS drain, HBM retention and FSP/FMC branches, slot quarantine/retry, exact PCI identity, partial all-GPU retirement and HBM-only quarantine, peer-retirement veto, post-stop UVM retention, unique boot epochs, durable native cache-stop history, bounded record capacity and admission gating passed");
}
