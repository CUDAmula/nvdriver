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
    for pattern in [r'^struct BarReader[^\n]+;', r'^const BAR_STARTUP_PHASES:[^\n]+;',
                    r'^struct BarStartupMark \{.*?^\}',
                    r'^struct GmcBootRequest \{.*?^\}',
                    r'^impl bar_admission::Reader for BarReader \{.*?^\}']:
        match=re.search(pattern,code,re.M|re.S); assert match,pattern;parts.append(match[0])
    methods=[]
    for name in ['log_bar_snapshot','publish_tensor_rate','bar_admission_before','bar_admission_after','bar_startup_mark','record_gmc_boot_request']:
        match=re.search(r'^    fn '+name+r'\([^{}]*\{.*?^    \}',code,re.M|re.S)
        assert match,name;methods.append(match[0])
    parts.append('impl Ga10xGsp {\n'+'\n'.join(methods)+'\n}')
    boot=re.search(r'^    fn boot\([^{}]*\{.*?^    \}',code,re.M|re.S)[0]
    assert boot.index('self.gmc_init()') < boot.index('self.bar_admission_after()?') < boot.index('post-GSP tensor speed-select')
    public=re.search(r'^pub\(crate\) fn boot\([^{}]*\{.*?^\}',code,re.M|re.S)[0]
    early=public.index('g.bar_admission_before(')
    assert early < public.index('nv_rs_pci_widen_dma(') < public.index('LinuxDma::from_owned_pci(')
    assert early < public.index('nv_rs_pci_bus_master(') < public.index('g.init()')
    assert 'return Err((e, false, 0, ptr::null_mut()));' in public[early:public.index('nv_rs_pci_widen_dma(')]
    assert 'nv_rs_rmapi_set_tensor_fp32_rate' not in boot
    assert boot.count('self.publish_tensor_rate(')==2
    points=['self.bar_startup_mark(2)', 'self.fwsec_frts()?',
            'self.bar_startup_mark(3)', 'self.reset_riscv()',
            'self.bar_startup_mark(4)', 'self.run(0, SEC2,',
            'self.bar_startup_mark(5)', 'self.link_status_queue_v2()',
            'self.bar_startup_mark(6)', 'self.gmc_init()',
            'self.bar_startup_mark(7)', 'self.bar_admission_after()?']
    assert [boot.index(x) for x in points] == sorted(boot.index(x) for x in points)
    assert early < public.index('g.bar_startup_mark(0)') < public.index('nv_rs_pci_widen_dma(')
    assert public.index('g.init()') < public.index('g.bar_startup_mark(1)') < public.index('g.boot()')
    init=re.search(r'^    fn gmc_init\([^{}]*\{.*?^    \}',code,re.M|re.S)[0]
    points=['self.gmc_system_info(words)?','self.bar_startup_mark(8)',
            'self.gmc_init_observing = true','self.gmc_command(',
            'self.gmc_init_observing = false','let received = received?']
    assert [init.index(x) for x in points] == sorted(init.index(x) for x in points)
    event=re.search(r'^    fn gmc_event\([^{}]*\{.*?^    \}',code,re.M|re.S)[0]
    assert event.index('self.record_gmc_boot_request(') < event.index('self.bar_startup_mark(9)') < event.index('gmcapi_boot::execute(')
    assert '&mut GmcBootIo(self)' in event
    native=root/'src/nvidia/kernel/ga10x.rs'; nc=native.read_text()
    assert nc.index('match ga10x_gsp::boot(pci, runtime_instance as u32, epoch)') < nc.index('if let Err(e) = g.boot_rm()')
    with tempfile.TemporaryDirectory(prefix='bar-admission-') as td:
        d=Path(td);(d/'bar_admission_core.rs').write_bytes(core.read_bytes())
        cc=csource.read_text();cparts=[]
        for pattern in [r'^int nv_rs_ga10x_pci_identity\([^;{}]*\)\n\{.*?^\}',
                        r'^struct nv_rs_bar_range \{[^;]+; \};',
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
