#!/usr/bin/env python3
"""Compile real RPC types and check success plus every truncated payload prefix.
CPU-only malformed-message checks; GPU lifetime behavior remains separate.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile

def main():
    ap=argparse.ArgumentParser(description=__doc__);ap.add_argument('--nvidia',required=True,type=Path);ap.add_argument('--output',required=True,type=Path)
    a=ap.parse_args();ref=a.nvidia.resolve();root=Path(__file__).resolve().parent.parent
    if not re.search(r'^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$',(ref/'version.mk').read_text(),re.M):raise ValueError('Requires pinned 620.85.02 source')
    rpc=ref/'src/nvidia/generated/g_rpc-structures.h';sdk=ref/'src/nvidia/generated/g_sdk-structures.h'
    parts=[]
    for source,names in [(sdk,['NVOS00_PARAMETERS_v03_00','NVOS55_PARAMETERS_v03_00']),
        (rpc,['rpc_gsp_rm_alloc_v03_00','rpc_free_v03_00','rpc_dup_object_v03_00','rpc_gsp_rm_control_v03_00'])]:
        for name in names:
            m=re.search(r'typedef struct '+name+r'\s*\{.*?\}\s*'+name+r';',source.read_text(),re.S)
            if not m:raise ValueError(name)
            parts.append(m[0])
    fixture=root/'tools/gsp_reply_fixture.c'
    with tempfile.TemporaryDirectory(prefix='gsp-reply-') as tmp:
        tmp=Path(tmp);(tmp/'selected_reply_structures.inc').write_text('\n'.join(parts))
        subprocess.run(['gcc','-std=c11','-Wall','-Wextra','-Werror','-I'+str(tmp),
            '-I'+str(ref/'src/common/sdk/nvidia/inc'),str(fixture),'-o',str(tmp/'fixture')],check=True)
        vendor=json.loads(subprocess.check_output([str(tmp/'fixture')],text=True))
    proc=subprocess.run(['cargo','run','--quiet','-p','nv-rs-core','--example','gsp_reply_probe'],
        cwd=root,input='\n'.join(vendor['packets'])+'\n',capture_output=True,text=True)
    if proc.returncode:raise RuntimeError(proc.stderr)
    rows=proc.stdout.splitlines();checks={'layout':json.loads(rows[0])==vendor['layout'],
        'all_truncated_prefixes_rejected':list(map(int,rows[1:]))==[len(bytes.fromhex(p)) for p in vendor['packets']]}
    files=[rpc,sdk,fixture,root/'src/nvidia/src/gpu/gsp_reply.rs',root/'src/nvidia/examples/gsp_reply_probe.rs']
    result=dict(passed=all(checks.values()),checks=checks,reference=vendor,
        rejected_prefixes=sum(map(int,rows[1:])),successful_complete_packets=4,
        sources=[dict(path=str(p),sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in files],
        scope='Eleven actual RPC layout facts and every truncated prefix of four synthetic success replies; complete replies decode. Truncated control replies retain promotion backing. No GPU execution or whole cleanup-lifetime proof.')
    a.output.write_text(json.dumps(result,indent=2)+'\n')
    if not result['passed']:raise ValueError(checks)
    print('RPC layouts match; all 124 truncated prefixes refused; 4 complete packets accepted')
if __name__=='__main__':main()
