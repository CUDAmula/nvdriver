#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <errno.h>
typedef uint64_t u64;
typedef uint32_t u32;
#define ARRAY_SIZE(x) (sizeof(x)/sizeof((x)[0]))
struct resource { u64 start, end, flags; struct resource *parent; };
struct pci_bus { unsigned int domain; };
struct pci_dev {
    struct pci_bus *bus;
    unsigned int vendor, device, subsystem_vendor, subsystem_device, id;
    struct resource resource[6];
};
struct nv_rs_pci { struct pci_dev *pdev; int removed; int checks; int disappear; };
static struct resource parent;
static int missing_parent;
static u64 mapped_physical=0x10000000, mapped_bytes=0x10000000;
static int nv_rs_pci_bar0_info(struct nv_rs_pci *p,u64 *m,u64 *physical,u64 *bytes) {
    assert(p); *m=1; *physical=mapped_physical; *bytes=mapped_bytes; return 0;
}
static struct pci_dev *nv_rs_pci_pdev(struct nv_rs_pci *p) { return p->pdev; }
static int nv_rs_pci_is_removed(struct nv_rs_pci *p) { return p->removed || (++p->checks > 1 && p->disappear); }
static unsigned int pci_domain_nr(struct pci_bus *p) { return p->domain; }
static unsigned int pci_dev_id(struct pci_dev *p) { return p->id; }
static u64 pci_resource_start(struct pci_dev *p,unsigned int i) { return p->resource[i].start; }
static u64 pci_resource_len(struct pci_dev *p,unsigned int i) { return p->resource[i].end-p->resource[i].start+1; }
static u64 pci_resource_flags(struct pci_dev *p,unsigned int i) { return p->resource[i].flags; }
static u64 pci_bus_address(struct pci_dev *p,unsigned int i) { return p->resource[i].start; }
static struct resource *pci_find_parent_resource(struct pci_dev *p,struct resource *r) {
    assert(p && (r == &p->resource[1] || r == &p->resource[3]));
    return missing_parent ? NULL : &parent;
}
static u64 resource_size(struct resource *r) { return r->end-r->start+1; }
#include "bar_resources_production.inc"
_Static_assert(sizeof(struct nv_rs_bar_range)==32,"range ABI");
_Static_assert(sizeof(struct nv_rs_bar_resources)==192,"resources ABI");
_Static_assert(offsetof(struct nv_rs_bar_resources,parents)==96,"parent ABI");
_Static_assert(offsetof(struct nv_rs_bar_resources,domain)==160,"identity ABI");
_Static_assert(offsetof(struct nv_rs_bar_resources,mapped_bar0)==176,"mapping ABI");
int main(void) {
    struct pci_bus bus={.domain=0};
    struct pci_dev dev={.bus=&bus,.vendor=0x10de,.device=0x1f42,.subsystem_vendor=0x1043,.subsystem_device=0x871d,.id=0xc00};
    struct nv_rs_pci pci={.pdev=&dev};
    struct nv_rs_bar_resources out;
    unsigned int i;
    for(i=0;i<6;i++) dev.resource[i]=(struct resource){.start=0x10000000ull*(i+1),.end=0x10000000ull*(i+2)-1,.flags=0x2200,.parent=&parent};
    parent=(struct resource){.start=0x10000000,.end=0xffffffff,.flags=0x2200};
    u32 identity=0;
    assert(nv_rs_ga10x_pci_identity(&pci,&identity)==0 && identity==0x1f4210de);
    assert(nv_rs_ga10x_pci_identity(NULL,&identity)==-ENODEV);
    memset(&out,0xa5,sizeof(out));
    assert(nv_rs_ga10x_bar_resources(&pci,&out)==0);
    assert(out.identity==0x1f4210de && out.subsystem==0x871d1043 && out.bdf==0xc00 && out.domain==0);
    for(i=0;i<3;i++) {
        unsigned int j=i==2?3:i;
        assert(out.bars[i].start==dev.resource[j].start && out.bars[i].bus==out.bars[i].start);
        assert(out.bars[i].bytes==0x10000000 && out.bars[i].flags==0x2200);
    }
    for(i=0;i<2;i++) assert(out.parents[i].start==parent.start && out.parents[i].bytes==0xf0000000 && out.parents[i].bus==0 && out.parents[i].flags==0x2200);
    assert(nv_rs_ga10x_bar_resources(NULL,&out)==-ENODEV);
    assert(nv_rs_ga10x_bar_resources(&pci,NULL)==-ENODEV);
    pci.removed=1;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-ENODEV);pci.removed=0;
    dev.bus=NULL;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-ENODEV);dev.bus=&bus;
    missing_parent=1;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-EIO);missing_parent=0;
    dev.resource[1].parent=NULL;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-EIO);
    dev.resource[1].parent=&dev.resource[0];assert(nv_rs_ga10x_bar_resources(&pci,&out)==-EIO);
    dev.resource[1].parent=&parent;
    parent.end=parent.start-1;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-EIO);parent.end=0xffffffff;
    dev.resource[3].parent=NULL;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-EIO);dev.resource[3].parent=&parent;
    mapped_physical+=0x10000000;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-EIO);mapped_physical-=0x10000000;
    mapped_bytes+=4096;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-EIO);mapped_bytes-=4096;
    assert(nv_rs_ga10x_bar_resources(&pci,&out)==0);
    assert(out.mapped_bar0[0]==mapped_physical&&out.mapped_bar0[1]==mapped_bytes);
    pci.checks=0;pci.disappear=1;assert(nv_rs_ga10x_bar_resources(&pci,&out)==-ENODEV);
    return 0;
}
