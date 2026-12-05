//! GMCAPI framing and the NVKV system-info encoder for the R620 boot path.
//!
//! NVIDIA 620.73.04 and 620.85.02 source read directly (not decompiled):
//! - `interface/gmcapi/gmcapi_base.h`: the 40-byte `GMCAPI_HEADER` — `command` at 0, `size` at 4,
//!   `sequence` at 8, the request/response union at 16, `reserved[5]` at 20, `data` at 40; the
//!   `0xFFFFFF` command-id mask and the `0x01000000` response flag.
//! - `src/kernel/gpu/gpu.c` `gpuSendGmcRpc_KERNEL`: fills the header
//!   (`command`, `size = inParamSize`, `sequence`, `request.max_response_size`) and sends it as
//!   `NVDM_TYPE_GMCAPI` (0x26), payload directly after the header.
//! - `inc/libraries/nvkv/nvkv.h`: the key/value instruction format and its encoding helpers.
//! - `interface/gmcapi/gmcapi_system_info{,_unstable}.h`: the `NVGMC_SI_*` keys.
//! - `src/kernel/gpu/gsp/kernel_gsp.c` `_kgspEncodeSystemInfo` / `kgspSendInitRpcs_IMPL`: which keys
//!   in which order, and `GMCAPI_CMD_GSP_INIT` carrying `sizeof(NvU64) * count` bytes of them.
//!
//! Zero-allocation and `no_std`, like the rest of the wire code in this crate.
use crate::gpu::ga10x_gsp::{Error, Result};

/// `sizeof(GMCAPI_HEADER)` — `ct_assert`ed at 40 in `gmcapi_impl.c`.
pub const HEADER_BYTES: usize = 40;
/// `GMCAPI_HEADER_COMMAND_ID_MASK`.
pub const COMMAND_ID_MASK: u32 = 0x00ff_ffff;
/// `GMCAPI_HEADER_COMMAND_FLAGS_MASK`.
pub const COMMAND_FLAGS_MASK: u32 = 0xff00_0000;
/// `GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE`.
pub const COMMAND_FLAG_RESPONSE: u32 = 0x0100_0000;
/// `GMCAPI_CMD_GSP_INIT` (`gmcapi_table.h`): one command carrying the encoded system info in and the
/// GSP static info out, replacing `GSP_SET_SYSTEM_INFO` + `INIT_DONE` + `GET_GSP_STATIC_INFO`.
pub const CMD_GSP_INIT: u32 = 0x0001_0001;
/// `GMCAPI_CMD_GSP_SUSPEND`.
pub const CMD_GSP_SUSPEND: u32 = 0x0001_0004;

/// `GMCAPI_HEADER_COMMAND_ID(cmd)`.
pub const fn command_id(command: u32) -> u32 {
    command & COMMAND_ID_MASK
}

/// True when a received command word is a response (`GMCAPI_HEADER_COMMAND_FLAGS_RESPONSE`).
pub const fn is_response(command: u32) -> bool {
    command & COMMAND_FLAG_RESPONSE != 0
}

/// `encodedSystemInfoKeyLimit = 65536 / sizeof(NvU64)`: the NVKV word budget `kgspSendInitRpcs_IMPL`
/// allocates.
pub const SYSTEM_INFO_MAX_WORDS: usize = 65536 / 8;
/// `maxStaticInfoDataSize` in `kgspSendInitRpcs_IMPL` (48 KiB): the response budget passed to
/// `gmcapiCommand` for `GMCAPI_CMD_GSP_INIT`.
pub const STATIC_INFO_MAX_BYTES: u32 = 48 * 1024;
/// `sizeof(GMCAPI_NONE)`: any request at or above this size is refused
/// (`NV_ERR_GMCAPI_REQUEST_SIZE_TOO_LARGE`).
pub const NONE_TYPE_BYTES: usize = 0x1000_0000;

// NVKV opcodes (`nvkv.h`).
/// `NVKV_OPCODE_IMM32`: one key, 32-bit value inside the instruction word.
pub const NVKV_OPCODE_IMM32: u64 = 0x0;
/// `NVKV_OPCODE_SEQ32`: sequential keys, 32-bit values.
pub const NVKV_OPCODE_SEQ32: u64 = 0x1;
/// `NVKV_OPCODE_SEQ64`: sequential keys, 64-bit values.
pub const NVKV_OPCODE_SEQ64: u64 = 0x2;
/// `NVKV_OPCODE_ARRAY8`: one key, an array of bytes (what strings use).
pub const NVKV_OPCODE_ARRAY8: u64 = 0x3;
/// `NVKV_OPCODE_ARRAY32`.
pub const NVKV_OPCODE_ARRAY32: u64 = 0x4;

/// `NVGMC_SI_*` keys emitted by `_kgspEncodeSystemInfo`.
pub mod si_key {
    pub const PCI_DEVICE_ID: u16 = 0x0001;
    pub const PCI_SUB_DEVICE_ID: u16 = 0x0002;
    pub const PCI_REVISION_ID: u16 = 0x0003;
    pub const PCI_CONFIG_MIRROR_BASE: u16 = 0x0010;
    pub const PCI_CONFIG_MIRROR_SIZE: u16 = 0x0011;
    pub const PCIE_ATOMICS_CPL_DEV_CAP_MASK: u16 = 0x0020;
    pub const CHIPSET: u16 = 0x0030;
    pub const CHIPSET_L1SS_ENABLE: u16 = 0x0031;
    pub const HYPERVISOR_TYPE: u16 = 0x0040;
    pub const PCIE_POWER_CONTROL_VALUE: u16 = 0x0050;
    pub const GRID_BUILD_CSP: u16 = 0x0060;
    pub const HOST_ARCH: u16 = 0x0070;
    pub const HOST_OS_TYPE: u16 = 0x0071;
    pub const HOST_PAGE_SIZE: u16 = 0x0078;
    pub const VF_TOTAL_VFS: u16 = 0x0080;
    pub const FHB_BUSINFO_REVISION_ID: u16 = 0x0090;
    pub const DEFAULT_TIMEOUT_US_VGPU: u16 = 0x00a0;
    pub const DEFAULT_TIMEOUT_US_GRAPHICS_MODE: u16 = 0x00a1;
    pub const DEFAULT_TIMEOUT_US_COMPUTE_MODE: u16 = 0x00a2;
    pub const ACPI_DOD_STATUS: u16 = 0x0200;
    pub const ACPI_DOD_ACPI_IDS: u16 = 0x0210;
    pub const ACPI_JT_STATUS: u16 = 0x0220;
    pub const ACPI_MUX_TABLE_LEN: u16 = 0x0230;
    pub const ACPI_MUX_MODE_ACPI_ID: u16 = 0x0240;
    pub const ACPI_MUX_PART_ACPI_ID: u16 = 0x0250;
    pub const ACPI_MUX_STATE_ACPI_ID: u16 = 0x0260;
    pub const ACPI_CAPS_STATUS: u16 = 0x0270;
    pub const PCIE_FLAGS: u16 = 0x1000;
    pub const PLATFORM_FLAGS: u16 = 0x1001;
    pub const FEATURE_FLAGS: u16 = 0x1002;
    pub const VF_FLAGS: u16 = 0x1003;
    pub const GPU_PHYS_ADDR: u16 = 0x1010;
    pub const GPU_PHYS_FB_ADDR: u16 = 0x1011;
    pub const GPU_PHYS_INST_ADDR: u16 = 0x1012;
    pub const GPU_PHYS_IO_ADDR: u16 = 0x1013;
    pub const NV_DOMAIN_BUS_DEVICE_FUNC: u16 = 0x1020;
    pub const SIM_ACCESS_BUF_PHYS_ADDR: u16 = 0x1021;
    pub const NOTIFY_OP_SHARED_SURF_PHYS_ADDR: u16 = 0x1022;
    pub const PCIE_ATOMICS_OP_MASK: u16 = 0x1030;
    pub const CONSOLE_MEM_SIZE: u16 = 0x1031;
    pub const MAX_USER_VA: u16 = 0x1032;
    // gmcapi_system_info_unstable.h, not the stable system-info header.
    pub const CL_FLAGS: u16 = 0x1033;
    pub const SYS_TIMER_OFFSET_NS: u16 = 0x1040;
    pub const VF_FIRST_BAR0_ADDRESS: u16 = 0x1050;
    pub const FHB_BUSINFO: u16 = 0x1090;
    pub const KERNEL_DRIVER_NAME: u16 = 0x1100;
    pub const KERNEL_DRIVER_VERSION_STRING: u16 = 0x1101;
    pub const KERNEL_DRIVER_CHANGELIST: u16 = 0x1102;
    pub const UNSTABLE_INTERFACE_SUPPORT: u16 = 0x1110;
    pub const REGKEY_NAME: u16 = 0x3070;
    pub const REGKEY_VALUE_U32: u16 = 0x3071;
    pub const REGKEY_VALUE_STRING: u16 = 0x3072;
    pub const REGKEY_VALUE_BINARY: u16 = 0x3073;
}

/// `NVGMC_SI_HOST_ARCH_*`.
pub mod host_arch {
    pub const NONE: u32 = 0;
    pub const X86_64: u32 = 1;
    pub const PPC64LE: u32 = 2;
    pub const ARM: u32 = 3;
    pub const AARCH64: u32 = 4;
    pub const RISCV64: u32 = 5;

    /// `gmcapiOorArchRmToGmcapi` for the RM OOR architecture codes: x86_64 is 0, so the RM value
    /// plus one is the GMCAPI value for the architectures both sides share.
    pub const fn from_rm_oor(oor_arch: u8) -> u32 {
        match oor_arch {
            0 => X86_64,
            1 => PPC64LE,
            2 => AARCH64,
            _ => NONE,
        }
    }
}

/// `NVGMC_SI_HOST_OS_TYPE_*`.
pub mod host_os_type {
    pub const OTHER: u32 = 0;
    pub const UNIX: u32 = 1;
    pub const WINDOWS: u32 = 2;
}

/// `NVGMC_SI_UNSTABLE_INTERFACE_SUPPORT_*` bits: `_kgspEncodeSystemInfo` always sets both.
pub const UNSTABLE_INTERFACE_RPC: u32 = 1 << 0;
pub const UNSTABLE_INTERFACE_EVENTS: u32 = 1 << 1;

// `NVGMC_SI_PCIE_FLAGS_*` bit positions (`gmcapi_system_info.h`).
pub mod pcie_flags {
    pub const GPU_BEHIND_BRIDGE: u64 = 1 << 0;
    pub const FLR_SUPPORTED: u64 = 1 << 1;
    pub const BAR0_64BIT: u64 = 1 << 2;
    pub const MNOC_AVAILABLE: u64 = 1 << 3;
    pub const UPSTREAM_L0S_UNSUPPORTED: u64 = 1 << 4;
    pub const UPSTREAM_L1_UNSUPPORTED: u64 = 1 << 5;
    pub const UPSTREAM_L1_POR_SUPPORTED: u64 = 1 << 6;
    pub const UPSTREAM_L1_POR_MOBILE_ONLY: u64 = 1 << 7;
    pub const POWER_CONTROL_PRESENT: u64 = 1 << 8;
    pub const CXL_DEVICE: u64 = 1 << 9;
    pub const UPSTREAM_ADDRESS_VALID: u64 = 1 << 10;
}

/// `NVGMC_SI_PLATFORM_FLAGS_*` bit positions.
pub mod platform_flags {
    pub const SYSTEM_HAS_MUX: u64 = 1 << 0;
    pub const IS_PASSTHRU: u64 = 1 << 1;
    pub const IS_PRIMARY: u64 = 1 << 2;
    pub const IS_GRID_BUILD: u64 = 1 << 3;
    pub const S0IX_SUPPORT: u64 = 1 << 4;
    pub const GSP_NOCAT_ENABLED: u64 = 1 << 5;
    pub const ENABLE_DYN_GRAN_PAGE_ARRAYS: u64 = 1 << 6;
    pub const RESERVE_ZERO_FB_ADDR_AS_REGION: u64 = 1 << 7;
}

