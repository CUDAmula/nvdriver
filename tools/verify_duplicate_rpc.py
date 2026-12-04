#!/usr/bin/env python3
"""Exercise the actual staged duplicate wrapper and decoder with scripted transport."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--output', required=True, type=Path)
    ap.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
    args = ap.parse_args()
    root = Path(__file__).resolve().parent.parent
    wrapper = root / 'src/nvidia/kernel/ga10x.rs'
    reply = root / 'src/nvidia/src/gpu/gsp_reply.rs'
    protocol = root / 'src/nvidia/src/gpu/ga10x_gsp.rs'
    fixture = root / 'tests/file-cleanup/dup_rpc_fixture.rs'
    method = re.search(r'^    pub fn rm_dup_object_staged\([^{}]*?\{.*?^    \}', wrapper.read_text(), re.M | re.S)
    if not method:
        raise ValueError('Missing production staged duplicate wrapper')
    decoders = []
    for name in ['dup_reply', 'fixed_reply']:
        match = re.search(r'^(?:pub )?fn ' + name + r'\([^{}]*?\{.*?^\}', reply.read_text(), re.M | re.S)
        if not match:
            raise ValueError('Missing production reply decoder: ' + name)
        decoders.append(match[0])
    with tempfile.TemporaryDirectory(prefix='duplicate-rpc-') as tmp:
        tmp = Path(tmp)
        for path, name, output in [
                (wrapper, 'DUP_OBJECT_PAYLOAD_BYTES', 'dup_size_production.inc'),
                (protocol, 'DUP_OBJECT', 'dup_function_production.inc'),
                (reply, 'DUP_BYTES', 'dup_reply_size_production.inc')]:
            constant = re.search(r'^\s*(?:pub )?const ' + name + r': (?:u32|usize) = [^;]+;', path.read_text(), re.M)
            if not constant:
                raise ValueError('Missing production constant: ' + name)
            (tmp / output).write_text(constant[0].strip() + '\n')
        (tmp / 'dup_rpc_production.inc').write_text('impl Ga10xGpu {\n' + method[0] + '\n}\n')
        (tmp / 'dup_reply_production.inc').write_text('\n'.join(decoders))
        (tmp / 'fixture.rs').write_bytes(fixture.read_bytes())
        subprocess.run([args.rustc, '--edition=2024', '-D', 'warnings', str(tmp / 'fixture.rs'),
                        '-o', str(tmp / 'fixture')], check=True)
        output = subprocess.check_output([str(tmp / 'fixture')], text=True)
    paths = [wrapper, reply, protocol, fixture, Path(__file__).resolve()]
    result = dict(passed=True, output=output.strip(),
                  extracted_functions=['Ga10xGpu::rm_dup_object_staged', 'dup_reply', 'fixed_reply'],
                  sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in paths],
                  scope='Actual kernel duplicate encoder/staged wrapper and reply decoders. Scratch allocation, firmware transport and primitive byte reads/writes are scripted. No real firmware, concurrent execution or physical lifetime qualification.')
    args.output.write_text(json.dumps(result, indent=2) + '\n')
    print(output, end='')


if __name__ == '__main__':
    main()
