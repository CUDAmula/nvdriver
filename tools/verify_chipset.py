#!/usr/bin/env python3
"""Compare actual CPU chipset formatter to extracted published R620 handlers.

Also execute the production read-only PCI collector with reference-counted
mock enumeration. No GPU access, firmware execution or full chipset parity.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


def block(text, marker):
    start = text.index(marker)
    brace = text.index('{', start)
    level = 0
    for i in range(brace, len(text)):
        level += (text[i] == '{') - (text[i] == '}')
        if level == 0:
            return text[start:i + 1]
    raise ValueError(marker)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--reference', required=True, type=Path)
    p.add_argument('--rustc', required=True)
    p.add_argument('--output', required=True, type=Path)
    a = p.parse_args()
    r = Path(__file__).resolve().parent.parent
    n = a.reference
    assert re.search(r'^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$', (n/'version.mk').read_text(), re.M)
    paths = ['src/nvidia/src/libraries/nvport/string/string_generic.c',
             'src/nvidia/src/kernel/platform/chipset/chipset_info.c',
             'src/nvidia/src/kernel/rmapi/client_resource.c',
             'src/nvidia/arch/nvalloc/common/inc/nvcst.h',
             'src/common/shared/inc/nvdevid.h',
             'src/common/sdk/nvidia/inc/ctrl/ctrl0000/ctrl0000system.h',
             'src/nvidia/interface/gmcapi/gmcapi_system_info_unstable.h',
             'src/nvidia/src/kernel/platform/chipset/chipset.c',
             'src/nvidia/src/kernel/gpu/gsp/kernel_gsp.c',
             'src/nvidia/generated/g_chipset_nvoc.c']
    texts = [(n/x).read_text() for x in paths]
    table = re.search(r'VENDORNAME vendorName\[\] =\s*\{.*?\n\};', texts[3], re.S)[0]
    amd = re.search(r'\{PCI_VENDOR_ID_AMD,\s*0x790e,.*?\}', texts[3])[0]
    assert 'portMemSet(__nvoc_pThis, 0, sizeof(OBJCL));' in texts[9]
    assignments = re.findall(r'pCl->chipsetIDInfo\.(\w+)\s*=', texts[7])
    assert set(assignments) == {'vendorID','deviceID','subvendorID','subdeviceID'}, assignments
    known_copy = '\n'.join(re.findall(r'pCl->chipsetIDInfo\.\w+\s*=\s*pBusTopologyInfo->busInfo\.\w+;', texts[7])[:4])
    assert known_copy.count(';') == 4
    c = r'''
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "nvdevid.h"
#include "nvmisc.h"
#include "nvstatus.h"
#include "ctrl/ctrl0000/ctrl0000system.h"
#include "gmcapi/gmcapi_system_info_unstable.h"
#define PORT_ASSERT_CHECKED assert
#define NV_ASSERT_OR_RETURN(c,s) do { if (!(c)) return (s); } while (0)
static void portMemCopy(void *d, size_t ds, const void *s, size_t n) { assert(n <= ds); memcpy(d,s,n); }
'''
    for name in ['portStringLength', 'portStringLengthSafe', 'portStringCopy']:
        c += 'NvLength\n' + block(texts[0], name+'\n(') + '\n'
    c += r'''
typedef struct { NvU16 vendorID, deviceID, subvendorID, subdeviceID; NvU32 revisionID; } PCIINFO;
typedef struct OBJCL OBJCL;
struct OBJCL {
    struct { int valid; } chipsetIDBusAddr, FHBAddr;
    PCIINFO chipsetIDInfo, FHBBusInfo;
    NvU32 ChipsetSliBondType, Chipset;
    uint64_t properties;
    int (*getProperty)(OBJCL *, unsigned);
    void (*setProperty)(OBJCL *, unsigned, int);
};
#define PDB_PROP_CL_HAS_RESIZABLE_BAR_ISSUE 34
#define PDB_PROP_CL_WAR_AMD_5107271 37
#define PDB_PROP_CL_IS_CHIPSET_IN_ASPM_POR_LIST 7
#define PDB_PROP_CL_ASPM_L0S_CHIPSET_DISABLED 8
#define PDB_PROP_CL_ASPM_L1_CHIPSET_DISABLED 9
static int get(OBJCL *c, unsigned p) { return (c->properties >> p) & 1; }
static void set(OBJCL *c, unsigned p, int value) { if (value) c->properties |= 1ULL << p; else c->properties &= ~(1ULL << p); }
typedef struct { NvU16 vendorID, deviceID; NvU32 chipset; const char *name; NV_STATUS (*setup)(OBJCL *); } CHIPSETINFO;
typedef struct { NvU16 vendorID; const char *name; } VENDORNAME;
'''
    c += 'static void copy_known(OBJCL *pCl) { struct { PCIINFO busInfo; } topology={.busInfo={.vendorID=0x1022,.deviceID=0x790e,.subvendorID=0x1043,.subdeviceID=0x8761,.revisionID=0x51}}; __typeof__(topology) *pBusTopologyInfo=&topology;\n'+known_copy+'\nassert(pCl->chipsetIDInfo.revisionID==0); }\n'
    c += 'void\n'+block(texts[1], '_Set_ASPM_L0S_L1\n(')+'\n'
    c += 'static NV_STATUS\n'+block(texts[1], 'AMD_X370_setupFunc\n(')+'\n'
    c += 'CHIPSETINFO chipsetInfo[] = {'+amd+', {0,0,CS_UNKNOWN,"Unknown",NULL}};\n'+table+'\n'
    c += 'void\n'+block(texts[1], 'csGetInfoStrings\n(')+'\n'
    c += r'''
typedef struct { OBJCL cl; } OBJSYS;
typedef int RmClientResource;
static OBJSYS sys;
#define SYS_GET_INSTANCE() (&sys)
#define SYS_GET_CL(p) (&(p)->cl)
#define rmapiLockIsOwner() 1
'''
    c += 'NV_STATUS\n'+block(texts[2], 'cliresCtrlCmdSystemGetChipsetInfo_IMPL\n(')+'\n'
    fields = ['vendorId','deviceId','subSysVendorId','subSysDeviceId','HBvendorId','HBdeviceId','HBsubSysVendorId','HBsubSysDeviceId','sliBondId','vendorNameString','subSysVendorNameString','chipsetNameString','sliBondNameString','flags','chipsetId']
    c += 'int main(void) {\nprintf("abi %zu",sizeof(NV0000_CTRL_SYSTEM_GET_CHIPSET_INFO_PARAMS));\n'
    c += ''.join(f'printf(" %zu",offsetof(NV0000_CTRL_SYSTEM_GET_CHIPSET_INFO_PARAMS,{f}));\n' for f in fields)
    c += r'''
    printf(" %u %u %u %u %llu %llu %llu %llu\n", CS_AMD_X370, CS_UNKNOWN_PCIE,
        NV0000_SYSTEM_MAX_CHIPSET_STRING_LENGTH, NV0000_SYSTEM_CHIPSET_INVALID_ID,
        (unsigned long long)DRF_SHIFTMASK64(NVGMC_SI_CL_FLAGS_PCIE_CONFIG_ACCESSIBLE),
        (unsigned long long)DRF_SHIFTMASK64(NVGMC_SI_CL_FLAGS_IS_CHIPSET_IN_ASPM_POR_LIST),
        (unsigned long long)DRF_SHIFTMASK64(NVGMC_SI_CL_FLAGS_IS_CHIPSET_IO_COHERENT),
        (unsigned long long)DRF_SHIFTMASK64(NVGMC_SI_CL_FLAGS_WAR_AMD_5107271));
    OBJCL *cl = &sys.cl;
    *cl = (OBJCL){ .getProperty=get, .setProperty=set };
    copy_known(cl);
    assert(AMD_X370_setupFunc(cl) == NV_OK);
    printf("setup %llu\n", (unsigned long long)cl->properties);
    /* Target, invalid, distinct host/chipset, ReBAR flag, and vendor-name rows. */
    for (unsigned i=0; i < 34; ++i) {
        *cl = (OBJCL){.getProperty=get,.setProperty=set,.Chipset=CS_UNKNOWN_PCIE};
        if (i != 1) {
            cl->chipsetIDBusAddr.valid=1;
            cl->chipsetIDInfo=(PCIINFO){.vendorID=PCI_VENDOR_ID_AMD,.deviceID=0x790e,.subvendorID=0x1043,.subdeviceID=0x8761};
            cl->Chipset=CS_AMD_X370;
        }
        if (i != 1 && i != 2) {
            cl->FHBAddr.valid=1;
            cl->FHBBusInfo=(PCIINFO){.vendorID=PCI_VENDOR_ID_AMD,.deviceID=0x1450,.subvendorID=0x1043,.subdeviceID=0x8761};
        }
        if (i == 3) cl->properties |= 1ULL << 34;
        if (i >= 4) cl->chipsetIDInfo.subvendorID=vendorName[i-4].vendorID;
        NV0000_CTRL_SYSTEM_GET_CHIPSET_INFO_PARAMS out;
        memset(&out,0xa5,sizeof(out));
        assert(cliresCtrlCmdSystemGetChipsetInfo_IMPL(NULL,&out)==NV_OK);
        printf("query ");
        for (unsigned j=0;j<sizeof(out);++j) printf("%02x",((unsigned char*)&out)[j]);
        puts("");
    }
}
'''
    gmc = (r/'src/nvidia/src/gpu/gmcapi.rs').read_text()
    rs = '#![allow(dead_code)]\nextern crate nv_rs_abi;\nmod gpu { pub mod gmcapi {\n#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]\n'+block(gmc,'pub struct ChipsetInfo {')+'\n'+block(gmc,'impl ChipsetInfo {')+'\n}}\n'
    rs += f'mod rmapi {{ #[path="{r}/src/nvidia/src/rmapi/status.rs"] pub mod status; }}\n#[path="{r}/src/nvidia/src/rmapi/providers/kernel_bus.rs"] mod bus;\n'
    rows = re.findall(r'\{(PCI_VENDOR_ID_\w+),\s*"[^"]+"\}', table)
    ids = [int(re.search(r'^#define '+sym+r'\s+(0x[0-9A-Fa-f]+)',texts[4],re.M)[1],16) for sym in rows] + [0]
    rs += r'''
fn main() {
    use gpu::gmcapi::ChipsetInfo;
    let mut c = bus::Chipset::new();
    let known = ChipsetInfo::from_pci(0x1043876110221450,2,0x104387611022790e,3,true);
    assert_eq!((known.fhb_revision,known.chipset_revision),(2,0));
    println!("flags {} {}",known.chipset,known.flags);
    let vendors: &[u16] = &VENDOR_IDS;
    for i in 0..34 {
        c.platform = if i==1 { None } else { Some(ChipsetInfo::from_pci(if i==2 {u64::MAX} else {0x1043876110221450},2,0x104387611022790e,3,true)) };
        if let Some(info) = &mut c.platform {
            if i==3 { info.flags |= 1<<34; }
            if i>=4 { info.chipset_businfo = (info.chipset_businfo & 0x0000ffffffffffff) | (u64::from(vendors[i-4])<<48); }
        }
        let mut out=[0xa5u8;156]; assert_eq!(bus::chipset_info(&c,&mut out),nv_rs_abi::NvStatus::OK);
        print!("query "); for byte in out {print!("{byte:02x}");} println!();
        let mut legacy=[0xa5u8;152]; assert_eq!(bus::chipset_info(&c,&mut legacy),nv_rs_abi::NvStatus::OK); assert_eq!(legacy,out[..152]);
        let mut wrong=[0xa5u8;155]; assert_eq!(bus::chipset_info(&c,&mut wrong),rmapi::status::INVALID_PARAM_STRUCT); assert_eq!(wrong,[0xa5;155]);
    }
    for id in [u64::MAX,0x8086790e,0x10221450] {
        let unknown=ChipsetInfo::from_pci(u64::MAX,0,id,0,false);
        assert_eq!((unknown.chipset,unknown.flags),(0x1000,1<<32));
    }
}
'''.replace('VENDOR_IDS',repr(ids))
    with tempfile.TemporaryDirectory(prefix='chipset-oracle-') as d:
        t=Path(d); (t/'vendor.c').write_text(c); (t/'candidate.rs').write_text(rs)
        includes=['src/common/sdk/nvidia/inc','src/common/shared/inc','src/common/inc','src/nvidia/interface']
        subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Wno-unused-parameter','-Werror',*[f'-I{n/x}' for x in includes],str(t/'vendor.c'),'-o',str(t/'vendor')],check=True)
        subprocess.run([a.rustc,'--edition=2024','--crate-name','nv_rs_abi','--crate-type','rlib',str(r/'src/common/abi/src/lib.rs'),'-o',str(t/'libnv_rs_abi.rlib')],check=True)
        subprocess.run([a.rustc,'--edition=2024',str(t/'candidate.rs'),'--extern',f'nv_rs_abi={t}/libnv_rs_abi.rlib','-o',str(t/'candidate')],check=True)
        original=subprocess.check_output([str(t/'vendor')],text=True).splitlines()
        candidate=subprocess.check_output([str(t/'candidate')],text=True).splitlines()
        abi=[int(x) for x in original[0].split()[1:]]
        expected=[156,0,2,4,6,8,10,12,14,16,20,52,84,116,148,152,0x1043,0x1000,32,0xffff,1,1<<7,1<<32,1<<37]
        assert abi==expected,(abi,expected)
        assert original[1]==f'setup {(1<<7)|(1<<37)}'
        assert candidate[0]==f'flags {0x1043} {1|(1<<7)|(1<<32)|(1<<37)}'
        assert original[2:]==candidate[1:], [(i,a,b) for i,(a,b) in enumerate(zip(original[2:],candidate[1:])) if a!=b]
        (t/'linux').mkdir(); (t/'linux/pci.h').write_text('''#include <stdint.h>
#include <stddef.h>
typedef uint64_t u64; typedef uint32_t u32;
#define U64_MAX UINT64_MAX
#define PCI_CLASS_BRIDGE_HOST 0x0600
#define PCI_BASE_CLASS_BRIDGE 0x06
#define PCI_VENDOR_ID_AMD 0x1022
struct pci_dev { unsigned vendor,device,subsystem_vendor,subsystem_device,revision,class,refs; };
struct pci_dev *pci_get_class(unsigned,struct pci_dev *);
struct pci_dev *pci_get_device(unsigned,unsigned,struct pci_dev *);
void pci_dev_put(struct pci_dev *);
''')
        subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',f'-I{t}',f'-I{r}/kernel-open/nvidia',str(r/'tools/chipset_pci_fixture.c'),'-o',str(t/'collector')],check=True)
        pci=subprocess.check_output([str(t/'collector')],text=True).strip()
    sources=[Path(__file__).resolve(),r/'tools/chipset_pci_fixture.c',r/'kernel-open/nvidia/chipset_info.h',r/'src/common/abi/src/lib.rs',r/'src/nvidia/src/rmapi/status.rs',r/'src/nvidia/src/rmapi/providers/kernel_bus.rs',r/'src/nvidia/src/gpu/gmcapi.rs',*[n/x for x in paths]]
    a.output.write_text(json.dumps(dict(passed=True,abi=abi,abi_fields=len(abi),query_cases=34,vendor_names=len(ids)-1,pci_fixture=pci,reference=original,candidate=candidate,sources=[dict(path=str(f),sha256=hashlib.sha256(f.read_bytes()).hexdigest()) for f in sources],scope='Published AMD setup, known-chipset ID copy, string and root-query handler extraction with property/lock shims; actual Rust formatter and C PCI collector. No closed-firmware consumer, actual kernel PCI enumeration or hardware effect tested.'),indent=2)+'\n')
    print(f'Matched {len(abi)} chipset ABI values and 34 byte-exact query cases; {pci}')


if __name__ == '__main__':
    main()
