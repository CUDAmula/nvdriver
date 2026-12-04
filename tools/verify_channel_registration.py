#!/usr/bin/env python3
"""Run the actual portable UVM ioctl suite with its scripted backend, no GPU."""
import argparse, hashlib, json, os, re, subprocess, tempfile
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--output', type=Path, required=True)
p.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
a=p.parse_args();root=Path(__file__).resolve().parent.parent;uvm=root/'src/nvidia/src/uvm'
abi=root/'src/common/abi/src/lib.rs';gpu_ops=uvm/'gpu_ops.rs'
files=[uvm/(name+'.rs') for name in ['ioctl','status','channel_stop','va_space','va_space_tests']]
with tempfile.TemporaryDirectory(prefix='uvm-registration-') as tmp:
    tmp=Path(tmp);lib=tmp/'libnv_rs_abi.rlib'
    subprocess.run([a.rustc,'--edition=2024','--crate-type=rlib','--crate-name=nv_rs_abi',str(abi),'-o',str(lib)],check=True)
    unavailable=re.search(r'^pub struct Unavailable[^;]+;',gpu_ops.read_text(),re.M)[0]
    harness='#![allow(dead_code)]\nmod gpu_ops { #[derive(Clone, Copy, Debug, PartialEq, Eq)]\n'+unavailable+'\n}\n'
    for f in files:
        (tmp/f.name).write_bytes(f.read_bytes());harness+=f'#[path="{f.name}"] mod {f.stem};\n'
    (tmp/'harness.rs').write_text(harness)
    subprocess.run([a.rustc,'--edition=2024','--test','-D','warnings',str(tmp/'harness.rs'),'--extern','nv_rs_abi='+str(lib),'-o',str(tmp/'fixture')],check=True)
    run=subprocess.run([str(tmp/'fixture')],capture_output=True,text=True)
    out=run.stdout+run.stderr
paths=files+[abi,gpu_ops,Path(__file__).resolve()]
a.output.write_text(json.dumps(dict(passed=run.returncode==0,output=out,source_files=[dict(source_file=str(f),sha256=hashlib.sha256(f.read_bytes()).hexdigest()) for f in paths],scope='Unmodified production portable VA/IOCTL/status/STOP source and actual va_space_tests, compiled with real ABI library. Only dependency Unavailable type extracted verbatim from gpu_ops. Scripted backend failures/visibility; no native callbacks or physical proof.'),indent=2)+'\n')
print(out,end='');raise SystemExit(run.returncode)
