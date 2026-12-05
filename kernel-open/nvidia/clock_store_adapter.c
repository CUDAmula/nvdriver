/* SPDX-License-Identifier: MIT */
/* CPU software-object storage only. GPU/module ownership belongs to Rust. */
#include <linux/errno.h>
#include <linux/interrupt.h>
#include <linux/mm.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <crypto/sha2.h>
#include "clock_store_adapter.h"
bool nv_rs_clock_store_process_context(void)
{ return !in_interrupt() && !irqs_disabled() && !in_atomic(); }
void *nv_rs_clock_store_alloc(size_t bytes)
{
    if (!bytes || !nv_rs_clock_store_process_context()) return NULL;
    return kvzalloc(bytes,GFP_KERNEL);
}
int nv_rs_clock_store_free(void *buffer)
{
    if (!nv_rs_clock_store_process_context()) return -EWOULDBLOCK;
    kvfree(buffer);return 0;
}
/* Immutable, retained CPU memory only. No firmware/device access. */
int nv_rs_clock_store_sha256(const void *buffer, size_t bytes, u8 out[32])
{
    if (!buffer || !out || !bytes || bytes > 64 * 1024 * 1024)
        return -EINVAL;
    if (!nv_rs_clock_store_process_context()) return -EWOULDBLOCK;
#if IS_REACHABLE(CONFIG_CRYPTO_LIB_SHA256)
    sha256(buffer, bytes, out);
    return 0;
#else
    return -EOPNOTSUPP;
#endif
}
