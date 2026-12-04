#!/usr/bin/env python3
"""Execute the actual UVM private session against real native RM and scripted firmware."""
import argparse,hashlib,json,os,subprocess,tempfile,re
from pathlib import Path
from verify_tlb_retirement import extract

def main():
 ap=argparse.ArgumentParser(description=__doc__);ap.add_argument('--output',type=Path,required=True);ap.add_argument('--rustc',default=os.environ.get('RUSTC','rustc'));a=ap.parse_args();r=Path(__file__).resolve().parent.parent
 out=subprocess.check_output(['cargo','build','-p','nv-rs-core','--lib','--message-format=json'],cwd=r,text=True);libs={}
 for line in out.splitlines():
  v=json.loads(line)
  if v.get('reason')=='compiler-artifact':
   for f in v.get('filenames',[]):
    if f.endswith('.rlib'):libs[v['target']['name']]=Path(f)
 sources=[Path(__file__).resolve(),r/'tests/file-cleanup/private_session_fixture.rs',r/'src/nvidia/kernel/uvm_private.rs',r/'src/nvidia/kernel/kernel_vec.rs',r/'src/nvidia/src/rmapi/gpu_tests.rs',r/'src/nvidia/kernel/rmapi_node.rs',r/'src/nvidia/src/rmapi/node.rs',r/'src/nvidia/src/rmapi/server.rs']
 sources.append(r/'src/nvidia/kernel/gsp_route.rs')
 resources=r/'src/nvidia/kernel/ga10x_resources.rs'
 helpers=sources[4].read_text();rm=sources[5].read_text()
 rm=re.sub(r'#\[cfg\(nv_rs_edu_guest\)\]\npub\(crate\) unsafe fn set_vaspace_page_directory_full\([^{}]*\{.*?^\}\n','',rm,flags=re.M|re.S)
 with tempfile.TemporaryDirectory(prefix='private-session-') as td:
  td=Path(td)
  for source in sources[1:4]:(td/source.name).write_bytes(source.read_bytes())
  resource_code=resources.read_text();api=[]
  for name in ['ResourceKey','ResourceSet']:
   api.append('#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n'+re.search(r'^pub\(crate\) struct '+name+r' \{.*?^\}',resource_code,re.M|re.S)[0])
  api.append('#[derive(Clone, Copy, PartialEq, Eq)]\n'+re.search(r'^pub\(crate\) enum Retirement \{.*?^\}',resource_code,re.M|re.S)[0]);(td/'resources_api.inc').write_text('\n'.join(api))
  (td/'native_helpers.inc').write_text('\n'.join(extract(helpers,n) for n in ['word','caller','escape_call','v100','tu116','root','alloc','device_block']))
  (td/'channel_identity.inc').write_text(extract(sources[-1].read_text(),'channel_external_identity'))
  (td/'caller.inc').write_text('\n'.join(extract(rm,n) for n in ['uvm_rm_caller','uvm_retain_private_space','uvm_private_space_handle','uvm_release_private_space','uvm_retire_private_gpu','uvm_retain_private_channel','uvm_private_channel_identity','uvm_release_private_channel','uvm_private_channel_tree','uvm_stop_private_channel','uvm_acquire_private_resources','uvm_private_resources','uvm_publish_private_resources','uvm_retire_private_resources','set_vaspace_page_directory_full','directory_control_status']))
  cmd=[a.rustc,'--edition=2024','-D','warnings',str(td/'private_session_fixture.rs'),'-o',str(td/'fixture')]
  for n in ['nv_rs_core','nv_rs_abi']:cmd+=['--extern',n+'='+str(libs[n])]
  for p in sorted({str(p.parent) for p in libs.values()}):cmd+=['-L','dependency='+p]
  subprocess.run(cmd,check=True);output=subprocess.check_output([str(td/'fixture')],text=True)
 sources.append(resources)
 a.output.write_text(json.dumps(dict(passed=True,output=output.strip(),scope='Complete production Session/HeldSpace/Device and KernelVec, actual native ControlNode/Server/classes/private APIs, actual RM caller construction. Firmware/epoch/allocator failure boundaries scripted. Actual staged native directory ownership is exercised; no physical DMA or firmware quiescence proof.',sources=[dict(path=str(p),sha256=hashlib.sha256(p.read_bytes()).hexdigest(),bytes=p.stat().st_size) for p in sources]),indent=2)+'\n');print(output,end='')
if __name__=='__main__':main()
