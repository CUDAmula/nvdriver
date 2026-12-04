/* Offline oracle using NVIDIA 620.85.02 structure/key definitions and NVKV
 * helpers. No driver, GPU, or firmware execution. */
#include <stdio.h>
#include <stddef.h>
#include "nvtypes.h"
#include "gpu/gsp/gsp_init_args.h"
#include "nvkv/nvkv.h"
#include "gmcapi/gmcapi_gsp_config.h"
#include "class/cl2080_notification.h"
#include "gpu/gsp/gsp_fw_heap.h"
#include "gsp/gsp_fw_wpr_meta_v1.h"
#include "libos_init_args.h"
#include "diagnostics/gsp_oom_report.h"

_Static_assert(sizeof(GspFwWprMetaV1) == 256, "WPR V1 size changed");
_Static_assert(offsetof(GspFwWprMetaV1, sysmemAddrOfRadix3Elf) == 0x10, "WPR image");
_Static_assert(offsetof(GspFwWprMetaV1, nonWprHeapOffset) == 0x60, "WPR nonprotected heap");
_Static_assert(offsetof(GspFwWprMetaV1, gspFwHeapSize) == 0x80, "WPR heap size");
_Static_assert(offsetof(GspFwWprMetaV1, frtsOffset) == 0x98, "WPR FRTS");
_Static_assert(offsetof(GspFwWprMetaV1, reserved1) == 0xd0, "WPR padding");
_Static_assert(offsetof(GspFwWprMetaV1, sysmemAddrOfCrashReportQueue) == 0xe0, "WPR crash queue");
_Static_assert(offsetof(GspFwWprMetaV1, reserved2) == 0xec, "WPR padding 2");
_Static_assert(offsetof(GspFwWprMetaV1, gspFwHeapVfPartitionCount) == 0xf0, "WPR VFs");
_Static_assert(offsetof(GspFwWprMetaV1, flags) == 0xf1, "WPR flags");
_Static_assert(offsetof(GspFwWprMetaV1, pagingConfig) == 0xf2, "WPR paging");
_Static_assert(offsetof(GspFwWprMetaV1, reserved3) == 0xf4, "WPR padding 3");
_Static_assert(offsetof(GspFwWprMetaV1, verified) == 0xf8, "WPR verification");
_Static_assert(sizeof(LibosMemoryRegionInitArgument) == 32, "LibOS size");
_Static_assert(offsetof(LibosMemoryRegionInitArgument, pa) == 8, "LibOS address");
_Static_assert(offsetof(LibosMemoryRegionInitArgument, size) == 16, "LibOS bytes");
_Static_assert(offsetof(LibosMemoryRegionInitArgument, kind) == 24, "LibOS kind");
_Static_assert(offsetof(LibosMemoryRegionInitArgument, loc) == 25, "LibOS location");
_Static_assert(offsetof(GSP_ARGUMENTS_CACHED, rmStateMonitorBufferArgs.pa) == 0x88, "RM monitor address");
_Static_assert(offsetof(GSP_ARGUMENTS_CACHED, rmStateMonitorBufferArgs.size) == 0x90, "RM monitor size");

