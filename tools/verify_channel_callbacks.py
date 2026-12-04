#!/usr/bin/env python3
"""Execute the complete native channel callback ledger with faulted boundaries."""
import argparse,hashlib,json,os,re,subprocess,tempfile
from pathlib import Path
from verify_tlb_retirement import extract
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--output',type=Path,required=True)
p.add_argument('--rustc',default=os.environ.get('RUSTC','rustc'))
a=p.parse_args();r=Path(__file__).resolve().parent.parent
libs={}
for line in subprocess.check_output(['cargo','build','-p','nv-rs-core','--lib','--message-format=json'],cwd=r,text=True).splitlines():
    v=json.loads(line)
    if v.get('reason')=='compiler-artifact':
        for f in v.get('filenames',[]):
            if f.endswith('.rlib'):libs[v['target']['name']]=Path(f)
sources=[Path(__file__).resolve(),r/'tests/file-cleanup/channel_callbacks_fixture.rs',r/'src/nvidia/kernel/uvm_channel_callbacks.rs',r/'src/nvidia/kernel/kernel_vec.rs',r/'src/nvidia/kernel/uvm_node.rs',r/'src/nvidia/kernel/ga10x_resources.rs']
with tempfile.TemporaryDirectory(prefix='channel-callbacks-') as tmp:
    tmp=Path(tmp)
    for f in sources[1:4]:(tmp/f.name).write_bytes(f.read_bytes())
    code=sources[-1].read_text();parts=[]
    for name in ['Metadata','ResourceKey','ResourceSet']:
        parts.append('#[derive(Clone,Copy,Debug,PartialEq,Eq)]\n'+re.search(r'^pub\(crate\) struct '+name+r' \{.*?^\}',code,re.M|re.S)[0])
    parts.append('#[derive(Clone,Copy,PartialEq,Eq)]\n'+re.search(r'^pub\(crate\) enum Retirement \{.*?^\}',code,re.M|re.S)[0])
    (tmp/'resources_api.inc').write_text('\n'.join(parts))
    uvm=sources[-2].read_text()
    (tmp/'tree_guards.inc').write_text('impl SysmemPageTree {\n'+'\n'.join(extract(uvm,n,indent="    ") for n in ['can_map','source_epoch_matches'])+'\n}')
    cmd=[a.rustc,'--edition=2024','-D','warnings',str(tmp/'channel_callbacks_fixture.rs'),'-o',str(tmp/'fixture')]
    for n in ['nv_rs_core','nv_rs_abi']:cmd+=['--extern',n+'='+str(libs[n])]
    for d in {str(p.parent) for p in libs.values()}:cmd+=['-L','dependency='+d]
    subprocess.run(cmd,check=True)
    out=subprocess.check_output([str(tmp/'fixture')],text=True)
a.output.write_text(json.dumps(dict(passed=True,output=out.strip(),sources=[dict(path=str(f),sha256=hashlib.sha256(f.read_bytes()).hexdigest()) for f in sources],scope='Complete production native callback ledger and KernelVec, actual tree admission/epoch guards. Session/resource/GSP/PTE/cache/TLB outcomes scripted; separate fixtures cover actual Session, descriptor, protocol and page-table implementations. No physical DMA or firmware acceptance.'),indent=2)+'\n')
print(out,end='')