/// `NVGMC_SI_FEATURE_FLAGS_*` bit positions.
pub mod feature_flags {
    pub const UNIX_HDMI_FRL_COMPLIANCE: u64 = 1 << 0;
    pub const PRESERVE_VIDEO_MEM_ALLOCS: u64 = 1 << 1;
    pub const TDR_EVENT_SUPPORTED: u64 = 1 << 2;
    pub const STRETCH_VBLANK_CAPABLE: u64 = 1 << 3;
    pub const CLOCK_BOOST_SUPPORTED: u64 = 1 << 4;
    pub const IS_CMC_BASED_HWS: u64 = 1 << 5;
    pub const WINDOW_CHANNEL_ALWAYS_MAPPED: u64 = 1 << 6;
    pub const TDISP_ENABLED: u64 = 1 << 7;
    pub const DEFAULT_CHANNEL_INTERLEAVED_SCHED: u64 = 1 << 8;
}

/// `NVGMC_SI_VF_FLAGS_*` bit positions.
pub mod vf_flags {
    pub const BAR0_64BIT: u64 = 1 << 0;
    pub const BAR1_64BIT: u64 = 1 << 1;
    pub const BAR2_64BIT: u64 = 1 << 2;
}

/// `NVKV_KEY_COUNT` / `NVKV_KEY_IMM32` with index 0: `opcode | index | key | count/immediate`.
const fn instruction(opcode: u64, key: u16, count_or_imm: u64) -> u64 {
    (opcode << 28) | ((key as u64) & 0xffff) | (count_or_imm << 32)
}

/// NVKV writer over a fixed `NvU64` buffer, mirroring `NVKVContext`.
///
/// Like NVIDIA's helpers it always advances the write index, even past the limit, and drops the
/// stores that do not fit; the caller compares the final index against its limit to detect overflow
/// (`NV_ERR_BUFFER_TOO_SMALL`).
pub struct Nvkv<'a> {
    out: &'a mut [u64],
    at: usize,
}

impl<'a> Nvkv<'a> {
    pub fn new(out: &'a mut [u64]) -> Self {
        Self { out, at: 0 }
    }

    /// Number of words this encoder has produced, including any dropped past the limit.
    pub const fn len(&self) -> usize {
        self.at
    }

    pub const fn is_empty(&self) -> bool {
        self.at == 0
    }

    fn put(&mut self, word: u64) {
        if self.at < self.out.len() {
            self.out[self.at] = word;
        }
        self.at += 1;
    }

    /// `nvkvSetImm32`: one key with a 32-bit value in the instruction word.
    pub fn imm32(&mut self, key: u16, value: u32) {
        self.put(instruction(NVKV_OPCODE_IMM32, key, u64::from(value)));
    }

    /// `nvkvSetSeq32_*`: sequential keys (stride 1) with 32-bit values, packed two per word.
    pub fn seq32(&mut self, key: u16, values: &[u32]) {
        self.seq32_at(key, 0, values);
    }

    // The caller validates index <= 0xfff before encoding indexed ACPI MUX entries.
    fn seq32_at(&mut self, key: u16, index: u16, values: &[u32]) {
        self.put(
            instruction(NVKV_OPCODE_SEQ32, key, values.len() as u64) | (u64::from(index) << 16),
        );
        let mut i = 0;
        while i < values.len() {
            let lo = u64::from(values[i]);
            let hi = values.get(i + 1).copied().map_or(0, u64::from);
            self.put(lo | (hi << 32));
            i += 2;
        }
    }

    /// `nvkvSetSeq64_*`: sequential keys with 64-bit values, one word each.
    pub fn seq64(&mut self, key: u16, values: &[u64]) {
        self.put(instruction(NVKV_OPCODE_SEQ64, key, values.len() as u64));
        for v in values {
            self.put(*v);
        }
    }

    /// `nvkvSetArray32`: one key with an array of 32-bit values, padded to a word boundary.
    pub fn array32(&mut self, key: u16, values: &[u32]) {
        self.put(instruction(NVKV_OPCODE_ARRAY32, key, values.len() as u64));
        let mut i = 0;
        while i < values.len() {
            let lo = u64::from(values[i]);
            let hi = values.get(i + 1).copied().map_or(0, u64::from);
            self.put(lo | (hi << 32));
            i += 2;
        }
    }

    /// `nvkvSetArray8`: exact bytes, including embedded NULs, with zero word padding.
    pub fn array8(&mut self, key: u16, bytes: &[u8]) {
        self.put(instruction(NVKV_OPCODE_ARRAY8, key, bytes.len() as u64));
        for chunk in bytes.chunks(8) {
            let mut word = 0u64;
            for (i, byte) in chunk.iter().enumerate() {
                word |= u64::from(*byte) << (i * 8);
            }
            self.put(word);
        }
    }

    /// `nvkvSetString8`: a NUL-terminated string as an ARRAY8 whose count includes the terminator,
    /// zero-padded to a word boundary (padding starts at the terminator, so it is all zeros).
    ///
    /// Like `portStringLengthSafe`, encoding stops at an embedded NUL; the closed driver never sends
    /// bytes past the terminator.
    pub fn string8(&mut self, key: u16, text: &[u8]) {
        let text = match text.iter().position(|&b| b == 0) {
            Some(end) => &text[..end],
            None => text,
        };
        let size = text.len() + 1; // the closed driver always sends the terminator in the count
        self.put(instruction(NVKV_OPCODE_ARRAY8, key, size as u64));
        let mut i = 0;
        while i < size {
            let mut word = 0u64;
            for byte in 0..8 {
                let idx = i + byte;
                if idx >= size {
                    break;
                }
                let b = text.get(idx).copied().unwrap_or(0);
                word |= u64::from(b) << (byte * 8);
            }
            self.put(word);
            i += 8;
        }
    }
}

/// Host chipset values returned by `clSyncWithGsp`; `chipset` is not the GPU chip ID.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChipsetInfo {
    pub flags: u64,
    /// device | vendor << 16 | subdevice << 32 | subvendor << 48.
    pub fhb_businfo: u64,
    pub chipset_businfo: u64,
    pub fhb_revision: u32,
    pub chipset_revision: u32,
    pub chipset: u32,
}

impl ChipsetInfo {
    /// Reviewed X370/X399 PCI identity, independent of the first host bridge.
    /// R620 nvcst.h selects AMD_X370_setupFunc for bridge 1022:790e.
    /// Other chipset-specific setup remains outside this platform adapter.
    pub fn from_pci(
        host: u64,
        host_revision: u32,
        chipset: u64,
        _chipset_revision: u32,
        config_accessible: bool,
    ) -> Self {
        let amd_x370 = chipset as u32 == 0x1022_790e;
        Self {
            flags: u64::from(config_accessible)
                | (1 << 32)
                | if amd_x370 { (1 << 7) | (1 << 37) } else { 0 },
            fhb_businfo: host,
            chipset_businfo: chipset,
            fhb_revision: host_revision,
            // The PCI collector retains the actual revision. Published R620
            // clFindFHBAndGetChipsetInfoIndex copies only the chipset IDs into
            // the zero-initialized OBJCL; clSyncWithGsp therefore sends zero
            // here. The first host bridge revision is copied independently.
            chipset_revision: 0,
            chipset: if amd_x370 { 0x1043 } else { 0x1000 },
        }
    }
}

/// Each MUX tuple is (ACPI ID, mode, NV_STATUS). Array position is the NVKV index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AcpiMuxEntry {
    pub mode: [u32; 3],
    pub part: [u32; 3],
    pub state: [u32; 3],
}

/// Present only when the cached ACPI data is valid. GSP treats *any* ACPI key as validity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AcpiInfo<'a> {
    pub dod_status: u32,
    pub dod_ids: &'a [u32],
    /// status, caps, revision, SBIOS caps.
    pub jt: [u32; 4],
    pub mux: &'a [AcpiMuxEntry],
    /// status, Optimus caps.
    pub caps: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryValue<'a> {
    Dword(u32),
    String(&'a [u8]),
    Binary(&'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistryEntry<'a> {
    pub name: &'a [u8],
    pub value: RegistryValue<'a>,
}

/// Inputs to NVIDIA 620.85.02 `_kgspEncodeSystemInfo`. Callers must obtain the actual
/// platform values; a default/zero-filled value is not evidence of hardware support.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemInfo<'a> {
    pub pci_device_id: u32,
    pub pci_sub_device_id: u32,
    pub pci_revision_id: u32,
    pub gpu_phys_addr: u64,
    pub gpu_phys_fb_addr: u64,
    pub gpu_phys_inst_addr: u64,
    pub gpu_phys_io_addr: u64,
    /// RM's `nvDomainBusDeviceFunc` encoding, passed through without repacking.
    pub domain_bus_device_func: u64,
    pub host_arch: u32,
    pub host_os_type: u32,
    /// `kbifGetPciConfigSpacePriMirror`; absent on Blackwell+ (`NV_ERR_NO_SUCH_DOMAIN`), which is
    /// why the closed driver still emits the keys with zeros. This hardware encoder assumes
    /// KernelBif is present (as on the target Turing/Ampere devices); None means no mirror.
    pub pci_config_mirror: Option<(u32, u32)>,
    pub chipset_l1ss_enable: u32,
    pub pcie_power_control_value: u32,
    pub pf0_device_control2_reg: u32,
    pub pcie_link_cap: u32,
    pub pcie_atomics_op_mask: u64,
    pub pcie_atomics_cpl_dev_cap_mask: u32,
    pub sim_access_buf_phys_addr: Option<u64>,
    pub notify_op_shared_surf_phys_addr: Option<u64>,
    pub console_mem_size: u64,
    pub max_user_va: u64,
    pub chipset: Option<ChipsetInfo>,
    pub host_page_size: u32,
    pub timeout_us_vgpu: u32,
    pub timeout_us_graphics_mode: u32,
    pub timeout_us_compute_mode: u32,
    pub acpi: Option<AcpiInfo<'a>>,
    pub hypervisor_type: u32,
    pub virtual_config_bits: u32,
    pub vf_total_vfs: u32,
    pub vf_first_vf_offset: u32,
    pub vf_first_bar_addresses: [u64; 3],
    pub sys_timer_offset_ns: u64,
    pub grid_build_csp: u32,
    pub pcie_flags: u64,
    pub platform_flags: u64,
    pub feature_flags: u64,
    pub vf_flags: u64,
    pub driver_name: &'a [u8],
    pub driver_version: &'a [u8],
    pub driver_changelist: u32,
    pub registry: &'a [RegistryEntry<'a>],
}

