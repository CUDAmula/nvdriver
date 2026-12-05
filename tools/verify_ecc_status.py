#!/usr/bin/env python3
"""Compile exact R620 ECC ABI and exercise the production native size validator.

CPU only. Does not load a driver or CUDA. Node ioctl coverage is in gpu_tests.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

from verify_chipset import block


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    ref = args.reference.resolve()
    assert re.search(r'^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$', (ref/'version.mk').read_text(), re.M)
    route = root/'src/nvidia/kernel/gsp_route.rs'
    native = route.read_text()
    exports = ref/'src/nvidia/generated/g_subdevice_nvoc.c'
    policy = [(int(m[1],16),int(m[2],16)) for m in re.finditer(
        r'/\*flags=\*/\s*(0x[\da-fA-F]+)u,\s*/\*accessRight=\*/\s*(0x[\da-fA-F]+)u,\s*'
        r'/\*methodId=\*/\s*0x2080012fu,', exports.read_text())]
    assert policy == [(0x50158,0)], policy
    ce_policy = [(int(m[1],16),int(m[2],16)) for m in re.finditer(
        r'/\*flags=\*/\s*(0x[\da-fA-F]+)u,\s*/\*accessRight=\*/\s*(0x[\da-fA-F]+)u,\s*'
        r'/\*methodId=\*/\s*0x20802a0cu,', exports.read_text())]
    assert ce_policy == [(0x149,0)], ce_policy
    c = r'''
#include <stddef.h>
#include <stdio.h>
#include "ctrl/ctrl2080/ctrl2080gpu.h"
#include "ctrl/ctrl2080/ctrl2080ce.h"
_Static_assert(NV2080_CTRL_CMD_CE_GET_LCE_SHIM_INFO == 0x20802a0c, "CE method");
_Static_assert(sizeof(NV2080_CTRL_CE_GET_LCE_SHIM_INFO_PARAMS) == 12, "CE size");
int main(void) {
    printf("[%u,%u,%zu,%zu,%zu,%zu,%zu,%zu,%zu]\n",
        NV2080_CTRL_CMD_GPU_QUERY_ECC_STATUS, NV2080_CTRL_GPU_ECC_UNIT_COUNT,
        sizeof(NV2080_CTRL_GPU_QUERY_ECC_UNIT_STATUS), sizeof(NV2080_CTRL_GPU_QUERY_ECC_STATUS_PARAMS),
        _Alignof(NV2080_CTRL_GPU_QUERY_ECC_STATUS_PARAMS),
        offsetof(NV2080_CTRL_GPU_QUERY_ECC_STATUS_PARAMS,bFatalPoisonError),
        offsetof(NV2080_CTRL_GPU_QUERY_ECC_STATUS_PARAMS,uncorrectableError),
        offsetof(NV2080_CTRL_GPU_QUERY_ECC_STATUS_PARAMS,flags),
        offsetof(NV2080_CTRL_GPU_QUERY_ECC_STATUS_PARAMS,grRouteInfo));
}
'''
    with tempfile.TemporaryDirectory(prefix='ecc-status-') as directory:
        tmp = Path(directory)
        (tmp/'abi.c').write_text(c)
        subprocess.run(['gcc','-std=c11','-Wall','-Wextra','-Werror',
            '-I'+str(ref/'src/common/sdk/nvidia/inc'),'-I'+str(ref/'src/common/inc'),
            '-MMD','-MF',str(tmp/'abi.d'),str(tmp/'abi.c'),'-o',str(tmp/'abi')],check=True)
        abi = json.loads(subprocess.check_output([str(tmp/'abi')],text=True))
        assert abi == [0x2080012f,45,40,1824,8,1800,1801,1804,1808], abi
        dependencies = (tmp/'abi.d').read_text().replace('\\\n',' ').split(':',1)[1].split()
        proc = subprocess.run(['cargo','build','--offline','-p','nv-rs-core','--lib','--message-format=json'],
            cwd=root,check=True,capture_output=True,text=True)
        artifacts = [json.loads(line) for line in proc.stdout.splitlines() if line.startswith('{')]
        rlibs = [Path(p) for item in artifacts if item.get('target',{}).get('name') == 'nv_rs_core'
                 for p in item.get('filenames',[]) if p.endswith('.rlib')]
        assert len(rlibs) == 1
        # Cargo 1.100 stores dependencies below debug/build; older releases
        # use debug/deps. Use the paths reported by this exact build.
        dependencies_rlib = [Path(p) for item in artifacts
                             if item.get('reason') == 'compiler-artifact'
                             for p in item.get('filenames', []) if p.endswith('.rlib')]
        search = sorted({str(p.parent) for p in dependencies_rlib})
        constants = '\n'.join(re.findall(r'^const (?:ST_|RMCTRL_)\w+: u32 = .*?;',native,re.M))
        rust = '#![allow(dead_code)]\n'+constants+'\n'+r'''
static ADMIN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
unsafe fn nv_rs_os_capable_admin() -> bool { ADMIN.load(core::sync::atomic::Ordering::Relaxed) }
'''+block(native,'fn validate(')+r'''
fn main() {
    use nv_rs_core::gpu::gsp_rpc::GspAbiVersion::{R580,R620};
    let m = nv_rs_core::rmapi::server::control_info(0x2080012f).unwrap();
    assert_eq!((m.param_size,m.flags,m.access_right),(1464,0x50158,0));
    assert_eq!(nv_rs_core::rmapi::server::r620_resized_control(0x2080012f),Some(1824));
    for admin in [false,true] {
        ADMIN.store(admin,core::sync::atomic::Ordering::Relaxed);
        for size in [1464usize,1824] { assert_eq!(validate(0x2080012f,size,false,R620),Ok(())); }
        for size in [0usize,1463,1465,1823,1825] {
            assert_eq!(validate(0x2080012f,size,false,R620),Err(ST_INVALID_ARGUMENT));
        }
        assert_eq!(validate(0x20802a0c,12,false,R620),Ok(()));
        assert_eq!(validate(0x20802a0c,12,false,R580),
            if admin {Ok(())} else {Err(ST_INSUFFICIENT_PERMISSIONS)});
        for size in [0usize,11,13] {
            assert_eq!(validate(0x20802a0c,size,false,R620),Err(ST_INVALID_ARGUMENT));
        }
    }
    for method in nv_rs_core::rmapi::control_table::METHODS {
        if method.id != 0x20802a0c {
            assert_eq!(nv_rs_core::gpu::gsp_controls::control_flags(method.id,method.flags,R620),method.flags);
        }
        assert_eq!(nv_rs_core::gpu::gsp_controls::control_flags(method.id,method.flags,R580),method.flags);
    }
    println!("{{\"legacy_size\":1464,\"r620_size\":1824,\"native_policy_cases\":24,\"other_method_flags_unchanged\":true}}");
}
'''
        (tmp/'native.rs').write_text(rust)
        subprocess.run([os.environ.get('RUSTC','rustc'),'--edition=2024',str(tmp/'native.rs'),
            '--extern','nv_rs_core='+str(rlibs[0]),
            *[arg for directory in search for arg in ('-L', 'dependency='+directory)],
            '-o',str(tmp/'native')],check=True)
        native_result = json.loads(subprocess.check_output([str(tmp/'native')],text=True))
        files = [Path(p) for p in dependencies if Path(p).is_relative_to(ref)]
        files += [exports,route,root/'src/nvidia/src/rmapi/server.rs',root/'src/nvidia/src/rmapi/control_table.rs',root/'src/nvidia/src/gpu/gsp_controls.rs',Path(__file__)]
        files += dependencies_rlib
        report = dict(passed=True,compiled_abi=abi,native_validator=native_result,policy=policy,
            generated_c_sha256=hashlib.sha256(c.encode()).hexdigest(),
            generated_rust_sha256=hashlib.sha256(rust.encode()).hexdigest(),
            inputs={str(p):hashlib.sha256(p.read_bytes()).hexdigest() for p in files},
            scope='Actual published C types and production native validate function/core metadata; CPU only, no firmware reply or hardware acceptance')
        args.output.write_text(json.dumps(report,indent=2)+'\n')
        print('PASS: nine R620 ECC ABI values and 14 actual native validation cases')


if __name__ == '__main__':
    main()
