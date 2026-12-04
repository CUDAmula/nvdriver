#!/usr/bin/env python3
"""Fault-inject production GPU-owner/runtime/RM-removal C callbacks offline."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    owner = root / 'kernel-open/nvidia/gpu_owner.c'
    node = root / 'kernel-open/nvidia/rmapi_node.c'
    pci = root / 'kernel-open/nvidia/pci_driver.c'
    uvm = root / 'kernel-open/nvidia/uvm_node.c'
    fixture = root / 'tests/file-cleanup/gpu_removal_fixture.c'
    parts, names = [], []
    for source, structname in [(owner, 'nv_rs_gpu_owner'), (node, 'nv_rs_rmapi_gpu_node')]:
        code = source.read_text()
        match = re.search(r'^struct ' + structname + r' \{.*?^\};', code, re.M | re.S)
        if not match:
            raise ValueError('Missing production owner: ' + structname)
        parts.append(match[0])
    functions = []
    for source, selected in [
        (owner, ['runtime_kthread_fn', 'nv_rs_gpu_owner_runtime_stop',
                 'retirement_worker', 'nv_rs_gpu_owner_remove']),
        (node, ['nv_rs_rmapi_node_start_idle', 'nv_rs_rmapi_node_gpu_remove']),
        (uvm, ['nv_rs_uvm_retire_gpu']),
        (pci, ['nv_rs_pm_do_suspend', 'nv_rs_pmops_runtime_suspend', 'nv_rs_shutdown',
               'nv_rs_aer_error_detected', 'nv_rs_aer_slot_reset']),
    ]:
        code = source.read_text()
        for name in selected:
            match = re.search(r'^(?:static )?(?:int|void|bool|pci_ers_result_t) ' + name +
                              r'\([^;]*?\)\n\{.*?^\}', code, re.M | re.S)
            if not match:
                raise ValueError('Missing production function: ' + name)
            functions.append(match[0])
            names.append(name)
    with tempfile.TemporaryDirectory(prefix='gpu-removal-') as tmp:
        tmp = Path(tmp)
        (tmp / 'gpu_removal_types.inc').write_text('\n'.join(parts) + '\n')
        (tmp / 'gpu_removal_production.inc').write_text('\n'.join(functions) + '\n')
        subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-g', '-O1',
                        '-fsanitize=address,undefined', '-I' + str(tmp), str(fixture),
                        '-o', str(tmp / 'fixture')], check=True)
        output = subprocess.check_output([str(tmp / 'fixture')], text=True)
    paths = [owner, node, pci, uvm, fixture, Path(__file__).resolve()]
    receipt = dict(passed=True, extracted_functions=names, output=output.strip(),
                   sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest())
                            for p in paths],
                   scope='Actual C owner structs and twelve production functions under ASan/UBSan; scripted completion, workqueue, Rust/PCI and native-memory boundaries. Includes RM-before-UVM retirement lock wrapper. No physical DMA, peer teardown or real kernel scheduling proof.')
    args.output.write_text(json.dumps(receipt, indent=2) + '\n')
    print(output, end='')


if __name__ == '__main__':
    main()
