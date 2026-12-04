//! Actual production cache sequence and checked MMIO; scripted hardware boundaries.
use std::{cell::RefCell, collections::VecDeque, ffi::c_void, ptr};
const EIO: i32 = -5;
const EINVAL: i32 = -22;
const ETIMEDOUT: i32 = -110;
include!("vendor.inc");
#[derive(Default)]
struct World {
    events: Vec<String>,
    fault: Option<(u32, u8)>,
    reads: VecDeque<u32>,
    control: i32,
    missing: bool,
    stopped: bool,
}
thread_local! { static WORLD:RefCell<World>=RefCell::new(World::default()); }
fn event(e: String) {
    WORLD.with(|w| w.borrow_mut().events.push(e));
}
fn events() -> Vec<String> {
    WORLD.with(|w| w.borrow().events.clone())
}
struct Regs(*mut c_void);
include!("regs.inc");
unsafe fn nv_rs_pci_read32_irq(_: *mut c_void, a: u64, out: *mut u32) -> i32 {
    event(format!("read:{a:x}"));
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        if w.fault == Some((a as u32, 1)) {
            return EIO;
        }
        let v = if w.fault == Some((a as u32, 2)) {
            u32::MAX
        } else if w.fault == Some((a as u32, 3)) {
            VENDOR[4]
        } else {
            w.reads.pop_front().unwrap_or(0)
        };
        unsafe {
            *out = v;
        }
        0
    })
}
unsafe fn nv_rs_pci_write32_irq(_: *mut c_void, a: u64, value: u32) -> i32 {
    event(format!("write:{a:x}:{value}"));
    if WORLD.with(|w| w.borrow().fault) == Some((a as u32, 0)) {
        EIO
    } else {
        0
    }
}
mod ga10x_gsp {
    pub fn poll_busy(timeout: u32, mut complete: impl FnMut() -> bool) -> bool {
        assert_eq!(timeout, 200_000);
        (0..4).any(|_| complete())
    }
}
struct Info {
    client: u32,
    subdevice: u32,
}
struct Mem {
    regs: Regs,
    v3: bool,
    info: Info,
}
include!("mem.inc");
struct Gpu {
    mem: Mem,
}
impl Gpu {
    fn rm_control(
        &mut self,
        client: u32,
        object: u32,
        cmd: u32,
        params: &mut [u8],
    ) -> Result<u32, i32> {
        assert_eq!((client, object, cmd, params.len()), (7, 9, VENDOR[5], 0));
        event("barrier".into());
        let rc = WORLD.with(|w| w.borrow().control);
        if rc < 0 {
            Err(rc)
        } else {
            Ok(rc as u32)
        }
    }
}
static mut GPU: Gpu = Gpu {
    mem: Mem {
        regs: Regs(ptr::null_mut()),
        v3: false,
        info: Info {
            client: 7,
            subdevice: 9,
        },
    },
};
mod ga10x {
    use super::*;
    pub fn cache_stop_confirmed(_: u32) -> bool {
        WORLD.with(|w| w.borrow().stopped)
    }
    pub fn get(gpu: u32) -> Option<&'static mut Gpu> {
        assert_eq!(gpu, 2);
        if WORLD.with(|w| w.borrow().missing) {
            None
        } else {
            Some(unsafe { &mut *ptr::addr_of_mut!(GPU) })
        }
    }
}
include!("route.inc");
mod gsp_route {
    pub(crate) use super::ga10x_cache_evict;
}
struct KernelOs;
include!("os.inc");
fn reset() {
    WORLD.with(|w| *w.borrow_mut() = World::default());
    unsafe {
        (*ptr::addr_of_mut!(GPU)).mem.v3 = false;
    }
}
fn main() {
    assert_eq!(PRAMIN, VENDOR[6]);
    reset();
    WORLD.with(|w| w.borrow_mut().reads = [u32::MAX].into());
    assert_eq!(unsafe { (&*ptr::addr_of!(GPU)).mem.fb_flush() }, Ok(()));
    assert_eq!(events(), [format!("read:{:x}", VENDOR[6])]);
    reset();
    WORLD.with(|w| w.borrow_mut().fault = Some((VENDOR[6], 1)));
    assert_eq!(unsafe { (&*ptr::addr_of!(GPU)).mem.fb_flush() }, Err(EIO));

    reset();
    WORLD.with(|w| w.borrow_mut().missing = true);
    assert!(!KernelOs.flush_gpu_cache(2));
    WORLD.with(|w| w.borrow_mut().stopped = true);
    assert!(KernelOs.flush_gpu_cache(2));
    assert!(events().is_empty());
    reset();
    WORLD.with(|w| w.borrow_mut().control = EIO);
    assert!(!KernelOs.flush_gpu_cache(2));
    reset();
    assert!(KernelOs.flush_gpu_cache(2));
    assert_eq!(events()[0], "barrier");
    assert_eq!(
        [
            UFLUSH_L2_FLUSH_DIRTY,
            VF_L2_SYSMEM_INVALIDATE,
            VF_L2_PEERMEM_INVALIDATE
        ],
        VENDOR[..3]
    );
    assert_eq!((VENDOR[3], VENDOR[4]), (1, 3));
    reset();
    WORLD.with(|w| w.borrow_mut().reads = [1, 2, 0, 0].into());
    assert_eq!(ga10x_cache_evict(2, false), Some(true));
    assert_eq!(
        events(),
        [
            "barrier".into(),
            format!("write:{:x}:1", VENDOR[0]),
            format!("read:{:x}", VENDOR[0]),
            format!("read:{:x}", VENDOR[0]),
            format!("read:{:x}", VENDOR[0]),
            format!("write:{:x}:1", VENDOR[1]),
            format!("read:{:x}", VENDOR[1])
        ]
    );
    reset();
    assert_eq!(ga10x_cache_evict(2, true), Some(true));
    assert_eq!(
        events(),
        [
            "barrier".into(),
            format!("write:{:x}:1", VENDOR[2]),
            format!("read:{:x}", VENDOR[2])
        ]
    );
    // Write/read failures, device disappearance and timeout at every stage.
    for (register, peer) in [(VENDOR[0], false), (VENDOR[1], false), (VENDOR[2], true)] {
        for fault in 0..4 {
            reset();
            WORLD.with(|w| w.borrow_mut().fault = Some((register, fault)));
            assert_eq!(ga10x_cache_evict(2, peer), Some(false));
            assert_eq!(events().first().unwrap(), "barrier");
            if register == VENDOR[0] {
                assert!(!events()
                    .iter()
                    .any(|e| e == &format!("write:{:x}:1", VENDOR[1])));
            }
        }
    }
    for rc in [EIO, 1] {
        reset();
        WORLD.with(|w| w.borrow_mut().control = rc);
        assert_eq!(ga10x_cache_evict(2, false), Some(false));
        assert_eq!(events(), ["barrier"]);
    }
    reset();
    WORLD.with(|w| w.borrow_mut().missing = true);
    assert_eq!(ga10x_cache_evict(2, false), None);
    assert!(events().is_empty());
    reset();
    unsafe {
        (*ptr::addr_of_mut!(GPU)).mem.v3 = true;
    }
    assert_eq!(ga10x_cache_evict(2, false), Some(false));
    assert_eq!(
        unsafe { (*ptr::addr_of_mut!(GPU)).mem.cache_evict(false) },
        Err(EINVAL)
    );
    assert!(events().is_empty());
    println!("Cache sequence, six vendor constants, 12 MMIO fault cases, barrier failures, runtime guards and actual KernelOs release-flush routing passed");
}
