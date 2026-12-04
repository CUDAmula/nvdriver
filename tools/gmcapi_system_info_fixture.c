/* Offline oracle: encode representative system info using NVIDIA's actual NVKV
 * helpers and key definitions. Order follows _kgspEncodeSystemInfo, 620.85.02.
 * This program accesses no GPU. verify_gmcapi_system_info.py provides only the
 * portable memory/string/assert implementations required by the vendor header.
 */
#include <stdio.h>
#include "nvtypes.h"
#include "nvkv/nvkv.h"
#include "gmcapi/gmcapi_system_info.h"
#include "gmcapi/gmcapi_system_info_unstable.h"

#define NVKV_PREFIX NVGMC_SI
int main(void)
{
    NvU64 words[256] = {0};
    NVKVContext ctx = NVKV_BEGIN(words, 0, 256);
    NVKV_SET_SEQ32_3U(&ctx, 0, PCI_DEVICE_ID, 0x2d83, PCI_SUB_DEVICE_ID, 0,
                     PCI_REVISION_ID, 0xa1);
    NVKV_SET_SEQ64_4U(&ctx, 0, GPU_PHYS_ADDR, 0x7a000000,
                     GPU_PHYS_FB_ADDR, 0x030000000000ULL,
                     GPU_PHYS_INST_ADDR, 0x20000, GPU_PHYS_IO_ADDR, 0x1000);
    NVKV_SET_SEQ64_1U(&ctx, 0, NV_DOMAIN_BUS_DEVICE_FUNC, 0x7a00);
    NVKV_SET_SEQ32_1U(&ctx, 0, HOST_ARCH, NVGMC_SI_HOST_ARCH_X86_64);
    NVKV_SET_SEQ32_1U(&ctx, 0, HOST_OS_TYPE, NVGMC_SI_HOST_OS_TYPE_UNIX);
    NVKV_SET_SEQ32_2U(&ctx, 0, PCI_CONFIG_MIRROR_BASE, 0, PCI_CONFIG_MIRROR_SIZE, 0);
    NVKV_SET_SEQ32_1U(&ctx, 0, CHIPSET_L1SS_ENABLE, 0x11);
    NVKV_SET_SEQ32_3U(&ctx, 0, PCIE_POWER_CONTROL_VALUE, 0x12,
                     PF0_DEVICE_CONTROL2_REG, 0x13, PCIE_LINK_CAP, 0x14);
    NVKV_SET_SEQ64_1U(&ctx, 0, PCIE_ATOMICS_OP_MASK, 0x1122334455667788ULL);
    NVKV_SET_SEQ32_1U(&ctx, 0, PCIE_ATOMICS_CPL_DEV_CAP_MASK, 0x15);
    NVKV_SET_SEQ64_1U(&ctx, 0, SIM_ACCESS_BUF_PHYS_ADDR, 0x12340000);
    NVKV_SET_SEQ64_1U(&ctx, 0, NOTIFY_OP_SHARED_SURF_PHYS_ADDR, 0x56780000);
    NVKV_SET_SEQ64_2U(&ctx, 0, CONSOLE_MEM_SIZE, 0x100000, MAX_USER_VA, 0x7ffffffff000ULL);
    NVKV_SET_SEQ64_1U(&ctx, 0, CL_FLAGS, 0x100000005ULL);
    NVKV_SET_SEQ64_2U(&ctx, 0, FHB_BUSINFO, 0x123456789abcdef0ULL,
                     CHIPSET_BUSINFO, 0xfedcba9876543210ULL);
    NVKV_SET_SEQ32_2U(&ctx, 0, FHB_BUSINFO_REVISION_ID, 7, CHIPSET_BUSINFO_REVISION_ID, 8);
    NVKV_SET_SEQ32_1U(&ctx, 0, CHIPSET, 9);
    NVKV_SET_SEQ32_1U(&ctx, 0, HOST_PAGE_SIZE, 4096);
    NVKV_SET_SEQ32_3U(&ctx, 0, DEFAULT_TIMEOUT_US_VGPU, 4000000,
                     DEFAULT_TIMEOUT_US_GRAPHICS_MODE, 32000000,
                     DEFAULT_TIMEOUT_US_COMPUTE_MODE, 32000000);
    const NvU32 dod[] = {0x100, 0x200, 0x300};
    NVKV_SET_SEQ32_1U(&ctx, 0, ACPI_DOD_STATUS, 0x56);
    NVKV_SET_ARRAY32(&ctx, 0, ACPI_DOD_ACPI_IDS, dod, 3);
    NVKV_SET_SEQ32_4U(&ctx, 0, ACPI_JT_STATUS, 1, ACPI_JT_CAPS, 2,
                     ACPI_JT_REV_ID, 3, ACPI_JT_B_SBIOS_CAPS, 4);
    NVKV_SET_SEQ32_1U(&ctx, 0, ACPI_MUX_TABLE_LEN, 2);
    for (NvU32 i = 0; i < 2; i++) {
        NvU32 n = i * 10;
        NVKV_SET_SEQ32_3U(&ctx, i, ACPI_MUX_MODE_ACPI_ID, n+1, ACPI_MUX_MODE_MODE, n+2, ACPI_MUX_MODE_STATUS, n+3);
        NVKV_SET_SEQ32_3U(&ctx, i, ACPI_MUX_PART_ACPI_ID, n+4, ACPI_MUX_PART_MODE, n+5, ACPI_MUX_PART_STATUS, n+6);
        NVKV_SET_SEQ32_3U(&ctx, i, ACPI_MUX_STATE_ACPI_ID, n+7, ACPI_MUX_STATE_MODE, n+8, ACPI_MUX_STATE_STATUS, n+9);
    }
    NVKV_SET_SEQ32_2U(&ctx, 0, ACPI_CAPS_STATUS, 0x30, ACPI_CAPS_OPTIMUS_CAPS, 0x31);
    NVKV_SET_SEQ32_2U(&ctx, 0, HYPERVISOR_TYPE, 2, VIRTUAL_CONFIG_BITS, 3);
    NVKV_SET_SEQ32_2U(&ctx, 0, VF_TOTAL_VFS, 4, VF_FIRST_VF_OFFSET, 5);
    NVKV_SET_SEQ64_3U(&ctx, 0, VF_FIRST_BAR0_ADDRESS, 0x100000001ULL,
                     VF_FIRST_BAR1_ADDRESS, 0x200000002ULL, VF_FIRST_BAR2_ADDRESS, 0x300000003ULL);
    NVKV_SET_SEQ64_1U(&ctx, 0, SYS_TIMER_OFFSET_NS, 0x123456789ULL);
    NVKV_SET_SEQ32_1U(&ctx, 0, GRID_BUILD_CSP, 6);
    NVKV_SET_SEQ64_4U(&ctx, 0, PCIE_FLAGS, 2, PLATFORM_FLAGS, 4, FEATURE_FLAGS, 0, VF_FLAGS, 0);
    NVKV_SET_STRING8(&ctx, 0, KERNEL_DRIVER_NAME, "NVRM");
    NVKV_SET_STRING8(&ctx, 0, KERNEL_DRIVER_VERSION_STRING, "620.85.02");
    NVKV_SET_SEQ32_1U(&ctx, 0, KERNEL_DRIVER_CHANGELIST, 0);
    NVKV_SET_SEQ32_1U(&ctx, 0, UNSTABLE_INTERFACE_SUPPORT, 3);
    NVKV_SET_STRING8(&ctx, 0, REGKEY_NAME, "RMDynBar1P2PEnable");
    NVKV_SET_SEQ32_1U(&ctx, 0, REGKEY_VALUE_U32, 1);
    NVKV_SET_STRING8(&ctx, 0, REGKEY_NAME, "Text");
    NVKV_SET_STRING8(&ctx, 0, REGKEY_VALUE_STRING, "abc\0ignored");
    const NvU8 binary[] = {0x11, 0, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99};
    NVKV_SET_STRING8(&ctx, 0, REGKEY_NAME, "Blob");
    NVKV_SET_ARRAY8(&ctx, 0, REGKEY_VALUE_BINARY, binary, sizeof(binary));
    NvU64 count = NVKV_END(&ctx);
    if (count > 256) return 1;
    for (NvU64 i = 0; i < count; i++) printf("%016llx\n", (unsigned long long)words[i]);
    return 0;
}
