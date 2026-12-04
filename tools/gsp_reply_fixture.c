/* Actual published RPC types; synthetic complete success replies, CPU only. */
#include <stddef.h>
#include <stdio.h>
#include "nvtypes.h"
#include "selected_reply_structures.inc"
static void hex(const void *p,size_t n) {
    const unsigned char *b=p;putchar('"');
    for(size_t i=0;i<n;i++) { printf("%02x",b[i]); }
    putchar('"');
}
int main(void) {
    _Alignas(8) unsigned char storage[sizeof(rpc_gsp_rm_alloc_v03_00)+4]={0};
    rpc_gsp_rm_alloc_v03_00 *a=(void*)storage;
    a->hClient=0x123;a->hParent=0x456;a->hObject=0x789;a->hClass=0x9067;
    a->paramsSize=4;a->params[0]=1;a->params[1]=2;a->params[2]=3;a->params[3]=4;
    rpc_free_v03_00 f={0};f.params.hRoot=a->hClient;f.params.hObjectOld=a->hObject;
    rpc_dup_object_v03_00 d={0};d.params.hClient=a->hClient;d.params.hObject=a->hObject;
    _Alignas(8) unsigned char control[sizeof(rpc_gsp_rm_control_v03_00)+4]={0};
    rpc_gsp_rm_control_v03_00 *c=(void*)control;
    c->hClient=a->hClient;c->hObject=a->hObject;c->cmd=0x2080012b;c->paramsSize=4;
    c->params[0]=1;c->params[1]=2;c->params[2]=3;c->params[3]=4;
    printf("{\"layout\":[%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu,%zu],\"packets\":[",
        sizeof(*a),offsetof(rpc_gsp_rm_alloc_v03_00,status),offsetof(rpc_gsp_rm_alloc_v03_00,paramsSize),
        sizeof(f),offsetof(rpc_free_v03_00,params.status),sizeof(d),offsetof(rpc_dup_object_v03_00,params.status),
        sizeof(*c),offsetof(rpc_gsp_rm_control_v03_00,status),
        offsetof(rpc_gsp_rm_control_v03_00,paramsSize),offsetof(rpc_gsp_rm_control_v03_00,rmapiRpcFlags));
    hex(storage,sizeof(storage));putchar(',');hex(&f,sizeof(f));putchar(',');hex(&d,sizeof(d));
    putchar(',');hex(control,sizeof(control));
    printf("]}\n");return 0;
}
