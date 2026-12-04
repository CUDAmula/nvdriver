#!/usr/bin/env python3
"""Compile exact vendor STOP/EVICT definitions used by private channel fixtures."""
import argparse, hashlib, json, subprocess, tempfile
from pathlib import Path

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--reference',type=Path,required=True)
    ap.add_argument('--output',type=Path,required=True)
    a=ap.parse_args(); ref=a.reference.resolve(); root=Path(__file__).resolve().parent.parent
    headers=['ctrl/ctrla06f/ctrla06fgpfifo.h','ctrl/ctrl2080/ctrl2080gpu.h','class/cl2080_notification.h']
    c='#include <stdio.h>\n#include <stddef.h>\n'+''.join('#include "'+n+'"\n' for n in headers)+r'''
int main(void) {
    printf("[%u,%zu,%zu,%u,%zu,%zu,%zu,%zu,%zu,%zu,%u,%u,%u,%u]\n",
      NVA06F_CTRL_CMD_STOP_CHANNEL, sizeof(NVA06F_CTRL_STOP_CHANNEL_PARAMS),
      offsetof(NVA06F_CTRL_STOP_CHANNEL_PARAMS,bImmediate), NV2080_CTRL_CMD_GPU_EVICT_CTX,
      sizeof(NV2080_CTRL_GPU_EVICT_CTX_PARAMS), offsetof(NV2080_CTRL_GPU_EVICT_CTX_PARAMS,engineType),
      offsetof(NV2080_CTRL_GPU_EVICT_CTX_PARAMS,hClient), offsetof(NV2080_CTRL_GPU_EVICT_CTX_PARAMS,ChID),
      offsetof(NV2080_CTRL_GPU_EVICT_CTX_PARAMS,hChanClient), offsetof(NV2080_CTRL_GPU_EVICT_CTX_PARAMS,hObject),
      NV2080_ENGINE_TYPE_GR0, NV2080_ENGINE_TYPE_GR7, NV2080_ENGINE_TYPE_COPY0,NV2080_ENGINE_TYPE_SEC2);
    return 0;
}
'''
    include=ref/'src/common/sdk/nvidia/inc'
    with tempfile.TemporaryDirectory(prefix='private-channel-abi-') as td:
        td=Path(td); (td/'abi.c').write_text(c)
        cmd=['cc','-std=c11','-Wall','-Wextra','-Werror','-I'+str(include),'-I'+str(ref/'src/common/inc'),str(td/'abi.c'),'-o',str(td/'abi')]
        subprocess.run(cmd,check=True); values=json.loads(subprocess.check_output([str(td/'abi')],text=True))
    expected=[0xa06f0112,1,0,0x2080012c,20,0,4,8,12,16,1,8,9,0x26]
    assert values==expected,(values,expected)
    paths=[Path(__file__).resolve(),root/'src/nvidia/kernel/gsp_route.rs',root/'tests/file-cleanup/gsp_close_fixture.rs']+[include/n for n in headers]
    result=dict(passed=True,compiled_vendor_values=values,scope='Published vendor ABI compiled independently; exact controls, sizes, offsets and engine constants used by actual-function scripted fixtures. No firmware behavioral or hardware proof.',sources=[dict(path=str(p),sha256=hashlib.sha256(p.read_bytes()).hexdigest(),bytes=p.stat().st_size) for p in paths])
    a.output.write_text(json.dumps(result,indent=2)+'\n');print('Private channel STOP/EVICT vendor ABI:14 values passed')
if __name__=='__main__':main()
