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
    with tempfile.TemporaryDirectory(prefix='ga10x-retirement-') as tmp:
        tmp = Path(tmp)
        (tmp / 'ga10x_retirement_production.inc').write_text('\n'.join(parts) + '\n')
        (tmp / fixture.name).write_bytes(fixture.read_bytes())
        subprocess.run([args.rustc, '--edition=2024', '-D', 'warnings',
                        str(tmp / fixture.name), '-o', str(tmp / 'fixture')], check=True)
        output = subprocess.check_output([str(tmp / 'fixture')], text=True)
    receipt = dict(
        passed=True, extracted_methods=extracted, output=output.strip(),
        sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest())
                 for p in sources],
        scope='Actual Rust firmware unload, DMA retirement, private-pool close and GPU teardown methods. Scripted firmware, MMIO, PCI, DMA and heap boundaries. No physical stop/drain, peer retirement, C removal or module-lifetime qualification.')
    args.output.write_text(json.dumps(receipt, indent=2) + '\n')
    print(output, end='')


if __name__ == '__main__':
    main()
