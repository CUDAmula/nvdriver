/* Actual rmapi_node.c close callbacks, extracted by verify_rmapi_close.py.
 * The OS/Rust boundaries are mocked; no devices are opened. */
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <errno.h>
typedef uint64_t u64;
typedef uint32_t u32;
typedef unsigned wait_queue_head_t;
struct file { void *private_data; unsigned refs; };
struct inode { int unused; };
struct list_head { bool linked; };
struct work_struct { void (*run)(struct work_struct *); };
struct delayed_work { struct work_struct work; };
struct workqueue_struct { struct delayed_work *pending; };
struct nv_rs_rmapi_alloc { unsigned refs; };
static unsigned pins, destroyed, owner_calls, gpu_calls, gpu_commits, map_removes, trims;
static unsigned owner_failures, gpu_failures, native_pending;
static bool generation_live;
static u64 expected_owner;
static int nv_rs_rmapi_lock, nv_rs_rmapi_alloc_lock;
static int nv_rs_rmapi_userd_revoke_lock, nv_rs_rmapi_userd_lock;
static int node_state;
static void *nv_rs_rmapi_state = &node_state;
static struct nv_rs_rmapi_alloc mapped;
static struct nv_rs_rmapi_alloc *mapping;
#define GFP_KERNEL 0
#define THIS_MODULE ((void *)1)
#define WQ_MEM_RECLAIM 1
#define NV_RS_FILE_CLEANUP_HOST_FIXTURE 1
#define container_of(p,t,m) ((t *)((char *)(p)-offsetof(t,m)))
#define to_delayed_work(p) container_of(p,struct delayed_work,work)
#define INIT_DELAYED_WORK(p,fn) ((p)->work.run=(fn))
#define WARN_ON_ONCE(value) assert(!(value))
#define pr_warn_ratelimited(...) ((void)0)
#define msecs_to_jiffies(value) (value)
static void mutex_lock(int *lock) { assert(!*lock); *lock=1; }
static void mutex_unlock(int *lock) { assert(*lock); *lock=0; }
static void INIT_LIST_HEAD(struct list_head *p) { p->linked=false; }
static void list_del_init(struct list_head *p) {
    assert(nv_rs_rmapi_lock && nv_rs_rmapi_userd_revoke_lock && nv_rs_rmapi_userd_lock);
    p->linked=false;
}
static void init_waitqueue_head(wait_queue_head_t *p) { *p=0; }
static void *kzalloc(size_t n,int flags) { assert(flags==GFP_KERNEL); return calloc(1,n); }
static void kfree(void *p) { assert(!nv_rs_rmapi_lock); destroyed++; free(p); }
static void fput(struct file *f) { assert(!nv_rs_rmapi_lock && f->refs); f->refs--; }
static void __module_get(void *p) { assert(p==THIS_MODULE); pins++; }
static void module_put(void *p) { assert(p==THIS_MODULE && pins); pins--; }
static struct workqueue_struct *alloc_ordered_workqueue(const char *name,int flags) {
    assert(name && flags==WQ_MEM_RECLAIM); return calloc(1,sizeof(struct workqueue_struct));
}
static void destroy_workqueue(struct workqueue_struct *q) {
    assert(!q->pending && !pins); free(q);
}
static bool queue_delayed_work(struct workqueue_struct *q,struct delayed_work *w,unsigned ms) {
    assert(ms==100 && !q->pending); q->pending=w; return true;
}
#include "file_cleanup.h"
static struct nv_rs_file_cleanup_queue nv_rs_rmapi_cleanup_queue;
static int nv_rs_rmapi_close(void *state,u64 owner) {
    assert(state==nv_rs_rmapi_state && nv_rs_rmapi_lock && owner==expected_owner);
    owner_calls++;
    if (owner_failures) { owner_failures--; return -EBUSY; }
    if (native_pending) { native_pending--; return -EAGAIN; }
    return 2; /* Native close returns a nonnegative client count, not boolean. */
}
static bool nv_rs_gpu_slot_is_live_gen(u32 gpu,unsigned generation) {
    assert(nv_rs_rmapi_lock && gpu==1 && generation==7); return generation_live;
}
static int nv_rs_rmapi_gpu_release(void *state,int gpu) {
    assert(state==nv_rs_rmapi_state && nv_rs_rmapi_lock && gpu==1);
    gpu_calls++;
    if (gpu_failures) { gpu_failures--; return -EBUSY; }
    gpu_commits++; return 3;
}
static struct nv_rs_rmapi_alloc *nv_rs_file_map_remove(u64 owner) {
    assert(nv_rs_rmapi_lock && nv_rs_rmapi_alloc_lock && owner==expected_owner);
    struct nv_rs_rmapi_alloc *a=mapping; mapping=NULL; map_removes++; return a;
}
static void nv_rs_rmapi_alloc_put(struct nv_rs_rmapi_alloc *a) {
    assert(nv_rs_rmapi_lock && !nv_rs_rmapi_alloc_lock && a->refs==1); a->refs--;
}
static void nv_rs_rmapi_trim_page_pools_on_client_close(void) {
    assert(!nv_rs_rmapi_lock); trims++;
}
#include "rmapi_close_production.inc"
static void run_next(void) {
    struct workqueue_struct *q=nv_rs_rmapi_cleanup_queue.work;
    struct delayed_work *w=q->pending; assert(w); q->pending=NULL;
    /* The actual callback may destroy its embedded work. No access afterward. */
    w->work.run(&w->work);
}
static struct nv_rs_rmapi_file *setup(struct file *file,struct file *control,
                                    struct file *userd,int gpu) {
    pins=destroyed=owner_calls=gpu_calls=gpu_commits=map_removes=trims=0;
    owner_failures=gpu_failures=native_pending=0; generation_live=true;
    mapped.refs=1; mapping=&mapped; control->refs=userd->refs=1;
    struct nv_rs_rmapi_file *c=nv_rs_rmapi_context(file,gpu); assert(c);
    expected_owner=(u64)(uintptr_t)c; assert(c->owner==expected_owner);
    c->generation=7; c->control=control; c->userd_control=userd;
    c->userd_link.linked=true; file->private_data=c; return c;
}
static void finished(struct file *file,struct file *control,struct file *userd) {
    assert(!file->private_data && !pins && destroyed==1 && trims==1);
    assert(!control->refs && !userd->refs && !mapped.refs && !mapping && map_removes==1);
    assert(!nv_rs_rmapi_lock && !nv_rs_rmapi_alloc_lock && !nv_rs_rmapi_userd_lock);
}
int main(void) {
    struct file file={0}, control={0}, userd={0};
    assert(!nv_rs_file_cleanup_queue_init(&nv_rs_rmapi_cleanup_queue));
    setup(&file,&control,&userd,-1);
    assert(!nv_rs_rmapi_release(NULL,&file)); finished(&file,&control,&userd);
    assert(owner_calls==1 && !gpu_calls);
    assert(!nv_rs_rmapi_release(NULL,&file)); assert(destroyed==1);

    struct nv_rs_rmapi_file *held=setup(&file,&control,&userd,1);
    owner_failures=2; gpu_failures=1;
    assert(nv_rs_rmapi_release(NULL,&file)==-EBUSY);
    assert(!file.private_data && !held->file && !held->userd_link.linked);
    assert(pins==1 && !destroyed && mapped.refs==1 && control.refs==1 && userd.refs==1);
    assert(!held->owner_closed && !held->gpu_released && owner_calls==1 && !gpu_calls);
    run_next(); assert(owner_calls==2 && pins==1 && !held->owner_closed && !map_removes);
    run_next(); assert(owner_calls==3 && gpu_calls==1 && !gpu_commits);
    assert(held->owner_closed && !held->gpu_released && pins==1 && !map_removes);
    run_next(); finished(&file,&control,&userd);
    assert(owner_calls==3 && gpu_calls==2 && gpu_commits==1);

    held=setup(&file,&control,&userd,1);
    native_pending=3; gpu_failures=1;
    assert(nv_rs_rmapi_release(NULL,&file)==-EBUSY);
    assert(!held->owner_closed && !held->gpu_released && pins==1 && !map_removes);
    run_next();
    assert(!held->owner_closed && held->gpu_released && gpu_calls==2 && gpu_commits==1);
    assert(pins==1 && !map_removes && mapped.refs==1 && control.refs==1);
    run_next();
    assert(!held->owner_closed && held->gpu_released && gpu_calls==2 && pins==1);
    run_next(); finished(&file,&control,&userd);
    assert(owner_calls==4 && gpu_calls==2 && gpu_commits==1);

    setup(&file,&control,&userd,1); generation_live=false;
    assert(!nv_rs_rmapi_release(NULL,&file)); finished(&file,&control,&userd);
    assert(owner_calls==1 && !gpu_calls); /* Never decrement a replacement GPU. */
    nv_rs_file_cleanup_queue_destroy(&nv_rs_rmapi_cleanup_queue);
    puts("RM close production callbacks: synchronous/deferred owner and GPU failures, cache-pending GPU close with single decrement, retained file/map ownership, generation isolation and unlocked destruction passed");
    return 0;
}
