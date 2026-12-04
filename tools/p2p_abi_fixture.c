/* Independent R620 header oracle; no GPU/device access. */
#include <stddef.h>
#include <stdio.h>
#include "nvtypes.h"
#include "nvmisc.h"
#include "ctrl/ctrl0000/ctrl0000system.h"
#include "nvrm_registry.h"
#include "ctrl/ctrl0080/ctrl0080dma.h"
#include "ctrl/ctrl2080/ctrl2080fifo.h"
#include "class/clc574.h"
#define CAP(f) DRF_DEF(0000_CTRL_SYSTEM, _GET_P2P_CAPS, f, _TRUE)
#define OFFSET(t, f) printf("\"" #f "\":%zu,", offsetof(t, f))
int main(void) {
    typedef NV0000_CTRL_SYSTEM_GET_P2P_CAPS_MATRIX_PARAMS M;
    typedef NV0000_CTRL_SYSTEM_GET_P2P_CAPS_V2_PARAMS V;
    printf("{\"matrix_bytes\":%zu,\"v2_bytes\":%zu,\"v1_bytes\":%zu,",
           sizeof(M), sizeof(V), sizeof(NV0000_CTRL_SYSTEM_GET_P2P_CAPS_PARAMS));
    OFFSET(M, p2pCaps); OFFSET(M, a2bOptimalReadCes); OFFSET(M, a2bOptimalWriteCes);
    OFFSET(M, b2aOptimalReadCes); OFFSET(M, b2aOptimalWriteCes);
    OFFSET(V, p2pCapsStatus); OFFSET(V, busPeerIds); OFFSET(V, busEgmPeerIds);
    printf("\"status_count\":%u,\"bar1_rw_caps\":%u,\"prop_bit\":%u,\"atomics_bit\":%u,",
           NV0000_CTRL_P2P_CAPS_INDEX_TABLE_SIZE,
           CAP(_WRITES_SUPPORTED) | CAP(_READS_SUPPORTED) | CAP(_PCI_SUPPORTED) | CAP(_PCI_BAR1_SUPPORTED),
           CAP(_PROP_SUPPORTED), CAP(_ATOMICS_SUPPORTED));
    printf("\"read_mask\":%u,\"write_mask\":%u,\"atomics_mask\":%u,\"atomics_enable\":%u,\"atomics_default\":%u,",
           DRF_SHIFTMASK(NV_REG_STR_CL_FORCE_P2P_READ), DRF_SHIFTMASK(NV_REG_STR_CL_FORCE_P2P_WRITE),
           DRF_SHIFTMASK(NV_REG_STR_CL_FORCE_P2P_ATOMICS),
           DRF_DEF(_REG_STR_CL, _FORCE_P2P, _ATOMICS, _ENABLE),
           DRF_DEF(_REG_STR_CL, _FORCE_P2P, _ATOMICS, _DEFAULT));
    printf("\"directory_set_bytes\":%zu,\"directory_unset_bytes\":%zu,\"disable_channels_bytes\":%zu,",
           sizeof(NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS), sizeof(NV0080_CTRL_DMA_UNSET_PAGE_DIRECTORY_PARAMS),
           sizeof(NV2080_CTRL_FIFO_DISABLE_CHANNELS_PARAMS));
    printf("\"set_cmd\":%u,\"unset_cmd\":%u,\"disable_cmd\":%u,\"disable_limit\":%u,",
           NV0080_CTRL_CMD_DMA_SET_PAGE_DIRECTORY, NV0080_CTRL_CMD_DMA_UNSET_PAGE_DIRECTORY,
           NV2080_CTRL_CMD_FIFO_DISABLE_CHANNELS, NV2080_CTRL_FIFO_DISABLE_CHANNELS_MAX_ENTRIES);
    OFFSET(NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS, numEntries);
    OFFSET(NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS, flags);
    OFFSET(NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS, hVASpace);
    OFFSET(NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS, chId);
    OFFSET(NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS, subDeviceId);
    OFFSET(NV0080_CTRL_DMA_SET_PAGE_DIRECTORY_PARAMS, pasid);
    OFFSET(NV2080_CTRL_FIFO_DISABLE_CHANNELS_PARAMS, numChannels);
    OFFSET(NV2080_CTRL_FIFO_DISABLE_CHANNELS_PARAMS, hClientList);
    OFFSET(NV2080_CTRL_FIFO_DISABLE_CHANNELS_PARAMS, hChannelList);
    printf("\"directory_sysmem_flags\":%u,\"retainer_class\":%u,\"retainer_params_bytes\":%zu,",
           DRF_DEF(0080, _CTRL_DMA_SET_PAGE_DIRECTORY_FLAGS, _APERTURE, _SYSMEM_COH) |
           DRF_DEF(0080, _CTRL_DMA_SET_PAGE_DIRECTORY_FLAGS, _ALL_CHANNELS, _TRUE),
           UVM_CHANNEL_RETAINER, sizeof(NV_UVM_CHANNEL_RETAINER_ALLOC_PARAMS));
    printf("\"disabled\":%u,\"unsupported\":%u,\"not_ready\":%u}\n",
           NV0000_P2P_CAPS_STATUS_DISABLED_BY_REGKEY, NV0000_P2P_CAPS_STATUS_NOT_SUPPORTED,
           NV0000_P2P_CAPS_STATUS_NOT_READY);
    return 0;
}
