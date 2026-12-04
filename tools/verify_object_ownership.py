#!/usr/bin/env python3
"""Execute production object ownership/retirement with scripted memory boundaries."""
import argparse, hashlib, json, os, re, subprocess, tempfile
from pathlib import Path

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--output',type=Path,required=True)
    ap.add_argument('--rustc',default=os.environ.get('RUSTC','rustc'))
    args=ap.parse_args(); root=Path(__file__).resolve().parent.parent
    source=root/'src/nvidia/kernel/ga10x_objects.rs'; code=source.read_text()
    fixture=root/'tests/file-cleanup/object_ownership_fixture.rs'
    resources=root/'src/nvidia/kernel/ga10x_resources.rs'
    engine=root/'src/nvidia/src/gpu/ga10x_gsp.rs'
    parts=['#[path = "ga10x_resources.rs"] mod resources;']
    for name in ['MAX_TSG','MAX_CHAN','MAX_SHARE','MAX_VAS','MAX_ALIASES','CHIDS','CHID_MIN','FLCN_CTX_VA_BASE','FLCN_CTX_VA_STRIDE']:
        parts.append(re.search(r'^const '+name+r':[^;]+;',code,re.M)[0])
    for name in ['Tsg','Chan','Share','Vas','ObjectAlias','RetainedChannel','ChannelSource']:
        parts.append('#[derive(Clone, Copy)]\n'+re.search(r'^(?:pub\(crate\) )?struct '+name+r' \{.*?^\}',code,re.M|re.S)[0])
    parts.append(re.search(r'^pub\(crate\) struct Objects \{.*?^\}',code,re.M|re.S)[0])
    parts.append(re.search(r'^impl Objects \{.*?^\}',code,re.M|re.S)[0])
    names=['nv2080_to_rm_engine_type','channel_source','gr_object_alloc','media_object_alloc','map_ctx_buf','media_eng_desc','falcon_ctx_buffer_size','vas_root','release_flcn_context','channel_retain','retained_channel','chan_collect','object_dup','vas_dup','vas_release','release_unreferenced_root','chan_release','unmap_ctx_bufs','tsg_release','tsg_collect','release_gr_context','share_release','share_collect','alias_release','obj_free','client_free']
    for name in names:
        parts.append(re.search(r'^(?:pub\(crate\) )?(?:const )?fn '+name+r'\([^{}]*?\{.*?^\}',code,re.M|re.S)[0])
    reply=root/'src/nvidia/src/gpu/gsp_reply.rs'
    parts.insert(0,'#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n'+re.search(r'^pub enum PromotionState \{.*?^\}',reply.read_text(),re.M|re.S)[0])
    parts.insert(1,re.search(r'^impl PromotionState \{.*?^\}',reply.read_text(),re.M|re.S)[0])
    with tempfile.TemporaryDirectory(prefix='object-ownership-') as d:
        d=Path(d);(d/resources.name).write_bytes(resources.read_bytes());(d/'engine_type.inc').write_text(re.search(r'^pub const fn nv2080_to_rm_engine_type\([^{}]*?\{.*?^\}',engine.read_text(),re.M|re.S)[0]);(d/'object_ownership_production.inc').write_text('\n'.join(parts)+'\n');(d/fixture.name).write_bytes(fixture.read_bytes())
        subprocess.run([args.rustc,'--edition=2024','-D','warnings',str(d/fixture.name),'-o',str(d/'fixture')],check=True)
        out=subprocess.check_output([str(d/'fixture')],text=True)
    paths=[source,resources,engine,reply,fixture,Path(__file__).resolve()]
    args.output.write_text(json.dumps(dict(passed=True,extracted_functions=names,output=out.strip(),sources=[dict(path=str(p),sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for p in paths],scope='Actual production fixed tables, alias reservation, dependency and root ownership, object/client retirement. Scripted allocation/firmware-completed-free and memory/TLB boundaries. No firmware, DMA, concurrency, full channel retainer or physical acceptance.'),indent=2)+'\n')
    print(out,end='')
if __name__=='__main__':main()
