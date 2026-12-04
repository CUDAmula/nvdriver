#!/usr/bin/env python3
"""Compile extracted C/Rust PCI-facts declarations and compare size/alignment/offsets.
Host x86_64 ABI check only; this does not compile or execute the kernel adapter.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rustc", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    c_path = root / "kernel-open/nvidia/ga10x_adapter.c"
    r_path = root / "src/nvidia/kernel/ga10x_gsp.rs"
    c_match = re.search(r"struct nv_rs_ga10x_pci_info \{(.*?)\n\};", c_path.read_text(), re.S)
    r_match = re.search(r"#\[repr\(C\)\]\n#\[derive\(Clone, Copy, Default\)\]\npub\(crate\) struct PciInfo \{(.*?)\n\}", r_path.read_text(), re.S)
    if c_match is None or r_match is None:
        raise ValueError("PCI declaration shape changed; review extractor")
    fields = re.findall(r"pub (\w+):", r_match[1])
    c_code = "#include <stdint.h>\n#include <stdio.h>\n#include <stddef.h>\n" + "".join(f"typedef uint{n}_t u{n};\n" for n in (8, 16, 32, 64))
    c_code += c_match[0] + '\nint main(void) { printf("size %zu\\nalign %zu\\n", sizeof(struct nv_rs_ga10x_pci_info), _Alignof(struct nv_rs_ga10x_pci_info));\n'
    c_code += "".join(f'printf("{f} %zu\\n", offsetof(struct nv_rs_ga10x_pci_info, {f}));\n' for f in fields) + "return 0;}\n"
    r_code = r_match[0] + '\nfn main() { println!("size {}\\nalign {}", std::mem::size_of::<PciInfo>(), std::mem::align_of::<PciInfo>());\n'
    r_code += "".join(f'println!("{f} {{}}", std::mem::offset_of!(PciInfo, {f}));\n' for f in fields) + "}\n"
    with tempfile.TemporaryDirectory(prefix="pci-layout-") as tmp:
        temp = Path(tmp)
        (temp / "fixture.c").write_text(c_code)
        (temp / "fixture.rs").write_text(r_code)
        subprocess.run(["gcc", "-std=c11", "-Wall", "-Werror", str(temp / "fixture.c"), "-o", str(temp / "c")], check=True)
        subprocess.run([args.rustc, "--edition=2024", str(temp / "fixture.rs"), "-o", str(temp / "rust")], check=True)
        def layout(exe):
            return {k: int(v) for k, v in (line.split() for line in subprocess.check_output([str(exe)], text=True).splitlines())}
        c = layout(temp / "c")
        rust = layout(temp / "rust")
    result = {"passed": c == rust, "c": c, "rust": rust, "fields": len(fields),
              "scope": "Extracted declarations on host x86_64 only; full kernel C adapter build remains required",
              "sources": [{"path": str(p), "sha256": hashlib.sha256(p.read_bytes()).hexdigest()} for p in (c_path, r_path)]}
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    if c != rust:
        raise ValueError("C/Rust PCI layouts differ")
    print(f"Matched {len(fields)} PCI fields, size={c['size']}, alignment={c['align']}")


if __name__ == "__main__":
    main()