#define NVKV_PREFIX NVGMC_SC
int main(void)
{
    GSP_ARGUMENTS_CACHED a = {0};
    a.magic = GSP_ARGUMENTS_MAGIC_VALUE;
    a.size = sizeof(a);
    a.flags = GSP_ARGUMENTS_FLAG_STACK_IN_DMEM;
    a.messageQueueInitArguments.sharedMemPhysAddr = 0x1122334455667000ULL;
    a.messageQueueInitArguments.cmdQueueOffset = 0x1000;
    a.messageQueueInitArguments.statQueueOffset = 0x41000;
    a.messageQueueInitArguments.queueElementHdrSize = 24;
    a.messageQueueInitArguments.queueElementSizeMin = 4096;
    a.messageQueueInitArguments.queueElementSizeMax = 65536;
    a.messageQueueInitArguments.queueHeaderAlign = 4;
    a.messageQueueInitArguments.queueElementAlign = 12;
    a.messageQueueInitArguments.pageTableEntryCount = 129;
    a.gpuInstance = 7;
    a.rmStateMonitorBufferArgs.pa = 0x12345000ULL;
    a.rmStateMonitorBufferArgs.size = 4096;
    a.bindataArgs.radix3 = 0x123456780000ULL;
    a.bindataArgs.size = 0x3000000;
    printf("{\"rmargs_size\":%zu,\"bindata_offset\":%zu,\"rmargs_hex\":\"",
           sizeof(a), offsetof(GSP_ARGUMENTS_CACHED, bindataArgs));
    for (size_t i = 0; i < sizeof(a); i++) printf("%02x", ((unsigned char *)&a)[i]);
    printf("\",\"static_words_hex\":[");
    NvU64 words[128] = {0};
    NVKVContext ctx = NVKV_BEGIN(words, 0, 128);
    NVKV_SET_SEQ64_1U(&ctx, 0, FB_LENGTH, 0x200000000ULL);
    NVKV_SET_SEQ64_2U(&ctx, 0, BAR1_PDE_BASE, 0x1f0000000ULL,
                     BAR2_PDE_BASE, 0x1e0000000ULL);
    NVKV_SET_SEQ32_3U(&ctx, 0, INTERNAL_CLIENT_HANDLE, 0x111,
                     INTERNAL_DEVICE_HANDLE, 0x222, INTERNAL_SUBDEVICE_HANDLE, 0x333);
    NVKV_SET_SEQ64_1U(&ctx, 0, MISC_FEATURES, 1ULL << 7);
    NVKV_SET_SEQ32_1U(&ctx, 0, FB_REGION_COUNT, 2);
    NVKV_SET_SEQ64_3U(&ctx, 0, FB_REGION_BASE, 0x100000,
                     FB_REGION_LIMIT, 0x7fffffff, FB_REGION_RESERVED, 0x1000);
    NVKV_SET_SEQ32_1U(&ctx, 0, FB_REGION_FLAGS, 0);
    NVKV_SET_SEQ64_3U(&ctx, 1, FB_REGION_BASE, 0x80000000,
                     FB_REGION_LIMIT, 0x1ffffffffULL, FB_REGION_RESERVED, 0);
    NVKV_SET_SEQ32_1U(&ctx, 1, FB_REGION_FLAGS, 4);
    /* Nonzero start index: GR0, COPY2 and COPY10, NVDEC0, NVENC3. */
    const NvU64 engines[] = {1, (1ULL << 2) | (1ULL << 10), 1, 1ULL << 3};
    NVKV_SET_ARRAY64(&ctx, 1, ENGINE_MASK, engines, 4);
    const NvU8 gid[16] = {1, 0, 2, 3, 4, 0, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15};
    NVKV_SET_ARRAY8(&ctx, 0, GPU_GID_SHA1, gid, 16);
    NvU64 n = NVKV_END(&ctx);
    if (n > 128) return 1;
    for (NvU64 i = 0; i < n; i++) printf("%s\"%016llx\"", i ? "," : "", (unsigned long long)words[i]);
    printf("],\"engines\":[%u,%u,%u,%u,%u]",
           NV2080_ENGINE_TYPE_GR0, NV2080_ENGINE_TYPE_COPY2,
           NV2080_ENGINE_TYPE_COPY10, NV2080_ENGINE_TYPE_NVDEC0, NV2080_ENGINE_TYPE_NVENC3);
    /* 8 GiB target GPUs; round per-GB and channel backing to MiB as NVIDIA does. */
    const unsigned perGbMb = (8 * GSP_FW_HEAP_PARAM_SIZE_PER_GB + (1 << 20) - 1) >> 20;
    const unsigned clientMb = (GSP_FW_HEAP_PARAM_CLIENT_ALLOC_SIZE + (1 << 20) - 1) >> 20;
    const unsigned baseMb = (GSP_FW_HEAP_PARAM_BASE_RM_SIZE_TU10X >> 20) + perGbMb + clientMb;
    printf(",\"wpr_v1_bytes\":%zu,\"libos_bytes\":%zu,\"heap_mib\":[%u,%u]",
           sizeof(GspFwWprMetaV1), sizeof(LibosMemoryRegionInitArgument),
           baseMb + (GSP_FW_HEAP_PARAM_OS_SIZE_LIBOS2 >> 20) + (GSP_FW_HEAP_PARAM_UCODE_RECLAIM_TU10X >> 20),
           baseMb + (GSP_FW_HEAP_PARAM_OS_SIZE_LIBOS3_BAREMETAL >> 20) + (GSP_FW_HEAP_PARAM_UCODE_RECLAIM_GA10X >> 20));
    LibosMemoryRegionInitArgument oom = {0};
    const char *id = GSP_OOM_REPORT_INIT_ARG_ID;
    for (; *id; ++id) oom.id8 = (oom.id8 << 8) | (unsigned char)*id;
    oom.pa = 0x1122334455667000ULL;
    oom.size = GSP_OOM_REPORT_BUFFER_SIZE;
    oom.kind = LIBOS_MEMORY_REGION_CONTIGUOUS;
    oom.loc = LIBOS_MEMORY_REGION_LOC_SYSMEM;
    printf(",\"oom_bytes\":%u,\"oom_libos_hex\":\"", GSP_OOM_REPORT_BUFFER_SIZE);
    for (size_t i = 0; i < sizeof(oom); ++i) printf("%02x", ((unsigned char *)&oom)[i]);
    printf("\"}\n");
    return 0;
}
