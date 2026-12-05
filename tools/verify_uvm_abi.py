#!/usr/bin/env python3
"""Compare actual UVM routes/native copy bounds with both exact published headers."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
from check_uvm_ioctl_layout import routes, FIELDS, ATTRIBUTES
from verify_tlb_retirement import extract

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference580', type=Path, required=True)
p.add_argument('--reference620', type=Path, required=True)
p.add_argument('--output', type=Path, required=True)
p.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
a = p.parse_args()
root = Path(__file__).resolve().parent.parent
native = root / 'src/nvidia/kernel/uvm_node.rs'
sources = [Path(__file__).resolve(), root/'tools/check_uvm_ioctl_layout.py',
           root/'tools/verify_tlb_retirement.py', native,
           root/'src/nvidia/src/uvm/ioctl.rs', root/'src/nvidia/src/uvm/va_space.rs']
libs = {}
for line in subprocess.check_output(['cargo', 'build', '-p', 'nv-rs-core', '--lib', '--message-format=json'], cwd=root, text=True).splitlines():
    row = json.loads(line)
    if row.get('reason') == 'compiler-artifact':
        for path in row.get('filenames', []):
            if path.endswith('.rlib'):
                libs[row['target']['name']] = Path(path)
results = {}
with tempfile.TemporaryDirectory(prefix='uvm-abi-') as td:
    td = Path(td)
    native_code = native.read_text()
    functions = '\n'.join(extract(native_code, name) for name in
        ['configured_uvm_abi', 'nv_rs_uvm_route_size', 'nv_rs_uvm_route_status_offset'])
    for release, reference, count in [('580.178.04', a.reference580, 45), ('620.85.02', a.reference620, 42)]:
        ko = reference/'kernel-open'
        uvm = ko/'nvidia-uvm'
        table = routes((uvm/'uvm.c').read_text())
        assert len(table) == count and len({x[0] for x in table}) == count
        sources += [uvm/'uvm.c', uvm/'uvm_ioctl.h', uvm/'uvm_linux_ioctl.h', uvm/'uvm_types.h', ko/'common/inc/nv_uvm_user_types.h', ko/'common/inc/nvtypes.h']
        c = ['#include <stddef.h>', '#include <stdio.h>', '#include "uvm_linux_ioctl.h"', 'int main(void) {']
        for name, init, heap in table:
            c.append(f'printf("route %x {name} %zu %zu {int(init)} {int(heap)}\\n", (unsigned){name}, sizeof({name}_PARAMS), offsetof({name}_PARAMS,rmStatus));')
            fields = FIELDS.get(name, ())
            if release.startswith('620'):
                fields = tuple(f for f in fields if not (name == 'UVM_FREE' and f == 'length') and not (name == 'UVM_UNREGISTER_CHANNEL' and f == 'gpuUuid'))
            for field in fields:
                c.append(f'printf("field {name} {field} %zu %zu\\n", offsetof({name}_PARAMS,{field}), sizeof((({name}_PARAMS*)0)->{field}));')
        c.append('printf("mask %llu\\n", (unsigned long long)UVM_INIT_FLAGS_MASK);')
        for field in ATTRIBUTES:
            c.append(f'printf("attribute {field} %zu %zu\\n", offsetof(UvmGpuMappingAttributes,{field}), sizeof(((UvmGpuMappingAttributes*)0)->{field}));')
        c += ['return 0; }']
        cp = td/(release+'.c'); cp.write_text('\n'.join(c))
        binary = td/(release+'-c')
        depfile = td/(release+'.d')
        subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-MMD','-MF',str(depfile),'-I',str(uvm),'-I',str(ko/'common/inc'),str(cp),'-o',str(binary)],check=True)
        # Record every exact vendor dependency used by this compilation.
        for dep in depfile.read_text().replace('\\\n',' ').split(':',1)[1].split():
            path = Path(dep)
            if path.is_relative_to(reference): sources.append(path)
        vendor = subprocess.check_output([str(binary)],text=True)
        expected = {int(x.split()[1],16): x for x in vendor.splitlines() if x.startswith('route ')}
        mask = int(next(x.split()[1] for x in vendor.splitlines() if x.startswith('mask ')))
        rust = 'use std::ptr; use nv_rs_core::uvm::ioctl; const EINVAL:i32=-22; const ENOSYS:i32=-38;\n'+functions
        rust += '\nfn main() {\nnv_rs_core::rmapi::client::set_configured_driver_version(b"'+release+'");\n'
        rust += f'assert_eq!(configured_uvm_abi().init_flags_mask(), {mask});\n'
        rust += 'for command in (0..=0x7ff).chain([ioctl::UVM_INITIALIZE]) {\nif let Some(r)=ioctl::route_for_abi(command,configured_uvm_abi()) {\nlet(mut size,mut status)=(usize::MAX,usize::MAX);\n'
        rust += 'unsafe { assert_eq!(nv_rs_uvm_route_size(command,&mut size),0); assert_eq!(nv_rs_uvm_route_status_offset(command,&mut status),0); }\nassert_eq!((size,status),(r.size,r.status));\n'
        rust += 'println!("route {:x} {} {} {} {} {}", command,r.name,r.size,r.status,u8::from(r.needs_va_space),u8::from(r.heap));\n} else { unsafe { let mut n=usize::MAX; assert_eq!(nv_rs_uvm_route_size(command,&mut n),ENOSYS); assert_eq!(nv_rs_uvm_route_status_offset(command,&mut n),ENOSYS); assert_eq!(n,usize::MAX); } } }\n'
        rust += 'unsafe { let mut n=usize::MAX; assert_eq!(nv_rs_uvm_route_size(ioctl::UVM_DEINITIALIZE,&mut n),1); assert_eq!(n,0); assert_eq!(nv_rs_uvm_route_size(ioctl::UVM_FREE,ptr::null_mut()),EINVAL); assert_eq!(nv_rs_uvm_route_status_offset(ioctl::UVM_FREE,ptr::null_mut()),EINVAL); }\n}\n'
        rp=td/'fixture.rs';rp.write_text(rust)
        rb=td/(release+'-rust')
        cmd=[a.rustc,'--edition=2024','-D','warnings',str(rp),'-o',str(rb),'--extern','nv_rs_core='+str(libs['nv_rs_core'])]
        for directory in sorted({str(x.parent) for x in libs.values()}): cmd+=['-L','dependency='+directory]
        subprocess.run(cmd,check=True)
        actual={int(x.split()[1],16):x for x in subprocess.check_output([str(rb)],text=True).splitlines()}
        assert all(actual.get(key)==value for key,value in expected.items()), (release,expected,actual)
        if release.startswith('620'): assert actual==expected
        results[release]=dict(routes=count,oracle=vendor,oracle_sha256=hashlib.sha256(vendor.encode()).hexdigest(),native_extra_legacy_routes=sorted(set(actual)-set(expected)))
a.output.write_text(json.dumps(dict(passed=True,results=results,sources=[dict(path=str(f),sha256=hashlib.sha256(f.read_bytes()).hexdigest()) for f in sorted(set(sources))],scope='Compiled exact C main-route sizes/status/storage/init fields and actual Rust routing/native C copy-boundary callbacks; no GPU execution.'),indent=2)+'\n')
print('UVM ABI: R580 45 and R620 42 exact main routes/native copy bounds passed')
