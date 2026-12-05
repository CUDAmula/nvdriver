use std::cell::RefCell;
use std::ffi::c_void;
#[path = "bar_admission_core.rs"]
mod bar_admission;
const EBUSY: i32 = -16;
const ENODEV: i32 = -19;
#[derive(PartialEq, Clone, Copy)]
enum GspAbiVersion {
    R620,
    R580,
}
struct BootId {
    chip_id: u32,
}
impl BootId {
    fn from_pmc_boot(_boot0: u32, boot42: u32) -> Self {
        Self {
            chip_id: (boot42 >> 20) & 0x3ff,
        }
    }
}
struct Ga10xGsp {
    pci: *mut c_void,
    boot_id: BootId,
    runtime_epoch: u64,
    runtime_instance: u32,
    admission_hold: bool,
    bar_guard: bool,
    bar_pmc: [u32; 2],
    bar_before: bar_admission::Snapshot,
    bar_after: bar_admission::Snapshot,
    release: GspAbiVersion,
}
impl Ga10xGsp {
    fn rd(&self, off: u32) -> u32 {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.mmio_reads += 1;
            assert!(!w.resource_error, "MMIO through unvalidated mapping");
            if off == 0 {
                0x166000a1
            } else {
                w.chip << 20
            }
        })
    }
    fn note(&self, msg: &'static [u8], a: u64, b: u64, c: u64, d: u64) {
        WORLD.with(|w| w.borrow_mut().notes.push((msg, [a, b, c, d])));
    }
}
fn now_ns() -> u64 {
    123
}
#[derive(Default)]
struct World {
    calls: usize,
    mmio_reads: usize,
    chip: u32,
    identity: u32,
    fresh_identity: u32,
    tensor_rate: u8,
    tensor_writes: usize,
    command: u32,
    bad: bool,
    error: bool,
    resource_error: bool,
    notes: Vec<(&'static [u8], [u64; 4])>,
}
unsafe fn nv_rs_ga10x_pci_identity(_pci: *mut c_void, identity: *mut u32) -> i32 {
    unsafe {
        *identity = WORLD.with(|w| w.borrow().identity);
    }
    0
}
unsafe fn nv_rs_pci_gpu_id(_pci: *mut c_void) -> u32 {
    0xc00
}
unsafe fn nv_rs_rmapi_set_tensor_fp32_rate(id: u32, rate: u8) {
    assert_eq!(id, 0xc00);
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.tensor_rate = rate;
        w.tensor_writes += 1;
    });
}
thread_local! { static WORLD: RefCell<World> = RefCell::new(World::default()); }
unsafe fn nv_rs_ga10x_cfg_read32(_pci: *mut c_void, offset: u32, value: *mut u32) -> i32 {
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.calls += 1;
        if w.error {
            return -5;
        }
        let v = match offset {
            0 => w.fresh_identity,
            4 => w.command,
            8 => 0x0300_00a1,
            0x10 => 0xf600_0000,
            0x14 | 0x1c => 12,
            0x18 => 0x16,
            0x20 => 0x18,
            0x2c => 0x871d_1043,
            0x100 => 0x6001_0001,
            0x600 => 0xbb01_000b,
            0x604 => 0x0241_0001,
            0x60c => 0x800,
            0x610 => {
                if w.bad {
                    0x1001
                } else {
                    0xb80
                }
            }
            0xbb0 => 0x10015,
            0xbb8 => 2 << 5,
            0xbbc => {
                if w.bad {
                    0x1c00
                } else {
                    0x3fc00
                }
            }
            0xbc0 => 0xd01,
            _ => 0,
        };
        unsafe {
            *value = v;
        }
        0
    })
}
unsafe fn nv_rs_ga10x_bar_resources(_pci: *mut c_void, out: *mut bar_admission::Resources) -> i32 {
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.calls += 1;
        if w.resource_error {
            return -5;
        }
        let mut r = bar_admission::Resources {
            identity: w.identity,
            subsystem: 0x871d_1043,
            bdf: 0xc00,
            mapped_bar0: [0xf600_0000, 0x100_0000],
            ..Default::default()
        };
        for (i, start, bytes, flags) in [
            (0, 0xf600_0000, 0x100_0000, 0x200),
            (1, 0x16_0000_0000, 1 << 33, 0x2200),
            (2, 0x18_0000_0000, 0x200_0000, 0x2200),
        ] {
            r.bars[i] = bar_admission::Range {
                start,
                bus: start,
                bytes,
                flags,
            };
        }
        r.parents = [bar_admission::Range {
            start: 0x16_0000_0000,
            bytes: 1 << 34,
            flags: 0x2200,
            ..Default::default()
        }; 2];
        unsafe {
            *out = r;
        }
        0
    })
}
include!("bar_admission_production.inc");
fn fresh() -> Ga10xGsp {
    WORLD.with(|w| {
        *w.borrow_mut() = World {
            command: 2,
            chip: 0x166,
            identity: 0x1f42_10de,
            fresh_identity: 0x1f42_10de,
            tensor_rate: 2,
            ..Default::default()
        }
    });
    Ga10xGsp {
        pci: 0x1000 as *mut c_void,
        boot_id: BootId { chip_id: 0x166 },
        runtime_epoch: 42,
        runtime_instance: 0,
        admission_hold: false,
        bar_guard: false,
        bar_pmc: [0; 2],
        bar_before: Default::default(),
        bar_after: Default::default(),
        release: GspAbiVersion::R620,
    }
}
fn main() {
    let mut g = fresh();
    g.bar_admission_before(g.release).unwrap();
    WORLD.with(|w| w.borrow_mut().command = 6);
    g.bar_admission_after().unwrap();
    assert!(!g.admission_hold);
    WORLD.with(|w| {
        assert!(w
            .borrow()
            .notes
            .iter()
            .any(|(m, v)| m.starts_with(b"BAR admission phase") && *v == [1, 42, 0, 0]))
    });
    for failure in 0..3 {
        let mut g = fresh();
        g.bar_admission_before(g.release).unwrap();
        let before = g.bar_before;
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.command = 6;
            match failure {
                0 => w.bad = true,
                1 => w.error = true,
                _ => w.resource_error = true,
            }
        });
        assert!(g.bar_admission_after().is_err());
        assert!(g.admission_hold);
        assert_eq!(g.bar_before, before);
        let calls = WORLD.with(|w| w.borrow().calls);
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            w.bad = false;
            w.error = false;
            w.resource_error = false;
        });
        assert_eq!(g.bar_admission_after(), Err(EBUSY));
        assert_eq!(g.bar_admission_before(g.release), Err(EBUSY));
        assert_eq!(WORLD.with(|w| w.borrow().calls), calls);
    }
    let mut g = fresh();
    WORLD.with(|w| w.borrow_mut().bad = true);
    assert!(g.bar_admission_before(g.release).is_err());
    assert!(!g.admission_hold);
    for fresh_id in [0, u32::MAX, 0x2489_10de, 0x2184_10de] {
        let mut g = fresh();
        WORLD.with(|w| w.borrow_mut().fresh_identity = fresh_id);
        assert!(g.bar_admission_before(g.release).is_err());
        assert!(g.bar_guard);
        assert_eq!(WORLD.with(|w| w.borrow().tensor_rate), 0);
        assert_eq!(WORLD.with(|w| w.borrow().mmio_reads), 0);
    }
    for chip in [0x168, 0x174, 0x3ff] {
        let mut g = fresh();
        WORLD.with(|w| w.borrow_mut().chip = chip);
        assert_eq!(g.bar_admission_before(g.release), Err(ENODEV));
        assert!(g.bar_guard);
        assert!(!g.admission_hold);
        g.publish_tensor_rate(2);
        assert_eq!(WORLD.with(|w| w.borrow().tensor_rate), 0);
    }
    let mut g = fresh();
    WORLD.with(|w| w.borrow_mut().resource_error = true);
    assert!(g.bar_admission_before(g.release).is_err());
    assert_eq!(WORLD.with(|w| w.borrow().mmio_reads), 0);
    let mut g = fresh();
    g.bar_admission_before(g.release).unwrap();
    g.publish_tensor_rate(2);
    assert_eq!(WORLD.with(|w| w.borrow().tensor_rate), 0);
    WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.command = 6;
        w.bad = true;
    });
    assert!(g.bar_admission_after().is_err());
    g.publish_tensor_rate(2);
    assert_eq!(WORLD.with(|w| w.borrow().tensor_rate), 0);
    let mut g = fresh();
    g.bar_admission_before(g.release).unwrap();
    WORLD.with(|w| w.borrow_mut().command = 6);
    g.bar_admission_after().unwrap();
    g.publish_tensor_rate(2);
    assert_eq!(WORLD.with(|w| w.borrow().tensor_rate), 2);
    let mut g = fresh();
    g.release = GspAbiVersion::R580;
    g.bar_admission_before(g.release).unwrap();
    g.bar_admission_after().unwrap();
    assert!(!g.bar_guard);
    assert_eq!(WORLD.with(|w| w.borrow().calls), 0);
    g.publish_tensor_rate(1);
    assert_eq!(WORLD.with(|w| w.borrow().tensor_rate), 1);
    println!("Actual native BAR collector, pre/post admission, durable hold, failed reads, no retry, phase/epoch receipts and bounded architecture scope passed");
}
