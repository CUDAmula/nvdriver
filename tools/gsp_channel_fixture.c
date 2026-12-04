/* Actual R620 headers and the extracted vendor RPC prefix builder. CPU only. */
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvtypes.h"
#include "class/cl2080.h"
#include "ctrl/ctrl2080/ctrl2080gpu.h"
#include "alloc/alloc_channel.h"
static void *portMemCopy(void *dst, size_t limit, const void *src, size_t len) {
    if (len > limit) abort();
    return memcpy(dst, src, len);
}
static void prefix(NV_CHANNEL_ALLOC_PARAMS *pRpcParams, NV_CHANNEL_ALLOC_PARAMS *pChannelGpfifoParams) {
#include "channel_prefix.inc"
}
static void hex(const void *ptr, size_t size) {
    const unsigned char *p=ptr;
    for (size_t i=0;i<size;i++) printf("%02x",p[i]);
}
int main(void) {
    printf("{\"layout\":[%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu],",
        sizeof(NV_CHANNEL_ALLOC_PARAMS),offsetof(NV_CHANNEL_ALLOC_PARAMS,hUserdMemory),
        offsetof(NV_CHANNEL_ALLOC_PARAMS,userdOffset),offsetof(NV_CHANNEL_ALLOC_PARAMS,engineType),
        offsetof(NV_CHANNEL_ALLOC_PARAMS,cid),offsetof(NV_CHANNEL_ALLOC_PARAMS,instanceMem),
        offsetof(NV_CHANNEL_ALLOC_PARAMS,userdMem),offsetof(NV_CHANNEL_ALLOC_PARAMS,ramfcMem),
        offsetof(NV_CHANNEL_ALLOC_PARAMS,mthdbufMem),offsetof(NV_CHANNEL_ALLOC_PARAMS,hPhysChannelGroup),
        offsetof(NV_CHANNEL_ALLOC_PARAMS,internalFlags),offsetof(NV_CHANNEL_ALLOC_PARAMS,errorNotifierMem),
        offsetof(NV_CHANNEL_ALLOC_PARAMS,eccErrorNotifierMem),offsetof(NV_CHANNEL_ALLOC_PARAMS,ProcessID));
    NV_CHANNEL_ALLOC_PARAMS input={0}, expected={0};
    input.hObjectError=0xa1; input.hObjectBuffer=0xdeadbeef;
    input.gpFifoOffset=0x10000001000ULL; input.gpFifoEntries=0x800;
    input.flags=0x40; input.hContextShare=0x3001; input.hVASpace=0x3002;
    for (size_t i=0;i<NV_MAX_SUBDEVICES;i++) {
        input.hUserdMemory[i]=0x12340000+(NvU32)i;
        input.userdOffset[i]=0x100000000ULL+i*512;
    }
    input.engineType=11; input.cid=0xbeeffeed;
    input.subDeviceId=1; input.hObjectEccError=0xa2;
    prefix(&expected,&input);
    printf("\"input_hex\":\"");hex(&input,sizeof(input));
    printf("\",\"expected_hex\":\"");hex(&expected,sizeof(expected));
    printf("\"}\n");
    return 0;
}
