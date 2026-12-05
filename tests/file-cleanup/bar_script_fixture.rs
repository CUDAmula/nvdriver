use nv_rs_core::gpu::chip_arch::BootId;
use nv_rs_core::gpu::gsp_image::GspFwRelease;
use nv_rs_core::gpu::{bar_admission, bar_script_override, gmcapi};
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::process::{Command, Stdio};
const EINVAL: i32 = -22;
thread_local! {static WORLD: RefCell<(bool, i32, usize)> = const { RefCell::new((false, 0, 0)) };}
unsafe fn nv_rs_preserve_tu106_bar1() -> bool {
    WORLD.with(|w| w.borrow().0)
}
unsafe fn nv_rs_clock_store_sha256(p: *const c_void, n: usize, out: *mut u8) -> i32 {
    let error = WORLD.with(|w| {
        let mut w = w.borrow_mut();
        w.2 += 1;
        w.1
    });
    if error != 0 {
        return error;
    }
    assert!(!p.is_null() && !out.is_null() && n > 0);
    let bytes = unsafe { std::slice::from_raw_parts(p.cast::<u8>(), n) };
    // Independent CPU digest of the actual slice passed by native production code.
    let mut child = Command::new("openssl")
        .args(["dgst", "-sha256", "-binary"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout.len(), 32);
    unsafe { std::ptr::copy_nonoverlapping(result.stdout.as_ptr(), out, 32) };
    0
}
fn rom_slice(p: *mut u8) -> &'static [u8] {
    if p.is_null() {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(p, bar_script_override::ROM_BYTES) }
}
struct Ga10xGsp {
    boot_id: BootId,
    release: GspFwRelease,
    bar_guard: bool,
    vbios: *mut u8,
    bar_before: bar_admission::Snapshot,
    bar_script: bar_script_override::Plan,
    bar_script_prepared: bool,
    bar_script_firmware_verified: bool,
    runtime_epoch: u64,
}
impl Ga10xGsp {
    fn note(&self, _s: &'static [u8], _a: u64, _b: u64, _c: u64, _d: u64) {}
}
include!("bar_script_production.inc");
include!("bar_script_snapshot.inc");
fn owner(rom: &mut [u8]) -> Ga10xGsp {
    Ga10xGsp {
        boot_id: BootId::from_pmc_boot(0x166000a1, 0x16600000),
        release: GspFwRelease::V620_85_02,
        bar_guard: true,
        vbios: rom.as_mut_ptr(),
        bar_before: before(),
        bar_script: bar_script_override::Plan::default(),
        bar_script_prepared: false,
        bar_script_firmware_verified: false,
        runtime_epoch: 17,
    }
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let mut rom = std::fs::read(&args[1]).unwrap();
    let image = std::fs::read(&args[2]).unwrap();
    assert_eq!(rom.len(), bar_script_override::ROM_BYTES);
    let original = rom.clone();
    let mut g = owner(&mut rom);
    g.prepare_bar_script().unwrap();
    assert!(!g.bar_script_prepared);
    assert_eq!(WORLD.with(|w| w.borrow().2), 0);
    WORLD.with(|w| w.borrow_mut().0 = true);
    g.boot_id = BootId::from_pmc_boot(0x174000a1, 0x17400000);
    g.bar_before.resources.identity = 0x248910de;
    g.prepare_bar_script().unwrap();
    assert!(!g.bar_script_prepared);
    assert_eq!(WORLD.with(|w| w.borrow().2), 0);
    for case in 0..9 {
        let mut g = owner(&mut rom);
        match case {
            0 => g.release = GspFwRelease::V580_178_04,
            1 => g.bar_guard = false,
            2 => g.vbios = std::ptr::null_mut(),
            3 => g.bar_before.resources.identity = 0x248910de,
            4 => g.boot_id = BootId::from_pmc_boot(0x168000a1, 0x16800000),
            5 => g.bar_before.complete = false,
            6 => g.bar_before.config[13] = 0x1001,
            7 => rom[0x10000] ^= 1,
            _ => WORLD.with(|w| w.borrow_mut().1 = -5),
        }
        assert!(g.prepare_bar_script().is_err(), "case{case}");
        assert!(!g.bar_script_prepared);
        if case == 7 {
            rom[0x10000] ^= 1;
        }
        WORLD.with(|w| w.borrow_mut().1 = 0);
    }
    let mut g = owner(&mut rom);
    g.prepare_bar_script().unwrap();
    assert!(g.bar_script_prepared);
    let payload = g.bar_script.payload().unwrap();
    assert_eq!(payload, &hex_payload());
    assert!(g.prepare_bar_script().is_err());
    assert_eq!(rom, original);
    assert!(!g.bar_script_firmware_verified);
    assert!(g.verify_bar_script_firmware(&[0; 64]).is_err());
    assert!(!g.bar_script_firmware_verified);
    WORLD.with(|w| w.borrow_mut().1 = -5);
    assert_eq!(g.verify_bar_script_firmware(&image), Err(-5));
    assert!(!g.bar_script_firmware_verified);
    WORLD.with(|w| w.borrow_mut().1 = 0);
    g.verify_bar_script_firmware(&image).unwrap();
    assert!(g.bar_script_firmware_verified);
    assert!(g.verify_bar_script_firmware(&[0; 64]).is_err());
    assert!(!g.bar_script_firmware_verified);
    let si = gmcapi::SystemInfo::default();
    let opt = Default::default();
    let mut words = [0u64; 512];
    let n =
        gmcapi::encode_boot_system_info_with_bar_script(&si, &opt, Some(&g.bar_script), &mut words)
            .unwrap();
    let mut baseline = [0u64; 512];
    let plain = gmcapi::encode_boot_system_info(&si, &opt, &mut baseline).unwrap();
    assert_eq!(&words[..plain], &baseline[..plain]);
    assert_eq!(n - plain, 6);
    assert_eq!(
        &words[plain..n],
        &[
            0x0000000e30003070,
            0x727265764f6d6f72,
            0x0000003030656469,
            0x0000000e30003073,
            0x00d8487900430690,
            0x000000001b810400
        ]
    );
    let mut applied = rom.clone();
    applied[0xd848..0xd84c].copy_from_slice(&g.bar_script.payload().unwrap()[10..]);
    assert_eq!(&applied[..0xd848], &rom[..0xd848]);
    assert_eq!(&applied[0xd84c..], &rom[0xd84c..]);
    println!("actual native ROM/firmware preparation: opt-out/GA, nine refusals, exact payload, repeated preparation, firmware failure/recovery/drift, encoder and immutable inputs passed");
}
fn hex_payload() -> [u8; 14] {
    [
        0x90, 0x06, 0x43, 0, 0x79, 0x48, 0xd8, 0, 0, 4, 0x81, 0x1b, 0, 0,
    ]
}
