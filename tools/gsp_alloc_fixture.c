/* CPU-only synthetic requests using the actual R620 public types. */
#include <stdio.h>
#include <stddef.h>
#include <string.h>
#include "nvtypes.h"
#include "nvos.h"
#include "class/cl503b.h"
static void hex(const void *p, size_t n) {
    const unsigned char *b=p;
    putchar('"');for(size_t i=0;i<n;i++)printf("%02x",b[i]);putchar('"');
}
static void row(const void *input,const void *request,const void *reply,size_t n) {
    printf("{\"input\":");hex(input,n);printf(",\"request\":");hex(request,n);
    printf(",\"reply\":");hex(reply,n);printf("}");
}
int main(void) {
    printf("{\"layout\":[%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu],\"cases\":[",
        sizeof(NV503B_ALLOC_PARAMETERS), offsetof(NV503B_ALLOC_PARAMETERS,l2pFabricP2PInfo),
        offsetof(NV503B_ALLOC_PARAMETERS,p2lFabricP2PInfo),
        sizeof(NV_CTXSHARE_ALLOCATION_PARAMETERS),offsetof(NV_CTXSHARE_ALLOCATION_PARAMETERS,subctxId),
        offsetof(NV_CTXSHARE_ALLOCATION_PARAMETERS,reserved),
        sizeof(NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS),offsetof(NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS,bIsCallingContextVgpuPlugin),
        offsetof(NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS,internalFlags));
    NV503B_ALLOC_PARAMETERS p,q={0},o;
    memset(&p,0xa5,sizeof(p));p.hSubDevice=0x111;p.hPeerSubDevice=0x222;
    p.subDevicePeerIdMask=1;p.peerSubDevicePeerIdMask=2;p.mailboxBar1Addr=0x123456789abcdef0ULL;
    p.mailboxTotalSize=4096;p.flags=0;p.subDeviceEgmPeerIdMask=0;p.peerSubDeviceEgmPeerIdMask=0;
    q.hSubDevice=p.hSubDevice;q.hPeerSubDevice=p.hPeerSubDevice;
    q.subDevicePeerIdMask=p.subDevicePeerIdMask;q.peerSubDevicePeerIdMask=p.peerSubDevicePeerIdMask;
    q.mailboxBar1Addr=p.mailboxBar1Addr;q.mailboxTotalSize=p.mailboxTotalSize;q.flags=p.flags;
    q.subDeviceEgmPeerIdMask=p.subDeviceEgmPeerIdMask;q.peerSubDeviceEgmPeerIdMask=p.peerSubDeviceEgmPeerIdMask;
    o=q;o.l2pBar1P2PDmaInfo.dma_address=NV_U64_MAX;o.p2lBar1P2PDmaInfo.dma_address=NV_U64_MAX;
    o.l2pFabricP2PInfo.gpa=NV_U64_MAX;o.p2lFabricP2PInfo.gpa=NV_U64_MAX;
    row(&p,&q,&o,sizeof(p));putchar(',');
    NV_CTXSHARE_ALLOCATION_PARAMETERS c,d={0},e;
    memset(&c,0xa5,sizeof(c));c.hVASpace=0x333;c.flags=1;c.subctxId=7;
    d.hVASpace=c.hVASpace;d.flags=c.flags;d.subctxId=c.subctxId;
    e=c;e.subctxId=37;row(&c,&d,&e,sizeof(c));putchar(',');
    NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS g,h={0},j;
    memset(&g,0xa5,sizeof(g));g.hObjectError=0x111;g.hObjectEccError=0x222;g.hVASpace=0x333;
    g.engineType=11;g.bIsCallingContextVgpuPlugin=NV_FALSE;
    h.hObjectError=g.hObjectError;h.hObjectEccError=g.hObjectEccError;h.hVASpace=g.hVASpace;
    h.engineType=g.engineType;h.bIsCallingContextVgpuPlugin=g.bIsCallingContextVgpuPlugin;
    j=g;j.internalFlags=0;row(&g,&h,&j,sizeof(g));printf("]}\n");return 0;
}
