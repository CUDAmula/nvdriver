/* CPU-only ABI evidence from actual NVIDIA 620.85.02 types. */
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include "nvtypes.h"
#include "ctrl/ctrl0080/ctrl0080gr.h"
#include "ctrl/ctrl2080/ctrl2080gpu.h"
#include "ctrl/ctrl2080/ctrl2080gr.h"
#include "ctrl/ctrl2080/ctrl2080fifo.h"
static void field(const char *name,const void *ptr,size_t n) {
    printf("\"%s\":\"",name);
    for(size_t i=0;i<n;i++)printf("%02x",((const unsigned char*)ptr)[i]);
    printf("\",");
}
int main(void) {
    printf("{\"layout\":[%zu,%u,%zu,%zu,%u,%zu,%zu,%zu,%zu,%zu],",
        sizeof(NV2080_CTRL_GPU_GET_INFO_V2_PARAMS),NV2080_CTRL_GPU_INFO_MAX_LIST_SIZE,
        sizeof(NV0080_CTRL_GR_GET_INFO_V2_PARAMS),sizeof(NV2080_CTRL_GR_GET_INFO_V2_PARAMS),
        NV0080_CTRL_GR_INFO_MAX_SIZE,offsetof(NV0080_CTRL_GR_GET_INFO_V2_PARAMS,grRouteInfo),
        sizeof(NV0080_CTRL_GR_ROUTE_INFO),sizeof(NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS),
        offsetof(NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS,gpuNameString),
        sizeof(((NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS*)0)->gpuNameString));
    printf("\"metadata_sizes\":[%zu,%zu,%zu,%zu,%zu,%zu],",
        sizeof(NV2080_CTRL_GPU_GET_INFO_V2_PARAMS),sizeof(NV2080_CTRL_GPU_GET_INFO_V2_PARAMS),
        sizeof(NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS),sizeof(NV0080_CTRL_GR_GET_INFO_V2_PARAMS),
        sizeof(NV2080_CTRL_GR_GET_INFO_V2_PARAMS),sizeof(NV2080_CTRL_FIFO_GET_DEVICE_INFO_TABLE_PARAMS));
    NV2080_CTRL_GPU_GET_INFO_V2_PARAMS gpu={0};gpu.gpuInfoListSize=2;
    gpu.gpuInfoList[0].index=0x23;gpu.gpuInfoList[0].data=7;
    gpu.gpuInfoList[1].index=0x24;gpu.gpuInfoList[1].data=9;
    field("gpu_input",&gpu,sizeof(gpu));
    gpu.gpuInfoList[0].data=0xaaa1;gpu.gpuInfoList[1].data=0xbbb2;
    field("gpu_reply",&gpu,sizeof(gpu));
    NV0080_CTRL_GR_GET_INFO_V2_PARAMS gr={0};gr.grInfoListSize=2;
    gr.grInfoList[0].index=11;gr.grInfoList[1].index=37;
    gr.grRouteInfo.flags=2;gr.grRouteInfo.route=0x123456789abcdef0ULL;
    field("gr_input",&gr,sizeof(gr));
    gr.grInfoList[0].data=0xaaa1;gr.grInfoList[1].data=0xbbb2;
    field("gr_reply",&gr,sizeof(gr));
    NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS name={0};
    memcpy(name.gpuNameString.ascii,"RTX 2060 SUPER",15);
    field("name_reply",&name,sizeof(name));
    name.gpuNameStringFlags=0xffffffff;
    field("name_expected",&name,sizeof(name));
    printf("\"scope\":\"Synthetic fields, actual published types; no GPU execution\"}\n");
    return 0;
}
