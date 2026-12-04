//! Host capabilities of a GPU's bus object: `kbusGetDeviceCaps` `_nv039407rm`, reached from
//! 0x801402 through `_nv022229rm` -> `_nv013913rm` (the per-GPU loop of a device; this
//! driver builds one-GPU devices only).
//!
//! The three-byte table starts cleared. Byte 2 bit 6 (`EXPLICIT_CACHE_FLUSH_REQD`) is set
//! when the chipset object (system+0x208) does not carry the I/O-coherent property (+0x6a,
//! set by its constructor, cleared by the chipset set-up of some ARM host bridges). Byte 2
//! bit 5 (`CPU_WRITE_WAR_BUG_420495`) is set when the first host bridge is an NVIDIA one
//! (vendor +0xaa) and either the GPU byte +0x93f is set or the bridge device id (+0xa8) is
//! in 0x800..=0x807. Executed with every input varied (`gpu-slice3b`).

pub const HOST_CAPS_BYTES: usize = 3;
const CAP_EXPLICIT_CACHE_FLUSH: u8 = 0x40;
const CAP_CPU_WRITE_WAR: u8 = 0x20;
const VENDOR_NVIDIA: u16 = 0x10de;

/// The chipset inputs: the first host bridge of the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chipset {
    /// Chipset object +0x6a.
    pub io_coherent: bool,
    /// Chipset object +0xaa and +0xa8: PCI vendor and device id of the first host bridge.
    pub bridge_vendor: u16,
    pub bridge_device: u16,
    /// Read-only platform identity used consistently by CPU queries and GSP.
    pub platform: Option<crate::gpu::gmcapi::ChipsetInfo>,
}

impl Chipset {
    /// What the chipset constructor leaves before any host bridge is identified.
    pub const fn new() -> Self {
        Self {
            io_coherent: true,
            bridge_vendor: 0,
            bridge_device: 0,
            platform: None,
        }
    }
}

impl Default for Chipset {
    fn default() -> Self {
        Self::new()
    }
}

// Published R620 nvcst.h vendorName table; independent of chipset setup.
fn chipset_vendor_name(vendor: u16) -> &'static [u8] {
    match vendor {
        0x10de => b"NVIDIA",
        0x8086 => b"Intel",
        0x1106 => b"VIA",
        0x1166 => b"ServerWorks",
        0x1042 => b"Micron",
        0x1344 => b"Micron",
        0x106b => b"Apple",
        0x1039 => b"SiS",
        0x1002 => b"ATI",
        0x1279 => b"Transmeta",
        0x103c => b"HP",
        0x1022 => b"AMD",
        0x10b9 => b"ALi",
        0x10e8 => b"AppliedMicro",
        0x1014 => b"IBM",
        0x177d => b"MarvellThunderX2",
        0x1b36 => b"QemuRedhat",
        0x1def => b"AmpereComputing",
        0x19e5 => b"Huawei",
        0x15b3 => b"Mellanox",
        0x1d0f => b"Amazon",
        0x10cf => b"Fujitsu",
        0x17cd => b"Cadence",
        0x13b5 => b"ARM",
        0x1ded => b"Alibaba",
        0x17cb => b"Qualcomm",
        0xf15e => b"SiFive",
        0x1556 => b"PLDA",
        0x1db7 => b"Phytium",
        _ => b"Unknown",
    }
}

/// CPU-owned SYSTEM_GET_CHIPSET_INFO. R620 appends chipsetId at offset152;
/// the legacy layout ends after flags. Unknown PCI identities stay invalid.
pub fn chipset_info(chipset: &Chipset, params: &mut [u8]) -> nv_rs_abi::NvStatus {
    use crate::rmapi::status;
    if !matches!(params.len(), 152 | 156) {
        return status::INVALID_PARAM_STRUCT;
    }
    params[..16].fill(0xff);
    params[16..20].fill(0); // This platform has no SLI bond.
    let mut vendor = 0xffff;
    let mut subvendor = 0xffff;
    let mut name: &[u8] = b"Unknown";
    let mut flags = u32::from(cfg!(target_arch = "x86_64")) << 1;
    let mut chipset_id = 0x1000u32;
    if let Some(info) = chipset.platform {
        for (base, packed) in [(0, info.chipset_businfo), (8, info.fhb_businfo)] {
            for (i, shift) in [16, 0, 48, 32].into_iter().enumerate() {
                params[base + i * 2..base + i * 2 + 2]
                    .copy_from_slice(&((packed >> shift) as u16).to_le_bytes());
            }
        }
        vendor = (info.chipset_businfo >> 16) as u16;
        subvendor = (info.chipset_businfo >> 48) as u16;
        if info.chipset_businfo as u32 == 0x1022_790e {
            name = b"X370/X399/X470/ TRX40/X570/WRX80";
        }
        flags |= ((info.flags >> 34) & 1) as u32;
        chipset_id = info.chipset;
    }
    for (base, text) in [
        (20, chipset_vendor_name(vendor)),
        (52, chipset_vendor_name(subvendor)),
        (84, name),
        (116, b"Unknown".as_slice()),
    ] {
        // portStringCopy always terminates and leaves the unused tail alone.
        let len = text.len().min(31);
        // Keep dynamic copies free of unsupported kernel memcpy/GOT calls.
        for (dst, src) in params[base..base + len].iter_mut().zip(&text[..len]) {
            *dst = core::hint::black_box(*src);
        }
        params[base + len] = 0;
    }
    params[148..152].copy_from_slice(&flags.to_le_bytes());
    if params.len() == 156 {
        params[152..156].copy_from_slice(&chipset_id.to_le_bytes());
    }
    status::OK
}

/// `_nv039407rm` with no earlier table to reconcile. `gpu_93f` is the GPU byte +0x93f.
pub fn host_caps(chipset: &Chipset, gpu_93f: bool) -> [u8; HOST_CAPS_BYTES] {
    let mut caps = [0u8; HOST_CAPS_BYTES];
    if !chipset.io_coherent {
        caps[2] |= CAP_EXPLICIT_CACHE_FLUSH;
    }
    if chipset.bridge_vendor == VENDOR_NVIDIA
        && (gpu_93f || chipset.bridge_device.wrapping_sub(0x800) < 8)
    {
        caps[2] |= CAP_CPU_WRITE_WAR;
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_intel_host_bridge_sets_nothing() {
        let chipset = Chipset {
            io_coherent: true,
            bridge_vendor: 0x8086,
            bridge_device: 0x800,
            platform: None,
        };
        assert_eq!(host_caps(&chipset, true), [0, 0, 0]);
        assert_eq!(host_caps(&Chipset::new(), false), [0, 0, 0]);
    }
}
