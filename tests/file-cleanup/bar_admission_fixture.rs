use std::cell::RefCell;
use std::ffi::c_void;
#[path = "bar_admission_core.rs"]
mod bar_admission;
mod gmcapi_boot {
    pub const GENERIC_BYTES: usize = 112;
}
const EBUSY: i32 = -16;
const ENODEV: i32 = -19;
const EIO: i32 = -5;
struct Regs;
impl Regs {
    fn rd_checked(&self, offset: u32) -> Result<u32, i32> {
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            assert!(!w.resource_error && !w.mapping_changed);
            w.mmio_reads += 1;
            if w.mmio_error {
                return Err(EIO);
            }
            match offset {
                0 => Ok(0x166000a1),
                0xa00 => Ok(w.chip << 20),
                0x88610 => {
                    w.mirror_reads += 1;
                    Ok(if w.unstable_mirror && w.mirror_reads == 2 {
                        0x1001
                    } else {
                        w.mirror_value
                    })
                }
                _ => panic!("unexpected MMIO read"),
            }
        })
    }
}
fn note(_pci: *mut c_void, msg: &'static [u8], a: u64, b: u64, c: u64, d: u64) {
    WORLD.with(|w| w.borrow_mut().notes.push((msg, [a, b, c, d])));
}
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
    regs: Regs,
    boot_id: BootId,
    runtime_epoch: u64,
    runtime_instance: u32,
    admission_hold: bool,
    bar_guard: bool,
    bar_pmc: [u32; 2],
    bar_before: bar_admission::Snapshot,
    bar_after: bar_admission::Snapshot,
    bar_startup: [BarStartupMark; BAR_STARTUP_PHASES],
    gmc_init_observing: bool,
    gmc_boot_request: GmcBootRequest,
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
    mapping_changed: bool,
    mmio_error: bool,
    unstable_mirror: bool,
    mirror_value: u32,
    mirror_reads: usize,
    raw_bar0: u32,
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
            0x10 => w.raw_bar0,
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
        if w.mapping_changed {
            r.mapped_bar0[0] += 0x100_0000;
        }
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
            mirror_value: 0xb80,
            raw_bar0: 0xf600_0000,
            ..Default::default()
        }
    });
    Ga10xGsp {
        pci: 0x1000 as *mut c_void,
        regs: Regs,
        boot_id: BootId { chip_id: 0x166 },
        runtime_epoch: 42,
        runtime_instance: 0,
        admission_hold: false,
        bar_guard: false,
        bar_pmc: [0; 2],
        bar_before: Default::default(),
        bar_after: Default::default(),
        bar_startup: std::array::from_fn(|_| BarStartupMark {
            attempted: false,
            snapshot: Default::default(),
            status: 0,
            mirror_status: 0,
            mirror: [0; 2],
            mirror_reads: 0,
            config_after: 0,
            started_ns: 0,
            finished_ns: 0,
        }),
        gmc_init_observing: false,
        gmc_boot_request: GmcBootRequest {
            attempted: false,
            command: 0,
            sequence: 0,
            payload_bytes: 0,
            saved_bytes: 0,
            payload: [0; 112],
            captured_ns: 0,
        },
        release: GspAbiVersion::R620,
    }
}
fn main() {
    // Actual receipt method: no MMIO; original bytes retained once, including
    // partial final log words and explicit oversized-payload truncation.
    for size in [80, 81, 112, 113] {
        let mut g = fresh();
        g.bar_guard = true;
        let payload: Vec<_> = (0..size).map(|i| i as u8).collect();
        g.record_gmc_boot_request(0x10002, 7, &payload);
        assert!(!g.gmc_boot_request.attempted);
        g.gmc_init_observing = true;
        g.admission_hold = true;
        g.record_gmc_boot_request(0x10002, 7, &payload);
        assert!(!g.gmc_boot_request.attempted);
        g.admission_hold = false;
        g.record_gmc_boot_request(0x10002, 7, &payload);
        let m = &g.gmc_boot_request;
        assert!(m.attempted);
        assert_eq!(
            (m.command, m.sequence, m.payload_bytes, m.saved_bytes),
            (0x10002, 7, size, size.min(112))
        );
        assert_eq!(&m.payload[..m.saved_bytes], &payload[..m.saved_bytes]);
        WORLD.with(|w| {
            let w = w.borrow();
            assert_eq!((w.mmio_reads, w.calls), (0, 0));
            let mut logged = Vec::new();
            for (label, v) in &w.notes {
                if label.starts_with(b"GMC boot payload byte offset") {
                    assert_eq!(v[0] as usize, logged.len());
                    logged.extend(v[1].to_le_bytes());
                    logged.extend(v[2].to_le_bytes());
                    assert_eq!(v[3], 42);
                }
            }
            assert_eq!(&logged[..m.saved_bytes], &payload[..m.saved_bytes]);
            assert!(logged[m.saved_bytes..].iter().all(|&v| v == 0));
            assert_eq!(w.notes[1].1[3], u64::from(size <= 112));
        });
        let before = WORLD.with(|w| w.borrow().notes.len());
        g.record_gmc_boot_request(0x10003, 8, &[0; 80]);
        assert_eq!(g.gmc_boot_request.sequence, 7);
        assert_eq!(WORLD.with(|w| w.borrow().notes.len()), before);
    }
    for raw in [0xf700_0000, 0xf600_0001, 0xf600_0004] {
        let mut g = fresh();
        g.bar_admission_before(g.release).unwrap();
        let reads = WORLD.with(|w| w.borrow().mmio_reads);
        WORLD.with(|w| w.borrow_mut().raw_bar0 = raw);
        g.bar_startup_mark(0);
        assert!(g.bar_startup[0].snapshot.complete);
        assert_eq!(g.bar_startup[0].status, -22);
        assert_eq!(g.bar_startup[0].snapshot.resources, g.bar_before.resources);
        assert_eq!(g.bar_startup[0].mirror_reads, 0);
        assert_eq!(WORLD.with(|w| w.borrow().mmio_reads), reads);
        assert!(!g.admission_hold && !g.bar_after.complete);
    }
    // Trace failures remain evidence and never mutate readiness/retirement.
    for fault in 0..8 {
        let mut g = fresh();
        g.bar_admission_before(g.release).unwrap();
        let before = g.bar_before;
        let reads = WORLD.with(|w| w.borrow().mmio_reads);
        WORLD.with(|w| {
            let mut w = w.borrow_mut();
            match fault {
                1 => w.bad = true,
                2 => w.error = true,
                3 => w.resource_error = true,
                4 => w.mapping_changed = true,
                5 => w.mmio_error = true,
                6 => w.unstable_mirror = true,
                7 => w.mirror_value = 0,
                _ => (),
            }
        });
        g.bar_startup_mark(0);
        assert!(g.bar_startup[0].attempted);
        assert_eq!(g.bar_before, before);
        assert!(!g.bar_after.complete && !g.admission_hold);
        assert_eq!(WORLD.with(|w| w.borrow().tensor_rate), 0);
        if [2, 3, 4].contains(&fault) {
            assert_eq!(WORLD.with(|w| w.borrow().mmio_reads), reads);
            assert_ne!(g.bar_startup[0].status, 0);
            assert_eq!(g.bar_startup[0].mirror_reads, 0);
        } else if fault == 1 {
            assert_ne!(g.bar_startup[0].status, 0);
            assert_eq!(g.bar_startup[0].snapshot.config[13], 0x1001);
            assert_eq!(g.bar_startup[0].mirror_status, 0);
            assert_eq!(g.bar_startup[0].mirror, [0xb80; 2]);
        } else if [5, 6].contains(&fault) {
            assert_eq!(g.bar_startup[0].mirror_status, EIO);
        } else {
            assert_eq!(g.bar_startup[0].status, 0);
            assert_eq!(g.bar_startup[0].mirror_status, 0);
            assert_eq!(
                g.bar_startup[0].mirror,
                [if fault == 7 { 0 } else { 0xb80 }; 2]
            );
        }
        let calls = WORLD.with(|w| (w.borrow().calls, w.borrow().mmio_reads));
        g.bar_startup_mark(0);
        g.bar_startup_mark(BAR_STARTUP_PHASES);
        g.admission_hold = true;
        g.bar_startup_mark(1);
        assert_eq!(
            WORLD.with(|w| (w.borrow().calls, w.borrow().mmio_reads)),
            calls
        );
        assert!(!g.bar_startup[1].attempted);
    }
    let mut g = fresh();
    g.bar_startup_mark(0);
    assert!(!g.bar_startup[0].attempted);
    g.bar_admission_before(g.release).unwrap();
    for phase in 0..BAR_STARTUP_PHASES {
        g.bar_startup_mark(phase);
    }
    assert!(g
        .bar_startup
        .iter()
        .all(|m| m.attempted && m.status == 0 && m.mirror_status == 0));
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
