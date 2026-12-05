/* Actual CPU digest adapter admission; SHA primitive is a counted fixture. */
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <errno.h>
typedef uint8_t u8;
#define IS_REACHABLE(x) HAVE_SHA
static bool process_context=true;
static unsigned calls;
static bool nv_rs_clock_store_process_context(void) {return process_context;}
#if HAVE_SHA
static void sha256(const void *p, size_t n, u8 out[32])
{ assert(p && n); ++calls; for(unsigned i=0;i<32;++i)out[i]=(u8)i; }
#endif
#include "bar_script_hash_production.inc"
int main(void)
{
    u8 input=7,out[32]={0};
    assert(nv_rs_clock_store_sha256(NULL,1,out)==-EINVAL);
    assert(nv_rs_clock_store_sha256(&input,0,out)==-EINVAL);
    assert(nv_rs_clock_store_sha256(&input,1,NULL)==-EINVAL);
    assert(nv_rs_clock_store_sha256(&input,64*1024*1024+1,out)==-EINVAL);
    process_context=false;
    assert(nv_rs_clock_store_sha256(&input,1,out)==-EWOULDBLOCK);
    assert(calls==0);process_context=true;
#if HAVE_SHA
    assert(nv_rs_clock_store_sha256(&input,1,out)==0);assert(calls==1);
    for(unsigned i=0;i<32;++i)assert(out[i]==i);
#else
    assert(nv_rs_clock_store_sha256(&input,1,out)==-EOPNOTSUPP);assert(calls==0);
#endif
    return 0;
}
