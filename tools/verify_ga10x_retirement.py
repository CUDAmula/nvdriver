#!/usr/bin/env python3
"""Run actual GA10x retirement methods with scripted firmware/PCI/DMA boundaries."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    fixture = root / 'tests/file-cleanup/ga10x_retirement_fixture.rs'
    specs = [
        ('ga10x_gsp.rs', 'Ga10xGsp', ['unload', 'fini']),
        ('ga10x_objects.rs', 'SysPool', ['close_after_dma_stop']),
        ('ga10x.rs', 'Ga10xGpu', ['teardown']),
    ]
    parts, sources, extracted = [], [fixture, Path(__file__).resolve()], []
    for filename, typename, names in specs:
        source = root / 'src/nvidia/kernel' / filename
        code = source.read_text()
        methods = []
        for name in names:
            match = re.search(r'^    (?:pub )?(?:unsafe )?fn ' + name +
                              r'\([^{}]*?\{.*?^    \}', code, re.M | re.S)
            if not match:
                raise ValueError('Missing production method: ' + typename + '::' + name)
            methods.append(match[0])
            extracted.append(typename + '::' + name)
        parts.append('impl ' + typename + ' {\n' + '\n'.join(methods) + '\n}')
        sources.append(source)
    code = (root / 'src/nvidia/kernel/ga10x.rs').read_text()
    for name in ['MAX_GPUS', 'FREE', 'BOOTING', 'ACTIVE', 'ENDING', 'QUARANTINED', 'CACHE_STOP_BIT', 'CACHE_OWNERS']:
        match = re.search(r'^const ' + name + r':[^;]+;', code, re.M)
        if not match:
            raise ValueError('Missing slot constant: ' + name)
        parts.append(match[0])
    for pattern in [r'^struct Slot \{.*?^\}', r'^const EMPTY: Slot = Slot \{.*?^\};',
                    r'^static SLOTS:[^\n]+;', r'^static NEXT_EPOCH:[^\n]+;', r'^static CACHE_LIFETIMES:.*?;\s*$']:
        match = re.search(pattern, code, re.M | re.S)
        if not match:
            raise ValueError('Missing production slot state: ' + pattern)
        parts.append(match[0])
    functions = ['reserve_epoch', 'mapping_epoch', 'flush_epoch', 'stopped_epoch_matches', 'reserve_cache_lifetime', 'record_cache_stop', 'cache_stop_confirmed', 'end', 'end_all', 'nv_rs_ga10x_retry_retire']
    for name in functions:
        match = re.search(r'^(?:pub\(crate\) |pub )?(?:unsafe extern "C" )?fn ' + name +
                          r'\([^{}]*?\{.*?^\}', code, re.M | re.S)
        if not match:
            raise ValueError('Missing production retirement function: ' + name)
        parts.append(match[0])
    with tempfile.TemporaryDirectory(prefix='ga10x-retirement-') as tmp:
        tmp = Path(tmp)
        (tmp / 'ga10x_retirement_production.inc').write_text('\n'.join(parts) + '\n')
        (tmp / fixture.name).write_bytes(fixture.read_bytes())
        subprocess.run([args.rustc, '--edition=2024', '-D', 'warnings',
                        str(tmp / fixture.name), '-o', str(tmp / 'fixture')], check=True)
        output = subprocess.check_output([str(tmp / 'fixture')], text=True)
    receipt = dict(
        passed=True, extracted_methods=extracted, extracted_functions=functions, output=output.strip(),
        sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest())
                 for p in sources],
        scope='Actual Rust firmware unload, DMA retirement, private-pool close, GPU teardown and slot retirement functions. Scripted firmware, MMIO, PCI, DMA and heap boundaries. Includes runtime epochs and incoming/post-stop UVM boundaries. No physical stop/drain, C removal or module-lifetime qualification.')
    args.output.write_text(json.dumps(receipt, indent=2) + '\n')
    print(output, end='')


if __name__ == '__main__':
    main()
