#!/usr/bin/env python3
"""Compare the actual R620 MSGQ library to the candidate's compiled Rust helpers.
Only local CPU code runs. Hardware registers and nvport are explicit test stubs.
"""
import argparse
import hashlib
import json
from pathlib import Path
import random
import re
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--nvidia', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    reference = args.nvidia.resolve()
    if not re.search(r'^NVIDIA_VERSION\s*:?=\s*620\.85\.02\s*$', (reference / 'version.mk').read_text(), re.M):
        raise ValueError('Requires the selected 620.85.02 reference')
    cpu_source = reference / 'src/nvidia/src/kernel/gpu/gsp/message_queue_cpu.c'
    defaults = [int(re.search(r'const NvLength default' + kind + r'QueueSize\s*=\s*(0x[0-9a-fA-F]+)', cpu_source.read_text())[1], 16)
                for kind in ['Command', 'Status']]
    command, status = defaults
    cases = []
    rng = random.Random(6208502)
    for direction in [0, 1]:
        for count in [63, 127]:
            locals_ = [0, 1, count - 1, count, 2 * count, 1000, 0xffffffff, 0xfffffffe,
                       0xffffffff - count, *[rng.getrandbits(32) for _ in range(40)]]
            for local in locals_:
                for pending in [0, 1, count - 1, count]:
                    cached = (local - pending if direction == 0 else local + pending) & 0xffffffff
                    for observed in [cached, 0, local, (local - 1) & 0xffffffff,
                                     (local + 1) & 0xffffffff, rng.getrandbits(32)]:
                        cases.append((direction, count, observed, local, cached))
    stdin = ''.join(' '.join(map(str, case)) + '\n' for case in cases)
    msgq_source = reference / 'src/nvidia/src/libraries/msgq/msgq.c'
    fixture = root / 'tools/msgq_620_fixture.c'
    with tempfile.TemporaryDirectory(prefix='msgq-620-oracle-') as tmp:
        temp = Path(tmp)
        (temp / 'nvport').mkdir()
        (temp / 'core').mkdir()
        (temp / 'core/core.h').write_text('#pragma once\n#include "nvtypes.h"\ntypedef struct OBJGPU { NvU32 observed; } OBJGPU;\n')
        (temp / 'nvport/nvport.h').write_text(r'''
#include <assert.h>
#include <string.h>
#include <stdatomic.h>
static inline void portMemSet(void *d, int c, size_t n) { memset(d,c,n); }
static inline void portMemCopy(void *d, size_t max, const void *s, size_t n) { assert(n<=max); memcpy(d,s,n); }
#define portAtomicMemoryFenceFull() atomic_thread_fence(memory_order_seq_cst)
#define portAtomicMemoryFenceStore() atomic_thread_fence(memory_order_release)
#define portAtomicMemoryFenceLoad() atomic_thread_fence(memory_order_acquire)
''')
        includes = [temp, *[reference / p for p in ['src/common/sdk/nvidia/inc', 'src/common/inc', 'src/nvidia/inc/libraries']]]
        subprocess.run(['gcc', '-std=c11', '-Wall', '-Wextra', '-Werror', f'-DCOMMAND_BYTES={command}',
                        *[f'-I{p}' for p in includes], str(fixture), str(msgq_source), '-o', str(temp / 'fixture')], check=True)
        vendor = subprocess.run([str(temp / 'fixture')], input=stdin, text=True, capture_output=True, check=True).stdout.splitlines()
    proc = subprocess.run(['cargo', 'run', '--quiet', '-p', 'nv-rs-core', '--example', 'msgq_620_probe'],
                          cwd=root, input=stdin, text=True, capture_output=True)
    if proc.returncode:
        raise RuntimeError(proc.stderr)
    candidate = proc.stdout.splitlines()
    geometry = list(map(int, candidate.pop(0).split()))
    data_pages = (command + status) // 4096
    pte_bytes = ((data_pages * 8 + 4095) // 4096) * 4096
    expected = [command, status, command // 4096 - 1, status // 4096 - 1,
                data_pages + pte_bytes // 4096, command + status + pte_bytes]
    if geometry != expected or len(vendor) != len(cases) + 1 or len(candidate) != len(vendor):
        raise ValueError('Queue geometry or output length mismatch')
    for i, (left, right) in enumerate(zip(vendor, candidate)):
        if left != right:
            raise ValueError(f'Mismatch at {"descriptor" if i == 0 else cases[i-1]}: vendor={left}; candidate={right}')
    sources = [cpu_source, msgq_source, fixture, root / 'src/nvidia/examples/msgq_620_probe.rs',
               root / 'src/nvidia/src/gpu/ga10x_gsp.rs', reference / 'src/nvidia/inc/libraries/msgq/msgq_priv.h']
    receipt = dict(passed=True, native_counter_cases=len(cases), command_header_hex=vendor[0], geometry=geometry,
                   command_bytes=command, status_bytes=status, source_version='620.85.02',
                   sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in sources],
                   scope='CPU differential execution of actual NVIDIA msgq.c versus candidate Rust helpers; fake MMIO, no GPU, firmware or live transport qualification')
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(receipt, indent=2) + '\n')
    print(f'MSGQ v2 descriptor and {len(cases)} counter cases match NVIDIA; hardware unqualified')


if __name__ == '__main__':
    main()
