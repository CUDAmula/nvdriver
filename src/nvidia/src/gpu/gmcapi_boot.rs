//! R620 GSP -> CPU boot requests. Layouts: NVIDIA 620.85.02 rmgspseq.h;
//! execution: kernel_gsp_falcon_{tu102,ga102}.c and kernel_falcon_{tu102,ga102}.c.
//! Only the target Turing / GA10x paths are admitted. No PCI acquisition here.
use super::ga10x_gsp::{rd32, rd64, span, Error, Result};
use super::gmcapi::{self, Received};
use super::registers::RegisterIo;
use nv_rs_abi::NvStatus;

pub const EXEC_GENERIC_BOOTLOADER: u32 = 0x10002;
pub const EXEC_HS_BINARY: u32 = 0x10003;
pub const RESUME_DONE: u32 = 0x10005;
pub const MMU_FAULT_QUEUED: u32 = 0x40001;
pub const GENERIC_BYTES: usize = 112;
pub const HS_BYTES: usize = 80;
pub const DESC_BYTES: usize = 84;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Generic<'a> {
    pub descriptor: &'a [u8],
    pub ctx_dma: u32,
    pub aperture: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub physical: u64,
    pub destination: u32,
    pub offset: u32,
    pub bytes: u32,
    pub command: u32,
}

