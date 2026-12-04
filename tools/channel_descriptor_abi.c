/* Independent exact R620 published header oracle. No GPU access. */
#include <stddef.h>
#include <stdio.h>
#include "nv_uvm_types.h"
#include "ctrl/ctrl2080/ctrl2080gr.h"
#include "ctrl/ctrl2080/ctrl2080flcn.h"
#include "ctrl/ctrl2080/ctrl2080internal.h"
#define V(name, value) printf("\"" #name "\":%zu,", (size_t)(value))
#define O(name, type, field) V(name, offsetof(type, field))
int main(void) {
    typedef NV2080_CTRL_GR_CTX_BUFFER_INFO M;
    typedef NV2080_CTRL_GR_GET_CTX_BUFFER_INFO_PARAMS G;
    typedef NV2080_CTRL_FLCN_GET_CTX_BUFFER_INFO_PARAMS F;
    typedef NV2080_CTRL_KGR_GET_CTX_BUFFER_PTES_PARAMS P;
    printf("{"); V(metadata_bytes,sizeof(M)); V(gr_bytes,sizeof(G)); V(falcon_bytes,sizeof(F)); V(ptes_bytes,sizeof(P));
    O(alignment,M,alignment);O(size,M,size);O(descriptor,M,bufferHandle);O(page_count,M,pageCount);O(phys_addr,M,physAddr);
    O(buffer_type,M,bufferType);O(aperture,M,aperture);O(kind,M,kind);O(page_size,M,pageSize);O(contiguous,M,bIsContigous);
    O(global,M,bGlobalBuffer);O(local,M,bLocalBuffer);O(device_descendant,M,bDeviceDescendant);O(uuid,M,uuid);
    O(gr_client,G,hUserClient);O(gr_channel,G,hChannel);O(gr_count,G,bufferCount);O(gr_buffers,G,ctxBufferInfo);
    O(falcon_client,F,hUserClient);O(falcon_channel,F,hChannel);O(falcon_alignment,F,alignment);O(falcon_size,F,size);
    O(falcon_descriptor,F,bufferHandle);O(falcon_page_count,F,pageCount);O(falcon_phys_addr,F,physAddr);
    O(falcon_aperture,F,aperture);O(falcon_kind,F,kind);O(falcon_page_size,F,pageSize);O(falcon_contiguous,F,bIsContigous);
    O(falcon_device_descendant,F,bDeviceDescendant);O(falcon_uuid,F,uuid);
    O(ptes_client,P,hUserClient);O(ptes_channel,P,hChannel);O(ptes_type,P,bufferType);O(ptes_first,P,firstPage);
    O(ptes_count,P,numPages);O(ptes_addresses,P,physAddrs);O(ptes_end,P,bNoMorePages);
    V(max_resources,UVM_GPU_CHANNEL_MAX_RESOURCES);V(gr_limit,NV2080_CTRL_GR_MAX_CTX_BUFFER_COUNT);V(ptes_limit,NV2080_CTRL_KGR_MAX_BUFFER_PTES);
    V(gr_engine,UVM_GPU_CHANNEL_ENGINE_TYPE_GR);V(ce_engine,UVM_GPU_CHANNEL_ENGINE_TYPE_CE);V(sec2_engine,UVM_GPU_CHANNEL_ENGINE_TYPE_SEC2);
    V(gr_command,NV2080_CTRL_CMD_GR_GET_CTX_BUFFER_INFO);V(falcon_command,NV2080_CTRL_CMD_FLCN_GET_CTX_BUFFER_INFO);
    V(ptes_command,NV2080_CTRL_CMD_KGR_GET_CTX_BUFFER_PTES);V(sysmem,NV2080_CTRL_GR_CTX_BUFFER_INFO_APERTURE_SYSMEM);
    printf("\"vidmem\":%u}\n",NV2080_CTRL_GR_CTX_BUFFER_INFO_APERTURE_FBMEM);return 0;
}