/// `_kgspEncodeSystemInfo`: emits the keys in the closed driver's order and returns the word count.
///
/// Rejects unrepresentable indices, unsupported registry sizes and short buffers.
/// An error may leave partial bytes in `out`; they must never be sent to firmware.
pub fn encode_system_info(si: &SystemInfo<'_>, out: &mut [u64]) -> Result<usize> {
    if si.acpi.is_some_and(|acpi| acpi.mux.len() > 4096) {
        return Err(Error::BadLayout);
    }
    for entry in si.registry {
        let name_len = entry
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(entry.name.len());
        if name_len == 0 || name_len >= 256 {
            return Err(Error::BadLayout);
        }
        // NVIDIA skips >4096-byte binary keys. Refuse instead of silently dropping
        // caller-requested configuration. Empty binary/string entries are skipped below.
        if matches!(entry.value, RegistryValue::Binary(value) if value.len() > 4096) {
            return Err(Error::BadLayout);
        }
    }
    let mut kv = Nvkv::new(out);

    kv.seq32(
        si_key::PCI_DEVICE_ID,
        &[si.pci_device_id, si.pci_sub_device_id, si.pci_revision_id],
    );
    kv.seq64(
        si_key::GPU_PHYS_ADDR,
        &[
            si.gpu_phys_addr,
            si.gpu_phys_fb_addr,
            si.gpu_phys_inst_addr,
            si.gpu_phys_io_addr,
        ],
    );
    kv.seq64(
        si_key::NV_DOMAIN_BUS_DEVICE_FUNC,
        &[si.domain_bus_device_func],
    );
    kv.imm32(si_key::HOST_ARCH, si.host_arch);
    kv.imm32(si_key::HOST_OS_TYPE, si.host_os_type);
    let (mirror_base, mirror_size) = si.pci_config_mirror.unwrap_or((0, 0));
    kv.seq32(si_key::PCI_CONFIG_MIRROR_BASE, &[mirror_base, mirror_size]);
    kv.imm32(si_key::CHIPSET_L1SS_ENABLE, si.chipset_l1ss_enable);
    kv.seq32(
        si_key::PCIE_POWER_CONTROL_VALUE,
        &[
            si.pcie_power_control_value,
            si.pf0_device_control2_reg,
            si.pcie_link_cap,
        ],
    );
    kv.seq64(si_key::PCIE_ATOMICS_OP_MASK, &[si.pcie_atomics_op_mask]);
    kv.imm32(
        si_key::PCIE_ATOMICS_CPL_DEV_CAP_MASK,
        si.pcie_atomics_cpl_dev_cap_mask,
    );
    if let Some(addr) = si.sim_access_buf_phys_addr {
        kv.seq64(si_key::SIM_ACCESS_BUF_PHYS_ADDR, &[addr]);
    }
    if let Some(addr) = si.notify_op_shared_surf_phys_addr {
        kv.seq64(si_key::NOTIFY_OP_SHARED_SURF_PHYS_ADDR, &[addr]);
    }
    kv.seq64(
        si_key::CONSOLE_MEM_SIZE,
        &[si.console_mem_size, si.max_user_va],
    );
    if let Some(chipset) = si.chipset {
        kv.seq64(si_key::CL_FLAGS, &[chipset.flags]);
        kv.seq64(
            si_key::FHB_BUSINFO,
            &[chipset.fhb_businfo, chipset.chipset_businfo],
        );
        kv.seq32(
            si_key::FHB_BUSINFO_REVISION_ID,
            &[chipset.fhb_revision, chipset.chipset_revision],
        );
        kv.imm32(si_key::CHIPSET, chipset.chipset);
    }
    kv.imm32(si_key::HOST_PAGE_SIZE, si.host_page_size);
    kv.seq32(
        si_key::DEFAULT_TIMEOUT_US_VGPU,
        &[
            si.timeout_us_vgpu,
            si.timeout_us_graphics_mode,
            si.timeout_us_compute_mode,
        ],
    );
    if let Some(acpi) = si.acpi {
        kv.imm32(si_key::ACPI_DOD_STATUS, acpi.dod_status);
        kv.array32(si_key::ACPI_DOD_ACPI_IDS, acpi.dod_ids);
        kv.seq32(si_key::ACPI_JT_STATUS, &acpi.jt);
        kv.imm32(si_key::ACPI_MUX_TABLE_LEN, acpi.mux.len() as u32);
        for (index, mux) in acpi.mux.iter().enumerate() {
            kv.seq32_at(si_key::ACPI_MUX_MODE_ACPI_ID, index as u16, &mux.mode);
            kv.seq32_at(si_key::ACPI_MUX_PART_ACPI_ID, index as u16, &mux.part);
            kv.seq32_at(si_key::ACPI_MUX_STATE_ACPI_ID, index as u16, &mux.state);
        }
        kv.seq32(si_key::ACPI_CAPS_STATUS, &acpi.caps);
    }
    kv.seq32(
        si_key::HYPERVISOR_TYPE,
        &[si.hypervisor_type, si.virtual_config_bits],
    );
    kv.seq32(
        si_key::VF_TOTAL_VFS,
        &[si.vf_total_vfs, si.vf_first_vf_offset],
    );
    kv.seq64(si_key::VF_FIRST_BAR0_ADDRESS, &si.vf_first_bar_addresses);
    kv.seq64(si_key::SYS_TIMER_OFFSET_NS, &[si.sys_timer_offset_ns]);
    kv.imm32(si_key::GRID_BUILD_CSP, si.grid_build_csp);
    kv.seq64(
        si_key::PCIE_FLAGS,
        &[
            si.pcie_flags,
            si.platform_flags,
            si.feature_flags,
            si.vf_flags,
        ],
    );
    kv.string8(si_key::KERNEL_DRIVER_NAME, si.driver_name);
    kv.string8(si_key::KERNEL_DRIVER_VERSION_STRING, si.driver_version);
    kv.imm32(si_key::KERNEL_DRIVER_CHANGELIST, si.driver_changelist);
    kv.imm32(
        si_key::UNSTABLE_INTERFACE_SUPPORT,
        UNSTABLE_INTERFACE_RPC | UNSTABLE_INTERFACE_EVENTS,
    );

    for entry in si.registry {
        if matches!(
            entry.value,
            RegistryValue::Binary([]) | RegistryValue::String([])
        ) {
            continue;
        }
        kv.string8(si_key::REGKEY_NAME, entry.name);
        match entry.value {
            RegistryValue::Dword(value) => kv.imm32(si_key::REGKEY_VALUE_U32, value),
            RegistryValue::String(value) => kv.string8(si_key::REGKEY_VALUE_STRING, value),
            RegistryValue::Binary(value) => kv.array8(si_key::REGKEY_VALUE_BINARY, value),
        }
    }
    if kv.len() > kv.out.len() {
        Err(Error::Truncated)
    } else {
        Ok(kv.len())
    }
}

/// The split-RM boot policy, shared with the legacy packed registry encoder.
/// Keep the caller's typed registry empty to avoid duplicate/contradictory keys.
pub fn encode_boot_system_info(
    si: &SystemInfo<'_>,
    options: &crate::gpu::ga10x_gsp::BootRegistryOptions,
    out: &mut [u64],
) -> Result<usize> {
    encode_boot_system_info_with_bar_script(si, options, None, out)
}

/// Optional exact-profile RAM ROM override. Ordinary and legacy boot policy is
/// unchanged; a zero/unprepared plan or caller registry is refused before output.
pub fn encode_boot_system_info_with_bar_script(
    si: &SystemInfo<'_>,
    options: &crate::gpu::ga10x_gsp::BootRegistryOptions,
    script: Option<&crate::gpu::bar_script_override::Plan>,
    out: &mut [u64],
) -> Result<usize> {
    if !si.registry.is_empty() {
        return Err(Error::BadLayout);
    }
    let script = script
        .map(|plan| plan.payload().map_err(|_| Error::BadLayout))
        .transpose()?;
    let used = encode_system_info(si, out)?;
    let available = out.len() - used;
    let mut kv = Nvkv::new(&mut out[used..]);
    crate::gpu::ga10x_gsp::visit_boot_registry(options, |name, value| {
        kv.string8(si_key::REGKEY_NAME, name);
        kv.imm32(si_key::REGKEY_VALUE_U32, value);
    });
    if let Some(payload) = script {
        kv.string8(si_key::REGKEY_NAME, crate::gpu::bar_script_override::NAME);
        kv.array8(si_key::REGKEY_VALUE_BINARY, payload);
    }
    if kv.len() > available {
        return Err(Error::Truncated);
    }
    Ok(used + kv.len())
}

/// Writes a `GMCAPI_HEADER` followed by `payload` words, returning the byte length written.
///
/// Header fields follow `gpuSendGmcRpc_KERNEL`: `command`, `size = payload bytes`,
/// `sequence`, `request.max_response_size`, `reserved[5]` zeroed, then the payload.
pub fn write_message(
    out: &mut [u8],
    sequence: u64,
    command: u32,
    max_response_size: u32,
    payload: &[u64],
) -> Result<usize> {
    let payload_bytes = payload.len().checked_mul(8).ok_or(Error::BadLayout)?;
    if payload_bytes >= NONE_TYPE_BYTES {
        return Err(Error::BadLayout); // NV_ERR_GMCAPI_REQUEST_SIZE_TOO_LARGE
    }
    let payload_bytes = u32::try_from(payload_bytes).map_err(|_| Error::BadLayout)?;
    let total = HEADER_BYTES
        .checked_add(payload_bytes as usize)
        .ok_or(Error::BadLayout)?;
    if out.len() < total {
        return Err(Error::Truncated);
    }
    // `black_box` keeps LLVM from turning this into a `memset` once `gmcapi` is linked into
    // `nv-rust.o_binary`, where the module gate forbids `memset`.
    for b in out[..HEADER_BYTES].iter_mut() {
        *b = core::hint::black_box(0);
    }
    out[0..4].copy_from_slice(&command.to_le_bytes());
    out[4..8].copy_from_slice(&payload_bytes.to_le_bytes());
    out[8..16].copy_from_slice(&sequence.to_le_bytes());
    out[16..20].copy_from_slice(&max_response_size.to_le_bytes());
    for (i, word) in payload.iter().enumerate() {
        let off = HEADER_BYTES + i * 8;
        out[off..off + 8].copy_from_slice(&word.to_le_bytes());
    }
    Ok(total)
}

/// `NVGMC_SC_*` static-info keys the GSP returns in the `GMCAPI_CMD_GSP_INIT` reply, read from
/// `interface/gmcapi/gmcapi_gsp_config.h` (620.73.04).
pub mod sc_key {
    pub const FB_REGION_COUNT: u16 = 0x0010;
    pub const FB_REGION_FLAGS: u16 = 0x0012;
    pub const VBIOS_REVISION: u16 = 0x0052;
    pub const INTERNAL_CLIENT_HANDLE: u16 = 0x0ff0;
    pub const INTERNAL_DEVICE_HANDLE: u16 = 0x0ff1;
    pub const INTERNAL_SUBDEVICE_HANDLE: u16 = 0x0ff2;
    pub const FB_LENGTH: u16 = 0x1010;
    pub const FB_REGION_BASE: u16 = 0x1011;
    pub const FB_REGION_LIMIT: u16 = 0x1012;
    pub const FB_REGION_RESERVED: u16 = 0x1013;
    pub const MISC_FEATURES: u16 = 0x1001;
    pub const BAR1_PDE_BASE: u16 = 0x1020;
    pub const BAR2_PDE_BASE: u16 = 0x1021;
    pub const VMMU_SEGMENT_SIZE: u16 = 0x1050;
    pub const WPR_LAYOUT_NON_WPR_HEAP_OFFSET: u16 = 0x1080;
    pub const WPR_LAYOUT_FRTS_OFFSET: u16 = 0x1081;
    pub const GPU_NAME_STRING: u16 = 0x2000;
    pub const GPU_SHORT_NAME_STRING: u16 = 0x2001;
    pub const GPU_GID_SHA1: u16 = 0x2002;
    pub const ENGINE_MASK: u16 = 0x1100;
}

