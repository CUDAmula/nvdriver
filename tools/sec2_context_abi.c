/* R620 SEC2 construction ABI: published headers and verbatim engine macros. */
#include <stddef.h>
#include <stdio.h>
#include "nvtypes.h"
#include "nvmisc.h"
#include "class/clcba2.h"
#include "class/cl2080_notification.h"
#include "ctrl/ctrl2080/ctrl2080gpu.h"
#include "sec2_engine_macros.inc"
#define V(name, value) printf("\"" #name "\":%zu,", (size_t)(value))
#define O(name, type, field) V(name, offsetof(type, field))
int main(void) {
    typedef NV2080_CTRL_GPU_CONSTRUCTED_FALCON_INFO F;
    typedef NV2080_CTRL_GPU_GET_CONSTRUCTED_FALCON_INFO_PARAMS Q;
    typedef NV2080_CTRL_GPU_PROMOTE_CTX_PARAMS P;
    typedef NV2080_CTRL_GPU_PROMOTE_CTX_BUFFER_ENTRY E;
    printf("{");
    V(class_id,HOPPER_SEC2_WORK_LAUNCH_A);V(eng_desc,ENG_SEC2);V(nv2080_engine,NV2080_ENGINE_TYPE_SEC2);
    V(falcon_info_bytes,sizeof(F));V(query_bytes,sizeof(Q));V(query_limit,NV2080_CTRL_GPU_MAX_CONSTRUCTED_FALCONS);
    V(query_command,NV2080_CTRL_CMD_GPU_GET_CONSTRUCTED_FALCON_INFO);
    O(eng_desc_offset,F,engDesc);O(ctx_attr_offset,F,ctxAttr);O(ctx_size_offset,F,ctxBufferSize);
    O(addr_list_offset,F,addrSpaceList);O(register_base_offset,F,registerBase);O(table_offset,Q,constructedFalconsTable);
    V(promote_command,NV2080_CTRL_CMD_GPU_PROMOTE_CTX);V(promote_bytes,sizeof(P));V(entry_bytes,sizeof(E));
    V(entry_limit,NV2080_CTRL_GPU_PROMOTE_CONTEXT_MAX_ENTRIES);
    O(engine,P,engineType);O(client,P,hClient);O(chid,P,ChID);O(channel_client,P,hChanClient);
    O(channel,P,hObject);O(virt_memory,P,hVirtMemory);O(virt_address,P,virtAddress);O(size,P,size);
    O(count,P,entryCount);O(entries,P,promoteEntry);
    O(entry_physical,E,gpuPhysAddr);O(entry_virtual,E,gpuVirtAddr);O(entry_size,E,size);
    O(entry_attr,E,physAttr);O(entry_id,E,bufferId);O(entry_initialize,E,bInitialize);O(entry_nonmapped,E,bNonmapped);
    printf("\"vidmem_uncached\":%u}\n", DRF_DEF(2080,_CTRL_GPU_INITIALIZE_CTX,_APERTURE,_VIDMEM) |
           DRF_DEF(2080,_CTRL_GPU_INITIALIZE_CTX,_GPU_CACHEABLE,_NO));
    return 0;
}
