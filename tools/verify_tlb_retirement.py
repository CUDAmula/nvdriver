#!/usr/bin/env python3
"""Run production invalidate/retirement functions against scripted boundaries."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


def extract(code, name, indent="", method=False):
    pattern = (r"^" + indent + r'(?:pub\(crate\) |pub )?(?:unsafe (?:extern "C" )?)?fn '
               + re.escape(name) + r'\([^{}]*?\{.*?^' + indent + r'\}')
    found = re.findall(pattern, code, re.M | re.S)
    if len(found) != 1:
        raise ValueError(f"Expected one production function {name}, found {len(found)}")
    return found[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rustc", default=os.environ.get("RUSTC", "rustc"))
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    fixture = root / "tests/file-cleanup/tlb_retirement_fixture.rs"
    specs = [
        ("hw", "ga10x_mem.rs", "Mem", ["invalidate_wait", "tlb_invalidate"], []),
        ("gsp_route", "gsp_route.rs", None, [], ["ga10x_flush", "ga10x_flush_all"]),
        ("engines", "rmapi_engine.rs", "LiveEnginePool", ["flush_gpu_tlb"], []),
        ("rmapi_node", "rmapi_node.rs", None, [], ["flush_gpu_tlb", "flush_gpu_tlb_trylock"]),
        ("uvm", "uvm_node.rs", "Backend", ["destroy_gpu_va_space", "unmap_external"],
         ["find_tree_mut", "find_tree", "keeps_memory", "free_managed_backing_pages",
          "drain_deferred_tlb_and_frees", "free_managed_range_slot",
          "free_managed_ranges_for_owner", "nv_rs_uvm_file_release", "finish_file_gpu_registrations"]),
    ]
    sources = [fixture, Path(__file__).resolve()]
    extracted = []
    header = args.reference / "src/common/inc/swref/published/turing/tu102/dev_vm.h"
    sources.append(header)
    reference_names = [
        "src/nvidia/src/kernel/gpu/mmu/arch/turing/kern_gmmu_tu102.c",
        "src/nvidia/src/kernel/gpu/mmu/arch/maxwell/kern_gmmu_gm107.c",
        "src/nvidia/generated/g_kern_gmmu_nvoc.c",
        "kernel-open/nvidia-uvm/uvm_turing_host.c",
    ]
    sources.extend(args.reference / name for name in reference_names)
    with tempfile.TemporaryDirectory(prefix="tlb-retirement-") as tmp:
        tmp = Path(tmp)
        for module, filename, typename, methods, functions in specs:
            source = root / "src/nvidia/kernel" / filename
            sources.append(source)
            code = source.read_text()
            parts = []
            if methods:
                parts.append("impl " + typename + " {\n" + "\n".join(
                    extract(code, name, "    ", True) for name in methods) + "\n}")
            parts += [extract(code, name) for name in functions]
            if module == "hw":
                for name in ["VF_MMU_INVALIDATE", "VF_MMU_INVALIDATE_PDB", "VF_MMU_INVALIDATE_UPDB"]:
                    parts.append(re.search(r"^const " + name + r":[^;]+;", code, re.M)[0])
            if module == "uvm":
                parts.append("#[derive(Clone, Copy)]\n" + re.search(
                    r"^struct GpuRegistration \{.*?^\}", code, re.M | re.S)[0])
                parts.append("#[derive(Clone, Copy)]\n" + re.search(
                    r"^struct ManagedRange \{.*?^\}", code, re.M | re.S)[0])
                parts.append(re.search(r"^impl ManagedRange \{.*?^\}", code, re.M | re.S)[0])
            (tmp / (module + "_production.inc")).write_text("\n".join(parts) + "\n")
            extracted.extend(module + "::" + name for name in methods + functions)
        # Independent expected fields are compiled from NVIDIA's actual header.
        oracle = '''#include <stdint.h>
#include <stdio.h>
#include "dev_vm.h"
#define LOW(x) (0 ? x)
#define FIELD(name, value) ((uint32_t)(value) << LOW(name))
#define SET(field, value) FIELD(NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_##field, NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_##field##_##value)
int main(void) {
  uint32_t targeted = SET(TRIGGER, TRUE) | SET(ALL_VA, TRUE) | SET(SYS_MEMBAR, TRUE) | SET(ACK, GLOBALLY);
  printf("pub const TARGETED: u32 = %u;\\n", targeted);
  printf("pub const ALL: u32 = %u;\\n", targeted | SET(ALL_PDB, TRUE));
  printf("pub const REG: u32 = %u;\\n", NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE);
  printf("pub const PDB: u32 = %u;\\n", NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB);
  printf("pub const UPDB: u32 = %u;\\n", NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_UPPER_PDB);
  return 0;
}
'''
        (tmp / "oracle.c").write_text(oracle)
        subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", str(header.parent),
                        str(tmp / "oracle.c"), "-o", str(tmp / "oracle")], check=True)
        expected = subprocess.check_output([str(tmp / "oracle")], text=True)
        (tmp / "header.inc").write_text(expected)
        (tmp / fixture.name).write_bytes(fixture.read_bytes())
        subprocess.run([args.rustc, "--edition=2024", "-D", "warnings", str(tmp / fixture.name),
                        "-o", str(tmp / "fixture")], check=True)
        output = subprocess.check_output([str(tmp / "fixture")], text=True)
    receipt = dict(passed=True, extracted_functions=extracted,
                   independent_header_values=expected.strip().splitlines(), output=output.strip(),
                   sources=[dict(path=str(p), sha256=hashlib.sha256(p.read_bytes()).hexdigest())
                            for p in dict.fromkeys(sources)],
                   scope="Actual MMU methods, routing, lock result, managed-page retirement, external unmap, VAS destruction and file-close retention. Scripted MMIO, engines, page tables and allocation boundaries; no real GPU completion, mapping-reference or partial-large-PTE qualification.")
    args.output.write_text(json.dumps(receipt, indent=2) + "\n")
    print(output, end="")


if __name__ == "__main__":
    main()