/// One decoded NVKV value: the raw words plus the element count that applies to them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NvkvValue<'a> {
    /// `NVKV_OPCODE_IMM32`: the value was inside the instruction word.
    Imm32(u32),
    /// `NVKV_OPCODE_SEQ32`: `count` 32-bit values, two per word.
    Seq32 { words: &'a [u64], count: usize },
    /// `NVKV_OPCODE_SEQ64`: `count` 64-bit values, one per word.
    Seq64 { words: &'a [u64], count: usize },
    /// `NVKV_OPCODE_ARRAY8` and strings: `count` bytes, eight per word.
    Array8 { words: &'a [u64], count: usize },
    /// `NVKV_OPCODE_ARRAY32`: `count` 32-bit values, two per word.
    Array32 { words: &'a [u64], count: usize },
    /// `NVKV_OPCODE_ARRAY64`: `count` 64-bit values.
    Array64 { words: &'a [u64], count: usize },
}

impl NvkvValue<'_> {
    /// The 32-bit value at `i`, for the 32-bit forms.
    pub fn u32_at(&self, i: usize) -> Option<u32> {
        match *self {
            NvkvValue::Imm32(v) => (i == 0).then_some(v),
            NvkvValue::Seq32 { words, count } | NvkvValue::Array32 { words, count } => {
                if i >= count {
                    return None;
                }
                let w = *words.get(i / 2)?;
                Some(if i.is_multiple_of(2) {
                    w as u32
                } else {
                    (w >> 32) as u32
                })
            }
            _ => None,
        }
    }

    /// The 64-bit value at `i`, for the 64-bit forms.
    pub fn u64_at(&self, i: usize) -> Option<u64> {
        match *self {
            NvkvValue::Seq64 { words, count } | NvkvValue::Array64 { words, count } => {
                if i >= count {
                    return None;
                }
                words.get(i).copied()
            }
            _ => None,
        }
    }

    /// Copies an `ARRAY8` (or string) into `out` up to its first NUL, returning the byte count.
    pub fn copy_bytes(&self, out: &mut [u8]) -> usize {
        let (words, count) = match *self {
            NvkvValue::Array8 { words, count } => (words, count),
            _ => return 0,
        };
        let mut n = 0;
        for i in 0..count {
            let Some(word) = words.get(i / 8) else {
                break;
            };
            let byte = (word >> ((i % 8) * 8)) as u8;
            if byte == 0 {
                break;
            }
            if let Some(slot) = out.get_mut(n) {
                *slot = byte;
            }
            n += 1;
        }
        n.min(out.len())
    }
}

/// Walks an NVKV buffer, calling `f(key, index, value)` for each entry in order.
///
/// Returns the number of instruction slots consumed; an unknown opcode or a value that runs past
/// `words` is an error, matching `nvkvDecode`'s refusal of malformed buffers.
pub fn decode<F>(words: &[u64], mut f: F) -> Result<usize>
where
    F: FnMut(u16, u16, NvkvValue<'_>),
{
    let mut at = 0usize;
    while at < words.len() {
        let instr = words[at];
        let opcode = (instr >> 28) & 0x0f;
        let index = ((instr >> 16) & 0x0fff) as u16;
        let key = (instr & 0xffff) as u16;
        let count = (instr >> 32) as usize;
        at += 1;
        // Words that follow the instruction (a 32-bit form packs two values per word).
        let follow = match opcode {
            NVKV_OPCODE_IMM32 => {
                f(key, index, NvkvValue::Imm32(count as u32));
                0
            }
            NVKV_OPCODE_SEQ32 => count.div_ceil(2),
            NVKV_OPCODE_SEQ64 => count,
            NVKV_OPCODE_ARRAY8 => count.div_ceil(8),
            NVKV_OPCODE_ARRAY32 => count.div_ceil(2),
            0x5 => count, // NVKV_OPCODE_ARRAY64
            _ => return Err(Error::Unsupported),
        };
        // Branch on the opcode, not on `follow`: a zero-count `SEQ*`/`ARRAY*` entry is a real
        // entry with an empty value, and `nvkvDecode` reports it rather than skipping it.
        if opcode != NVKV_OPCODE_IMM32 {
            let end = at.checked_add(follow).ok_or(Error::Truncated)?;
            if end > words.len() {
                return Err(Error::Truncated);
            }
            let values = &words[at..end];
            let value = match opcode {
                NVKV_OPCODE_SEQ32 => NvkvValue::Seq32 {
                    words: values,
                    count,
                },
                NVKV_OPCODE_SEQ64 => NvkvValue::Seq64 {
                    words: values,
                    count,
                },
                NVKV_OPCODE_ARRAY8 => NvkvValue::Array8 {
                    words: values,
                    count,
                },
                NVKV_OPCODE_ARRAY32 => NvkvValue::Array32 {
                    words: values,
                    count,
                },
                _ => NvkvValue::Array64 {
                    words: values,
                    count,
                },
            };
            f(key, index, value);
            at = end;
        }
    }
    Ok(at)
}

/// The subset of `GspStaticConfigInfo` (`gsp_static_config.h`) this driver consumes after
/// `GMCAPI_CMD_GSP_INIT`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GspStaticInfo {
    pub gpu_name_len: usize,
    pub fb_length: u64,
    pub bar1_pde_base: u64,
    pub bar2_pde_base: u64,
    pub vmmu_segment_size: u64,
    pub wpr_non_wpr_heap_offset: u64,
    pub wpr_frts_offset: u64,
    pub vbios_revision: u32,
    pub internal_client: u32,
    pub internal_device: u32,
    pub internal_subdevice: u32,
    /// `key count` of the reply, i.e. how much of it was understood at all.
    pub entries: usize,
}

/// One scalar static-info value: index 0 and the key's width, at sequence position `at`.
///
/// `SEQ*` entries name successive keys, so `at` selects the position; an instance index or a shape
/// of the wrong width is a malformed reply rather than a value to truncate to zero.
fn scalar_u64(index: u16, at: usize, value: NvkvValue<'_>) -> Result<u64> {
    if index != 0 || matches!(value, NvkvValue::Array64 { count, .. } if count != 1) {
        return Err(Error::BadLayout);
    }
    value.u64_at(at).ok_or(Error::BadLayout)
}

/// `scalar_u64` for the 32-bit static-info keys.
fn scalar_u32(index: u16, at: usize, value: NvkvValue<'_>) -> Result<u32> {
    if index != 0 || matches!(value, NvkvValue::Array32 { count, .. } if count != 1) {
        return Err(Error::BadLayout);
    }
    value.u32_at(at).ok_or(Error::BadLayout)
}

/// `_kgspDecodeGspStaticInfo`: parses a `GMCAPI_CMD_GSP_INIT` reply's NVKV payload.
///
/// `name_out` receives `NVGMC_SC_GPU_NAME_STRING` (NUL-terminated on the wire); unknown keys are
/// skipped, as the closed driver's handler does. A key this driver consumes must be a scalar at
/// index 0 with the right width; anything else is refused instead of decoding as zero.
pub fn decode_static_info(words: &[u64], name_out: &mut [u8]) -> Result<GspStaticInfo> {
    let mut info = GspStaticInfo::default();
    let mut entries = 0usize;
    let mut malformed = None;
    decode(words, |key, index, value| {
        entries += 1;
        if malformed.is_some() {
            return;
        }
        // `SEQ32`/`SEQ64` name a starting key: value `i` belongs to `key + i`. That is how the boot request
        // encodes the PCI ids, the physical address block and the timeouts, and how the reply carries the
        // internal client/device/subdevice handles. Array forms keep their single key.
        let repeated = match value {
            NvkvValue::Seq32 { count, .. } | NvkvValue::Seq64 { count, .. } => count,
            _ => 1,
        };
        for i in 0..repeated {
            let Ok(offset) = u16::try_from(i) else {
                malformed = Some(Error::BadLayout);
                break;
            };
            let Some(k) = key.checked_add(offset) else {
                malformed = Some(Error::BadLayout);
                break;
            };
            let parsed = match k {
                sc_key::GPU_NAME_STRING => {
                    // `NVKV_CASE_STRING8` skips an index that is not zero, a non-ARRAY8 value, and an empty
                    // one; it leaves whatever name was already decoded in place.
                    if index == 0 {
                        if let NvkvValue::Array8 { count, .. } = value {
                            if count > 0 {
                                info.gpu_name_len = value.copy_bytes(name_out);
                            }
                        }
                    }
                    Ok(())
                }
                sc_key::FB_LENGTH => scalar_u64(index, i, value).map(|v| info.fb_length = v),
                sc_key::BAR1_PDE_BASE => {
                    scalar_u64(index, i, value).map(|v| info.bar1_pde_base = v)
                }
                sc_key::BAR2_PDE_BASE => {
                    scalar_u64(index, i, value).map(|v| info.bar2_pde_base = v)
                }
                sc_key::VMMU_SEGMENT_SIZE => {
                    scalar_u64(index, i, value).map(|v| info.vmmu_segment_size = v)
                }
                sc_key::WPR_LAYOUT_NON_WPR_HEAP_OFFSET => {
                    scalar_u64(index, i, value).map(|v| info.wpr_non_wpr_heap_offset = v)
                }
                sc_key::WPR_LAYOUT_FRTS_OFFSET => {
                    scalar_u64(index, i, value).map(|v| info.wpr_frts_offset = v)
                }
                sc_key::VBIOS_REVISION => {
                    scalar_u32(index, i, value).map(|v| info.vbios_revision = v)
                }
                sc_key::INTERNAL_CLIENT_HANDLE => {
                    scalar_u32(index, i, value).map(|v| info.internal_client = v)
                }
                sc_key::INTERNAL_DEVICE_HANDLE => {
                    scalar_u32(index, i, value).map(|v| info.internal_device = v)
                }
                sc_key::INTERNAL_SUBDEVICE_HANDLE => {
                    scalar_u32(index, i, value).map(|v| info.internal_subdevice = v)
                }
                _ => Ok(()),
            };
            if let Err(e) = parsed {
                malformed = Some(e);
                break;
            }
        }
    })?;
    if let Some(e) = malformed {
        return Err(e);
    }
    info.entries = entries;
    Ok(info)
}

/// GMC engine type/instance -> stable NV2080 engine number used by this driver's
/// kernel side. R620's internal RM_ENGINE_TYPE numbers differ; never copy those
/// internal numbers into NV2080-facing masks. NVIDIA gpu_engine_type.c and
/// class/cl2080_notification.h define this mapping.
pub const fn gmc_engine_to_nv2080(kind: u16, instance: u32) -> Option<u32> {
    let (base, count) = match kind {
        1 => (1, 8),                   // GR
        2 if instance < 10 => (9, 10), // COPY0..9
        2 => {
            return if instance < 20 {
                Some(0x34 + instance - 10)
            } else {
                None
            }
        }
        3 => (0x13, 8), // NVDEC
        4 if instance == 3 => return Some(0x3f),
        4 => (0x1b, 3),                        // NVENC0..2
        5..=17 => (0x1e + kind as u32 - 5, 1), // VP..FBFLCN
        18 => (0x2b, 8),                       // NVJPEG
        19 if instance == 1 => return Some(0x3e),
        19 => (0x33, 1), // OFA0
        _ => return None,
    };
    if instance < count {
        Some(base + instance)
    } else {
        None
    }
}

/// Decode the init reply into the memory/engine facts consumed by Ga10xMem.
/// All allocator-critical keys must be present; missing region flags must not
/// turn a protected firmware region into client memory. Unknown keys remain
/// forward-compatible. The largest complete unprotected region is selected,
/// with its reserved tail excluded as in the R580 path.
#[inline(never)]
pub fn decode_boot_static_info(words: &[u64]) -> Result<crate::gpu::ga10x_gsp::StaticInfo> {
    #[derive(Clone, Copy, Default)]
    struct Region {
        base: u64,
        limit: u64,
        reserved: u64,
        flags: u32,
        seen: u8,
    }
    let basic = decode_static_info(words, &mut [])?;
    let mut info = crate::gpu::ga10x_gsp::StaticInfo {
        fb_length: basic.fb_length,
        bar1_pde: basic.bar1_pde_base,
        bar2_pde: basic.bar2_pde_base,
        client: basic.internal_client,
        device: basic.internal_device,
        subdevice: basic.internal_subdevice,
        ..Default::default()
    };
    let mut regions = [Region::default(); 16];
    let mut count = None;
    let mut required = 0u16;
    let mut invalid = false;
    decode(words, |key, index, value| {
        if invalid {
            return;
        }
        if key == sc_key::ENGINE_MASK {
            let n = match value {
                NvkvValue::Array64 { count, .. } => count,
                _ => {
                    invalid = true;
                    return;
                }
            };
            if n == 0 || n > 0x1000 - usize::from(index) {
                invalid = true;
                return;
            }
            for i in 0..n {
                let mask = value.u64_at(i).unwrap_or(0);
                for bit in 0..64 {
                    if mask & (1u64 << bit) != 0 {
                        if let Some(t) = gmc_engine_to_nv2080(index + i as u16, bit) {
                            info.engine_caps[(t / 32) as usize] |= 1 << (t % 32);
                        }
                    }
                }
            }
            required |= 1 << 6;
            return;
        }
        if key == sc_key::GPU_GID_SHA1 {
            match value {
                NvkvValue::Array8 { words, count: 16 } if index == 0 && words.len() == 2 => {
                    let mut id = [0u8; 16];
                    for (i, byte) in id.iter_mut().enumerate() {
                        *byte = (words[i / 8] >> ((i % 8) * 8)) as u8;
                    }
                    info.uuid = Some(id);
                }
                _ => invalid = true,
            }
            return;
        }
        let n = match value {
            NvkvValue::Seq32 { count, .. } | NvkvValue::Seq64 { count, .. } => count,
            _ => 1,
        };
        for i in 0..n {
            let Ok(offset) = u16::try_from(i) else {
                invalid = true;
                break;
            };
            let Some(k) = key.checked_add(offset) else {
                invalid = true;
                break;
            };
            let result = match k {
                sc_key::FB_LENGTH => {
                    required |= 1;
                    Ok(())
                }
                sc_key::BAR1_PDE_BASE => {
                    required |= 1 << 1;
                    Ok(())
                }
                sc_key::BAR2_PDE_BASE => {
                    required |= 1 << 2;
                    Ok(())
                }
                sc_key::INTERNAL_CLIENT_HANDLE => {
                    required |= 1 << 3;
                    Ok(())
                }
                sc_key::INTERNAL_DEVICE_HANDLE => {
                    required |= 1 << 4;
                    Ok(())
                }
                sc_key::INTERNAL_SUBDEVICE_HANDLE => {
                    required |= 1 << 5;
                    Ok(())
                }
                sc_key::MISC_FEATURES => scalar_u64(index, i, value).map(|v| {
                    info.split_vas = v & (1 << 7) != 0;
                    required |= 1 << 7;
                }),
                sc_key::FB_REGION_COUNT => scalar_u32(index, i, value).and_then(|v| {
                    if v == 0 || v > 16 || count.is_some() {
                        return Err(Error::BadLayout);
                    }
                    count = Some(v as usize);
                    Ok(())
                }),
                sc_key::FB_REGION_BASE
                | sc_key::FB_REGION_LIMIT
                | sc_key::FB_REGION_RESERVED
                | sc_key::FB_REGION_FLAGS => match regions.get_mut(usize::from(index)) {
                    Some(region) => {
                        if matches!(value, NvkvValue::Array32 { count, .. } | NvkvValue::Array64 { count, .. } if count != 1)
                        {
                            invalid = true;
                            break;
                        }
                        if k == sc_key::FB_REGION_FLAGS {
                            value.u32_at(i).ok_or(Error::BadLayout).map(|v| {
                                region.flags = v;
                                region.seen |= 8;
                            })
                        } else {
                            value.u64_at(i).ok_or(Error::BadLayout).map(|v| match k {
                                sc_key::FB_REGION_BASE => {
                                    region.base = v;
                                    region.seen |= 1;
                                }
                                sc_key::FB_REGION_LIMIT => {
                                    region.limit = v;
                                    region.seen |= 2;
                                }
                                _ => {
                                    region.reserved = v;
                                    region.seen |= 4;
                                }
                            })
                        }
                    }
                    None => Err(Error::BadLayout),
                },
                _ => Ok(()),
            };
            if result.is_err() {
                invalid = true;
                break;
            }
        }
    })?;
    let count = count.ok_or(Error::NotFound)?;
    if invalid
        || required != 0xff
        || info.fb_length == 0
        || info.client == 0
        || info.device == 0
        || info.subdevice == 0
    {
        return Err(Error::BadLayout);
    }
    if regions[count..].iter().any(|r| r.seen != 0) {
        return Err(Error::BadLayout);
    }
    let mut best = 0;
    for r in &regions[..count] {
        if r.seen != 15 || r.limit < r.base || r.limit >= info.fb_length {
            return Err(Error::BadLayout);
        }
        let length = r.limit - r.base + 1;
        if r.reserved > length {
            return Err(Error::BadLayout);
        }
        if r.flags & 4 == 0 && length - r.reserved > best {
            best = length - r.reserved;
            info.heap_base = r.base;
            info.heap_limit = r.limit - r.reserved;
        }
    }
    if best == 0 {
        return Err(Error::NotFound);
    }
    Ok(info)
}

/// A received GMCAPI message, decoded from a `NVDM_TYPE_GMCAPI` payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Received<'a> {
    pub command: u32,
    pub sequence: u64,
    /// `response.status` on a response, `request.max_response_size` on a request.
    pub union_field: u32,
    pub payload: &'a [u8],
}

/// Parses a GMCAPI payload: header fields plus the payload slice, validating that
/// `size` fits the buffer.
pub fn parse_message(bytes: &[u8]) -> Result<Received<'_>> {
    if bytes.len() < HEADER_BYTES {
        return Err(Error::Truncated);
    }
    let command = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let mut seq = [0u8; 8];
    seq.copy_from_slice(&bytes[8..16]);
    let union_field = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let end = HEADER_BYTES.checked_add(size).ok_or(Error::Truncated)?;
    if end > bytes.len() {
        return Err(Error::Truncated);
    }
    Ok(Received {
        command,
        sequence: u64::from_le_bytes(seq),
        union_field,
        payload: &bytes[HEADER_BYTES..end],
    })
}

/// Frame a plaintext R620 GMCAPI request, without a vGPU RPC header.
/// NVIDIA 620.85.02 `gpuSendGmcRpc_KERNEL` passes the GMCAPI header and payload
/// directly to `GspMsgQueueSendCommand` with NVDM type 0x26. The queue counts
/// 4 KiB pages but the plaintext size fields contain the exact byte length.
/// This bounded helper supports a single element (64 KiB); larger messages
/// require a separate continuation implementation. It performs no hardware I/O.
pub fn frame_request(
    out: &mut [u8],
    sequence: u64,
    command: u32,
    max_response_size: u32,
    payload: &[u64],
) -> Result<(usize, u32)> {
    use super::gsp_rpc::{
        mctp_create_nvdm_header, mctp_create_transport_header, MCTP_MAGIC, MSG_ELEM_HDR_620_NO_ENC,
        MSG_ELEM_MAX_BYTES, MSG_PAGE_BYTES, NVDM_TYPE_GMCAPI,
    };
    let transport = MSG_ELEM_HDR_620_NO_ENC;
    let max_payload = MSG_ELEM_MAX_BYTES - transport - HEADER_BYTES;
    if command <= 0xffff
        || command & COMMAND_FLAGS_MASK != 0
        || payload.len() > max_payload / 8
        || max_response_size as usize > max_payload
    {
        return Err(Error::BadLayout);
    }
    let total = transport + HEADER_BYTES + payload.len() * 8;
    if out.len() < total {
        return Err(Error::Truncated);
    }
    let message_len = write_message(
        &mut out[transport..total],
        sequence,
        command,
        max_response_size,
        payload,
    )?;
    let words = [
        MCTP_MAGIC,
        total as u32,
        mctp_create_transport_header(1, 1, 0, 0, 0),
        mctp_create_nvdm_header(NVDM_TYPE_GMCAPI),
        message_len as u32,
        0,
    ];
    for (dst, word) in out[..transport]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(words)
    {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    Ok((total, total.div_ceil(MSG_PAGE_BYTES) as u32))
}

/// Validate one complete plaintext GMCAPI element. The caller may provide page
/// padding after its declared end. Reject contradictory lengths, wrong message
/// types, stale magic and undefined command flags before exposing the payload.
pub fn parse_element(frame: &[u8]) -> Result<Received<'_>> {
    use super::ga10x_gsp::rd32;
    use super::gsp_rpc::{
        mctp_header_version, nvdm_header_type, nvdm_header_vendor_id, MCTP_MAGIC,
        MCTP_MSG_HEADER_TYPE_VENDOR_PCI, MCTP_MSG_HEADER_VENDOR_ID_NV, MSG_ELEM_HDR_620_NO_ENC,
        MSG_ELEM_MAX_BYTES, NVDM_TYPE_GMCAPI,
    };
    let transport = MSG_ELEM_HDR_620_NO_ENC;
    if frame.len() < transport + HEADER_BYTES {
        return Err(Error::Truncated);
    }
    if rd32(frame, 0)? != MCTP_MAGIC {
        return Err(Error::BadMagic);
    }
    let total = rd32(frame, 4)? as usize;
    let mctp = rd32(frame, 8)?;
    let nvdm = rd32(frame, 12)?;
    if mctp_header_version(mctp) != 1
        || mctp & 0xc000_0000 != 0xc000_0000
        || nvdm & 0x7f != MCTP_MSG_HEADER_TYPE_VENDOR_PCI
        || nvdm_header_vendor_id(nvdm) != MCTP_MSG_HEADER_VENDOR_ID_NV as u16
        || nvdm_header_type(nvdm) != NVDM_TYPE_GMCAPI
    {
        return Err(Error::Unsupported);
    }
    if !(transport + HEADER_BYTES..=MSG_ELEM_MAX_BYTES).contains(&total)
        || rd32(frame, 16)? as usize != total - transport
    {
        return Err(Error::BadLayout);
    }
    if total > frame.len() {
        return Err(Error::Truncated);
    }
    let message = &frame[transport..total];
    let received = parse_message(message)?;
    if HEADER_BYTES + received.payload.len() != message.len()
        || command_id(received.command) <= 0xffff
        || received.command & COMMAND_FLAGS_MASK & !COMMAND_FLAG_RESPONSE != 0
        || rd32(frame, 20)? != 0
        || message[20..HEADER_BYTES].iter().any(|&b| b != 0)
    {
        return Err(Error::BadLayout);
    }
    Ok(received)
}

/// Match a reply to its request and output budget. A nonzero firmware status is
/// returned intact in `union_field`; a well-formed error response is not success.
pub fn response_for(
    frame: &[u8],
    command: u32,
    sequence: u64,
    max_response_size: u32,
) -> Result<Received<'_>> {
    let response = parse_element(frame)?;
    if !is_response(response.command)
        || command_id(response.command) != command
        || response.sequence != sequence
        || response.payload.len() > max_response_size as usize
    {
        return Err(Error::BadLayout);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independently encoded with NVIDIA NVKV helpers in tools/gmcapi_boot_fixture.c.
    const NVIDIA_BOOT_STATIC_WORDS: [u64; 29] = [
        0x0000000120001010,
        0x0000000200000000,
        0x0000000220001020,
        0x00000001f0000000,
        0x00000001e0000000,
        0x0000000310000ff0,
        0x0000022200000111,
        0x0000000000000333,
        0x0000000120001001,
        0x0000000000000080,
        0x0000000200000010,
        0x0000000320001011,
        0x0000000000100000,
        0x000000007fffffff,
        0x0000000000001000,
        0x0000000000000012,
        0x0000000320011011,
        0x0000000080000000,
        0x00000001ffffffff,
        0x0000000000000000,
        0x0000000400010012,
        0x0000000450011100,
        0x0000000000000001,
        0x0000000000000404,
        0x0000000000000001,
        0x0000000000000008,
        0x0000001030002002,
        0x0706000403020001,
        0x0f0e0d0c0b0a0908,
    ];

    #[test]
    fn boot_static_info_uses_unprotected_heap_and_public_engine_ids() {
        let info = decode_boot_static_info(&NVIDIA_BOOT_STATIC_WORDS).unwrap();
        assert_eq!(
            (info.fb_length, info.bar1_pde, info.bar2_pde),
            (0x200000000, 0x1f0000000, 0x1e0000000)
        );
        assert_eq!(
            (info.client, info.device, info.subdevice),
            (0x111, 0x222, 0x333)
        );
        assert_eq!((info.heap_base, info.heap_limit), (0x100000, 0x7fffefff));
        assert!(info.split_vas);
        assert_eq!(
            info.uuid,
            Some([1, 0, 2, 3, 4, 0, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15])
        );
        let mut expected = [0u32; 3];
        for id in [1, 11, 52, 19, 63] {
            expected[id / 32] |= 1 << (id % 32);
        }
        assert_eq!(info.engine_caps, expected);
        assert_eq!(gmc_engine_to_nv2080(2, 19), Some(0x3d));
        assert_eq!(gmc_engine_to_nv2080(2, 20), None);
        assert_eq!(gmc_engine_to_nv2080(19, 1), Some(0x3e));
        assert_eq!(gmc_engine_to_nv2080(19, 2), None);
        assert_eq!(gmc_engine_to_nv2080(0, 0), None);
    }

    #[test]
    fn boot_static_info_rejects_incomplete_protected_or_invalid_memory() {
        // Locate exact instructions from the independent fixture, leaving payload words untouched.
        let flags = NVIDIA_BOOT_STATIC_WORDS
            .iter()
            .position(|&w| w == instruction(NVKV_OPCODE_IMM32, sc_key::FB_REGION_FLAGS, 0))
            .unwrap();
        let base = NVIDIA_BOOT_STATIC_WORDS
            .iter()
            .position(|&w| w == instruction(NVKV_OPCODE_SEQ64, sc_key::FB_REGION_BASE, 3))
            .unwrap();
        let mut words = NVIDIA_BOOT_STATIC_WORDS;
        words[flags] = instruction(NVKV_OPCODE_IMM32, 0x0fff, 0); // missing region flags
        assert!(decode_boot_static_info(&words).is_err());
        words = NVIDIA_BOOT_STATIC_WORDS;
        words[flags] |= 4u64 << 32; // both regions protected
        assert!(decode_boot_static_info(&words).is_err());
        words = NVIDIA_BOOT_STATIC_WORDS;
        words[base + 3] = 0x80000000; // reservation exceeds region
        assert!(decode_boot_static_info(&words).is_err());
        words = NVIDIA_BOOT_STATIC_WORDS;
        words[base + 2] = 0x200000000; // inclusive limit outside FB
        assert!(decode_boot_static_info(&words).is_err());
        words = NVIDIA_BOOT_STATIC_WORDS;
        words[flags] |= 16 << 16; // region index beyond storage
        assert!(decode_boot_static_info(&words).is_err());
        assert!(decode_boot_static_info(&[]).is_err());
        for end in 0..NVIDIA_BOOT_STATIC_WORDS.len() - 3 {
            assert!(
                decode_boot_static_info(&NVIDIA_BOOT_STATIC_WORDS[..end]).is_err(),
                "accepted incomplete required fields at {end}"
            );
        }
    }

    #[test]
    fn plaintext_gmcapi_element_matches_nvidia_header_fixture() {
        let mut frame = [0xa5; 80];
        let seq = 0x0102_0304_0506_0708;
        let (len, pages) = frame_request(
            &mut frame,
            seq,
            CMD_GSP_INIT,
            49152,
            &[0x1122_3344_5566_7788],
        )
        .unwrap();
        // Generated independently with NVIDIA 620.85.02 GMCAPI_HEADER and
        // mctpCreateTransportHeader/mctpCreateNvdmHeader; there is no VRPC header.
        let expected: [u8; 72] = [
            0x50, 0x54, 0x43, 0x4d, 0x48, 0, 0, 0, 1, 0, 0, 0xc0, 0x7e, 0xde, 0x10, 0x26, 0x30, 0,
            0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 8, 0, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1, 0, 0xc0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0x44,
            0x33, 0x22, 0x11,
        ];
        assert_eq!((len, pages), (72, 1));
        assert_eq!(&frame[..len], &expected);
        assert_eq!(&frame[len..], &[0xa5; 8]);
        let parsed = parse_element(&frame).unwrap();
        assert_eq!(
            (parsed.command, parsed.sequence, parsed.union_field),
            (CMD_GSP_INIT, seq, 49152)
        );
        assert_eq!(parsed.payload, &expected[64..]);
        for end in 0..len {
            assert!(
                parse_element(&frame[..end]).is_err(),
                "accepted truncation {end}"
            );
        }
    }

    #[test]
    fn gmcapi_reply_matching_preserves_status_and_rejects_mismatch() {
        let mut frame = [0; 72];
        frame_request(&mut frame, 0x100_0000_0001, CMD_GSP_INIT, 48 * 1024, &[7]).unwrap();
        assert!(response_for(&frame, CMD_GSP_INIT, 0x100_0000_0001, 8).is_err());
        frame[24..28].copy_from_slice(&(CMD_GSP_INIT | COMMAND_FLAG_RESPONSE).to_le_bytes());
        frame[40..44].copy_from_slice(&0x40u32.to_le_bytes());
        let reply = response_for(&frame, CMD_GSP_INIT, 0x100_0000_0001, 8).unwrap();
        assert_eq!(reply.union_field, 0x40); // firmware failure must remain visible
        assert!(response_for(&frame, CMD_GSP_INIT, 1, 8).is_err());
        assert!(response_for(&frame, CMD_GSP_SUSPEND, 0x100_0000_0001, 8).is_err());
        assert!(response_for(&frame, CMD_GSP_INIT, 0x100_0000_0001, 7).is_err());
        for (offset, byte) in [
            (0, 0),
            (8, 2),
            (11, 0),
            (12, 0),
            (13, 0),
            (15, 0x25),
            (4, 71),
            (16, 47),
            (20, 1),
            (28, 7),
            (27, 0x81),
            (44, 1),
        ] {
            let mut corrupt = frame;
            corrupt[offset] = byte;
            assert!(
                parse_element(&corrupt).is_err(),
                "accepted corruption at {offset}"
            );
        }
    }

    #[test]
    fn gmcapi_element_page_and_size_boundaries() {
        let mut frame = [0; 65537];
        let payload = [0u64; 8185];
        for (words, bytes, pages) in [
            (0, 64, 1),
            (504, 4096, 1),
            (505, 4104, 2),
            (8184, 65536, 16),
        ] {
            assert_eq!(
                frame_request(&mut frame, 0, CMD_GSP_INIT, 48 * 1024, &payload[..words]),
                Ok((bytes, pages))
            );
            assert_eq!(
                parse_element(&frame[..bytes]).unwrap().payload.len(),
                words * 8
            );
        }
        assert!(frame_request(&mut frame, 0, CMD_GSP_INIT, 0, &payload).is_err());
        assert!(frame_request(&mut frame[..63], 0, CMD_GSP_INIT, 0, &[]).is_err());
        assert!(frame_request(&mut frame, 0, CMD_GSP_INIT, 65473, &[]).is_err());
        assert!(
            frame_request(&mut frame, 0, CMD_GSP_INIT | COMMAND_FLAG_RESPONSE, 0, &[]).is_err()
        );
        assert!(frame_request(&mut frame, 0, 0xffff, 0, &[]).is_err());
        // An oversized declared element must be rejected even if its buffer exists.
        frame_request(&mut frame, 0, CMD_GSP_INIT, 0, &[]).unwrap();
        frame[4..8].copy_from_slice(&65537u32.to_le_bytes());
        frame[16..20].copy_from_slice(&65513u32.to_le_bytes());
        assert!(parse_element(&frame).is_err());
    }

    fn sample_si() -> SystemInfo<'static> {
        SystemInfo {
            pci_device_id: 0x2d83,
            pci_sub_device_id: 0x0000,
            pci_revision_id: 0xa1,
            gpu_phys_addr: 0x7a00_0000,
            gpu_phys_fb_addr: 0x0300_0000_0000,
            gpu_phys_inst_addr: 0x0000_0002_0000,
            gpu_phys_io_addr: 0x0000_0000_1000,
            domain_bus_device_func: 0x0000_7a00,
            host_arch: host_arch::X86_64,
            host_os_type: host_os_type::UNIX,
            pci_config_mirror: None,
            console_mem_size: 0x0010_0000,
            max_user_va: 0x7fff_ffff_f000,
            host_page_size: 4096,
            timeout_us_vgpu: 4_000_000,
            timeout_us_graphics_mode: 32_000_000,
            timeout_us_compute_mode: 32_000_000,
            pcie_flags: pcie_flags::FLR_SUPPORTED,
            platform_flags: platform_flags::IS_PRIMARY,
            feature_flags: 0,
            vf_flags: 0,
            driver_name: b"NVRM",
            driver_version: b"620.85.02",
            driver_changelist: 0,
            ..Default::default()
        }
    }

    // Generated independently using NVIDIA's C NVKV helpers. The corresponding
    // tools/verify_gmcapi_system_info.py recompiles the C source and checks this vector.
    const NVIDIA_SYSTEM_INFO_WORDS: [u64; 105] = [
        0x0000000310000001,
        0x0000000000002d83,
        0x00000000000000a1,
        0x0000000420001010,
        0x000000007a000000,
        0x0000030000000000,
        0x0000000000020000,
        0x0000000000001000,
        0x0000000120001020,
        0x0000000000007a00,
        0x0000000100000070,
        0x0000000100000071,
        0x0000000210000010,
        0x0000000000000000,
        0x0000001100000031,
        0x0000000310000050,
        0x0000001300000012,
        0x0000000000000014,
        0x0000000120001030,
        0x1122334455667788,
        0x0000001500000020,
        0x0000000120001021,
        0x0000000012340000,
        0x0000000120001022,
        0x0000000056780000,
        0x0000000220001031,
        0x0000000000100000,
        0x00007ffffffff000,
        0x0000000120001033,
        0x0000000100000005,
        0x0000000220001090,
        0x123456789abcdef0,
        0xfedcba9876543210,
        0x0000000210000090,
        0x0000000800000007,
        0x0000000900000030,
        0x0000100000000078,
        0x00000003100000a0,
        0x01e84800003d0900,
        0x0000000001e84800,
        0x0000005600000200,
        0x0000000340000210,
        0x0000020000000100,
        0x0000000000000300,
        0x0000000410000220,
        0x0000000200000001,
        0x0000000400000003,
        0x0000000200000230,
        0x0000000310000240,
        0x0000000200000001,
        0x0000000000000003,
        0x0000000310000250,
        0x0000000500000004,
        0x0000000000000006,
        0x0000000310000260,
        0x0000000800000007,
        0x0000000000000009,
        0x0000000310010240,
        0x0000000c0000000b,
        0x000000000000000d,
        0x0000000310010250,
        0x0000000f0000000e,
        0x0000000000000010,
        0x0000000310010260,
        0x0000001200000011,
        0x0000000000000013,
        0x0000000210000270,
        0x0000003100000030,
        0x0000000210000040,
        0x0000000300000002,
        0x0000000210000080,
        0x0000000500000004,
        0x0000000320001050,
        0x0000000100000001,
        0x0000000200000002,
        0x0000000300000003,
        0x0000000120001040,
        0x0000000123456789,
        0x0000000600000060,
        0x0000000420001000,
        0x0000000000000002,
        0x0000000000000004,
        0x0000000000000000,
        0x0000000000000000,
        0x0000000530001100,
        0x000000004d52564e,
        0x0000000a30001101,
        0x302e35382e303236,
        0x0000000000000032,
        0x0000000000001102,
        0x0000000300001110,
        0x0000001330003070,
        0x7261426e79444d52,
        0x62616e4550325031,
        0x000000000000656c,
        0x0000000100003071,
        0x0000000530003070,
        0x0000000074786554,
        0x0000000430003072,
        0x0000000000636261,
        0x0000000530003070,
        0x00000000626f6c42,
        0x0000000930003073,
        0x8877665544330011,
        0x0000000000000099,
    ];

    #[test]
    fn boot_system_info_preserves_explicit_resize_policy() {
        for enabled in [false, true] {
            let options = crate::gpu::ga10x_gsp::BootRegistryOptions {
                enable_resizable_bar: enabled,
                ..Default::default()
            };
            let mut words = [u64::MAX; 256];
            let used = encode_boot_system_info(&sample_si(), &options, &mut words).unwrap();
            let mut selected = false;
            let mut count = 0;
            decode(&words[..used], |key, _, value| {
                if key == si_key::REGKEY_NAME {
                    let mut name = [0u8; 64];
                    let length = value.copy_bytes(&mut name);
                    selected = &name[..length] == b"EnableResizableBar";
                } else if key == si_key::REGKEY_VALUE_U32 && selected {
                    assert_eq!(value.u32_at(0), Some(u32::from(enabled)));
                    count += 1;
                    selected = false;
                }
            })
            .unwrap();
            assert_eq!(count, 1);
            assert!(words[used..].iter().all(|&word| word == u64::MAX));
        }
    }

    #[test]
    fn boot_rom_override_has_one_binary_key_and_preserves_existing_words() {
        use crate::gpu::bar_script_override::{self as profile, Plan};
        let (before, rom) = profile::tests::fixture();
        let plan = profile::prepare(&before, &rom, &profile::ROM_SHA256).unwrap();
        let si = sample_si();
        let options = crate::gpu::ga10x_gsp::BootRegistryOptions::default();
        let mut plain = [u64::MAX; 512];
        let used = encode_boot_system_info(&si, &options, &mut plain).unwrap();
        let mut patched = [u64::MAX; 512];
        let n = encode_boot_system_info_with_bar_script(&si, &options, Some(&plan), &mut patched)
            .unwrap();
        assert_eq!(&patched[..used], &plain[..used]);
        assert!(patched[n..].iter().all(|&v| v == u64::MAX));
        // Independent literal NVKV array8 headers, NUL-terminated key and
        // exact fourteen payload bytes. Padding must remain zero.
        assert_eq!(
            &patched[used..n],
            &[
                0x0000000e30003070,
                0x727265764f6d6f72,
                0x0000003030656469,
                0x0000000e30003073,
                0x00d8487900430690,
                0x000000001b810400,
            ]
        );
        let mut untouched = [0xabab; 512];
        assert_eq!(
            encode_boot_system_info_with_bar_script(
                &si,
                &options,
                Some(&Plan::default()),
                &mut untouched
            ),
            Err(Error::BadLayout)
        );
        assert_eq!(untouched, [0xabab; 512]);
        for cap in used..n {
            assert_eq!(
                encode_boot_system_info_with_bar_script(
                    &si,
                    &options,
                    Some(&plan),
                    &mut patched[..cap]
                ),
                Err(Error::Truncated)
            );
        }
        let entries = [RegistryEntry {
            name: b"romOverride00",
            value: RegistryValue::Binary(plan.payload().unwrap()),
        }];
        let mut duplicate = si;
        duplicate.registry = &entries;
        assert_eq!(
            encode_boot_system_info_with_bar_script(
                &duplicate,
                &options,
                Some(&plan),
                &mut patched
            ),
            Err(Error::BadLayout)
        );
    }

    #[test]
    fn complete_system_info_matches_nvidia_c_fixture() {
        let mux = [
            AcpiMuxEntry {
                mode: [1, 2, 3],
                part: [4, 5, 6],
                state: [7, 8, 9],
            },
            AcpiMuxEntry {
                mode: [11, 12, 13],
                part: [14, 15, 16],
                state: [17, 18, 19],
            },
        ];
        let registry = [
            RegistryEntry {
                name: b"RMDynBar1P2PEnable",
                value: RegistryValue::Dword(1),
            },
            RegistryEntry {
                name: b"Text",
                value: RegistryValue::String(b"abc\0ignored"),
            },
            RegistryEntry {
                name: b"Blob",
                value: RegistryValue::Binary(&[0x11, 0, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99]),
            },
        ];
        let si = SystemInfo {
            chipset_l1ss_enable: 0x11,
            pcie_power_control_value: 0x12,
            pf0_device_control2_reg: 0x13,
            pcie_link_cap: 0x14,
            pcie_atomics_op_mask: 0x1122_3344_5566_7788,
            pcie_atomics_cpl_dev_cap_mask: 0x15,
            sim_access_buf_phys_addr: Some(0x1234_0000),
            notify_op_shared_surf_phys_addr: Some(0x5678_0000),
            chipset: Some(ChipsetInfo {
                flags: 0x1_0000_0005,
                fhb_businfo: 0x1234_5678_9abc_def0,
                chipset_businfo: 0xfedc_ba98_7654_3210,
                fhb_revision: 7,
                chipset_revision: 8,
                chipset: 9,
            }),
            acpi: Some(AcpiInfo {
                dod_status: 0x56,
                dod_ids: &[0x100, 0x200, 0x300],
                jt: [1, 2, 3, 4],
                mux: &mux,
                caps: [0x30, 0x31],
            }),
            hypervisor_type: 2,
            virtual_config_bits: 3,
            vf_total_vfs: 4,
            vf_first_vf_offset: 5,
            vf_first_bar_addresses: [0x1_0000_0001, 0x2_0000_0002, 0x3_0000_0003],
            sys_timer_offset_ns: 0x1_2345_6789,
            grid_build_csp: 6,
            registry: &registry,
            ..sample_si()
        };
        let mut words = [u64::MAX; 256];
        let n = encode_system_info(&si, &mut words).unwrap();
        assert_eq!(&words[..n], &NVIDIA_SYSTEM_INFO_WORDS);
        // A short request must fail, even when only the last registry byte is missing.
        for limit in 0..n {
            assert_eq!(
                encode_system_info(&si, &mut words[..limit]),
                Err(Error::Truncated)
            );
        }
        assert_eq!(encode_system_info(&si, &mut words[..n]), Ok(n));
        assert_eq!(&words[..n], &NVIDIA_SYSTEM_INFO_WORDS);
    }

    #[test]
    fn system_info_omits_invalid_acpi_and_rejects_unrepresentable_inputs() {
        let mut words = [0u64; 1024];
        let mut si = sample_si();
        let baseline = encode_system_info(&si, &mut words).unwrap();
        decode(&words[..baseline], |key, _, _| {
            assert!(!(0x0200..=0x0271).contains(&key));
            assert_ne!(key, si_key::CL_FLAGS);
        })
        .unwrap();
        let too_many_mux_entries = [AcpiMuxEntry::default(); 4097];
        si.acpi = Some(AcpiInfo {
            mux: &too_many_mux_entries,
            ..Default::default()
        });
        assert_eq!(encode_system_info(&si, &mut words), Err(Error::BadLayout));
        let oversized_binary = [0u8; 4097];
        let cases = [
            (
                b"empty".as_slice(),
                RegistryValue::Binary(&[]),
                Ok(baseline),
            ),
            (b"empty", RegistryValue::String(&[]), Ok(baseline)),
            (b"", RegistryValue::Dword(0), Err(Error::BadLayout)),
            (&[b'x'; 256], RegistryValue::Dword(0), Err(Error::BadLayout)),
            (
                b"Blob",
                RegistryValue::Binary(&oversized_binary),
                Err(Error::BadLayout),
            ),
        ];
        for (name, value, expected) in cases {
            let entries = [RegistryEntry { name, value }];
            let request = SystemInfo {
                registry: &entries,
                ..sample_si()
            };
            assert_eq!(encode_system_info(&request, &mut words), expected);
        }
        // Names include a required terminator in the 256-byte wire limit.
        let entries = [RegistryEntry {
            name: &[b'x'; 255],
            value: RegistryValue::Binary(&oversized_binary[..4096]),
        }];
        let request = SystemInfo {
            registry: &entries,
            ..sample_si()
        };
        assert!(encode_system_info(&request, &mut words).is_ok());
    }

    #[test]
    fn instruction_words_match_the_nvkv_layout() {
        // opcode[31:28] index[27:16] key[15:0], count/immediate in [63:32].
        assert_eq!(
            instruction(NVKV_OPCODE_IMM32, 0x0071, 1),
            0x0000_0001_0000_0071
        );
        assert_eq!(
            instruction(NVKV_OPCODE_SEQ32, 0x0001, 3),
            0x0000_0003_1000_0001
        );
        assert_eq!(
            instruction(NVKV_OPCODE_SEQ64, 0x1010, 4),
            0x0000_0004_2000_1010
        );
        assert_eq!(
            instruction(NVKV_OPCODE_ARRAY8, 0x1100, 5),
            0x0000_0005_3000_1100
        );
    }

    #[test]
    fn imm32_and_seq32_pack_like_nvkv() {
        let mut words = [0u64; 4];
        let mut kv = Nvkv::new(&mut words);
        kv.imm32(si_key::HOST_OS_TYPE, 1);
        kv.seq32(si_key::PCI_DEVICE_ID, &[0x2d83, 0, 0xa1]);
        assert_eq!(kv.len(), 4);
        assert_eq!(words[0], 0x0000_0001_0000_0071);
        assert_eq!(words[1], 0x0000_0003_1000_0001);
        assert_eq!(words[2], 0x0000_0000_0000_2d83); // 0x2d83 | 0 << 32
        assert_eq!(words[3], 0xa1); // odd count: the last value is the low half, pad is zero
    }

    #[test]
    fn seq64_and_string8_pack_like_nvkv() {
        let mut words = [0u64; 6];
        let mut kv = Nvkv::new(&mut words);
        kv.seq64(si_key::CONSOLE_MEM_SIZE, &[0x10, 0x20]);
        kv.string8(si_key::KERNEL_DRIVER_NAME, b"NVRM");
        assert_eq!(kv.len(), 5);
        assert_eq!(words[0], 0x0000_0002_2000_1031);
        assert_eq!((words[1], words[2]), (0x10, 0x20));
        // count includes the NUL terminator: "NVRM\0" is 5 bytes in one padded word.
        assert_eq!(words[3], 0x0000_0005_3000_1100);
        assert_eq!(words[4], u64::from_le_bytes(*b"NVRM\0\0\0\0"));
    }

    #[test]
    fn a_full_request_is_header_plus_payload() {
        let mut words = [0u64; SYSTEM_INFO_MAX_WORDS];
        let n = encode_system_info(&sample_si(), &mut words).unwrap();
        assert!(n < SYSTEM_INFO_MAX_WORDS);
        let mut msg = [0u8; 1024];
        let len = write_message(
            &mut msg,
            7,
            CMD_GSP_INIT,
            STATIC_INFO_MAX_BYTES,
            &words[..n],
        )
        .expect("fits");
        assert_eq!(len, HEADER_BYTES + n * 8);
        assert_eq!(&msg[0..4], &CMD_GSP_INIT.to_le_bytes());
        assert_eq!(
            u32::from_le_bytes([msg[4], msg[5], msg[6], msg[7]]) as usize,
            n * 8
        );
        assert_eq!(u64::from_le_bytes(msg[8..16].try_into().unwrap()), 7);
        assert_eq!(
            u32::from_le_bytes([msg[16], msg[17], msg[18], msg[19]]),
            STATIC_INFO_MAX_BYTES
        );
        // reserved[5] must be zero.
        assert!(msg[20..HEADER_BYTES].iter().all(|b| *b == 0));
        // first key group: PCI device/sub/revision
        assert_eq!(
            &msg[HEADER_BYTES..HEADER_BYTES + 8],
            &words[0].to_le_bytes()
        );
        assert_eq!(words[0], 0x0000_0003_1000_0001);
    }

    #[test]
    fn system_info_keys_follow_the_closed_driver_order() {
        let mut words = [0u64; SYSTEM_INFO_MAX_WORDS];
        let n = encode_system_info(&sample_si(), &mut words).unwrap();
        assert_eq!(n, 51);
        // PCI ids, then the four GPU physical addresses, then the domain/bus/device/function.
        assert_eq!(
            words[0],
            instruction(NVKV_OPCODE_SEQ32, si_key::PCI_DEVICE_ID, 3)
        );
        assert_eq!(
            words[3],
            instruction(NVKV_OPCODE_SEQ64, si_key::GPU_PHYS_ADDR, 4)
        );
        assert_eq!(
            words[8],
            instruction(NVKV_OPCODE_SEQ64, si_key::NV_DOMAIN_BUS_DEVICE_FUNC, 1)
        );
        // host arch, host os, then the (absent) PCI config mirror, still emitted as zeros.
        assert_eq!(words[10], 0x0000_0001_0000_0070);
        assert_eq!(words[12], 0x0000_0002_1000_0010);
        // ... and the last word is the unstable-interface mask with both bits set.
        assert_eq!(
            words[n - 1],
            instruction(NVKV_OPCODE_IMM32, si_key::UNSTABLE_INTERFACE_SUPPORT, 3)
        );
    }

    #[test]
    fn decode_walks_every_opcode_we_encode() {
        let mut words = [0u64; 16];
        let mut kv = Nvkv::new(&mut words);
        kv.imm32(si_key::HOST_OS_TYPE, 1);
        kv.seq32(si_key::PCI_DEVICE_ID, &[7, 8, 9]);
        kv.seq64(si_key::CONSOLE_MEM_SIZE, &[0xaa, 0xbb]);
        kv.string8(si_key::KERNEL_DRIVER_NAME, b"NVRM");
        let n = kv.len();

        let mut keys = [0u16; 8];
        let mut found = 0usize;
        let consumed = decode(&words[..n], |key, index, value| {
            if let Some(slot) = keys.get_mut(found) {
                *slot = key;
            }
            found += 1;
            assert_eq!(index, 0);
            match key {
                si_key::HOST_OS_TYPE => assert_eq!(value.u32_at(0), Some(1)),
                si_key::PCI_DEVICE_ID => {
                    assert_eq!((value.u32_at(0), value.u32_at(2)), (Some(7), Some(9)));
                    assert_eq!(value.u32_at(3), None);
                }
                si_key::CONSOLE_MEM_SIZE => {
                    assert_eq!((value.u64_at(0), value.u64_at(1)), (Some(0xaa), Some(0xbb)));
                }
                si_key::KERNEL_DRIVER_NAME => {
                    let mut buf = [0u8; 8];
                    assert_eq!(value.copy_bytes(&mut buf), 4);
                    assert_eq!(&buf[..4], b"NVRM");
                }
                _ => panic!("unexpected key {key:#06x}"),
            }
        })
        .unwrap();
        assert_eq!(consumed, n);
        assert_eq!(found, 4);
        assert_eq!(keys[..4], [0x0071, 0x0001, 0x1031, 0x1100]);
    }

    #[test]
    fn a_static_info_reply_decodes_what_the_boot_needs() {
        let mut words = [0u64; 64];
        let mut kv = Nvkv::new(&mut words);
        kv.seq64(sc_key::FB_LENGTH, &[0x4000_0000]);
        kv.seq64(sc_key::WPR_LAYOUT_NON_WPR_HEAP_OFFSET, &[0x1234]);
        kv.seq64(sc_key::WPR_LAYOUT_FRTS_OFFSET, &[0x5678]);
        kv.seq64(sc_key::BAR1_PDE_BASE, &[0x9abc]);
        kv.imm32(sc_key::VBIOS_REVISION, 0xa1);
        kv.imm32(sc_key::INTERNAL_CLIENT_HANDLE, 0x8f00_0001);
        kv.string8(sc_key::GPU_NAME_STRING, b"NVIDIA GeForce RTX 5050");
        kv.imm32(0x7777, 5); // a key this driver does not consume is skipped
        let n = kv.len();

        let mut name = [0u8; 64];
        let info = decode_static_info(&words[..n], &mut name).unwrap();
        assert_eq!(info.fb_length, 0x4000_0000);
        assert_eq!(info.wpr_non_wpr_heap_offset, 0x1234);
        assert_eq!(info.wpr_frts_offset, 0x5678);
        assert_eq!(info.bar1_pde_base, 0x9abc);
        assert_eq!(info.vbios_revision, 0xa1);
        assert_eq!(info.internal_client, 0x8f00_0001);
        assert_eq!(&name[..info.gpu_name_len], b"NVIDIA GeForce RTX 5050");
        assert_eq!(info.entries, 8);
    }

    #[test]
    fn sequential_keys_fill_the_fields_that_follow_the_first_key() {
        let mut words = [0u64; 32];
        let mut kv = Nvkv::new(&mut words);
        // One instruction at the client handle covers all three handles (0xff0..0xff2).
        kv.seq32(sc_key::INTERNAL_CLIENT_HANDLE, &[0x1, 0x2, 0x3]);
        // One at the BAR1 PDE base covers BAR1 and BAR2 (0x1020, 0x1021).
        kv.seq64(sc_key::BAR1_PDE_BASE, &[0x1111, 0x2222]);
        let n = kv.len();
        let mut name = [0u8; 8];
        let info = decode_static_info(&words[..n], &mut name).unwrap();
        assert_eq!(
            (
                info.internal_client,
                info.internal_device,
                info.internal_subdevice
            ),
            (0x1, 0x2, 0x3)
        );
        assert_eq!((info.bar1_pde_base, info.bar2_pde_base), (0x1111, 0x2222));
    }

    #[test]
    fn scalar_static_info_keys_reject_indexes_and_wrong_shapes() {
        let mut name = [0u8; 8];

        // A nonzero instance index on a scalar key (FB_LENGTH at index 1).
        let mut words = [0u64; 2];
        words[0] = instruction(NVKV_OPCODE_SEQ64, sc_key::FB_LENGTH, 1) | (1 << 16);
        words[1] = 0x4000_0000;
        assert_eq!(
            decode_static_info(&words[..2], &mut name),
            Err(Error::BadLayout)
        );

        // A 32-bit immediate where the 64-bit sequence belongs.
        let mut words = [0u64; 1];
        words[0] = instruction(NVKV_OPCODE_IMM32, sc_key::FB_LENGTH, 1);
        assert_eq!(
            decode_static_info(&words[..1], &mut name),
            Err(Error::BadLayout)
        );

        // A 32-bit value where a 64-bit key belongs.
        let mut words = [0u64; 4];
        let mut kv = Nvkv::new(&mut words);
        kv.seq32(sc_key::FB_LENGTH, &[1]);
        let n = kv.len();
        assert_eq!(
            decode_static_info(&words[..n], &mut name),
            Err(Error::BadLayout)
        );

        // The 32-bit keys are just as strict: an index of 1 is refused.
        let mut words = [0u64; 1];
        words[0] = instruction(NVKV_OPCODE_IMM32, sc_key::VBIOS_REVISION, 0xa1) | (1 << 16);
        assert_eq!(
            decode_static_info(&words[..1], &mut name),
            Err(Error::BadLayout)
        );
    }

    #[test]
    fn string_encoding_stops_at_an_embedded_nul() {
        let mut words = [0u64; 4];
        let mut kv = Nvkv::new(&mut words);
        kv.string8(si_key::KERNEL_DRIVER_NAME, b"A\0B");
        assert_eq!(kv.len(), 2);
        assert_eq!(words[0] >> 32, 2); // "A" plus the terminator
        assert_eq!(words[1] & 0xff, u64::from(b'A'));
        assert_eq!(words[1] >> 8, 0);
    }

    #[test]
    fn copy_bytes_stops_when_the_backing_words_end() {
        let value = NvkvValue::Array8 {
            words: &[],
            count: 1,
        };
        let mut out = [0u8; 4];
        assert_eq!(value.copy_bytes(&mut out), 0);
    }

    #[test]
    fn an_invalid_gpu_name_does_not_replace_a_decoded_one() {
        let mut words = [0u64; 8];
        let mut kv = Nvkv::new(&mut words);
        kv.string8(sc_key::GPU_NAME_STRING, b"RTX 5050");
        kv.imm32(sc_key::GPU_NAME_STRING, 1); // same key, wrong shape: skipped like NVKV_CASE_STRING8
        let n = kv.len();
        let mut name = [0u8; 32];
        let info = decode_static_info(&words[..n], &mut name).unwrap();
        assert_eq!(&name[..info.gpu_name_len], b"RTX 5050");
    }

    #[test]
    fn malformed_replies_are_refused() {
        // Unknown opcode: opcode nibble 0xF in bits [31:28] (`0xF << 28`).
        assert!(decode(&[0x0000_0000_f000_0001], |_, _, _| {}).is_err());
        // A count that runs past the buffer.
        let instr = instruction(NVKV_OPCODE_SEQ64, sc_key::FB_LENGTH, 4);
        assert!(decode(&[instr, 1], |_, _, _| {}).is_err());
    }

    #[test]
    fn zero_count_sequences_are_reported_not_skipped() {
        let words = [
            instruction(NVKV_OPCODE_SEQ32, sc_key::INTERNAL_CLIENT_HANDLE, 0),
            instruction(NVKV_OPCODE_ARRAY8, sc_key::GPU_NAME_STRING, 0),
        ];
        let mut seen = [(0u16, 0usize); 2];
        let mut n = 0usize;
        let consumed = decode(&words, |key, _index, value| {
            seen[n] = (
                key,
                match value {
                    NvkvValue::Seq32 { count, .. } | NvkvValue::Array8 { count, .. } => count,
                    _ => panic!("zero-count entry decoded as the wrong kind"),
                },
            );
            n += 1;
        })
        .unwrap();
        assert_eq!(consumed, 2);
        assert_eq!(n, 2);
        assert_eq!(seen[0], (sc_key::INTERNAL_CLIENT_HANDLE, 0));
        assert_eq!(seen[1], (sc_key::GPU_NAME_STRING, 0));
    }

    #[test]
    fn overflow_is_reported_not_hidden() {
        let mut words = [0u64; 2];
        assert_eq!(
            encode_system_info(&sample_si(), &mut words),
            Err(Error::Truncated)
        );
    }

    #[test]
    fn a_short_buffer_is_refused_and_a_response_parses() {
        let mut out = [0u8; 8];
        assert!(write_message(&mut out, 0, CMD_GSP_INIT, 0, &[1]).is_err());
        let mut msg = [0u8; 64];
        let len = write_message(&mut msg, 0x1234, CMD_GSP_SUSPEND, 0, &[0xdead]).unwrap();
        let r = parse_message(&msg[..len]).unwrap();
        assert_eq!(
            (r.command, r.sequence, r.union_field),
            (CMD_GSP_SUSPEND, 0x1234, 0)
        );
        assert_eq!(r.payload.len(), 8);
        assert!(parse_message(&msg[..len - 1]).is_err());
        assert!(!is_response(CMD_GSP_INIT));
        assert!(is_response(CMD_GSP_INIT | COMMAND_FLAG_RESPONSE));
        assert_eq!(command_id(0x0100_0001), 0x0001);
    }
}
