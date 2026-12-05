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
    ap.add_argument('--reference', type=Path)
    args = ap.parse_args()
    root = Path(__file__).resolve().parent.parent
    reference = args.reference or root.parent / 'reference/nvidia-620.85.02'
    vendor = reference / 'kernel-open/nvidia-uvm/uvm_map_external.c'
    status_header = reference / 'src/common/sdk/nvidia/inc/nvstatuscodes.h'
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
    sources.extend([vendor.resolve(), status_header.resolve()])
    names = ['map_peer_bar1', 'write_external_pte', 'map_external_pages', 'free_children', 'nv_rs_uvm_retire_gpu_locked', 'retain_gpu_registration', 'release_gpu_registration', 'finish_file_gpu_registrations', 'registered_gpu', 'registered_bar1_peers', 'disable_registered_peer_access', 'alloc_tree']
    methods = ['map_external', 'unmap_external', 'retain_gpu', 'release_gpu', 'disable_peer_access', 'create_gpu_va_space', 'set_page_directory', 'destroy_gpu_va_space']
    rm_names = ['retain_uvm_memory', 'clone_uvm_memory', 'release_uvm_memory', 'visit_video_range', 'lookup_memory', 'uvm_gpu_epoch', 'uvm_flush_epoch_matches', 'uvm_retain_native_gpu', 'uvm_release_native_gpu', 'uvm_release_native_gpu_after_stop', 'uvm_external_space', 'uvm_external_cache_policy', 'evict_gpu_cache']
    with tempfile.TemporaryDirectory(prefix='external-mapping-') as td:
        td = Path(td)
        vendor_code = vendor.read_text()
        start = vendor_code.index('static NV_STATUS set_ext_gpu_map_location(')
        policy = vendor_code[start:vendor_code.index('\n}', start)+2]
        oracle = r'''
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#define NV_STATUS_CODE(name, value, text) name = value,
enum {
#include "nvstatuscodes.h"
};
typedef uint32_t NV_STATUS;
typedef struct { int id; } uvm_gpu_t;
typedef struct { bool registered, peer; uvm_gpu_t *owner; } uvm_va_space_t;
typedef struct { bool egm, sysmem, fabricmem, deviceDescendant; } UvmGpuMemoryInfo;
typedef struct { uvm_gpu_t *owning_gpu; bool is_sysmem, is_egm, is_fabricmem; } uvm_ext_gpu_map_t;
#define UVM_ASSERT assert
static uvm_gpu_t *uvm_va_space_get_gpu_by_mem_info(uvm_va_space_t *va, const UvmGpuMemoryInfo *info) {
    (void)info; return va->registered ? va->owner : NULL;
}
static bool uvm_va_space_peer_enabled(uvm_va_space_t *va, uvm_gpu_t *mapping, uvm_gpu_t *owner) {
    (void)mapping; (void)owner; return va->peer;
}
''' + policy + r'''
int main(void) {
    puts("const VENDOR_LOCATION_CASES: [[u32; 5]; 16] = [");
    for (unsigned registered=0; registered<2; ++registered)
    for (unsigned video=0; video<2; ++video)
    for (unsigned local=0; local<2; ++local)
    for (unsigned peer=0; peer<2; ++peer) {
        uvm_gpu_t mapping={1}, remote={2};
        uvm_va_space_t va={registered, peer, local ? &mapping : &remote};
        UvmGpuMemoryInfo info={false, !video, false, true};
        uvm_ext_gpu_map_t map={0};
        NV_STATUS st=set_ext_gpu_map_location(&map, &va, &mapping, &info);
        if (st==NV_OK) assert(map.owning_gpu==va.owner && map.is_sysmem==!video);
        printf("[%u,%u,%u,%u,%u],\n",registered,video,local,peer,st);
    }
    puts("];");
    return 0;
}
'''
        (td/'location.c').write_text(oracle)
        subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-I', str(status_header.parent), str(td/'location.c'), '-o', str(td/'location')], check=True)
        location_cases = subprocess.check_output([str(td/'location')], text=True)
        (td/'location_oracle.inc').write_text(location_cases)
        parts = []
        for name in ['PtPage', 'ExternalMapping', 'GpuRegistration', 'SysmemPageTree']:
            struct = re.search(r'^struct '+name+r' \{.*?^\}', uvm, re.M | re.S)[0]
            parts.append(('#[derive(Clone, Copy)]\n' if name != 'SysmemPageTree' else '')+struct)
        parts.append(re.search(r'^impl SysmemPageTree \{.*?^\}', uvm, re.M | re.S)[0])
        parts.append(re.search(r'^static mut GPU_REGISTRATIONS:.*?;', uvm, re.M)[0])
        parts += [extract(uvm, n) for n in names]
        parts.append(extract(uvm, 'find_tree_mut').replace('fn find_tree_mut(', 'fn global_find_tree_mut('))
        parts.append(extract(uvm, 'find_tree').replace('fn find_tree(', 'fn global_find_tree('))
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
            if name == 'flush_gpu_cache':
                body += ' !WORLD.with(|w| w.borrow().native_cache_fail)'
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
                   vendor_location_cases=16, vendor_function='actual R620 set_ext_gpu_map_location body; GPU/registration lookup boundaries scripted; fabric/EGM excluded',
                   production_impl='complete SysmemPageTree and KernelVec; linked native memory Table and MappingRange',
                   boundaries='Scripted PCI/BAR1, cache/TLB completion, DMA translation, native VA metadata and OS pages. Includes incoming-map/kept-tree retirement with runtime epochs, file-owner lookup, duplicate GPU references, file-scoped unregister/abandonment and actual architecture cache policy. Turing cached-sysmem map, Ampere unmap/split/directory failure retention/retry, and post-stop bypass are exercised. No hardware, concurrency or complete GPU-removal proof.',
                   sources=[dict(path=str(p), bytes=p.stat().st_size, sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in sources])
    args.output.write_text(json.dumps(receipt, indent=2)+'\n')
    print(output, end='')


if __name__ == '__main__':
    main()
