#!/usr/bin/env python3
"""Exercise actual boot allocation ordering with dirty CPU-only DMA backing."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--rustc', default='rustc')
    p.add_argument('--core-rlib', type=Path, required=True)
    args = p.parse_args()
    root = Path(__file__).resolve().parents[1]
    source = root / 'src/nvidia/kernel/ga10x_gsp.rs'
    fixture = root / 'tests/file-cleanup/boot_monitor_fixture.rs'
    method = re.search(r'^    fn libos_init\([^{}]*\{.*?^    \}', source.read_text(), re.M | re.S)
    if not method:
        raise ValueError('Production libos_init missing')
    with tempfile.TemporaryDirectory(prefix='boot-monitor-') as tmp:
        tmp = Path(tmp)
        (tmp / 'boot_monitor_production.inc').write_text('impl Ga10xGsp {\n' + method[0] + '\n}\n')
        (tmp / fixture.name).write_bytes(fixture.read_bytes())
        rlib = args.core_rlib.resolve()
        # Cargo 1.100 places intermediates under debug/build/<crate>/<hash>/out;
        # older Cargo uses debug/deps. Let rustc select exact metadata from the
        # supplied build's rlibs, without assuming either layout.
        dependencies = sorted(rlib.parent.rglob('*.rlib'))
        search = sorted({str(p.parent) for p in dependencies})
        subprocess.run([args.rustc, '--edition=2024', '-Dwarnings', str(tmp / fixture.name),
                        '--extern', 'nv_rs_core=' + str(rlib),
                        *[item for directory in search for item in ('-L', 'dependency=' + directory)],
                        '-o', str(tmp / 'fixture')], check=True)
        output = subprocess.check_output([str(tmp / 'fixture')], text=True)
    files = [source, fixture, Path(__file__).resolve(), root / 'src/nvidia/src/gpu/ga10x_gsp.rs',
             *dependencies]
    args.output.write_text(json.dumps(dict(passed=True, output=output.strip(),
        sources=[dict(path=str(f), sha256=hashlib.sha256(f.read_bytes()).hexdigest()) for f in files],
        scope='Actual libos_init and core serializers; scripted allocation/write/flush/MMIO. No hardware or firmware execution; firmware retirement is a separate fixture.'), indent=2) + '\n')
    print(output, end='')

if __name__ == '__main__':
    main()
