#!/usr/bin/env python3
"""Compile actual cache/MMIO/barrier helpers; check R620 headers and scripted faults."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from verify_tlb_retirement import extract


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--reference', type=Path, required=True)
    ap.add_argument('--output', type=Path, required=True)
    ap.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
    args = ap.parse_args()
    root = Path(__file__).resolve().parent.parent
    ref = args.reference.resolve()
    fixture = root / 'tests/file-cleanup/cache_maintenance_fixture.rs'
    files = [Path(__file__).resolve(), root/'tools/verify_tlb_retirement.py', fixture]
    specs = [('regs', 'ga10x_gsp.rs', 'Regs', ['rd_checked', 'wr_checked'], []),
             ('mem', 'ga10x_mem.rs', 'Mem', ['cache_operation', 'cache_evict', 'fb_flush'], []),
             ('route', 'gsp_route.rs', None, [], ['ga10x_cache_evict']),
             ('os', 'rmapi_memory.rs', 'KernelOs', ['flush_gpu_cache'], [])]
    headers = ['src/common/inc/swref/published/turing/tu102/dev_vm.h',
               'src/common/inc/swref/published/maxwell/gm107/dev_flush.h',
               'src/common/inc/swref/published/maxwell/gm200/dev_flush.h',
               'src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080internal.h',
               'src/common/inc/swref/published/turing/tu102/dev_ram.h']
    files.extend(ref / n for n in headers)
    files.append(ref/'src/nvidia/src/kernel/gpu/bus/arch/volta/kern_bus_gv100.c')
    files.append(ref/'src/nvidia/generated/g_kern_bus_nvoc.c')
    with tempfile.TemporaryDirectory(prefix='cache-maintenance-') as td:
        td = Path(td)
        for module, filename, typename, methods, functions in specs:
            source = root/'src/nvidia/kernel'/filename
            files.append(source)
            code = source.read_text()
            parts = []
            if methods:
                parts.append('impl '+typename+' {\n'+'\n'.join(extract(code,n,'    ',True) for n in methods)+'\n}')
            parts += [extract(code,n) for n in functions]
            if module == 'mem':
                for name in ['PRAMIN', 'UFLUSH_L2_FLUSH_DIRTY', 'VF_L2_SYSMEM_INVALIDATE', 'VF_L2_PEERMEM_INVALIDATE']:
                    parts.append(re.search(r'^const '+name+r':[^;]+;', code, re.M)[0])
            (td/(module+'.inc')).write_text('\n'.join(parts))
        # Compile published definitions, rather than echoing Rust constants.
        control = re.search(r'^#define NV2080_CTRL_CMD_INTERNAL_BUS_FLUSH_WITH_SYSMEMBAR\s+[^\n]+',
                            (ref/headers[3]).read_text(), re.M)[0]
        c = '#include <stdio.h>\n'+''.join('#include "'+n+'"\n' for n in headers[:3]+headers[4:])+control+r'''
#define LOW(x) (0 ? x)
int main(void) {
    printf("const VENDOR: [u32; 7] = [%u,%u,%u,%u,%u,%u,%u];\n",
        NV_UFLUSH_L2_FLUSH_DIRTY,
        LOW(NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET)+NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE,
        LOW(NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET)+NV_VIRTUAL_FUNCTION_PRIV_L2_PEERMEM_INVALIDATE,
        NV_UFLUSH_L2_FLUSH_DIRTY_PENDING_BUSY,
        (1u << LOW(NV_UFLUSH_L2_FLUSH_DIRTY_PENDING)) |
        (1u << LOW(NV_UFLUSH_L2_FLUSH_DIRTY_OUTSTANDING)),
        NV2080_CTRL_CMD_INTERNAL_BUS_FLUSH_WITH_SYSMEMBAR, LOW(NV_PRAMIN));
    return 0;
}
'''
        (td/'vendor.c').write_text(c)
        subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-I',str(ref),str(td/'vendor.c'),'-o',str(td/'vendor')],check=True)
        (td/'vendor.inc').write_text(subprocess.check_output([str(td/'vendor')],text=True))
        (td/'fixture.rs').write_bytes(fixture.read_bytes())
        subprocess.run([args.rustc,'--edition=2024','-D','warnings',str(td/'fixture.rs'),'-o',str(td/'fixture')],check=True)
        output = subprocess.check_output([str(td/'fixture')],text=True)
    result = dict(passed=True, output=output.strip(), production_functions=[n for s in specs for n in s[3]+s[4]],
                  compiled_vendor_header_values=7,
                  scope='Actual checked PCI MMIO wrappers, cache sequence and private barrier wrapper. Scripted PCI, RPC, runtime lookup and bounded poll timer; no firmware/GPU execution or behavioral C oracle. External mapping ownership is checked separately.',
                  sources=[dict(path=str(p),bytes=p.stat().st_size,sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in files])
    args.output.write_text(json.dumps(result,indent=2)+'\n')
    print(output,end='')


if __name__ == '__main__':
    main()