impl Transfer {
    fn validate(self) -> Result<Self> {
        // Reject truncation in 49-bit physical / 24-bit destination registers,
        // wraparound in the block loop, and partial 256-byte DMA blocks.
        if self.physical >= 1 << 49
            || self.physical & 255 != 0
            || (self.destination | self.offset | self.bytes) & 255 != 0
            || u64::from(self.destination) + u64::from(self.bytes) > 1 << 24
            || u64::from(self.offset) + u64::from(self.bytes) > u64::from(u32::MAX)
            || self
                .physical
                .checked_add(u64::from(self.offset))
                .and_then(|v| v.checked_add(u64::from(self.bytes)))
                .is_none_or(|v| v > 1 << 49)
        {
            return Err(Error::BadLayout);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hs {
    pub imem: Transfer,
    pub dmem: Transfer,
    pub signature: u32,
    pub engine_mask: u32,
    pub ucode_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    Generic(Generic<'a>),
    Hs(Hs),
    ResumeDone(u64),
    MmuFaultQueued,
}

/// Called only on a fully validated GMCAPI frame. Every implemented event is
/// FIRE_AND_FORGET: no output allocation, no response, no nested queue receive.
pub fn parse_event(message: Received<'_>, turing: bool) -> Result<Event<'_>> {
    if message.command & gmcapi::COMMAND_FLAGS_MASK != 0 || message.union_field != 0 {
        return Err(Error::BadLayout);
    }
    let p = message.payload;
    match message.command {
        EXEC_GENERIC_BOOTLOADER if turing => {
            span(p, 0, GENERIC_BYTES)?;
            let ctx_dma = rd32(p, 32)?;
            if ctx_dma >= 8 || rd32(p, 84)? != DESC_BYTES as u32 {
                return Err(Error::BadLayout);
            }
            let aperture = match (rd32(p, 88)?, rd32(p, 92)?) {
                (2, _) => 4, // FB, physical; cache attribute irrelevant
                (1, 0) => 5, // coherent system memory
                (1, 1) => 6, // noncoherent system memory
                _ => return Err(Error::Unsupported),
            };
            Ok(Event::Generic(Generic {
                descriptor: &p[..DESC_BYTES],
                ctx_dma,
                aperture,
            }))
        }
        EXEC_HS_BINARY if !turing => {
            span(p, 0, HS_BYTES)?;
            let dmem_va = rd32(p, 44)?;
            Ok(Event::Hs(Hs {
                imem: Transfer {
                    physical: rd64(p, 0)?,
                    destination: rd32(p, 36)?,
                    offset: rd32(p, 32)?,
                    bytes: rd32(p, 40)?,
                    command: 0x614,
                }
                .validate()?,
                dmem: Transfer {
                    physical: rd64(p, 8)?,
                    destination: rd32(p, 48)?,
                    offset: if dmem_va == u32::MAX { 0 } else { dmem_va },
                    bytes: rd32(p, 52)?,
                    command: if dmem_va == u32::MAX { 0x600 } else { 0x10600 },
                }
                .validate()?,
                signature: rd32(p, 56)?,
                engine_mask: rd32(p, 60)?,
                ucode_id: rd32(p, 64)?,
            }))
        }
        RESUME_DONE => Ok(Event::ResumeDone(rd64(p, 0)?)),
        MMU_FAULT_QUEUED if p.is_empty() => Ok(Event::MmuFaultQueued),
        _ => Err(Error::Unsupported),
    }
}

/// Monotonic time plus bounded waits supplied by the host; tests use fake time.
pub trait BootIo: RegisterIo {
    fn now_us(&self) -> u64;
    fn delay_us(&mut self, us: u32);
    /// Optional diagnostic observation. It cannot change the execution result;
    /// implementors must retain failures as evidence, without device writes.
    fn checkpoint(&mut self, _point: Checkpoint) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checkpoint {
    FalconReset,
    FalconHalted,
    ApertureRestored,
    RiscvReset,
    RiscvResumed,
}

const GSP: u32 = 0x110000;
const SEC2: u32 = 0x840000;
const TIMEOUT: NvStatus = NvStatus(0x65);
const IO_ERROR: NvStatus = NvStatus(0x40);
const WAIT_US: u64 = 2_000_000;

struct Executor<'a, T> {
    io: &'a mut T,
    turing: bool,
}

impl<T: BootIo> Executor<'_, T> {
    fn read(&mut self, reg: u32) -> core::result::Result<u32, NvStatus> {
        let v = self.io.read32(reg)?;
        if v == u32::MAX || v & 0xffff0000 == 0xbadf0000 {
            Err(IO_ERROR)
        } else {
            Ok(v)
        }
    }
    fn write(&mut self, reg: u32, value: u32) -> core::result::Result<(), NvStatus> {
        self.io.write32(reg, value)
    }
    fn mask(&mut self, reg: u32, mask: u32, value: u32) -> core::result::Result<(), NvStatus> {
        let old = self.read(reg)?;
        self.write(reg, (old & !mask) | value)
    }
    fn poll(
        &mut self,
        reg: u32,
        mask: u32,
        value: u32,
        us: u64,
    ) -> core::result::Result<(), NvStatus> {
        let start = self.io.now_us();
        loop {
            if self.read(reg)? & mask == value {
                return Ok(());
            }
            if self.io.now_us().saturating_sub(start) >= us {
                return Err(TIMEOUT);
            }
            self.io.delay_us(10);
        }
    }
    fn reset(&mut self, riscv: bool) -> core::result::Result<(), NvStatus> {
        if !self.turing {
            // NVIDIA deliberately tolerates RESET_READY timeout (bug 3419321).
            // Register-access failures are still fatal.
            match self.poll(GSP + 0xf4, 0x80000000, 0x80000000, 150) {
                Ok(()) | Err(TIMEOUT) => {}
                Err(e) => return Err(e),
            }
        }
        for value in [1, 0] {
            self.mask(GSP + 0x3c0, 1, value)?;
            for _ in 0..10 {
                self.read(GSP + 0x3c0)?;
            }
        }
        if self.turing {
            self.poll(GSP + 0x10c, 6, 0, WAIT_US)?;
        } else {
            self.poll(GSP + 0xf4, 0x1000, 0, WAIT_US)?;
            if riscv {
                self.write(GSP + 0x1668, 0x111)?;
                return Ok(());
            }
            if self.read(GSP + 0xf4)? & 0x400 != 0 && self.read(GSP + 0x1668)? & 0x10 != 0 {
                self.write(GSP + 0x1668, 0)?;
                self.poll(GSP + 0x1668, 1, 1, WAIT_US)?;
            }
        }
        let chip = self.read(0)?;
        self.write(GSP + 0x84, chip)
    }
    fn start(&mut self, base: u32) -> core::result::Result<(), NvStatus> {
        let reg = if self.read(base + 0x100)? & 0x40 != 0 {
            0x130
        } else {
            0x100
        };
        self.write(base + reg, 2)
    }
    fn dma(&mut self, t: Transfer) -> core::result::Result<(), NvStatus> {
        // The R620 event supplies base and VA independently. The older boot
        // helper rebases DMEM and cannot be reused for this ABI.
        self.poll(GSP + 0x118, 1, 0, WAIT_US)?;
        self.write(GSP + 0x110, (t.physical >> 8) as u32)?;
        self.write(GSP + 0x128, (t.physical >> 40) as u32)?;
        let mut done = 0;
        while done < t.bytes {
            self.poll(GSP + 0x118, 1, 0, WAIT_US)?;
            self.write(GSP + 0x114, t.destination + done)?;
            self.write(GSP + 0x11c, t.offset + done)?;
            self.write(GSP + 0x118, t.command)?;
            done += 256;
        }
        // GA10x has no TCM tagging: finish IMEM before starting DMEM.
        self.poll(GSP + 0x118, 2, 2, WAIT_US)
    }
    fn resume(&mut self, libos: u64, app_version: u32) -> core::result::Result<(), NvStatus> {
        self.reset(true)?;
        self.io.checkpoint(Checkpoint::RiscvReset);
        self.write(GSP + 0x40, libos as u32)?;
        self.write(GSP + 0x44, (libos >> 32) as u32)?;
        self.start(SEC2)?;
        self.poll(0x1180f8, 0x04000000, 0x04000000, WAIT_US)?;
        if self.read(SEC2 + 0x40)? != 0 {
            return Err(IO_ERROR);
        }
        self.write(GSP + 0x80, app_version)?;
        let (reg, mask) = if self.turing {
            (0x1240, 1)
        } else {
            (0x1388, 0x80)
        };
        if self.read(GSP + reg)? & mask == 0 {
            return Err(IO_ERROR);
        }
        self.io.checkpoint(Checkpoint::RiscvResumed);
        Ok(())
    }
}

/// Execute a previously parsed boot event with checked MMIO. The caller owns
/// serialization and stops the transport on failure. Resume/MMU events are
/// notifications and must be handled separately by the caller.
pub fn execute(
    io: &mut impl BootIo,
    turing: bool,
    event: Event<'_>,
    libos: u64,
    app_version: u32,
    bootloader: &[u8],
    bootloader_tag: u32,
) -> core::result::Result<(), NvStatus> {
    // Revalidate public plan fields before any device write.
    match event {
        Event::Generic(g)
            if turing
                && g.descriptor.len() == DESC_BYTES
                && g.ctx_dma < 8
                && (4..=6).contains(&g.aperture)
                && !bootloader.is_empty()
                && bootloader.len() <= 0x10000
                && bootloader.len() & 255 == 0
                && bootloader_tag <= 0xffff => {}
        Event::Hs(h) if !turing => {
            h.imem.validate().map_err(|_| NvStatus::INVALID_ARGUMENT)?;
            h.dmem.validate().map_err(|_| NvStatus::INVALID_ARGUMENT)?;
            if h.imem.command != 0x614 || ![0x600, 0x10600].contains(&h.dmem.command) {
                return Err(NvStatus::INVALID_ARGUMENT);
            }
        }
        _ => return Err(NvStatus::INVALID_ARGUMENT),
    }
    let mut e = Executor { io, turing };
    e.poll(GSP + 0x40, 0x80000000, 0x80000000, WAIT_US)?;
    e.reset(false)?;
    e.io.checkpoint(Checkpoint::FalconReset);
    e.mask(GSP + 0x624, 0x80, 0x80)?;
    e.write(GSP + 0x10c, 0)?;
    let mut restore = None;
    match event {
        Event::Generic(g) => {
            let cfg = GSP + 0x600 + g.ctx_dma * 4;
            let old = e.read(cfg)?;
            restore = Some((cfg, old));
            let blocks = e.read(GSP + 0x108)? & 0x1ff;
            let dst = blocks
                .checked_sub((bootloader.len() / 256) as u32)
                .filter(|&b| b < 256)
                .ok_or(NvStatus::INVALID_ARGUMENT)?
                << 8;
            e.write(cfg, (old & !7) | g.aperture)?;
            e.write(GSP + 0x1c0, 1 << 24)?;
            for word in g.descriptor.as_chunks::<4>().0 {
                e.write(GSP + 0x1c4, u32::from_le_bytes(*word))?;
            }
            e.write(GSP + 0x180, dst | 1 << 24)?;
            for (i, word) in bootloader.as_chunks::<4>().0.iter().enumerate() {
                if i % 64 == 0 {
                    e.write(GSP + 0x188, bootloader_tag + (i / 64) as u32)?;
                }
                e.write(GSP + 0x184, u32::from_le_bytes(*word))?;
            }
            e.write(GSP + 0x104, bootloader_tag << 8)?;
        }
        Event::Hs(h) => {
            e.mask(GSP + 0x600, 0x10007, 4)?;
            e.dma(h.imem)?;
            e.dma(h.dmem)?;
            e.write(GSP + 0x1210, h.signature)?;
            e.write(GSP + 0x119c, h.engine_mask)?;
            e.write(GSP + 0x1198, h.ucode_id & 0xff)?;
            e.write(GSP + 0x1180, 1)?;
            e.write(GSP + 0x104, h.imem.offset)?;
        }
        _ => unreachable!(),
    }
    e.write(GSP + 0x40, 0xfe)?; // FLCN_ERR_BINARY_NOT_STARTED
    e.start(GSP)?;
    e.poll(GSP + 0x100, 0x10, 0x10, WAIT_US)?;
    e.io.checkpoint(Checkpoint::FalconHalted);
    // Match NVIDIA: the Falcon mailbox is firmware's result, preserved for
    // RISC-V. A host-side failure does not start SEC2 or synthesize success.
    if let Some((cfg, old)) = restore {
        e.write(cfg, old)?;
    }
    e.io.checkpoint(Checkpoint::ApertureRestored);
    e.resume(libos, app_version)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn message(command: u32, payload: &[u8]) -> Received<'_> {
        Received {
            command,
            sequence: 17,
            union_field: 0,
            payload,
        }
    }
    fn set(p: &mut [u8], off: usize, v: u32) {
        p[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn generic() -> [u8; GENERIC_BYTES] {
        let mut p = [0; GENERIC_BYTES];
        set(&mut p, 32, 4);
        set(&mut p, 84, 84);
        set(&mut p, 88, 2);
        p
    }
    fn hs() -> [u8; HS_BYTES] {
        let mut p = [0; HS_BYTES];
        set(&mut p, 0, 0x12340000);
        set(&mut p, 8, 0x56780000);
        for (off, val) in [
            (32, 0x200),
            (36, 0x100),
            (40, 0x200),
            (44, u32::MAX),
            (48, 0x300),
            (52, 0x100),
            (56, 0x40),
            (60, 1),
            (64, 2),
        ] {
            set(&mut p, off, val);
        }
        p
    }

    #[test]
    fn requests_are_not_replies_and_architecture_routing_is_strict() {
        let g = generic();
        let h = hs();
        for (cmd, p, turing) in [
            (EXEC_GENERIC_BOOTLOADER, g.as_slice(), true),
            (EXEC_HS_BINARY, h.as_slice(), false),
        ] {
            assert!(parse_event(message(cmd, p), turing).is_ok());
            assert!(parse_event(message(cmd, p), !turing).is_err());
            assert!(parse_event(message(cmd | gmcapi::COMMAND_FLAG_RESPONSE, p), turing).is_err());
            let mut m = message(cmd, p);
            m.union_field = 8;
            assert!(parse_event(m, turing).is_err());
            for end in 0..p.len() {
                assert!(parse_event(message(cmd, &p[..end]), turing).is_err());
            }
        }
    }

    #[test]
    fn generic_dma_index_size_and_aperture_are_checked() {
        for (space, cache, expected) in [
            (2, 999, Some(4)),
            (1, 0, Some(5)),
            (1, 1, Some(6)),
            (1, 2, None),
            (0, 0, None),
        ] {
            let mut p = generic();
            set(&mut p, 88, space);
            set(&mut p, 92, cache);
            let event = parse_event(message(EXEC_GENERIC_BOOTLOADER, &p), true);
            match expected {
                Some(aperture) => {
                    assert!(matches!(event, Ok(Event::Generic(g)) if g.aperture == aperture))
                }
                None => assert!(event.is_err()),
            }
        }
        for (off, bad) in [(32, 8), (84, 80)] {
            let mut p = generic();
            set(&mut p, off, bad);
            assert!(parse_event(message(EXEC_GENERIC_BOOTLOADER, &p), true).is_err());
        }
    }

    #[test]
    fn dma_tag_mode_and_unrepresentable_addresses() {
        let mut p = hs();
        let Event::Hs(h) = parse_event(message(EXEC_HS_BINARY, &p), false).unwrap() else {
            panic!()
        };
        assert_eq!((h.dmem.offset, h.dmem.command), (0, 0x600));
        set(&mut p, 44, 0x1000);
        let Event::Hs(h) = parse_event(message(EXEC_HS_BINARY, &p), false).unwrap() else {
            panic!()
        };
        assert_eq!((h.dmem.offset, h.dmem.command), (0x1000, 0x10600));
        for (off, bad) in [
            (0, 1),
            (4, 0x20000),
            (32, 1),
            (32, 0xffffff00),
            (36, 0x1000000),
            (40, 0x101),
            (48, 1),
            (52, 1),
        ] {
            let mut p = hs();
            set(&mut p, off, bad);
            assert!(
                parse_event(message(EXEC_HS_BINARY, &p), false).is_err(),
                "offset={off}"
            );
        }
    }

    #[derive(Default)]
    struct Io {
        time: u64,
        count: usize,
        fail: usize,
        stall: Option<u32>,
        writes: Vec<(u32, u32)>,
        checkpoints: Vec<(Checkpoint, usize, usize)>,
    }
    impl RegisterIo for Io {
        fn read32(&mut self, r: u32) -> core::result::Result<u32, NvStatus> {
            self.count += 1;
            if self.count == self.fail {
                return Err(IO_ERROR);
            }
            if self.stall == Some(r) {
                return Ok(0);
            }
            Ok(match r {
                0x110040 => 0x80000000,
                0x1100f4 => 0x80000400,
                0x111668 => 0x11,
                0x110108 => 0x100,
                0x110100 | 0x840100 => 0x50, // alias enable and halted
                0x110118 => 2,
                0x1180f8 => 0x04000000,
                0x111240 => 1,
                0x111388 => 0x80,
                0x110610 => 0xdead0003,
                _ => 0,
            })
        }
        fn write32(&mut self, r: u32, v: u32) -> core::result::Result<(), NvStatus> {
            self.count += 1;
            if self.count == self.fail {
                return Err(IO_ERROR);
            }
            self.writes.push((r, v));
            Ok(())
        }
    }
    impl BootIo for Io {
        fn now_us(&self) -> u64 {
            self.time
        }
        fn delay_us(&mut self, us: u32) {
            self.time += u64::from(us).max(100_000);
        }
        fn checkpoint(&mut self, point: Checkpoint) {
            self.checkpoints
                .push((point, self.count, self.writes.len()));
        }
    }
    fn run(io: &mut Io, turing: bool) -> core::result::Result<(), NvStatus> {
        let g = generic();
        let h = hs();
        let (cmd, p) = if turing {
            (EXEC_GENERIC_BOOTLOADER, g.as_slice())
        } else {
            (EXEC_HS_BINARY, h.as_slice())
        };
        let e = parse_event(message(cmd, p), turing).unwrap();
        execute(io, turing, e, 0x12345678000, 42, &[0; 512], 0xfd)
    }

    #[test]
    fn success_restores_turing_aperture_and_resumes_with_libos_arguments() {
        for turing in [true, false] {
            let mut io = Io::default();
            run(&mut io, turing).unwrap();
            let tail = &io.writes[io.writes.len() - 4..];
            assert_eq!(
                tail,
                [
                    (GSP + 0x40, 0x45678000),
                    (GSP + 0x44, 0x123),
                    (SEC2 + 0x130, 2),
                    (GSP + 0x80, 42)
                ]
            );
            if turing {
                assert_eq!(
                    io.writes
                        .iter()
                        .filter(|&&(r, _)| r == GSP + 0x610)
                        .copied()
                        .collect::<Vec<_>>(),
                    [(GSP + 0x610, 0xdead0004), (GSP + 0x610, 0xdead0003)]
                );
            } else {
                let d = io
                    .writes
                    .iter()
                    .filter(|&&(r, _)| {
                        [0x110110, 0x110128, 0x110114, 0x11011c, 0x110118].contains(&r)
                    })
                    .copied()
                    .collect::<Vec<_>>();
                assert_eq!(
                    d,
                    [
                        (0x110110, 0x123400),
                        (0x110128, 0),
                        (0x110114, 0x100),
                        (0x11011c, 0x200),
                        (0x110118, 0x614),
                        (0x110114, 0x200),
                        (0x11011c, 0x300),
                        (0x110118, 0x614),
                        (0x110110, 0x567800),
                        (0x110128, 0),
                        (0x110114, 0x300),
                        (0x11011c, 0),
                        (0x110118, 0x600)
                    ]
                );
            }
        }
    }

    #[test]
    fn every_mmio_failure_is_returned_and_stops_further_access() {
        for turing in [true, false] {
            let mut io = Io::default();
            run(&mut io, turing).unwrap();
            for fail in 1..=io.count {
                let mut broken = Io {
                    fail,
                    ..Default::default()
                };
                assert_eq!(
                    run(&mut broken, turing),
                    Err(IO_ERROR),
                    "turing={turing} call={fail}"
                );
                assert_eq!(broken.count, fail);
                assert!(broken.checkpoints.iter().all(|&(_, count, _)| count < fail));
                assert!(io.checkpoints.starts_with(&broken.checkpoints));
            }
        }
    }

    #[test]
    fn checkpoints_preserve_reset_loader_restore_resume_order() {
        for turing in [true, false] {
            let mut io = Io::default();
            run(&mut io, turing).unwrap();
            assert_eq!(
                io.checkpoints.iter().map(|v| v.0).collect::<Vec<_>>(),
                [
                    Checkpoint::FalconReset,
                    Checkpoint::FalconHalted,
                    Checkpoint::ApertureRestored,
                    Checkpoint::RiscvReset,
                    Checkpoint::RiscvResumed,
                ]
            );
            let end = |i: usize| io.checkpoints[i].2;
            // First reset has completed, loader has not started yet.
            assert!(!io.writes[..end(0)].iter().any(|&(r, _)| r == GSP + 0x130));
            assert!(io.writes[end(0)..end(1)].contains(&(GSP + 0x130, 2)));
            assert_eq!(
                &io.writes[end(1)..end(2)],
                if turing {
                    &[(GSP + 0x610, 0xdead0003)][..]
                } else {
                    &[]
                }
            );
            assert!(io.writes[end(2)..end(3)]
                .iter()
                .any(|&(r, _)| r == GSP + 0x3c0));
            assert!(!io.writes[..end(3)].iter().any(|&(r, _)| r == SEC2 + 0x130));
            assert!(io.writes[end(3)..end(4)].contains(&(SEC2 + 0x130, 2)));
            assert_eq!(end(4), io.writes.len());
        }
    }

    #[test]
    fn suspend_dma_halt_and_resume_timeouts_are_bounded() {
        for (turing, reg) in [
            (true, GSP + 0x40),
            (false, GSP + 0x118),
            (true, GSP + 0x100),
            (false, 0x1180f8),
        ] {
            let mut io = Io {
                stall: Some(reg),
                ..Default::default()
            };
            assert_eq!(run(&mut io, turing), Err(TIMEOUT));
            assert!(io.time <= WAIT_US + 200_000);
            if reg == GSP + 0x40 {
                assert!(io.writes.is_empty());
            }
            if reg != 0x1180f8 {
                assert!(!io.writes.iter().any(|&(r, _)| r == SEC2 + 0x130));
            }
        }
    }
}
