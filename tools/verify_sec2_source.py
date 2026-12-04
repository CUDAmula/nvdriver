#!/usr/bin/env python3
"""Audit exact R620 SEC2 class availability and construction ABI without a GPU."""
import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', required=True, type=Path)
p.add_argument('--output', required=True, type=Path)
a = p.parse_args()
r = a.reference
if not re.search(r'^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$', (r/'version.mk').read_text(), re.M):
    raise ValueError('Requires pinned R620.178.04 source')
eng = r/'src/nvidia/generated/g_eng_desc_nvoc.h'
prelude = r/'src/nvidia/inc/libraries/nvoc/prelude.h'
class_table = r/'src/nvidia/generated/g_gpu_class_list.c'
access = r/'src/nvidia/generated/g_gpu_access_nvoc.h'
macros = []
for source, names in [(access, ['SF_SHIFT']), (prelude, ['classId']), (eng, ['ENGDESC_CLASS', 'ENGDESC_INST', 'MKENGDESC', '__nvoc_class_id_OBJSEC2', 'ENG_CLASS_SEC2', 'ENG_SEC2'])]:
    for name in names:
        match = re.search(r'^#define '+name+r'(?=\s|\()[^\n]*(?:\\\n[^\n]*)*', source.read_text(), re.M)
        if not match:
            raise ValueError('Missing engine macro '+name)
        # Preserve the original continuation lines (regex first line is greedy).
        lines = source.read_text()[match.start():].splitlines()
        definition = [lines[0]]
        for line in lines[1:]:
            if not definition[-1].endswith('\\'):
                break
            definition.append(line)
        macros.append('\n'.join(definition))
fixture = Path(__file__).with_name('sec2_context_abi.c')
with tempfile.TemporaryDirectory(prefix='r620-sec2-') as tmp:
    tmp = Path(tmp)
    (tmp/'sec2_engine_macros.inc').write_text('\n'.join(macros)+'\n')
    subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-I'+str(tmp),
                    *['-I'+str(r/x) for x in ['src/common/sdk/nvidia/inc', 'src/common/inc']],
                    str(fixture), '-o', str(tmp/'oracle')], check=True)
    actual = json.loads(subprocess.check_output([str(tmp/'oracle')], text=True))
expected = dict(class_id=0xcba2, eng_desc=0x28c40800, nv2080_engine=0x26,
    falcon_info_bytes=20, query_bytes=0x504, query_limit=64, query_command=0x208001b0,
    eng_desc_offset=0, ctx_attr_offset=4, ctx_size_offset=8, addr_list_offset=12,
    register_base_offset=16, table_offset=4, promote_command=0x2080012b,
    promote_bytes=0x230, entry_bytes=32, entry_limit=16, engine=0, client=4,
    chid=8, channel_client=12, channel=16, virt_memory=20, virt_address=24,
    size=32, count=40, entries=48, entry_physical=0, entry_virtual=8,
    entry_size=16, entry_attr=24, entry_id=28, entry_initialize=30,
    entry_nonmapped=31, vidmem_uncached=4)
assert actual == expected, (actual, expected)
classes = {}
for match in re.finditer(r'gpuGetEngClassDescriptorList_(\w+)\([^{}]*\)\s*\{(.*?)\n\}', class_table.read_text(), re.S):
    classes[match[1]] = 'HOPPER_SEC2_WORK_LAUNCH_A' in match[2]
assert len(classes) == 35, classes
assert not any(classes[g] for g in classes if g.startswith(('TU', 'GA', 'AD')))
assert all(classes[g] for g in classes if g.startswith(('GH', 'GB')))
assert not classes['TU106'] and not classes['GA104']
resource_list = r/'src/nvidia/src/kernel/rmapi/resource_list.h'
sec2_entries = [entry for entry in re.findall(r'RS_ENTRY\((.*?)\n\)',resource_list.read_text(),re.S) if re.search(r'/\* Internal Class\s*\*/ Sec2Context,',entry)]
assert len(sec2_entries) == 1 and 'HOPPER_SEC2_WORK_LAUNCH_A' in sec2_entries[0]
files = [fixture, Path(__file__).resolve(), eng, prelude, access, class_table, resource_list,
    *[r/x for x in ['version.mk', 'src/common/sdk/nvidia/inc/class/clcba2.h',
    'src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080gpu.h',
    'src/nvidia/src/kernel/gpu/sec2/sec2_context.c',
    'src/nvidia/src/kernel/gpu/falcon/kernel_falcon.c',
    'src/nvidia/src/kernel/gpu/falcon/kernel_falcon_ctrl.c',
    'src/nvidia/src/kernel/gpu/fifo/kernel_channel.c',
    'src/nvidia/inc/kernel/gpu/gpu_engine_type.h',
    'src/nvidia/inc/kernel/gpu/falcon/falcon_common.h',
    'src/nvidia/src/kernel/gpu/sec2/arch/ampere/kernel_sec2_ga102.c',
    'src/nvidia/src/kernel/rmapi/nv_gpu_ops.c']]]
a.output.write_text(json.dumps(dict(passed=True, abi_fields=len(expected), actual=actual,
    class_tables=classes, engine_macros=macros, sec2_resource_entries=len(sec2_entries),
    sources=[dict(source_file=str(f),sha256=hashlib.sha256(f.read_bytes()).hexdigest()) for f in files],
    limitations='Published class lists/host ABI only. No closed firmware or binary capability oracle; no native construction/physical proof. Legacy0x95a1 exists in portable private tables but not in this published resource list. ENG_SEC2 macros extracted verbatim to avoid unrelated NVOC/core dependencies.'),indent=2)+'\n')
print(f'R620 SEC2: {len(expected)} ABI values and {len(classes)} class tables verified; TU106/GA104 have no published work-launch class')
