#!/usr/bin/env python3
"""Compile exact R620 descriptor/UVM headers independently of the Rust adapter."""
import argparse,hashlib,json,subprocess,tempfile,re
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--reference',type=Path,required=True);p.add_argument('--output',type=Path,required=True);a=p.parse_args();r=Path(__file__).resolve().parent.parent
assert '620.85.02' in (a.reference/'version.mk').read_text(), 'Requires exact620 headers'
fixture=r/'tools/channel_descriptor_abi.c';src=r/'src/nvidia/kernel/ga10x_resources.rs'
with tempfile.TemporaryDirectory(prefix='descriptor-abi-') as d:
 exe=Path(d)/'oracle';subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',*[f'-I{a.reference/x}' for x in ['src/common/sdk/nvidia/inc','src/common/inc','src/nvidia/interface']],str(fixture),'-o',str(exe)],check=True);actual=json.loads(subprocess.check_output([str(exe)],text=True))
expected=dict(metadata_bytes=80,gr_bytes=5136,falcon_bytes=80,ptes_bytes=1056,alignment=0,size=8,descriptor=16,page_count=24,phys_addr=32,buffer_type=40,aperture=44,kind=48,page_size=52,contiguous=56,global_=57,local=58,device_descendant=59,uuid=60,gr_client=0,gr_channel=4,gr_count=8,gr_buffers=16,falcon_client=0,falcon_channel=4,falcon_alignment=8,falcon_size=16,falcon_descriptor=24,falcon_page_count=32,falcon_phys_addr=40,falcon_aperture=48,falcon_kind=52,falcon_page_size=56,falcon_contiguous=60,falcon_device_descendant=61,falcon_uuid=62,ptes_client=0,ptes_channel=4,ptes_type=8,ptes_first=12,ptes_count=16,ptes_addresses=24,ptes_end=1048,max_resources=14,gr_limit=64,ptes_limit=128,gr_engine=1,ce_engine=2,sec2_engine=3,gr_command=0x20801219,falcon_command=0x20803124,ptes_command=0x20800a28,sysmem=1,vidmem=2);expected['global']=expected.pop('global_')
capacity_files=[src,r/'src/nvidia/src/uvm/channel.rs',r/'src/nvidia/src/uvm/va_space.rs']
for file,name in zip(capacity_files,['MAX_RESOURCES','MAX_RESOURCES','MAX_CHANNEL_RESOURCES']):
 value=int(re.search(r'pub(?:\(crate\))? const '+name+r': usize = (\d+);',file.read_text())[1])
 assert value==actual['max_resources'],(file,value,actual['max_resources'])
files=[fixture,*capacity_files,Path(__file__).resolve(),*[a.reference/x for x in ['src/nvidia/interface/nv_uvm_types.h','src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080gr.h','src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080flcn.h','src/common/sdk/nvidia/inc/ctrl/ctrl2080/ctrl2080internal.h']]]
a.output.write_text(json.dumps(dict(passed=actual==expected,actual=actual,expected=expected,fields=len(expected),sources=[dict(path=str(f),sha256=hashlib.sha256(f.read_bytes()).hexdigest()) for f in files],scope='Compiled published C headers and explicit expected ABI; production Rust repr(C) layout assertions also required. No physical descriptor ownership proof.'),indent=2)+'\n')
assert actual==expected,(actual,expected)
print(f'Matched {len(expected)} descriptor ABI fields against R620 headers')
