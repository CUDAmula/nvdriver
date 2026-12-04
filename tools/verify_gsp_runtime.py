#!/usr/bin/env python3
"""Compile selected R620 post-init ABI facts and compare actual Rust decoding.
Additional channel-layout observations are evidence of unfinished port work,
not a passing comparison for those paths. No GPU/module/firmware execution.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--nvidia',required=True,type=Path)
    ap.add_argument('--output',required=True,type=Path)
    args=ap.parse_args();ref=args.nvidia.resolve();root=Path(__file__).resolve().parent.parent
    if not re.search(r'^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$',(ref/'version.mk').read_text(),re.M):
        raise ValueError('Requires pinned 620.85.02 source')
    rpc=ref/'src/nvidia/generated/g_rpc-structures.h';source=rpc.read_text();parts=[]
    for name in ['rpc_gsp_rm_alloc_v03_00','rpc_gsp_rm_control_v03_00','rpc_gsp_lockdown_notice_v17_00']:
        match=re.search(r'typedef struct '+name+r'\s*\{.*?\}\s*'+name+r';',source,re.S)
        if not match:raise ValueError(name)
        parts.append(match[0])
    fixture=root/'tools/gsp_runtime_fixture.c'
    with tempfile.TemporaryDirectory(prefix='gsp-runtime-') as tempdir:
        temp=Path(tempdir);(temp/'selected_rpc_structures.inc').write_text('\n'.join(parts))
        subprocess.run(['gcc','-std=c11','-Wall','-Wextra','-Werror',f'-I{temp}',
            f'-I{ref}/src/common/sdk/nvidia/inc',f'-I{ref}/src/common/inc',
            str(fixture),'-o',str(temp/'fixture')],check=True)
        vendor=json.loads(subprocess.check_output([str(temp/'fixture')],text=True))
    proc=subprocess.run(['cargo','run','--quiet','-p','nv-rs-core','--example','gsp_runtime_probe'],
                        cwd=root,input=vendor['fifo_hex'],text=True,capture_output=True)
    if proc.returncode:raise RuntimeError(proc.stderr)
    rows=proc.stdout.splitlines();layout=json.loads(rows[0]);decoded=json.loads(rows[1])
    checks={'compiled_layout':layout==vendor['layout'],'fifo_second_entry_and_pagination':decoded==[1,3,11,7,2,True,96]}
    files=[fixture,rpc,root/'src/nvidia/src/gpu/gsp_runtime.rs',root/'src/nvidia/examples/gsp_runtime_probe.rs',
           *[ref/'src/common/sdk/nvidia/inc'/p for p in ['ctrl/ctrl2080/ctrl2080internal.h',
             'ctrl/ctrl2080/ctrl2080fifo.h','ctrl/ctrl2080/ctrl2080gpu.h','alloc/alloc_channel.h','nvos.h']]]
    result=dict(passed=all(checks.values()),checks=checks,reference=vendor,compiled_rust_layout=layout,
                decoded_fifo_page=decoded,sources=[dict(path=str(p),sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in files],
                scope='Post-init GR/FIFO/RPC layouts and FIFO decoder only. Additional channel observations are not implemented/verified compatibility. No firmware execution.')
    args.output.write_text(json.dumps(result,indent=2)+'\n')
    if not result['passed']:raise ValueError(checks)
    print('Post-init layout and FIFO page match NVIDIA; channel ABI port remains open')


if __name__=='__main__':main()
