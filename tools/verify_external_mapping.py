#!/usr/bin/env python3
"""Compile the actual external-map transaction, page walker and native pin helpers."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from verify_tlb_retirement import extract


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--output', type=Path, required=True)
    ap.add_argument('--cargo', default='cargo')
    ap.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
    args = ap.parse_args()
    root = Path(__file__).resolve().parent.parent
    # Cargo provides exact dependency paths, including the Rust 1.100 layout.
    build = subprocess.check_output([args.cargo, 'build', '-p', 'nv-rs-core', '--lib', '--message-format=json'], cwd=root, text=True)
    libs = {}
    for line in build.splitlines():
        item = json.loads(line)
        if item.get('reason') == 'compiler-artifact':
            for filename in item.get('filenames', []):
                if filename.endswith('.rlib'):
                    libs[item['target']['name']] = Path(filename)
    sources = [Path(__file__).resolve(), root / 'tools/verify_tlb_retirement.py', root / 'tests/file-cleanup/external_mapping_fixture.rs', root / 'src/nvidia/kernel/uvm_node.rs', root / 'src/nvidia/kernel/rmapi_node.rs', root / 'src/nvidia/kernel/kernel_vec.rs', root / 'src/nvidia/src/rmapi/memory.rs', root / 'src/nvidia/src/uvm/external_map.rs']
    uvm = sources[3].read_text()
    rm = sources[4].read_text()
    names = ['map_peer_bar1', 'write_external_pte', 'map_external_pages', 'free_children', 'nv_rs_uvm_retire_gpu_locked', 'retain_gpu_registration', 'release_gpu_registration', 'finish_file_gpu_registrations']
    methods = ['map_external', 'unmap_external', 'retain_gpu', 'release_gpu']
    rm_names = ['retain_uvm_memory', 'clone_uvm_memory', 'release_uvm_memory', 'visit_video_range', 'lookup_memory', 'uvm_gpu_epoch', 'uvm_flush_epoch_matches']
    with tempfile.TemporaryDirectory(prefix='external-mapping-') as td:
        td = Path(td)
        parts = []
        for name in ['PtPage', 'ExternalMapping', 'GpuRegistration', 'SysmemPageTree']:
            struct = re.search(r'^struct '+name+r' \{.*?^\}', uvm, re.M | re.S)[0]
            parts.append(('#[derive(Clone, Copy)]\n' if name != 'SysmemPageTree' else '')+struct)
        parts.append(re.search(r'^impl SysmemPageTree \{.*?^\}', uvm, re.M | re.S)[0])
        parts.append(re.search(r'^static mut GPU_REGISTRATIONS:.*?;', uvm, re.M)[0])
        parts += [extract(uvm, n) for n in names]
        parts.append(extract(uvm, 'find_tree_mut').replace('fn find_tree_mut(', 'fn global_find_tree_mut('))
        parts.append('impl Backend {\n'+'\n'.join(extract(uvm, n, '    ', True) for n in methods)+'\n}')
        (td/'uvm.inc').write_text('\n'.join(parts))
        (td/'rm.inc').write_text('\n'.join(extract(rm,n) for n in rm_names))
        (td/'kernel_vec.rs').write_bytes(sources[5].read_bytes())
        # Required OS trait operations are deliberately unavailable except releases.
        trait = sources[6].read_text().split('pub trait OsMemory {',1)[1].split('\n}\n',1)[0]
        funcs = re.findall(r'    fn \w+\([^{};]*?(?:->[^{};]+)?;', trait, re.S)
        impl = []
        for fn in funcs:
            name = re.search(r'fn (\w+)', fn)[1]
            body = 'unreachable!("unused OS boundary")'
            if name in ['free_pages', 'unlock_user_pages', 'unregister_user_pages', 'kernel_unmap', 'flush_gpu_cache']:
                body = 'event("'+name+'");'
            impl.append(fn[:-1]+' { '+body+' }')
        (td/'os.inc').write_text('#[allow(unused_variables)]\nimpl OsMemory for KernelOs {\n'+'\n'.join(impl)+'\n}')
        (td/'fixture.rs').write_bytes(sources[2].read_bytes())
        command = [args.rustc, '--edition=2024', '-D', 'warnings', str(td/'fixture.rs'), '-o', str(td/'fixture')]
        for name in ['nv_rs_core', 'nv_rs_abi']:
            command += ['--extern', name+'='+str(libs[name])]
        for directory in sorted({str(p.parent) for p in libs.values()}):
            command += ['-L', 'dependency='+directory]
        subprocess.run(command, check=True)
        output = subprocess.check_output([str(td/'fixture')], text=True)
    receipt = dict(passed=True, output=output.strip(), production_functions=names+methods+rm_names,
                   production_impl='complete SysmemPageTree and KernelVec; linked native memory Table and MappingRange',
                   boundaries='Scripted PCI/BAR1, MMIO flush, DMA translation and OS pages. Includes incoming-map/kept-tree retirement with runtime epochs, file-owner lookup, duplicate GPU references and file-scoped unregister/abandonment. No hardware, concurrency or complete GPU-removal proof.',
                   sources=[dict(path=str(p), bytes=p.stat().st_size, sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in sources])
    args.output.write_text(json.dumps(receipt, indent=2)+'\n')
    print(output, end='')


if __name__ == '__main__':
    main()
