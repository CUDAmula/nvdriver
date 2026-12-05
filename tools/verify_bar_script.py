#!/usr/bin/env python3
"""CPU-only actual native ROM/firmware preparation with private saved inputs."""
import argparse,hashlib,json,os,re,struct,subprocess,tempfile
from pathlib import Path

def main():
 p=argparse.ArgumentParser(description=__doc__)
 p.add_argument('--rom',type=Path,required=True);p.add_argument('--fwimage',type=Path,required=True)
 p.add_argument('--snapshot',type=Path,required=True);p.add_argument('--output',type=Path,required=True)
 p.add_argument('--rustc',default=os.environ.get('RUSTC','rustc'));a=p.parse_args()
 root=Path(__file__).resolve().parents[1];source=root/'src/nvidia/kernel/ga10x_gsp.rs';code=source.read_text()
 for path,digest in [(a.rom,'1702a927f582f4694a6af0015204305a702c2d2592206707c3b7e22b75a24e3a'),(a.fwimage,'b5c592fb34bb97ee46f1350c70fa9771bf3fa5c72835f0b41f560c2b8ee6d890')]:
  if hashlib.sha256(path.read_bytes()).hexdigest()!=digest:raise ValueError('private input hash mismatch: '+str(path))
 parts=[]
 for name in ['prepare_bar_script','verify_bar_script_firmware']:
  m=re.search(r'^    fn '+name+r'\([^{}]*\{.*?^    \}',code,re.M|re.S);assert m,name;parts.append(m[0])
 init=re.search(r'^    fn init\([^{}]*\{.*?^    \}',code,re.M|re.S)[0]
 assert init.index('self.vbios_load()?')<init.index('self.prepare_bar_script()?')
 boot=re.search(r'^    fn boot\([^{}]*\{.*?^    \}',code,re.M|re.S)[0]
 assert boot.index('self.gsprm_load()?')<boot.index('self.fwsec_frts()?')
 public=re.search(r'^pub\(crate\) fn boot\([^{}]*\{.*?^\}',code,re.M|re.S)[0]
 assert public.index('g.init()')<public.index('g.boot()')
 copy=re.search(r'^    fn gsprm_copy\([^{}]*\{.*?^    \}',code,re.M|re.S)[0]
 assert copy.index('self.verify_bar_script_firmware(image)?')<copy.index('Self::upload_radix3(')
 sysinfo=re.search(r'^    fn gmc_system_info\([^{}]*\{.*?^    \}',code,re.M|re.S)[0]
 assert sysinfo.index('if self.bar_script_prepared && !self.bar_script_firmware_verified')<sysinfo.index('gmcapi::encode_boot_system_info_with_bar_script(')
 assert 'self.bar_script_prepared.then_some(&self.bar_script)' in sysinfo
 # This is a typed before-snapshot supplied from the already pinned saved capture,
 # not a new host/config read or a replacement for the admission fixture.
 s=json.loads(a.snapshot.read_text());r=s['resources']
 def ranges(xs):return '['+','.join('bar_admission::Range{'+','.join(k+':'+str(x[k]) for k in ['start','bus','bytes','flags'])+'}' for x in xs)+']'
 fields={k:str(v).lower() for k,v in s.items() if k not in ['resources','config']}
 fields['config']=repr(s['config']);fields['resources']='bar_admission::Resources{'+','.join(k+':'+(ranges(v) if k in ['bars','parents'] else repr(v)) for k,v in r.items())+'}'
 snapshot='fn before()->bar_admission::Snapshot{bar_admission::Snapshot{'+','.join(k+':'+v for k,v in fields.items())+'}}\n'
 proc=subprocess.run(['cargo','build','--offline','-p','nv-rs-core','--lib','--message-format=json'],cwd=root,check=True,capture_output=True,text=True)
 artifacts=[json.loads(line) for line in proc.stdout.splitlines() if line.startswith('{')]
 rlibs=[Path(p) for item in artifacts if item.get('target',{}).get('name')=='nv_rs_core' for p in item.get('filenames',[]) if p.endswith('.rlib')]
 assert len(rlibs)==1
 search=sorted({str(Path(p).parent) for item in artifacts if item.get('reason')=='compiler-artifact' for p in item.get('filenames',[]) if p.endswith('.rlib')})
 with tempfile.TemporaryDirectory(prefix='bar-script-') as td:
  d=Path(td)
  adapter=(root/'kernel-open/nvidia/clock_store_adapter.c').read_text()
  cm=re.search(r'^int nv_rs_clock_store_sha256\([^{}]*\{.*?^\}',adapter,re.M|re.S);assert cm
  (d/'bar_script_hash_production.inc').write_text(cm[0]+'\n')
  cf=root/'tests/file-cleanup/bar_script_hash_fixture.c';(d/cf.name).write_bytes(cf.read_bytes())
  for flag in [0,1]:
   subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror','-DHAVE_SHA='+str(flag),str(d/cf.name),'-o',str(d/'hash-fixture')],check=True)
   subprocess.run([str(d/'hash-fixture')],check=True)
  (d/'bar_script_production.inc').write_text('impl Ga10xGsp{\n'+'\n'.join(parts)+'\n}\n')
  (d/'bar_script_snapshot.inc').write_text(snapshot)
  f=root/'tests/file-cleanup/bar_script_fixture.rs';(d/f.name).write_bytes(f.read_bytes())
  subprocess.run([a.rustc,'--edition=2024','-Dwarnings',str(d/f.name),'--extern','nv_rs_core='+str(rlibs[0]),*[arg for directory in search for arg in ('-L','dependency='+directory)],'-o',str(d/'fixture')],check=True)
  output=subprocess.check_output([str(d/'fixture'),str(a.rom.resolve()),str(a.fwimage.resolve())],text=True)
 a.output.write_text(json.dumps(dict(passed=True,output=output,inputs=[dict(path=str(x),sha256=hashlib.sha256(x.read_bytes()).hexdigest()) for x in [a.rom,a.fwimage,a.snapshot,source,f,Path(__file__)]],scope='Actual native methods and core encoder; CPU OpenSSL digest of real private saved inputs. No live firmware/GPU/physical acceptance.'),indent=2)+'\n');print(output,end='')
if __name__=='__main__':main()
