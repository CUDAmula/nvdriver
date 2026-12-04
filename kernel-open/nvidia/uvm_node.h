/* SPDX-License-Identifier: MIT */
#ifndef NV_RS_UVM_NODE_H
#define NV_RS_UVM_NODE_H
#include <linux/types.h>
struct device;
int nv_rs_uvm_node_init(void);
void nv_rs_uvm_node_exit(void);
int nv_rs_uvm_retire_gpu(u32 gpu_id, u64 epoch, bool stopped);
void nv_rs_uvm_unmap_gpu_dev(struct device *dev);
void nv_rs_uvm_schedule_deferred_drain(void);
#endif
