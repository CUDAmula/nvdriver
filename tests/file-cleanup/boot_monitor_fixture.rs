//! Actual libos_init with CPU-only DMA/MMIO boundaries. Allocation starts dirty.
extern crate nv_rs_core;
use nv_rs_core::gpu::ga10x_gsp::{self as fw, GSP_PAGE};
use nv_rs_core::gpu::gsp_rpc::GspAbiVersion;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

fn fw_errno(_: fw::Error) -> i32 {
    -22
}
#[derive(Default)]
struct State {
    calls: usize,
    fail: usize,
    pages: BTreeMap<u64, Vec<u8>>,
    flushed: Vec<u64>,
}
struct LinuxDma(Rc<RefCell<State>>);
impl LinuxDma {
    fn step(&mut self) -> Result<(), i32> {
        let mut s = self.0.borrow_mut();
        s.calls += 1;
        if s.calls == s.fail {
            Err(-5)
        } else {
            Ok(())
        }
    }
    fn flush_backing(&mut self, backing: &u64) -> Result<(), Errno> {
        self.step().map_err(Errno)?;
        self.0.borrow_mut().flushed.push(*backing);
        Ok(())
    }
}
struct Errno(i32);
#[derive(Clone, Copy, Default)]
struct DmaBuf {
    backing: u64,
}
impl DmaBuf {
    fn alloc_into(&mut self, dma: &mut LinuxDma, size: u64) -> Result<(), i32> {
        assert_eq!(self.backing, 0);
        dma.step()?;
        let mut s = dma.0.borrow_mut();
        self.backing = 0x1000_0000 + s.pages.len() as u64 * 0x100_0000;
        assert!(s
            .pages
            .insert(self.backing, vec![0xa5; size as usize])
            .is_none());
        Ok(())
    }
    fn addr(&self) -> u64 {
        self.backing
    }
    fn write(&self, dma: &mut LinuxDma, offset: u64, bytes: &[u8]) -> Result<(), i32> {
        dma.step()?;
        let mut s = dma.0.borrow_mut();
        // Any publication of OOMRPT must follow complete zeroing and checked
        // flush of its actual backing, even when a later boot operation fails.
        for entry in bytes.chunks_exact(fw::LIBOS_ARG_BYTES) {
            if fw::rd64(entry, 0).unwrap() == fw::libos_id8(b"OOMRPT") {
                let pa = fw::rd64(entry, 8).unwrap();
                assert_eq!(fw::rd64(entry, 16).unwrap(), fw::GSP_OOM_REPORT_BYTES);
                assert_eq!(&entry[24..], &[1, 1, 0, 0, 0, 0, 0, 0]);
                assert_eq!(s.pages[&pa], vec![0; fw::GSP_OOM_REPORT_BYTES as usize]);
                assert!(s.flushed.contains(&pa));
            }
        }
        let page = s.pages.get_mut(&self.backing).unwrap();
        let offset = offset as usize;
        page[offset..offset + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }
}
struct Release(GspAbiVersion);
impl Release {
    fn abi(&self) -> GspAbiVersion {
        self.0
    }
}
struct Ga10xGsp {
    dma: LinuxDma,
    libos: DmaBuf,
    logs: [DmaBuf; 3],
    shm: DmaBuf,
    rmargs: DmaBuf,
    rm_state_monitor: DmaBuf,
    oom_report: DmaBuf,
    bindata_radix3: DmaBuf,
    bindata_len: u64,
    runtime_instance: u32,
    release: Release,
    is_turing: bool,
    elem: *mut u8,
    queues: fw::Queues,
    cmdq_write_v2: u32,
    cmdq_read_v2: u32,
    msgq_read_v2: u32,
    msgq_write_v2: u32,
}
impl Ga10xGsp {
    fn turing(&self) -> bool {
        self.is_turing
    }
    fn queue_write_v2(&mut self, register: u32, value: u32) -> Result<(), i32> {
        assert_eq!((register, value), (fw::MSGQ_V2_CMD_HEAD, 0));
        self.dma.step()
    }
    fn note(&self, _: &[u8], _: u64, _: u64, _: u64, _: u64) {}
}
include!("boot_monitor_production.inc");

fn run(abi: GspAbiVersion, turing: bool, fail: usize) -> usize {
    let state = Rc::new(RefCell::new(State {
        fail,
        ..State::default()
    }));
    let mut scratch = vec![0x5a; fw::MAX_ELEMENT_BYTES];
    let mut g = Ga10xGsp {
        dma: LinuxDma(state.clone()),
        libos: DmaBuf::default(),
        logs: [DmaBuf::default(); 3],
        shm: DmaBuf::default(),
        rmargs: DmaBuf::default(),
        rm_state_monitor: DmaBuf::default(),
        oom_report: DmaBuf::default(),
        bindata_radix3: DmaBuf {
            backing: 0x1234_0000,
        },
        bindata_len: 0x300_0000,
        runtime_instance: 3,
        release: Release(abi),
        is_turing: turing,
        elem: scratch.as_mut_ptr(),
        queues: fw::Queues::for_abi(abi),
        cmdq_write_v2: 0,
        cmdq_read_v2: 0,
        msgq_read_v2: 0,
        msgq_write_v2: 0,
    };
    let result = g.libos_init();
    let s = state.borrow();
    if fail != 0 {
        assert_eq!(result, Err(-5));
    } else {
        assert_eq!(result, Ok(()));
        let rm = &s.pages[&g.rmargs.addr()];
        let args = &s.pages[&g.libos.addr()];
        let names: &[&[u8]] = if turing {
            &[b"LOGINIT", b"LOGRM"]
        } else {
            &[b"LOGINIT", b"LOGINTR", b"LOGRM"]
        };
        let mut expected = vec![0; GSP_PAGE as usize];
        for (i, name) in names.iter().enumerate() {
            fw::write_libos_arg(
                &mut expected,
                i,
                fw::libos_id8(name),
                g.logs[i].addr(),
                fw::LIBOS_LOG_BYTES,
            )
            .unwrap();
        }
        fw::write_libos_arg(
            &mut expected,
            names.len(),
            fw::libos_id8(b"RMARGS"),
            g.rmargs.addr(),
            GSP_PAGE,
        )
        .unwrap();
        if abi == GspAbiVersion::R620 {
            assert_ne!(g.oom_report.addr(), 0);
            assert_eq!(g.oom_report.addr() % GSP_PAGE, 0);
            assert_eq!(s.pages[&g.oom_report.addr()], vec![0; 16384]);
            fw::write_libos_arg(
                &mut expected,
                names.len() + 1,
                fw::libos_id8(b"OOMRPT"),
                g.oom_report.addr(),
                16384,
            )
            .unwrap();
            assert_ne!(g.rm_state_monitor.addr(), 0);
            assert_eq!(fw::rd64(rm, 0x88).unwrap(), g.rm_state_monitor.addr());
            assert_eq!(fw::rd64(rm, 0x90).unwrap(), GSP_PAGE);
            assert_eq!(
                s.pages[&g.rm_state_monitor.addr()],
                vec![0; GSP_PAGE as usize]
            );
            assert!(s.flushed.contains(&g.rm_state_monitor.addr()));
            assert_eq!(fw::rd64(rm, 0x98).unwrap(), g.bindata_radix3.addr());
            assert_eq!(fw::rd64(rm, 0xa0).unwrap(), g.bindata_len);
        } else {
            assert_eq!(g.rm_state_monitor.addr(), 0);
            assert_eq!(g.oom_report.addr(), 0);
        }
        assert_eq!(*args, expected);
    }
    // Any successfully acquired backing remains in this context on every error.
    // No individual DMA free is exposed by this production path. fini's checked
    // whole-context closure is separately exercised by verify_ga10x_retirement.
    for b in [
        &g.libos,
        &g.shm,
        &g.rmargs,
        &g.rm_state_monitor,
        &g.oom_report,
    ]
    .into_iter()
    .chain(g.logs.iter())
    {
        if b.addr() != 0 {
            assert!(s.pages.contains_key(&b.addr()));
        }
    }
    if fail != 0 && g.rmargs.addr() != 0 {
        // The RMARGS write is the final fallible operation. Every earlier error
        // leaves the published page dirty, never a successful monitor descriptor.
        assert_eq!(s.pages[&g.rmargs.addr()], vec![0xa5; GSP_PAGE as usize]);
    }
    s.calls
}
fn main() {
    let mut cases = 0;
    for abi in [GspAbiVersion::R580, GspAbiVersion::R620] {
        for turing in [true, false] {
            let count = run(abi, turing, 0);
            cases += 1;
            for fail in 1..=count {
                run(abi, turing, fail);
                cases += 1;
            }
        }
    }
    println!("{cases} actual libos_init allocation/write/flush failure and success cases passed");
}
