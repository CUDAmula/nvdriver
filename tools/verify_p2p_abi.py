#!/usr/bin/env python3
"""Compile pinned NVIDIA P2P headers and verify candidate ABI constants/layouts.
Host-only; the matching Rust behavior tests must also pass. No device access.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--nvidia', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    if not re.search(r'^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$', (args.nvidia / 'version.mk').read_text(), re.M):
        raise ValueError('Requires pinned NVIDIA 620.85.02 headers')
    fixture = Path(__file__).with_name('p2p_abi_fixture.c')
    includes = ['src/common/sdk/nvidia/inc', 'src/common/inc', 'src/nvidia/interface']
    with tempfile.TemporaryDirectory(prefix='p2p-abi-') as tmp:
        executable = Path(tmp) / 'fixture'
        subprocess.run(['gcc', '-std=c11', '-Wall', '-Wextra', '-Werror',
                        *[f'-I{args.nvidia / p}' for p in includes], str(fixture), '-o', str(executable)], check=True)
        actual = json.loads(subprocess.check_output([str(executable)], text=True))
    expected = dict(matrix_bytes=1352, v2_bytes=8348, v1_bytes=176,
                    p2pCaps=72, a2bOptimalReadCes=328, a2bOptimalWriteCes=584,
                    b2aOptimalReadCes=840, b2aOptimalWriteCes=1096,
                    p2pCapsStatus=144, busPeerIds=156, busEgmPeerIds=4252,
                    status_count=9, bar1_rw_caps=0x2043, prop_bit=4, atomics_bit=16,
                    read_mask=3, write_mask=48, atomics_mask=768,
                    atomics_enable=256, atomics_default=512,
                    disabled=4, unsupported=5, not_ready=6,
                    directory_set_bytes=32, directory_unset_bytes=8, disable_channels_bytes=536,
                    set_cmd=0x801813, unset_cmd=0x801814, disable_cmd=0x2080110b, disable_limit=64,
                    numEntries=8, flags=12, hVASpace=16, chId=20, subDeviceId=24, pasid=28,
                    numChannels=4, hClientList=24, hChannelList=280, directory_sysmem_flags=9,
                    retainer_class=0xc574, retainer_params_bytes=8)
    sources = [fixture, args.nvidia / 'src/common/sdk/nvidia/inc/ctrl/ctrl0000/ctrl0000system.h',
               args.nvidia / 'src/nvidia/interface/nvrm_registry.h',
               *[args.nvidia / ('src/common/sdk/nvidia/inc/'+f) for f in ['ctrl/ctrl0080/ctrl0080dma.h', 'ctrl/ctrl2080/ctrl2080fifo.h', 'class/clc574.h']]]
    result = dict(passed=actual == expected, fields=len(expected), actual=actual,
                  expected=expected, scope='C header ABI oracle; no live mapping or P2P qualification',
                  sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in sources])
    args.output.write_text(json.dumps(result, indent=2) + '\n')
    if actual != expected:
        raise ValueError('P2P header ABI differs from candidate constants/layouts')
    print(f'Matched {len(expected)} P2P ABI values against NVIDIA headers')


if __name__ == '__main__':
    main()
