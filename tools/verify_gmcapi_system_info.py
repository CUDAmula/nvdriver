#!/usr/bin/env python3
"""Compare the Rust system-info fixture with NVIDIA 620.85.02's NVKV helpers.

Requires the pinned NVIDIA source tree. Compiles/runs only a local C fixture;
no GPU, driver loading, networking or device access.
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
    parser.add_argument("--nvidia", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    if not re.search(r"^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$",
                     (args.nvidia / "version.mk").read_text(), re.M):
        raise ValueError("This fixture requires NVIDIA source 620.85.02")
    fixture = root / "tools/gmcapi_system_info_fixture.c"
    with tempfile.TemporaryDirectory(prefix="nvkv-oracle-") as tmp:
        temp = Path(tmp)
        (temp / "utils").mkdir()
        (temp / "nvport").mkdir()
        (temp / "utils/nvassert.h").write_text(
            "#include <assert.h>\n#define NV_ASSERT(x) assert(x)\n")
        # These shims supply libc equivalents of nvport functions only. NVKV
        # instruction layouts, inline encoders, masks and keys are vendor code.
        (temp / "nvport/nvport.h").write_text(r'''
#include <assert.h>
#include <string.h>
static inline void portMemCopy(void *d, size_t ds, const void *s, size_t n) {
    assert(n <= ds); memcpy(d, s, n);
}
static inline void portMemSet(void *d, int b, size_t n) { memset(d, b, n); }
static inline size_t portStringLengthSafe(const char *s, size_t max) {
    size_t n = 0; while (n < max && s[n]) n++; return n;
}
''')
        executable = temp / "fixture"
        includes = [temp, *[args.nvidia / p for p in (
            "src/common/sdk/nvidia/inc", "src/nvidia/inc/libraries", "src/nvidia/interface")]]
        command = ["gcc", "-std=c11", "-Wall", "-Wextra", "-Werror",
                   *[f"-I{p}" for p in includes], str(fixture), "-o", str(executable)]
        subprocess.run(command, check=True)
        actual = [int(line, 16) for line in subprocess.check_output([str(executable)], text=True).splitlines()]
    rust = (root / "src/nvidia/src/gpu/gmcapi.rs").read_text()
    literal = re.search(r"const NVIDIA_SYSTEM_INFO_WORDS: \[u64; \d+\] = \[(.*?)\];", rust, re.S)
    if literal is None:
        raise ValueError("Missing Rust NVIDIA_SYSTEM_INFO_WORDS fixture")
    expected = [int(x.strip().replace("_", ""), 0) for x in literal[1].split(",") if x.strip()]
    sources = [fixture, *[args.nvidia / p for p in (
        "src/nvidia/inc/libraries/nvkv/nvkv.h",
        "src/nvidia/interface/gmcapi/gmcapi_system_info.h",
        "src/nvidia/interface/gmcapi/gmcapi_system_info_unstable.h",
        "src/nvidia/src/kernel/gpu/gsp/kernel_gsp.c")]]
    receipt = {
        "passed": actual == expected, "words": len(actual), "bytes": len(actual) * 8,
        "nvidia_version": "620.85.02", "reference_words_hex": [f"{w:016x}" for w in actual],
        "sources": [{"path": str(p.resolve()), "sha256": hashlib.sha256(p.read_bytes()).hexdigest()} for p in sources],
        "scope": "Offline representative NVKV request encoding, not live platform values or firmware boot",
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(receipt, indent=2) + "\n")
    if actual != expected:
        raise ValueError(f"NVIDIA C fixture differs from Rust vector; actual words saved in {args.output}")
    print(f"NVIDIA NVKV fixture matches all {len(actual)} words ({len(actual) * 8} bytes)")


if __name__ == "__main__":
    main()
