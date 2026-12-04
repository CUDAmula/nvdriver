#!/usr/bin/env python3
"""Compile R620 public query types; compare Rust translation and retained access policy.
The cross-ABI adapter is ours, not a facility claimed in NVIDIA's native driver.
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
    fixture=root/'tools/public_info_fixture.c'
    with tempfile.TemporaryDirectory(prefix='public-info-') as tmp:
        exe=Path(tmp)/'fixture'
        subprocess.run(['gcc','-std=c11','-Wall','-Wextra','-Werror',f'-I{ref}/src/common/sdk/nvidia/inc',
            f'-I{ref}/src/common/inc',str(fixture),'-o',str(exe)],check=True)
        vendor=json.loads(subprocess.check_output([str(exe)],text=True))
    proc=subprocess.run(['cargo','run','--quiet','-p','nv-rs-core','--example','public_info_probe'],cwd=root,
        input='\n'.join(vendor[k] for k in ['gpu_input','gr_input','name_reply']),capture_output=True,text=True)
    if proc.returncode:raise RuntimeError(proc.stderr)
    lines=proc.stdout.splitlines();layout=json.loads(lines[0]);metadata=json.loads(lines[1]);exports={}
    files=[ref/'src/nvidia/generated'/f'g_{n}_nvoc.c' for n in ['device','subdevice']]
    for p in files:
        for m in re.finditer(r'/\*flags=\*/\s*(0x[\da-fA-F]+)u,\s*/\*accessRight=\*/\s*(0x[\da-fA-F]+)u,\s*/\*methodId=\*/\s*(0x[\da-fA-F]+)u,',p.read_text()):
            exports.setdefault(int(m[3],16),set()).add((int(m[1],16),int(m[2],16)))
    checks=dict(layout=layout==vendor['layout'],metadata_policy=all(exports.get(cmd)=={(flags,rights)} for cmd,flags,rights,size in metadata),
        gpu_request=lines[2]==vendor['gpu_input'],gpu_reply=lines[3]==vendor['gpu_reply'],
        gr_request_and_route=lines[4]==vendor['gr_input'],gr_reply_and_route=lines[5]==vendor['gr_reply'],
        name_from_r620=lines[6]==vendor['name_expected'],name_from_legacy=lines[7]==vendor['name_expected'])
    checks['accepted_sizes']=[row[3] for row in metadata]==vendor['metadata_sizes']
    files += [fixture,root/'src/nvidia/src/gpu/gsp_controls.rs',root/'src/nvidia/examples/public_info_probe.rs',root/'src/nvidia/src/rmapi/server.rs']
    files += [ref/'src/common/sdk/nvidia/inc'/h for h in ['ctrl/ctrl0080/ctrl0080gr.h','ctrl/ctrl2080/ctrl2080gpu.h','ctrl/ctrl2080/ctrl2080gr.h','ctrl/ctrl2080/ctrl2080fifo.h']]
    result=dict(passed=all(checks.values()),checks=checks,reference=vendor,compiled_rust_metadata=metadata,
        vendor_metadata={hex(cmd):[list(x) for x in sorted(exports.get(cmd,set()))] for cmd,_,_,_ in metadata},
        sources=[dict(path=str(p),sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in files],
        scope='10 size/offset facts, six control export policies and full request/reply byte translations. No GPU or firmware execution; other controls remain outside scope.')
    a.output.write_text(json.dumps(result,indent=2)+'\n')
    if not result['passed']:raise ValueError(checks)
    print('Public GPU/GR/name layouts, byte translations and six export policies match NVIDIA')


if __name__=='__main__':main()
