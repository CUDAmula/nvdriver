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
    rust_names = ['sec2_native_alloc_status', 'find', 'find_root', 'add', 'finish_reservation', 'client_pending',
                  'pending_pre', 'ensure_client', 'alloc_device_mirror', 'post_alloc_failed',
                  'post_dup_object', 'duplicate_mirror', 'is_ga10x_ambiguous_staged',
                  'private_uvm_source_ready', 'private_uvm_alloc_device', 'private_uvm_alloc_subdevice', 'alloc_subdevice_mirror', 'private_uvm_duplicate',
                  'private_uvm_duplicate_channel_object', 'private_uvm_alloc_channel_retainer', 'private_uvm_retained_channel', 'private_uvm_channel_source', 'private_uvm_stop_channel', 'ga10x_page_directory',
                  'private_uvm_object_pending', 'private_uvm_root_pending', 'private_uvm_free_leaf', 'private_uvm_free_root',
                  'private_uvm_bind_resources', 'private_uvm_acquire_resources','resource_runtime','private_uvm_resource_info','private_uvm_resource_span','private_uvm_resources_publishing','private_uvm_release_resources','resource_subtree_held', 'drop_subtree', 'drop_client', 'free_client', 'free_client_on_gpu',
                  'free_memory_users', 'prepare_object_free', 'free_mirrored_object',
                  'needs_preflight', 'sync_gpu', 'close', 'prepare_gpu_close']
    for name in rust_names:
        match = re.search(r'^(?:pub\(crate\) )?fn ' + name + r'\([^{}]*?\{.*?^\}', rust_code, re.M | re.S)
        if not match:
            raise ValueError('Missing production Rust function: ' + name)
        rust_parts.append(match[0])
    post_alloc = re.search(r'^fn post_alloc\([^{}]*?\{.*?^\}', rust_code, re.M | re.S)[0]
    if 'if let Some(st) = sec2_native_alloc_status(client, parent, class) {\n        return Some(st);\n    }' not in post_alloc:
        raise ValueError('Native SEC2 allocation bypasses constructor guard')
    empty = re.search(r'^const EMPTY: Mirror = Mirror \{.*?^\};', rust_code, re.M | re.S)
    if not empty:
        raise ValueError('Missing production empty mirror')
    rust_parts.append(empty[0])
    object_source = root / 'src/nvidia/kernel/ga10x_objects.rs'
    object_code = object_source.read_text()
    vas = re.search(r'^struct Vas \{.*?^\}', object_code, re.M | re.S)
    if not vas:
        raise ValueError('Missing production VA alias type')
    rust_parts.append(vas[0])
    chan = re.search(r'^struct Chan \{.*?^\}', object_code, re.M | re.S)
    if not chan: raise ValueError('Missing production channel record')
    rust_parts.append('#[derive(Clone, Copy)]\n'+chan[0])
    reply_code = (root/'src/nvidia/src/gpu/gsp_reply.rs').read_text()
    promotion = re.search(r'^pub enum PromotionState \{.*?^\}',reply_code,re.M|re.S)
    rust_parts.append('#[derive(Clone, Copy)]\n'+promotion[0])
    vas_parts = []
    for name in ['vas_dup', 'vas_release', 'release_unreferenced_root', 'directory_channel_list','update_page_directory','set_page_directory','unset_page_directory']:
        match = re.search(r'^(?:pub\(crate\) )?fn ' + name + r'\([^{}]*?\{.*?^\}', object_code, re.M | re.S)
        if not match:
            raise ValueError('Missing production VA alias function: ' + name)
        vas_parts.append(match[0])
    core_node = root / 'src/nvidia/src/rmapi/node.rs'
    status_offset = re.search(r'^pub fn status_offset\([^{}]*?\{.*?^\}', core_node.read_text(), re.M | re.S)
    escape_source = root / 'src/nvidia/src/rmapi/escape.rs'
    escape_constants = re.findall(r'^pub const [A-Z0-9_]+: u32 = [^;]+;', escape_source.read_text(), re.M)
    reply_source = root / 'src/nvidia/src/gpu/gsp_reply.rs'
    ambiguous = re.search(r'^pub fn ambiguous\([^{}]*?\{.*?^\}', reply_source.read_text(), re.M | re.S)
    if not status_offset or not ambiguous:
        raise ValueError('Missing actual status-offset or publication classification')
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
    if 'post_alloc_failed(node, os, owner, client, object);' not in rust_code:
        raise ValueError('Allocation post path bypasses retained native ownership')
    with tempfile.TemporaryDirectory(prefix='rmapi-close-') as tmp:
        tmp = Path(tmp)
        resource_code=(root/'src/nvidia/kernel/ga10x_resources.rs').read_text()
        api=[re.search(r'^pub\(crate\) const MAX_RESOURCES:.*?;',resource_code,re.M)[0]]
        for name in ['Metadata','ResourceSet','ResourceKey']:
            api.append('#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n'+re.search(r'^pub\(crate\) struct '+name+r' \{.*?^\}',resource_code,re.M|re.S)[0])
        api.append('#[derive(Clone, Copy, PartialEq, Eq)]\n'+re.search(r'^pub\(crate\) enum Retirement \{.*?^\}',resource_code,re.M|re.S)[0])
        (tmp/'resources_api.inc').write_text('\n'.join(api))
        (tmp / 'rmapi_close_production.inc').write_text('\n'.join(parts) + '\n')
        subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-g', '-O1',
                        '-fsanitize=address,undefined', '-I' + str(tmp),
                        '-I' + str(root / 'kernel-open/nvidia'), str(fixture),
                        '-o', str(tmp / 'fixture')], check=True)
        output = subprocess.check_output([str(tmp / 'fixture')], text=True)
        (tmp / 'gsp_close_production.inc').write_text('\n'.join(rust_parts) + '\n')
        (tmp / 'vas_alias_production.inc').write_text('\n'.join(vas_parts) + '\n')
        (tmp / 'status_offset_production.inc').write_text('mod escape {\n' + '\n'.join(escape_constants) + '\n}\n' + status_offset[0])
        (tmp / 'ambiguous_production.inc').write_text(ambiguous[0])
        (tmp / 'gsp_close_fixture.rs').write_bytes(rust_fixture.read_bytes())
        subprocess.run([args.rustc, '--edition=2024', '-D', 'warnings',
                        str(tmp / 'gsp_close_fixture.rs'), '-o', str(tmp / 'rust-fixture')], check=True)
        output += subprocess.check_output([str(tmp / 'rust-fixture')], text=True)
    paths = [source, root / 'kernel-open/nvidia/file_cleanup.h', fixture,
             root / "src/nvidia/kernel/ga10x_resources.rs", rust_source, rust_fixture, channel_source, node_source, object_source,
             core_node, escape_source, reply_source, Path(__file__).resolve()]
    receipt = dict(passed=True, extracted_functions=names, output=output.strip(),
                   extracted_rust_functions=rust_names,
                   sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in paths],
                   scope='Actual C close callbacks/context under ASan/UBSan; actual Rust close/free, pending admission, client creation and duplicate ownership helpers plus private VA alias reservation/release. Native object/server metadata, GPU tables, physical backing release, firmware and OS boundaries are scripted. No GPU DMA, native dependency-tree behavioral oracle, concurrency or complete removal/teardown qualification.')
    args.output.write_text(json.dumps(receipt, indent=2) + '\n')
    print(output, end='')


if __name__ == '__main__':
    main()
