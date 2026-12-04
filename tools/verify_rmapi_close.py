#!/usr/bin/env python3
"""Fault-inject the actual RM C close callbacks with mocked Rust/OS boundaries."""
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
    source = root / 'kernel-open/nvidia/rmapi_node.c'
    code = source.read_text()
    struct = re.search(r'^struct nv_rs_rmapi_file \{.*?^\};', code, re.M | re.S)
    if not struct:
        raise ValueError('Missing actual file context')
    parts = [struct[0]]
    names = ['nv_rs_rmapi_close_context', 'nv_rs_rmapi_destroy_context',
             'nv_rs_rmapi_context', 'nv_rs_rmapi_release']
    for name in names:
        match = re.search(r'^static [^;\n]*\b' + name + r'\([^;]*?\)\n\{.*?^\}', code, re.M | re.S)
        if not match:
            raise ValueError('Missing production function: ' + name)
        parts.append(match[0])
    fixture = root / 'tests/file-cleanup/rmapi_fixture.c'
    rust_source = root / 'src/nvidia/kernel/gsp_route.rs'
    rust_fixture = root / 'tests/file-cleanup/gsp_close_fixture.rs'
    rust_code = rust_source.read_text()
    mirror = re.search(r'^struct Mirror \{.*?^\}', rust_code, re.M | re.S)
    if not mirror:
        raise ValueError('Missing actual mirror')
    rust_parts = ['#[derive(Clone, Copy)]\n' + mirror[0]]
    rust_names = ['find', 'drop_subtree', 'drop_client', 'free_client', 'free_client_on_gpu',
                  'free_memory_users', 'prepare_object_free', 'free_mirrored_object',
                  'needs_preflight', 'sync_gpu', 'close', 'prepare_gpu_close']
    for name in rust_names:
        match = re.search(r'^(?:pub\(crate\) )?fn ' + name + r'\([^{}]*?\{.*?^\}', rust_code, re.M | re.S)
        if not match:
            raise ValueError('Missing production Rust function: ' + name)
        rust_parts.append(match[0])
    # Compile the actual RM_FREE branch, including status propagation and the
    # return which prevents native destruction. The remaining control dispatcher
    # depends on unrelated MMIO paths and stays outside this fixture.
    branch = re.search(r'^    if escape == 0x29 && top.len\(\) >= 16 \{.*?^    \}',
                       rust_code, re.M | re.S)
    if not branch:
        raise ValueError('Missing production RM_FREE preflight branch')
    rust_parts.append('fn free_pre(node: &mut Node, owner: u64, escape: u32, top: &mut [u8]) -> Option<i32> {\n'
                      + branch[0] + '\nNone\n}')
    channel_source = root / 'src/nvidia/src/gpu/gsp_channel.rs'
    channel = re.search(r'^pub const fn is_gsp_channel_class\([^{}]*?\{.*?^\}',
                        channel_source.read_text(), re.M | re.S)
    if not channel:
        raise ValueError('Missing production channel classification')
    rust_parts.append(channel[0])
    node_source = root / 'src/nvidia/kernel/rmapi_node.rs'
    if 'if crate::gsp_route::needs_preflight(escape) {' not in node_source.read_text():
        raise ValueError('RM execution bypasses the checked preflight predicate')
    with tempfile.TemporaryDirectory(prefix='rmapi-close-') as tmp:
        tmp = Path(tmp)
        (tmp / 'rmapi_close_production.inc').write_text('\n'.join(parts) + '\n')
        subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-g', '-O1',
                        '-fsanitize=address,undefined', '-I' + str(tmp),
                        '-I' + str(root / 'kernel-open/nvidia'), str(fixture),
                        '-o', str(tmp / 'fixture')], check=True)
        output = subprocess.check_output([str(tmp / 'fixture')], text=True)
        (tmp / 'gsp_close_production.inc').write_text('\n'.join(rust_parts) + '\n')
        (tmp / 'gsp_close_fixture.rs').write_bytes(rust_fixture.read_bytes())
        subprocess.run([args.rustc, '--edition=2024', '-D', 'warnings',
                        str(tmp / 'gsp_close_fixture.rs'), '-o', str(tmp / 'rust-fixture')], check=True)
        output += subprocess.check_output([str(tmp / 'rust-fixture')], text=True)
    paths = [source, root / 'kernel-open/nvidia/file_cleanup.h', fixture,
             rust_source, rust_fixture, channel_source, node_source, Path(__file__).resolve()]
    receipt = dict(passed=True, extracted_functions=names, output=output.strip(),
                   extracted_rust_functions=rust_names,
                   sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in paths],
                   scope='Actual C callbacks/context under ASan/UBSan and actual Rust close/free helpers, RM_FREE preflight branch, runtime admission predicate and mirror-subtree retirement. Native object/server metadata, GPU tables, private backing, firmware and OS boundaries are scripted. No GPU DMA, native dependency-tree behavioral oracle, concurrency or complete removal/teardown qualification.')
    args.output.write_text(json.dumps(receipt, indent=2) + '\n')
    print(output, end='')


if __name__ == '__main__':
    main()
