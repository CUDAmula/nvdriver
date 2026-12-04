#!/usr/bin/env python3
"""Compare selected channel ABI and real vendor RPC prefix against compiled Rust.
No GPU activity. Firmware descriptors and actual allocation are separate checks.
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
    source=ref/'src/nvidia/src/kernel/gpu/fifo/kernel_channel.c'
    s=source.read_text();start=s.index('    pRpcParams->hObjectError      =')
    end=s.index('    if (pKernelChannel->bCCSecureChannel)',start)
    body=s[start:end]
    fixture=root/'tools/gsp_channel_fixture.c'
    with tempfile.TemporaryDirectory(prefix='gsp-channel-') as tempdir:
        temp=Path(tempdir);(temp/'channel_prefix.inc').write_text(body)
        subprocess.run(['gcc','-std=c11','-Wall','-Wextra','-Werror',f'-I{temp}',
            f'-I{ref}/src/common/sdk/nvidia/inc',f'-I{ref}/src/common/inc',str(fixture),'-o',str(temp/'fixture')],check=True)
        vendor=json.loads(subprocess.check_output([str(temp/'fixture')],text=True))
    proc=subprocess.run(['cargo','run','--quiet','-p','nv-rs-core','--example','gsp_channel_probe'],
                        cwd=root,input=vendor['input_hex'],text=True,capture_output=True)
    if proc.returncode:raise RuntimeError(proc.stderr)
    rows=proc.stdout.splitlines();layout=json.loads(rows[0])
    checks=dict(compiled_layout=layout==vendor['layout'],
                r620_caller_prefix=rows[1]==vendor['expected_hex'],
                legacy_caller_prefix=rows[2]==vendor['expected_hex'])
    files=[fixture,source,root/'src/nvidia/src/gpu/gsp_channel.rs',root/'src/nvidia/examples/gsp_channel_probe.rs',
           ref/'src/common/sdk/nvidia/inc/alloc/alloc_channel.h']
    result=dict(passed=all(checks.values()),checks=checks,reference=vendor,
        compiled_rust_layout=layout,extracted_vendor_body_sha256=hashlib.sha256(body.encode()).hexdigest(),
        sources=[dict(path=str(p),sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in files],
        scope='14 layout facts and full zero-initialized RPC prefix from actual vendor assignments; caller ABI translation. No GPU/module/firmware execution.')
    args.output.write_text(json.dumps(result,indent=2)+'\n')
    if not result['passed']:raise ValueError(checks)
    print('R620 channel layout and both caller-prefix translations match NVIDIA')


if __name__=='__main__':main()
