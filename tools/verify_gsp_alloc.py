#!/usr/bin/env python3
"""Compare allocation translation against compiled actual R620 public structures.
Synthetic payloads; no GPU or firmware is executed.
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
    ap.add_argument('--nvidia',required=True,type=Path);ap.add_argument('--output',required=True,type=Path)
    a=ap.parse_args();ref=a.nvidia.resolve();root=Path(__file__).resolve().parent.parent
    if not re.search(r'^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$',(ref/'version.mk').read_text(),re.M):
        raise ValueError('Requires pinned 620.85.02 source')
    fixture=root/'tools/gsp_alloc_fixture.c';sdk=ref/'src/common/sdk/nvidia/inc'
    with tempfile.TemporaryDirectory(prefix='gsp-alloc-') as tmp:
        exe=Path(tmp)/'fixture'
        subprocess.run(['gcc','-std=c11','-Wall','-Wextra','-Werror','-I'+str(sdk),
            '-I'+str(ref/'src/common/inc'),str(fixture),'-o',str(exe)],check=True)
        vendor=json.loads(subprocess.check_output([str(exe)],text=True))
    proc=subprocess.run(['cargo','run','--quiet','-p','nv-rs-core','--example','gsp_alloc_probe'],
        cwd=root,input='\n'.join(x['input'] for x in vendor['cases'])+'\n',text=True,capture_output=True)
    if proc.returncode:raise RuntimeError(proc.stderr)
    rows=proc.stdout.splitlines();checks={'layout':json.loads(rows[0])==vendor['layout']}
    if len(rows)!=7:raise ValueError('Unexpected probe output')
    for i,name in enumerate(['p2p','context_share','channel_group']):
        checks[name+'_request']=rows[1+i*2]==vendor['cases'][i]['request']
        checks[name+'_reply']=rows[2+i*2]==vendor['cases'][i]['reply']
    files=[fixture,root/'src/nvidia/src/gpu/gsp_alloc.rs',root/'src/nvidia/examples/gsp_alloc_probe.rs',sdk/'nvos.h',sdk/'class/cl503b.h']
    receipt=dict(passed=all(checks.values()),checks=checks,reference=vendor,
        sources=[dict(path=str(p),sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in files],
        scope='Nine layout facts and synthetic complete public allocation request/reply conversions; actual compiled vendor structures. No firmware or GPU execution; existing context-ID and group scheduling semantics are separate.')
    a.output.write_text(json.dumps(receipt,indent=2)+'\n')
    if not receipt['passed']:raise ValueError(checks)
    print('R620 P2P/context-share/channel-group layouts and translations match compiled NVIDIA types')
if __name__=='__main__':main()
