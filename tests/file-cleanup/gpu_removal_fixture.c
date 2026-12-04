/* Production callbacks with scripted OS/Rust boundaries; no GPU access. */
#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
#include <limits.h>
#include <setjmp.h>
#define CONFIG_PROC_FS 1
typedef uint32_t u32;
typedef uint64_t u64;
typedef struct { int value; } atomic_t;
typedef struct { int64_t value; } atomic64_t;
struct mutex { bool held; };
struct completion { unsigned int done; };
typedef int wait_queue_head_t;
struct work_struct { int dummy; };
struct delayed_work { struct work_struct work; };
struct task_struct { int dummy; };
struct nv_rs_gpu_key { u32 index, generation; };
struct miscdevice { const char *name; };
struct proc_dir_entry { int id; };
struct device { int dummy; };
struct pci_bus { unsigned int domain, number; };
struct pci_dev { struct device dev; struct pci_bus *bus; unsigned int devfn; };
struct nv_rs_pci { struct pci_dev *pdev; bool removed; };
#include "gpu_removal_types.inc"
#define NV_RS_MAX_RUNTIME_OWNERS 2
#define NV_RS_RMAPI_MAX_GPUS 2
#define container_of(p,t,m) ((t *)((char *)(p)-offsetof(t,m)))
#define to_delayed_work(p) container_of(p,struct delayed_work,work)
#define to_pci_dev(p) container_of(p,struct pci_dev,dev)
#define PCI_SLOT(v) ((v)>>3)
#define READ_ONCE(x) (x)
#define WRITE_ONCE(x,v) ((x)=(v))
#define smp_store_release(p,v) (*(p)=(v))
#define msecs_to_jiffies(v) (v)
#define wait_event(w,c) do { (void)(w); assert(c); } while (0)
#define spin_lock_irqsave(l,f) do { (f)=0; mutex_lock(l); } while (0)
#define spin_unlock_irqrestore(l,f) do { (void)(f); mutex_unlock(l); } while (0)
#define dev_warn(...) ((void)0)
#define dev_err(...) ((void)0)
#define pr_warn_ratelimited(...) ((void)0)
#define pr_err(...) ((void)0)
static struct mutex runtime_owner_lock, nv_rs_rmapi_lock, nv_rs_rmapi_gpu_dev_lock, nv_rs_uvm_lock;
static struct nv_rs_gpu_owner *nv_rs_runtime_owners[NV_RS_MAX_RUNTIME_OWNERS];
static struct nv_rs_rmapi_gpu_node nv_rs_rmapi_gpu_nodes[NV_RS_RMAPI_MAX_GPUS];
static wait_queue_head_t nv_rs_rmapi_owner_wq;
static atomic_t cleanup_retries;
static int queue_token, state_token;
static void *cleanup_queue=&queue_token, *nv_rs_rmapi_state=&state_token;
static struct nv_rs_gpu_owner owner;
static struct pci_bus bus={.domain=0,.number=12};
static struct pci_dev pdev={.bus=&bus}, replacement={.bus=&bus};
static struct nv_rs_pci pci={.pdev=&pdev};
static struct proc_dir_entry proc_info={.id=1}, proc_caps={.id=2};
static struct task_struct task;
static struct delayed_work *pending;
static int rust_retire_error, native_remove_error, first_open_error;
static bool native_slot;
static int driver_base, registry_retires, node_deactivations, revokes, deregisters;
static int proc_removes, waits, retire_calls, native_calls, unmaps, uvm_unmaps;
static int modeset_removes, cookie_releases, pci_removes, releases, operation_drains;
static int event_clock, drain_at, native_at, unmap_at, cookie_at, pci_at, release_at;
static void mutex_lock(struct mutex *m) { assert(!m->held); if(m==&nv_rs_uvm_lock) assert(nv_rs_rmapi_lock.held); m->held=true; }
static void mutex_unlock(struct mutex *m) { assert(m->held);m->held=false; }
static void atomic_inc(atomic_t *a) {a->value++;}
static int atomic_read(const atomic_t *a) {return a->value;}
static void complete(struct completion *c) {c->done++;}
static jmp_buf thread_exit;
static _Noreturn void kthread_complete_and_exit(struct completion *c,long code) {
    assert(code==0);complete(c);longjmp(thread_exit,1);
}
static unsigned long wait_for_completion_timeout(struct completion *c,unsigned long timeout) {
    assert(timeout==10000);waits++;if (!c->done) return 0;c->done--;return 1;
}
static void wake_up(wait_queue_head_t *w) {(void)w;}
static unsigned int pci_domain_nr(const struct pci_bus *b) {return b->domain;}
static struct device *nv_rs_pci_device(struct nv_rs_pci *p) {return &p->pdev->dev;}
static int nv_rs_gpu_first_open(const struct nv_rs_gpu_key *key) {
    assert(key==&owner.key);return first_open_error;
}
static int nv_rs_ga10x_retry_retire(struct nv_rs_pci *p) {
    assert(p==&pci && !p->removed && driver_base==1);retire_calls++;
    if (!rust_retire_error) drain_at=++event_clock;
    return rust_retire_error;
}
static void nv_rs_gpu_mark_removed(void *g) {assert(g==owner.gpu && driver_base==1);}
static int nv_rs_gpu_registry_retire(void *g,const struct nv_rs_gpu_key *key) {
    assert(g==owner.gpu && key==&owner.key);registry_retires++;return 0;
}
static void misc_deregister(struct miscdevice *m) {
    assert(m==&owner.open_device || m==&nv_rs_rmapi_gpu_nodes[0].misc);deregisters++;
}
static void proc_remove(struct proc_dir_entry *p) {assert(p==&proc_info || p==&proc_caps);proc_removes++;}
static u32 nv_rs_gpu_slot_deactivate(u32 minor) {assert(minor==0);node_deactivations++;return 10;}
static void nv_rs_rmapi_revoke_gpu_userd(int minor,u32 generation) {
    assert(minor==0 && generation==9);revokes++;
}
static int nv_rs_rmapi_gpu_minor(void *state,u32 domain,unsigned int b,unsigned int slot) {
    assert(state==nv_rs_rmapi_state && domain==0 && b==12 && slot==0);
    return native_slot ? 0:-ENOENT;
}
static int nv_rs_rmapi_gpu_remove(void *state,u32 domain,unsigned int b,unsigned int slot) {
    assert(nv_rs_rmapi_lock.held && state==nv_rs_rmapi_state && domain==0 && b==12 && slot==0);
    assert(drain_at && driver_base==1 && !pci.removed);native_calls++;
    if (native_remove_error) return native_remove_error;
    native_slot=false;native_at=++event_clock;return 0;
}
static void nv_rs_rmapi_allocs_unmap_dev(struct device *dev) {
    assert(dev==&pdev.dev && !nv_rs_rmapi_lock.held && driver_base==1 && !pci.removed);
    assert(!native_slot);unmaps++;unmap_at=++event_clock;
}
static void nv_rs_uvm_unmap_gpu_dev(struct device *dev) {assert(dev==&pdev.dev);uvm_unmaps++;}
static bool nv_rs_modeset_unregister_gpu(u32 id) {assert(id==0xc00);modeset_removes++;return true;}
static void release_cookie(void *cookie) {
    assert(cookie==&pci && !nv_rs_rmapi_lock.held && !native_slot && !pci.removed);
    cookie_releases++;cookie_at=++event_clock;
}
static void wait_operation(struct nv_rs_gpu_owner *o) {assert(o==&owner);operation_drains++;}
static void unlock_operation(struct nv_rs_gpu_owner *o) {assert(o==&owner);}
static int nv_rs_gpu_retry_gp100_hbm_restore(void *g) {assert(g==owner.gpu);return 0;}
static void nv_rs_pci_mark_removed(struct nv_rs_pci *p) {
    assert(p==&pci && !p->removed && driver_base==1);p->removed=true;pci_removes++;pci_at=++event_clock;
}
static void nv_rs_gpu_release_driver(void *g) {
    assert(g==owner.gpu && pci.removed && driver_base==1);driver_base=0;releases++;release_at=++event_clock;
}
static bool queue_delayed_work(void *queue,struct delayed_work *work,unsigned long delay) {
    assert(queue==cleanup_queue && delay==100 && !pending && driver_base==1);pending=work;return true;
}
typedef int pci_ers_result_t;
typedef int pci_channel_state_t;
enum { PCI_D3hot=3, PCI_ERS_RESULT_DISCONNECT=1, PCI_ERS_RESULT_NEED_RESET=2,
       PCI_ERS_RESULT_RECOVERED=3, pci_channel_io_perm_failure=4, NV_RS_PM_ACTION_STANDBY=1 };
