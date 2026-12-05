#!/usr/bin/env python3
"""Actual native BAR admission methods, CPU-only config/resource boundaries."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--rustc', default=os.environ.get('RUSTC','rustc'))
    a=p.parse_args(); root=Path(__file__).resolve().parents[1]
    source=root/'src/nvidia/kernel/ga10x_gsp.rs'; code=source.read_text()
    core=root/'src/nvidia/src/gpu/bar_admission.rs'
    fixture=root/'tests/file-cleanup/bar_admission_fixture.rs'
    csource=root/'kernel-open/nvidia/ga10x_adapter.c'
    cfixture=root/'tests/file-cleanup/bar_resources_fixture.c'
    parts=[]
    for pattern in [r'^struct BarReader[^\n]+;', r'^impl bar_admission::Reader for BarReader \{.*?^\}']:
        match=re.search(pattern,code,re.M|re.S); assert match,pattern;parts.append(match[0])
    methods=[]
    for name in ['log_bar_snapshot','bar_admission_before','bar_admission_after']:
        match=re.search(r'^    fn '+name+r'\([^{}]*\{.*?^    \}',code,re.M|re.S)
        assert match,name;methods.append(match[0])
    parts.append('impl Ga10xGsp {\n'+'\n'.join(methods)+'\n}')
    boot=re.search(r'^    fn boot\([^{}]*\{.*?^    \}',code,re.M|re.S)[0]
    assert boot.index('self.bar_admission_before()?') < boot.index('self.program_sysmem_flush()?')
    assert boot.index('self.gmc_init()') < boot.index('self.bar_admission_after()?') < boot.index('probe_tensor_speed_select')
    native=root/'src/nvidia/kernel/ga10x.rs'; nc=native.read_text()
    assert nc.index('match ga10x_gsp::boot(pci, runtime_instance as u32, epoch)') < nc.index('if let Err(e) = g.boot_rm()')
    with tempfile.TemporaryDirectory(prefix='bar-admission-') as td:
        d=Path(td);(d/'bar_admission_core.rs').write_bytes(core.read_bytes())
        cc=csource.read_text();cparts=[]
        for pattern in [r'^struct nv_rs_bar_range \{[^;]+; \};',
                        r'^struct nv_rs_bar_resources \{.*?^\};',
                        r'^int nv_rs_ga10x_bar_resources\([^;{}]*\)\n\{.*?^\}']:
            match=re.search(pattern,cc,re.M|re.S);assert match,pattern;cparts.append(match[0])
        (d/'bar_resources_production.inc').write_text('\n'.join(cparts)+'\n')
        (d/cfixture.name).write_bytes(cfixture.read_bytes())
        subprocess.run(['cc','-std=c11','-Wall','-Wextra','-Werror',str(d/cfixture.name),'-o',str(d/'c-fixture')],check=True)
        subprocess.run([str(d/'c-fixture')],check=True)
        (d/fixture.name).write_bytes(fixture.read_bytes())
        (d/'bar_admission_production.inc').write_text('\n'.join(parts)+'\n')
        subprocess.run([a.rustc,'--edition=2024','-Dwarnings',str(d/fixture.name),'-o',str(d/'fixture')],check=True)
        output=subprocess.check_output([str(d/'fixture')],text=True)
    a.output.write_text(json.dumps(dict(passed=True,output=output.strip(),
        files=[dict(path=str(f),sha256=hashlib.sha256(f.read_bytes()).hexdigest()) for f in [source,core,fixture,csource,cfixture,native,Path(__file__)]],
        scope='Actual native read-only collector/admission/log methods with CPU config/resources; boot ordering source assertions. Actual fini/teardown/slot hold checked separately by verify_ga10x_retirement. No physical BAR/DMA evidence.'),indent=2)+'\n')
    print(output,end='')

if __name__=='__main__':main()
