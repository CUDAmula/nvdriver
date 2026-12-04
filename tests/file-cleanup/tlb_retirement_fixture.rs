//! Production functions, with scripted hardware/page-table/OS boundaries.
#![allow(dead_code)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{cell::RefCell, collections::VecDeque, ffi::c_void, ptr};

#[derive(Default)]
struct World {
    reads: VecDeque<u32>,
    fallback_read: u32,
    writes: Vec<(u32, u32)>,
    calls: Vec<String>,
    lock_busy: bool,
    locked: bool,
    unset: u32,
    file_error: bool,
}
thread_local! { static WORLD: RefCell<World> = RefCell::new(World::default()); }
fn event(s: impl Into<String>) {
    WORLD.with(|w| w.borrow_mut().calls.push(s.into()));
}
fn calls() -> Vec<String> {
    WORLD.with(|w| w.borrow().calls.clone())
}
mod header {
    include!("header.inc");
}
mod hw {
    use super::*;
    const ETIMEDOUT: i32 = -110;
    struct Regs;
    impl Regs {
        fn rd(&self, _: u32) -> u32 {
            WORLD.with(|w| {
                let mut w = w.borrow_mut();
                w.reads.pop_front().unwrap_or(w.fallback_read)
            })
        }
        fn wr(&self, reg: u32, value: u32) {
            WORLD.with(|w| w.borrow_mut().writes.push((reg, value)));
        }
    }
    struct Mem {
        regs: Regs,
    }
    include!("hw_production.inc");
    pub fn run() {
        let mem = Mem { regs: Regs };
        assert_eq!(VF_MMU_INVALIDATE, 0xb8_0000 + header::REG);
        assert_eq!(VF_MMU_INVALIDATE_PDB, 0xb8_0000 + header::PDB);
        assert_eq!(VF_MMU_INVALIDATE_UPDB, 0xb8_0000 + header::UPDB);
        for pdb in [0, 0x1234_5678_9000] {
            reset();
            assert_eq!(mem.tlb_invalidate(pdb), Ok(()));
            let writes = WORLD.with(|w| w.borrow().writes.clone());
            if pdb == 0 {
                assert_eq!(writes, [(VF_MMU_INVALIDATE, header::ALL)]);
            } else {
                assert_eq!(
                    writes,
                    [
                        (VF_MMU_INVALIDATE_PDB, ((pdb >> 12) as u32) << 4),
                        (VF_MMU_INVALIDATE_UPDB, ((pdb >> 40) as u32) & 0xf_ffff),
                        (VF_MMU_INVALIDATE, header::TARGETED),
                    ]
                );
            }
        }
        for value in [1 << 31, u32::MAX] {
            reset();
            WORLD.with(|w| w.borrow_mut().fallback_read = value);
            assert_eq!(mem.tlb_invalidate(0), Err(ETIMEDOUT));
            assert!(WORLD.with(|w| w.borrow().writes.is_empty()));
            WORLD.with(|w| w.borrow_mut().reads.push_back(0));
            assert_eq!(mem.tlb_invalidate(0), Err(ETIMEDOUT));
            assert_eq!(
                WORLD.with(|w| w.borrow().writes.clone()),
                [(VF_MMU_INVALIDATE, header::ALL)]
            );
        }
    }
}
mod ga10x_gsp {
    pub fn poll_busy(_: u32, mut ready: impl FnMut() -> bool) -> bool {
        (0..3).any(|_| ready())
    }
    pub fn error(_: usize, _: &[u8], _: u64, _: u64, _: u64, _: u64) {
        super::event("gsp-error");
    }
}
struct MockMem {
    gpu: u32,
    ok: bool,
}
impl MockMem {
    fn tlb_invalidate(&self, _: u64) -> Result<(), i32> {
        event(format!("gsp-flush:{}", self.gpu));
        if self.ok {
            Ok(())
        } else {
            Err(-110)
        }
    }
}
struct Gpu {
    active: bool,
    mem: MockMem,
    pci: usize,
}
static mut GPUS: [Gpu; 2] = [
    Gpu {
        active: false,
        mem: MockMem { gpu: 1, ok: true },
        pci: 1,
    },
    Gpu {
        active: false,
        mem: MockMem { gpu: 2, ok: true },
        pci: 2,
    },
];
mod ga10x {
    use super::*;
    pub fn get(id: u32) -> Option<&'static mut Gpu> {
        unsafe {
            (&mut *ptr::addr_of_mut!(GPUS))
                .iter_mut()
                .find(|g| g.active && g.mem.gpu == id)
        }
    }
    pub fn each_active(mut f: impl FnMut(&mut Gpu)) {
        unsafe {
            for g in (&mut *ptr::addr_of_mut!(GPUS))
                .iter_mut()
                .filter(|g| g.active)
            {
                f(g);
            }
        }
    }
}
mod gsp_route {
    use super::ga10x;
    include!("gsp_route_production.inc");
}
mod engines {
    use super::*;
    pub struct Engine {
        pub active: bool,
        pub gpu: u32,
        pub ok: bool,
    }
    impl Engine {
        fn flush_tlb(&mut self, pdb: u64) -> bool {
            event(format!("native-flush:{}", self.gpu));
            self.active && self.ok && pdb != 0
        }
    }
    pub struct LiveEnginePool {
        pub engines: Vec<Engine>,
    }
    impl LiveEnginePool {
        pub const fn new() -> Self {
            Self {
                engines: Vec::new(),
            }
        }
        fn by_gpu_mut(&mut self, id: u32) -> Option<&mut Engine> {
            self.engines.iter_mut().find(|e| e.active && e.gpu == id)
        }
    }
    include!("engines_production.inc");
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nv_rs_rmapi_node_trylock() -> i32 {
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        if w.lock_busy {
            0
        } else {
            assert!(!w.locked);
            w.locked = true;
            1
        }
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nv_rs_rmapi_node_unlock() {
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        assert!(w.locked);
        w.locked = false;
        w.calls.push("unlock".into());
    });
}
mod rmapi_node {
    use super::*;
    pub type PrivateUvmSpace = ();
    pub unsafe fn uvm_release_private_space(_: &mut Option<PrivateUvmSpace>, _: bool) -> bool {
        true
    }
    pub unsafe fn uvm_release_native_gpu_after_stop(_: u8, _: u32, _: u64) -> bool {
        true // Native counts/epoch gating execute in the external/slot fixtures.
    }
    pub unsafe fn uvm_release_native_gpu(_: u8, _: u32, _: u64) -> bool {
        true
    }
    pub static mut LIVE_ENGINES: engines::LiveEnginePool = engines::LiveEnginePool::new();
    pub unsafe fn set_vaspace_page_directory(_: u32, _: u32, _: Option<u64>) -> u32 {
        event("unset");
        WORLD.with(|w| w.borrow().unset)
    }
    pub unsafe fn uvm_external_space(_: u32, _: u32, _: u32) -> Result<(u64, bool), u32> {
        Ok((1, true))
    }
    include!("rmapi_node_production.inc");
}
fn native(id: u32, ok: bool) {
    unsafe {
        (&mut *ptr::addr_of_mut!(rmapi_node::LIVE_ENGINES))
            .engines
            .push(engines::Engine {
                active: true,
                gpu: id,
                ok,
            });
    }
}
fn set_native_ok(ok: bool) {
    unsafe {
        for e in &mut (&mut *ptr::addr_of_mut!(rmapi_node::LIVE_ENGINES)).engines {
            e.ok = ok;
        }
    }
}
fn reset() {
    WORLD.with(|w| *w.borrow_mut() = World::default());
    unsafe {
        (&mut *ptr::addr_of_mut!(rmapi_node::LIVE_ENGINES))
            .engines
            .clear();
        for g in &mut *ptr::addr_of_mut!(GPUS) {
            g.active = false;
            g.mem.ok = true;
        }
    }
}
fn routing() {
    reset();
    assert!(!unsafe { rmapi_node::flush_gpu_tlb(1, 0x1000) });
    assert!(!unsafe { rmapi_node::flush_gpu_tlb(0, 0x1000) });
    native(1, true);
    assert!(unsafe { rmapi_node::flush_gpu_tlb(1, 0x1000) });
    assert!(!unsafe { rmapi_node::flush_gpu_tlb(1, 0) });
    unsafe {
        (*ptr::addr_of_mut!(GPUS))[0].active = true;
        (*ptr::addr_of_mut!(GPUS))[0].mem.ok = false;
    }
    WORLD.with(|w| w.borrow_mut().calls.clear());
    assert!(!unsafe { rmapi_node::flush_gpu_tlb(1, 0x1000) });
    assert_eq!(calls(), ["gsp-flush:1", "gsp-error"]); // no fallback after GSP failure
    native(2, true);
    WORLD.with(|w| w.borrow_mut().calls.clear());
    assert!(!unsafe { rmapi_node::flush_gpu_tlb(0, 0x1000) });
    assert!(calls().contains(&"native-flush:2".into())); // no short circuit
    unsafe {
        (*ptr::addr_of_mut!(GPUS))[0].mem.ok = true;
    }
    assert!(unsafe { rmapi_node::flush_gpu_tlb(0, 0x1000) });
    set_native_ok(false);
    assert!(!unsafe { rmapi_node::flush_gpu_tlb(0, 0x1000) });
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.lock_busy = true;
        w.calls.clear();
    });
    assert!(!unsafe { rmapi_node::flush_gpu_tlb_trylock(2, 0x1000) });
    assert!(calls().is_empty());
    WORLD.with(|w| w.borrow_mut().lock_busy = false);
    assert!(!unsafe { rmapi_node::flush_gpu_tlb_trylock(2, 0x1000) });
    assert_eq!(calls().last().unwrap(), "unlock");
    set_native_ok(true);
    assert!(unsafe { rmapi_node::flush_gpu_tlb_trylock(2, 0x1000) });
    assert!(!WORLD.with(|w| w.borrow().locked));
}
mod uvm {
    use super::*;
    const PAGE_4K: u64 = 4096;
    const KEPT_OWNER: usize = usize::MAX;
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum TreeHold {
        Normal,
        Kept,
    }
    impl TreeHold {
        fn keeps_memory(self) -> bool {
            self == Self::Kept
        }
    }
    #[derive(Debug, PartialEq, Eq)]
    struct Unavailable(&'static str);
    mod status {
        pub const OK: u32 = 0;
    }
    struct SysmemPageTree {
        active: bool,
        epoch: u64,
        owner: usize,
        token: u64,
        rm_space_id: u64,
        private_space: Option<rmapi_node::PrivateUvmSpace>,
        directory_retired: bool,
        hold: TreeHold,
        gpu_id: u32,
        root_phys: u64,
    }
    type NvStatus = u32;
    impl SysmemPageTree {
        fn retire_native_channels(&mut self) -> Result<(), Unavailable> {
            Ok(())
        }
        fn rm_handle(&self, _: bool) -> Result<(u32, u32), NvStatus> {
            Ok(((self.token >> 32) as u32, self.token as u32))
        }
        fn source_epoch_matches(&self) -> bool {
            true
        }
        // External ownership is exercised by verify_external_mapping.py. This
        // older fixture keeps only the wrapper's propagation boundary mocked.
        fn unmap_external_range(&mut self, base: u64, len: u64) -> Result<NvStatus, Unavailable> {
            self.unmap_range(base, len);
            if !unsafe { rmapi_node::flush_gpu_tlb(self.gpu_id, self.root_phys) } {
                return Err(Unavailable("external unmap invalidate failed"));
            }
            Ok(status::OK)
        }
        fn release_external_backing(&mut self) -> bool {
            true
        }
        fn retire_external_cache(&self) -> bool {
            // Cache failures are exercised by the external-mapping fixture.
            true
        }
        fn unmap_range(&self, base: u64, len: u64) {
            event(format!("unmap:{}:{base}:{len}", self.gpu_id));
        }
        fn destroy(&mut self) {
            event("tree-destroy");
            self.active = false;
        }
    }
    static mut PAGE_TREES: Vec<SysmemPageTree> = Vec::new();
    static mut MANAGED_RANGES: Vec<ManagedRange> = Vec::new();
    static TLB_FLUSH_PENDING: AtomicBool = AtomicBool::new(false);
    static mut CURRENT_UVM_FILE: usize = 0;
    struct Pools;
    impl Pools {
        fn disown_all_for_owner(&mut self, _: usize) {
            event("pools-kept");
        }
        fn free_all_for_owner(&mut self, _: usize) {
            event("pools-freed");
        }
    }
    static mut SEM_POOLS: Pools = Pools;
    static mut GPU_REGISTRATIONS: Vec<Option<GpuRegistration>> = Vec::new();
    struct Backend;
    type KernelUvmBackend = Backend;
    #[allow(non_upper_case_globals)]
    const KernelUvmBackend: Backend = Backend;
    pub struct UvmFile;
    impl UvmFile {
        fn release(&mut self, _: &mut Backend) -> Result<(), Unavailable> {
            if WORLD.with(|w| w.borrow().file_error) {
                Err(Unavailable("scripted file close"))
            } else {
                Ok(())
            }
        }
    }
    unsafe fn valid(p: *mut UvmFile) -> bool {
        !p.is_null()
    }
    unsafe fn nv_rs_uvm_free_pt_page(_: *mut c_void) {
        event("page-free");
    }
    unsafe fn nv_rs_uvm_kvfree(_: *mut c_void) {
        event("array-free");
    }
    unsafe fn nv_rs_uvm_schedule_deferred_drain() {
        event("schedule");
    }
    include!("uvm_production.inc");
    fn tree(gpu: u32, owner: usize) -> SysmemPageTree {
        SysmemPageTree {
            epoch: 10,
            active: true,
            owner,
            token: gpu as u64,
            rm_space_id: 1,
            private_space: None,
            directory_retired: false,
            hold: TreeHold::Normal,
            gpu_id: gpu,
            root_phys: 0x1000,
        }
    }
    fn reset_uvm() {
        reset();
        unsafe {
            *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 7;
        }
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES)).clear();
            (&mut *ptr::addr_of_mut!(MANAGED_RANGES)).clear();
        }
        TLB_FLUSH_PENDING.store(false, Ordering::Release);
    }
    pub fn run() {
        for held in [false, true] {
            reset_uvm();
            native(1, true);
            native(2, false);
            unsafe {
                (&mut *ptr::addr_of_mut!(PAGE_TREES)).extend([tree(1, 7), tree(2, 7)]);
            }
            let mut pages = [1usize as *mut c_void, 2usize as *mut c_void];
            let mut range = ManagedRange {
                active: true,
                pending_free: false,
                owner: 7,
                base: 0x2000,
                pages: 2,
                cpu_pages: pages.as_mut_ptr(),
            };
            free_managed_range_slot(&mut range, held);
            assert!(!range.active && range.pending_free);
            assert!(!calls()
                .iter()
                .any(|e| e == "page-free" || e == "array-free"));
            assert_eq!(
                calls().iter().filter(|e| e.starts_with("unmap:")).count(),
                2
            );
            unsafe {
                (&mut *ptr::addr_of_mut!(MANAGED_RANGES)).push(range);
            }
            drain_deferred_tlb_and_frees(held);
            assert!(!calls().contains(&"page-free".into()));
            set_native_ok(true);
            drain_deferred_tlb_and_frees(held);
            assert_eq!(
                calls().iter().filter(|e| e.as_str() == "page-free").count(),
                2
            );
            assert_eq!(
                calls()
                    .iter()
                    .filter(|e| e.as_str() == "array-free")
                    .count(),
                1
            );
            drain_deferred_tlb_and_frees(held);
            assert_eq!(
                calls()
                    .iter()
                    .filter(|e| e.as_str() == "array-free")
                    .count(),
                1
            );
        }
        reset_uvm();
        native(1, false);
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES)).push(tree(1, 7));
        }
        let mut backend = Backend;
        assert!(backend.unmap_external(1, 0x2000, 4096).is_err());
        assert!(find_tree(1).unwrap().active);
        WORLD.with(|w| w.borrow_mut().unset = 1);
        let before = calls().len();
        assert!(backend.destroy_gpu_va_space(1).is_err());
        assert_eq!(&calls()[before..], ["unset"]);
        WORLD.with(|w| w.borrow_mut().unset = 0);
        assert!(backend.destroy_gpu_va_space(1).is_err());
        assert!(find_tree(1).unwrap().active);
        set_native_ok(true);
        assert!(backend.unmap_external(1, 0x2000, 4096).is_ok());
        assert!(backend.destroy_gpu_va_space(1).is_ok());
        assert!(find_tree(1).is_none());
        reset_uvm();
        let mut file = UvmFile;
        let owner = ptr::addr_of_mut!(file) as usize;
        unsafe {
            (&mut *ptr::addr_of_mut!(PAGE_TREES)).extend([tree(1, owner), tree(2, 123)]);
            (&mut *ptr::addr_of_mut!(GPU_REGISTRATIONS)).extend([
                Some(GpuRegistration {
                    owner,
                    minor: 0,
                    gpu_id: 1,
                    epoch: 11,
                    references: 1,
                }),
                Some(GpuRegistration {
                    owner: 123,
                    minor: 1,
                    gpu_id: 2,
                    epoch: 12,
                    references: 1,
                }),
            ]);
        }
        WORLD.with(|w| w.borrow_mut().file_error = true);
        unsafe {
            nv_rs_uvm_file_release(ptr::addr_of_mut!(file));
        }
        assert!(find_tree(1).is_none());
        let kept = unsafe { &(&*ptr::addr_of!(PAGE_TREES))[0] };
        assert!(
            kept.active
                && kept.token == 0
                && kept.owner == KEPT_OWNER
                && kept.hold == TreeHold::Kept
        );
        assert_eq!(unsafe { CURRENT_UVM_FILE }, 0);
        let registrations = unsafe { &*ptr::addr_of!(GPU_REGISTRATIONS) };
        assert_eq!(registrations[0].unwrap().owner, KEPT_OWNER);
        assert_eq!(registrations[1].unwrap().owner, 123);
        assert!(find_tree(2).is_none()); // release reset the current file
        unsafe {
            *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 123;
        }
        assert!(find_tree(2).is_some());
        unsafe {
            *ptr::addr_of_mut!(CURRENT_UVM_FILE) = 0;
        }
        assert!(calls().contains(&"pools-kept".into()));
        assert!(!calls().contains(&"pools-freed".into()));
        assert_eq!(unsafe { CURRENT_UVM_FILE }, 0);
    }
}
fn main() {
    hw::run();
    routing();
    uvm::run();
    println!("Production TLB ordering, failure routing, managed backing retention, VAS/unmap errors and failed-file ownership checks passed.");
}