static int power_ops, master_sets, master_clears, pci_enables, pm_rollbacks;
static bool pm_pending, device_lost;
static struct nv_rs_gpu_owner *pci_get_drvdata(struct pci_dev *p) {assert(p==&pdev);return &owner;}
static void *nv_rs_gpu_owner_state(struct nv_rs_gpu_owner *o) {assert(o==&owner);return o->gpu;}
static bool nv_rs_gpu_owner_runtime_active(struct nv_rs_gpu_owner *o) {return o->runtime_started;}
static int nv_rs_gpu_pm_suspend_begin(void *g,u32 action,bool active,u32 *id) {
    (void)active;assert(g==owner.gpu && action==1);*id=0xc00;pm_pending=true;return 1;
}
static int nv_rs_gpu_pm_runtime_suspend(void *g,bool active) {
    (void)active;assert(g==owner.gpu);pm_pending=true;return 1;
}
static void nv_rs_gpu_pm_suspend_rollback(void *g) {assert(g==owner.gpu);pm_pending=false;pm_rollbacks++;}
static void nv_rs_modeset_notify_suspend(u32 id) {assert(id==0xc00);}
static int nv_rs_gpu_pm_verify_alive(void *g) {assert(g==owner.gpu);return device_lost ? -ENODEV:0;}
static void nv_rs_rmapi_revoke_runtime_userd(u32 id,bool lost) {assert(id==0xc00 && lost==device_lost);}
static void pci_save_state(struct pci_dev *p) {assert(p==&pdev && !owner.runtime_stopping);power_ops++;}
static void pci_disable_device(struct pci_dev *p) {assert(p==&pdev && !owner.runtime_stopping);power_ops++;}
static void pci_set_power_state(struct pci_dev *p,int state) {assert(p==&pdev && state==PCI_D3hot);power_ops++;}
static void pci_clear_master(struct pci_dev *p) {assert(p==&pdev);master_clears++;}
static void pci_set_master(struct pci_dev *p) {assert(p==&pdev && !owner.runtime_stopping);master_sets++;}
static int pci_enable_device_mem(struct pci_dev *p) {assert(p==&pdev);pci_enables++;return 0;}
static void udelay(int v) {assert(v==1);}
static void nv_rs_gpu_owner_set_aer_recovering(struct nv_rs_gpu_owner *o,bool recovering) {o->aer_recovering=recovering;}
int nv_rs_gpu_owner_runtime_stop(struct nv_rs_gpu_owner *o);
int nv_rs_rmapi_node_gpu_remove(struct pci_dev *dev,struct nv_rs_gpu_owner *o);
void nv_rs_gpu_owner_remove(struct nv_rs_gpu_owner *o);
static int uvm_retire_error;
static bool uvm_retire_stopped;
static int nv_rs_uvm_retire_gpu_locked(u32 gpu_id, u64 epoch, bool stopped) {
    assert(nv_rs_rmapi_lock.held && nv_rs_uvm_lock.held && gpu_id==7 && epoch==99);
    uvm_retire_stopped=stopped;
    return uvm_retire_error;
}
#include "gpu_removal_production.inc"
static int run_thread(void) {
    if (!setjmp(thread_exit)) {
        runtime_kthread_fn(&owner);
        assert(!"production thread must exit through kthread_complete_and_exit");
    }
    return 0;
}
static void reset(void) {
    memset(&owner,0,sizeof(owner));memset(nv_rs_rmapi_gpu_nodes,0,sizeof(nv_rs_rmapi_gpu_nodes));
    memset(nv_rs_runtime_owners,0,sizeof(nv_rs_runtime_owners));
    owner.pci=&pci;owner.gpu=&state_token;owner.registered=true;owner.open_registered=true;
    owner.runtime_started=true;owner.runtime_parked=true;owner.runtime_worker_created=true;
    owner.runtime_task=&task;pci.removed=false;native_slot=true;driver_base=1;
    nv_rs_rmapi_state=&state_token;nv_rs_runtime_owners[0]=&owner;
    struct nv_rs_rmapi_gpu_node *n=&nv_rs_rmapi_gpu_nodes[0];
    n->live=true;n->userd_runtime_live=true;n->generation=9;n->pdev=&pdev;n->owner=&owner;
    n->cookie=&pci;n->release=release_cookie;n->proc_dir=&proc_info;n->caps_dir=&proc_caps;
    rust_retire_error=0;native_remove_error=0;first_open_error=0;pending=NULL;
    registry_retires=node_deactivations=revokes=deregisters=proc_removes=waits=retire_calls=0;
    native_calls=unmaps=uvm_unmaps=modeset_removes=cookie_releases=pci_removes=releases=operation_drains=0;
    event_clock=drain_at=native_at=unmap_at=cookie_at=pci_at=release_at=0;
    power_ops=master_sets=master_clears=pci_enables=pm_rollbacks=0;pm_pending=device_lost=false;
}
static void retained(void) {
    assert(driver_base==1 && !pci.removed && native_slot && !unmaps && !uvm_unmaps);
    assert(!cookie_releases && !pci_removes && !releases && !operation_drains && !modeset_removes);
    assert(nv_rs_rmapi_gpu_nodes[0].cookie==&pci && nv_rs_rmapi_gpu_nodes[0].pdev==&pdev);
}
static void retry(void) {
    assert(pending==&owner.retirement);pending=NULL;retirement_worker(&owner.retirement.work);
}
int main(void) {
    mutex_lock(&nv_rs_rmapi_lock);
    uvm_retire_error=-EBUSY;
    assert(nv_rs_uvm_retire_gpu(7,99,false)==-EBUSY);
    assert(!uvm_retire_stopped && !nv_rs_uvm_lock.held && nv_rs_rmapi_lock.held);
    uvm_retire_error=0;
    assert(nv_rs_uvm_retire_gpu(7,99,true)==0);
    assert(uvm_retire_stopped && !nv_rs_uvm_lock.held && nv_rs_rmapi_lock.held);
    mutex_unlock(&nv_rs_rmapi_lock);
    reset();nv_rs_gpu_owner_remove(&owner);retained();
    assert(pending && owner.runtime_stopping && !owner.runtime_started && owner.runtime_stop_req);
    assert(!nv_rs_rmapi_gpu_nodes[0].live && !nv_rs_rmapi_gpu_nodes[0].userd_runtime_live);
    assert(waits==1 && retire_calls==0 && native_calls==0);
    assert(registry_retires==1 && node_deactivations==1 && revokes==1 && deregisters==2 && proc_removes==2);
    /* task=NULL alone cannot join the worker's final completion access. */
    owner.runtime_task=NULL;retry();retained();assert(waits==2 && retire_calls==0);
    first_open_error=-EBUSY;assert(run_thread()==0);
    assert(owner.runtime_stopped.done==1 && owner.runtime_stop_error==-EBUSY);
    assert(nv_rs_runtime_owners[0]==NULL);
    rust_retire_error=-EBUSY;retry();retained();assert(owner.runtime_stopping);
    assert(owner.runtime_stopped.done==0 && !owner.runtime_worker_created && retire_calls==1 && native_calls==0);
    /* A verified runtime retirement can still meet a later native failure. */
    rust_retire_error=0;native_remove_error=-EBUSY;retry();retained();
    assert(!owner.runtime_stopping && native_calls==1);
    native_remove_error=0;retry();
    assert(!pending && driver_base==0 && pci.removed && !native_slot);
    assert(registry_retires==1 && node_deactivations==1 && revokes==1 && deregisters==2 && proc_removes==2);
    assert(unmaps==1 && uvm_unmaps==1 && cookie_releases==1 && pci_removes==1 && releases==1);
    assert(modeset_removes==1 && operation_drains==1);
    assert(drain_at<native_at && native_at<unmap_at && unmap_at<cookie_at && cookie_at<pci_at && pci_at<release_at);
    assert(nv_rs_rmapi_gpu_nodes[0].pdev==NULL && nv_rs_rmapi_gpu_nodes[0].owner==NULL);
    /* A different C device at the same BDF cannot mutate the retained slot. */
    reset();assert(nv_rs_rmapi_node_gpu_remove(&replacement,&owner)==-ENODEV);
    retained();assert(nv_rs_rmapi_gpu_nodes[0].live && !node_deactivations && !retire_calls);
    /* No GA10x slot must not erase an error from another runtime backend. */
    reset();first_open_error=-EIO;run_thread();rust_retire_error=-ENOENT;
    assert(nv_rs_gpu_owner_runtime_stop(&owner)==-EIO && owner.runtime_stopping);
    retained();assert(nv_rs_gpu_owner_runtime_stop(&owner)==-EIO);
    /* Early boot never parked: only actual retained GA10x state blocks cleanup. */
    reset();owner.runtime_started=false;owner.runtime_parked=false;first_open_error=-ENOMEM;
    run_thread();assert(owner.runtime_error==-ENOMEM && owner.runtime_stop_error==0);
    rust_retire_error=-EBUSY;assert(nv_rs_gpu_owner_runtime_stop(&owner)==-EBUSY);retained();
    rust_retire_error=0;assert(nv_rs_gpu_owner_runtime_stop(&owner)==0);
    /* A probe with no RM slot still has to join the owner runtime first. */
    reset();native_slot=false;nv_rs_gpu_owner_remove(&owner);
    assert(driver_base==1 && pending && !pci.removed && !unmaps && !retire_calls);
    run_thread();retry();assert(driver_base==0 && releases==1 && unmaps==1);
    /* Failed PM retirement cannot disable or power down the PCI function. */
    reset();assert(nv_rs_pm_do_suspend(&pdev.dev,1)==-ETIMEDOUT);
    assert(!pm_pending && pm_rollbacks==1 && power_ops==0);retained();
    reset();device_lost=true;assert(nv_rs_pm_do_suspend(&pdev.dev,1)==-ENODEV);
    assert(!pm_pending && power_ops==0 && waits==0);retained();
    reset();run_thread();rust_retire_error=-EBUSY;
    assert(nv_rs_pm_do_suspend(&pdev.dev,1)==-EBUSY && !pm_pending && power_ops==0);
    rust_retire_error=0;assert(nv_rs_pm_do_suspend(&pdev.dev,1)==0 && power_ops==3);
    reset();run_thread();rust_retire_error=-EBUSY;
    assert(nv_rs_pmops_runtime_suspend(&pdev.dev)==-EBUSY && !pm_pending && power_ops==0);
    rust_retire_error=0;assert(nv_rs_pmops_runtime_suspend(&pdev.dev)==0 && power_ops==3);
    /* AER must not request reset or re-enable mastering on a retained failure. */
    reset();run_thread();rust_retire_error=-EBUSY;
    assert(nv_rs_aer_error_detected(&pdev,0)==PCI_ERS_RESULT_DISCONNECT);
    assert(owner.aer_recovering && master_clears==1 && master_sets==0);retained();
    assert(nv_rs_aer_slot_reset(&pdev)==PCI_ERS_RESULT_DISCONNECT && pci_enables==0);
    rust_retire_error=0;assert(nv_rs_aer_slot_reset(&pdev)==PCI_ERS_RESULT_RECOVERED);
    assert(pci_enables==1 && master_sets==1);
    /* Shutdown cannot veto reboot; it retains memory and still clears mastering. */
    reset();run_thread();rust_retire_error=-EBUSY;nv_rs_shutdown(&pdev);
    assert(owner.runtime_stopping && master_clears==1);retained();
    puts("GPU removal production C: completion join including NULL-task tail, retained runtime/native failures, queued retry, exact owner/device isolation, single unpublish/release and drain-before-unmap/PCI release, PM abort, AER refusal and shutdown retention, RM-to-UVM lock order and retirement result propagation passed");
    return 0;
}
