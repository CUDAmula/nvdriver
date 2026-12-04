#!/usr/bin/env python3
"""Verify boot arguments and init-reply bytes against pinned NVIDIA headers.
Only a local C oracle is executed; there is no device access.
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
    parser.add_argument("--emit-reference", action="store_true", help="Emit C bytes only; does not count as verification")
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    if not re.search(r"^NVIDIA_VERSION\s*[:]?=\s*620\.85\.02\s*$", (args.nvidia / "version.mk").read_text(), re.M):
        raise ValueError("Requires NVIDIA 620.85.02")
    fixture = root / "tools/gmcapi_boot_fixture.c"
    with tempfile.TemporaryDirectory(prefix="gsp-boot-oracle-") as tmp:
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
            "src/common/sdk/nvidia/inc", "src/nvidia/inc/libraries",
            "src/nvidia/interface", "src/nvidia/inc/kernel", "src/common/inc",
            "src/nvidia/arch/nvalloc/common/inc", "src/common/uproc/os/common/include",
            "src/nvidia/generated")]]
        subprocess.run(["gcc", "-std=c11", "-Wall", "-Wextra", "-Werror",
                        *[f"-I{p}" for p in includes], str(fixture), "-o", str(executable)], check=True)
        actual = json.loads(subprocess.check_output([str(executable)], text=True))
    if args.emit_reference:
        args.output.write_text(json.dumps(actual, indent=2) + "\n")
        return
    def rust_literal(file, name):
        source = (root / file).read_text()
        match = re.search(r"const " + name + r": \[u(?:8|64); \d+\] = \[(.*?)\];", source, re.S)
        if not match:
            raise ValueError(f"Missing Rust vector {name}")
        return [int(x.strip().replace("_", ""), 0) for x in match[1].split(",") if x.strip()]
    rmargs = bytes(rust_literal("src/nvidia/src/gpu/ga10x_gsp.rs", "NVIDIA_RMARGS_620"))
    oom = bytes(rust_literal("src/nvidia/src/gpu/ga10x_gsp.rs", "NVIDIA_OOM_LIBOS_620"))
    static = rust_literal("src/nvidia/src/gpu/gmcapi.rs", "NVIDIA_BOOT_STATIC_WORDS")
    checks = {
        "rmargs_bytes": rmargs.hex() == actual["rmargs_hex"],
        "rmargs_layout": (actual["rmargs_size"], actual["bindata_offset"]) == (200, 152),
        "static_words": static == [int(w, 16) for w in actual["static_words_hex"]],
        "public_engine_ids": actual["engines"] == [1, 11, 52, 19, 63],
        "wpr_libos_layout": (actual["wpr_v1_bytes"], actual["libos_bytes"]) == (256, 32),
        "heap_sizes": actual["heap_mib"] == [112, 167],
        "oom_libos_bytes": actual["oom_libos_hex"] == oom.hex() and actual["oom_bytes"] == 16384,
    }
    sources = [fixture, *[args.nvidia / p for p in (
        "src/nvidia/inc/kernel/gpu/gsp/gsp_init_args.h",
        "src/nvidia/inc/libraries/nvkv/nvkv.h",
        "src/nvidia/interface/gmcapi/gmcapi_gsp_config.h",
        "src/common/sdk/nvidia/inc/class/cl2080_notification.h",
        "src/nvidia/inc/kernel/gpu/gsp/gsp_fw_heap.h",
        "src/nvidia/arch/nvalloc/common/inc/gsp/gsp_fw_wpr_meta_v1.h",
        "src/common/uproc/os/common/include/libos_init_args.h")]]
    sources.append(args.nvidia / "src/nvidia/inc/kernel/diagnostics/gsp_oom_report.h")
    receipt = {"passed": all(checks.values()), "checks": checks, "reference": actual,
               "sources": [{"path": str(p.resolve()), "sha256": hashlib.sha256(p.read_bytes()).hexdigest()} for p in sources],
               "scope": "Offline synthetic fixture; no firmware execution or GPU boot"}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(receipt, indent=2) + "\n")
    if not receipt["passed"]:
        raise ValueError(f"Boot fixture differs; see {args.output}")
    print(f"Matched {len(rmargs)} RMARGS bytes and {len(static)} static-info words")


if __name__ == "__main__":
    main()
