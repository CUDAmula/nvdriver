/* Offline oracle linked with the selected NVIDIA msgq.c, without hardware. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvtypes.h"
#include "core/core.h"
#include "msgq/msgq.h"
#include "msgq/msgq_priv.h"

void osGpuWriteReg032(OBJGPU *gpu, NvU32 reg, NvV32 value) { (void)reg; gpu->observed = value; }
NvU32 osGpuReadReg032(OBJGPU *gpu, NvU32 reg) { (void)reg; return gpu->observed; }

int main(void) {
    unsigned direction, count, observed, local, cached;
    msgqMetadata queue;
    msgqHandle handle;
    OBJGPU gpu = {0};
    unsigned char *memory = calloc(1, COMMAND_BYTES);
    if (!memory || msgqInit(&handle, &queue) ||
        msgqTxCreate(handle, memory, COMMAND_BYTES, 4096, 4, 12, &gpu, 0, 1)) return 1;
    for (unsigned i = 0; i < sizeof(msgqTxHeader); ++i) printf("%02x", memory[i]);
    printf("\n");
    free(memory);
    while (scanf("%u %u %u %u %u", &direction, &count, &observed, &local, &cached) == 5) {
        memset(&queue, 0, sizeof queue);
        gpu.observed = observed;
        queue.pGpu = &gpu;
        if (!direction) {
            queue.txLinked = NV_TRUE;
            queue.tx.msgCount = count;
            queue.txWritePtr = local;
            queue.txReadPtr = cached;
            unsigned space = msgqTxGetFreeSpace(&queue);
            printf("%u %u\n", queue.txReadPtr, space);
        } else {
            queue.rxLinked = NV_TRUE;
            queue.rx.msgCount = count;
            queue.rxReadPtr = local;
            queue.rxWritePtr = cached;
            unsigned space = msgqRxGetReadAvailable(&queue);
            printf("%u %u\n", queue.rxWritePtr, space);
        }
    }
    return 0;
}
