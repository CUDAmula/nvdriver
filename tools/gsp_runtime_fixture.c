/* CPU-only ABI oracle using actual NVIDIA 620.85.02 headers. */
#include <stdio.h>
#include <stddef.h>
#include "nvtypes.h"
#include "nvos.h"
#include "ctrl/ctrl2080/ctrl2080internal.h"
#include "ctrl/ctrl2080/ctrl2080gpu.h"
#include "ctrl/ctrl2080/ctrl2080fifo.h"
#include "ctrl/ctrl90f1.h"
#include "alloc/alloc_channel.h"
#include "selected_rpc_structures.inc"
int main(void) {
    printf("{\"layout\":[%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu],",
        sizeof(NV2080_CTRL_INTERNAL_STATIC_KGR_GET_INFO_PARAMS),
        sizeof(NV2080_CTRL_FIFO_DEVICE_ENTRY),
        sizeof(NV2080_CTRL_FIFO_GET_DEVICE_INFO_TABLE_PARAMS),
        sizeof(NV2080_CTRL_INTERNAL_STATIC_KGR_GET_CONTEXT_BUFFERS_INFO_PARAMS),
        sizeof(NV2080_CTRL_INTERNAL_STATIC_KGR_GET_PDB_PROPERTIES_PARAMS),
        offsetof(NV2080_CTRL_INTERNAL_STATIC_KGR_GET_INFO_PARAMS,
            engineInfo[0].infoList[NV0080_CTRL_GR_INFO_INDEX_MAX_SUBCONTEXT_COUNT].data),
        sizeof(rpc_gsp_rm_alloc_v03_00), sizeof(rpc_gsp_rm_control_v03_00),
        sizeof(rpc_gsp_lockdown_notice_v17_00));
    NV2080_CTRL_FIFO_GET_DEVICE_INFO_TABLE_PARAMS p={0};
    p.baseIndex=64; p.numEntries=2; p.bMore=NV_TRUE;
    p.entries[0].engineData[2]=1; p.entries[0].engineData[3]=3;
    p.entries[1].engineData[2]=11; p.entries[1].engineData[3]=7;
    p.entries[0].engineData[17]=0xaabbccdd;
    printf("\"fifo_hex\":\"");
    for (size_t i=0;i<sizeof(p);i++) printf("%02x",((unsigned char *)&p)[i]);
    printf("\",\"additional_observations\":{\"channel_bytes\":%zu,\"channel_userd_handle\":%zu,"
           "\"channel_userd_offset\":%zu,\"channel_engine\":%zu,\"channel_cid\":%zu,"
           "\"channel_instance_mem\":%zu,\"vaspace_alloc_bytes\":%zu,"
           "\"server_pdes_bytes\":%zu,\"promote_bytes\":%zu,\"promote_entry\":%zu,"
           "\"promote_entry_bytes\":%zu,\"falcon_info_bytes\":%zu,\"falcon_entry_bytes\":%zu}}\n",
           sizeof(NV_CHANNEL_ALLOC_PARAMS),offsetof(NV_CHANNEL_ALLOC_PARAMS,hUserdMemory),
           offsetof(NV_CHANNEL_ALLOC_PARAMS,userdOffset),offsetof(NV_CHANNEL_ALLOC_PARAMS,engineType),
           offsetof(NV_CHANNEL_ALLOC_PARAMS,cid),offsetof(NV_CHANNEL_ALLOC_PARAMS,instanceMem),
           sizeof(NV_VASPACE_ALLOCATION_PARAMETERS),sizeof(NV90F1_CTRL_VASPACE_COPY_SERVER_RESERVED_PDES_PARAMS),
           sizeof(NV2080_CTRL_GPU_PROMOTE_CTX_PARAMS),offsetof(NV2080_CTRL_GPU_PROMOTE_CTX_PARAMS,promoteEntry),
           sizeof(NV2080_CTRL_GPU_PROMOTE_CTX_BUFFER_ENTRY),sizeof(NV2080_CTRL_GPU_GET_CONSTRUCTED_FALCON_INFO_PARAMS),
           sizeof(NV2080_CTRL_GPU_CONSTRUCTED_FALCON_INFO));
    return 0;
}
