//! One protected UVM RM session with per-runtime firmware devices. All callers
//! hold RM then UVM locks. Native and firmware retirement are separate proofs.
use super::Node;
use crate::{ga10x, gsp_route, kernel_vec::KernelVec};
use nv_rs_abi::NvStatus;
use nv_rs_core::rmapi::{gpu::Kind, node::PrivateVaSpace, server::Caller, status};

#[derive(Clone, Copy)]
pub(crate) struct HeldSpace {
    native: PrivateVaSpace,
    epoch: u64,
    ready: bool,
    firmware_retired: bool,
}

#[derive(Clone, Copy)]
struct Device {
    gpu: u32,
    epoch: u64,
    handle: u32,
    subdevice: u32,
    subdevice_retired: bool,
    firmware_retired: bool,
    root_retired: bool,
}

pub(crate) struct Session {
    client: u32,
    devices: KernelVec<Option<Device>>,
}

impl Session {
    pub(crate) const fn new() -> Self {
        Self {
            client: 0,
            devices: KernelVec::new(),
        }
    }

    fn release_empty_client(&mut self, node: &mut Node) -> NvStatus {
        if self.client == 0 || self.devices.iter().any(Option::is_some) {
            return status::OK;
        }
        let st = node.server.release_private_client(self.client);
        if st == status::OK {
            self.client = 0;
        }
        st
    }

    fn device(&mut self, node: &mut Node, gpu: u32, epoch: u64) -> Result<u32, NvStatus> {
        if epoch == 0 || ga10x::mapping_epoch(gpu) != Some(epoch) {
            return Err(status::INVALID_STATE);
        }
        if let Some(index) = self
            .devices
            .iter()
            .position(|d| d.is_some_and(|d| d.gpu == gpu))
        {
            let d = self.devices.as_slice()[index].unwrap();
            if d.epoch != epoch || !node.server.is_private_client(self.client) {
                return Err(status::INVALID_STATE);
            }
            if !node.classes.find(self.client, d.handle).is_some_and(|e| {
                e.kind == Kind::Device && e.parent == self.client && e.gpu_id == gpu
            }) {
                return Err(status::INVALID_STATE);
            }
            if !d.firmware_retired
                && !d.root_retired
                && !d.subdevice_retired
                && Self::subdevice_ready(node, self.client, &d)
                && gsp_route::private_uvm_object_pending(
                    gpu,
                    self.client,
                    self.client,
                    d.handle,
                    0x80,
                ) == Some(false)
                && !gsp_route::client_pending(self.client)
            {
                return Ok(d.handle);
            }
            // A prior failed creation/retirement is not a usable cache entry.
            // Retry its checked cleanup before allocating another handle.
            let st = self.retire_device(node, index, false);
            if st != status::OK {
                return Err(st);
            }
        }
        let position = if let Some(i) = self.devices.iter().position(Option::is_none) {
            i
        } else {
            self.devices.push(None).ok_or(status::NO_MEMORY)?
        };
        if self.client == 0 {
            self.client = node.server.create_private_client()?;
        }
        let handle = match node.create_private_device(self.client, gpu) {
            Ok(handle) => handle,
            Err(st) => {
                let _ = self.release_empty_client(node);
                return Err(st);
            }
        };
        // Both the native device and its failure record precede either RPC.
        self.devices.as_mut_slice()[position] = Some(Device {
            gpu,
            epoch,
            handle,
            subdevice: 0,
            subdevice_retired: true,
            firmware_retired: false,
            root_retired: false,
        });
        let st = NvStatus(gsp_route::private_uvm_alloc_device(
            gpu,
            epoch,
            self.client,
            handle,
        ));
        let d = self.devices.as_mut_slice()[position].as_mut().unwrap();
        // These observations follow this creation under the same RM lock. A
        // definite rejection/unpublished request has no mirror; uncertain ones
        // retain it. They are not a general absent-mirror retirement shortcut.
        d.firmware_retired =
            gsp_route::private_uvm_object_pending(gpu, self.client, self.client, handle, 0x80)
                .is_none();
        d.root_retired = gsp_route::private_uvm_root_pending(gpu, self.client).is_none();
        if st != status::OK {
            return Err(st);
        }
        let subdevice = node.create_private_subdevice(self.client, handle)?;
        // Publish its native ownership into the cache before firmware allocation.
        d.subdevice = subdevice;
        d.subdevice_retired = false;
        let st = NvStatus(gsp_route::private_uvm_alloc_subdevice(
            gpu,
            epoch,
            self.client,
            handle,
            subdevice,
        ));
        d.subdevice_retired =
            gsp_route::private_uvm_object_pending(gpu, self.client, handle, subdevice, 0x2080)
                .is_none();
        if st == status::OK {
            Ok(handle)
        } else {
            Err(st)
        }
    }

    fn subdevice_ready(node: &Node, client: u32, d: &Device) -> bool {
        d.subdevice != 0
            && !d.subdevice_retired
            && node.classes.find(client, d.subdevice).is_some_and(|e| {
                e.kind == Kind::Subdevice
                    && e.parent == d.handle
                    && e.gpu_id == d.gpu
                    && e.instance == 0
            })
            && gsp_route::private_uvm_object_pending(d.gpu, client, d.handle, d.subdevice, 0x2080)
                == Some(false)
    }

    /// `held` is durable storage owned by the page tree before firmware DUP.
    /// On error Some means cleanup failed or publication remains uncertain.
    pub(crate) fn retain(
        &mut self,
        node: &mut Node,
        caller: &Caller,
        src_client: u32,
        src_object: u32,
        gpu: u32,
        epoch: u64,
        held: &mut Option<HeldSpace>,
    ) -> NvStatus {
        if held.is_some() {
            return status::INVALID_STATE;
        }
        if let Err(st) = node.server.may_share(caller, src_client, src_object) {
            return st;
        }
        if let Err(st) = node
            .classes
            .external_space_identity(src_client, src_object, gpu)
        {
            return st;
        }
        if node
            .classes
            .page_directory(src_client, src_object)
            .is_some()
        {
            return status::INVALID_DEVICE;
        }
        if !gsp_route::private_uvm_source_ready(gpu, epoch, src_client, src_object) {
            return status::INVALID_STATE;
        }
        let device = match self.device(node, gpu, epoch) {
            Ok(d) => d,
            Err(st) => return st,
        };
        let native = match node.retain_private_space(
            caller,
            self.client,
            device,
            src_client,
            src_object,
            gpu,
        ) {
            Ok(native) => native,
            Err(st) => return st,
        };
        *held = Some(HeldSpace {
            native,
            epoch,
            ready: false,
            firmware_retired: false,
        });
        let st = NvStatus(gsp_route::private_uvm_duplicate(
            gpu,
            epoch,
            native.client,
            native.device,
            native.handle,
            src_client,
            src_object,
        ));
        let state = held.as_mut().unwrap();
        state.ready = st == status::OK;
        state.firmware_retired = gsp_route::private_uvm_object_pending(
            gpu,
            native.client,
            native.device,
            native.handle,
            0x90f1,
        )
        .is_none();
        if st != status::OK && state.firmware_retired {
            let _ = self.release(node, held, false);
        }
        st
    }

    /// Resolve the retained alias; the application's numeric handle is irrelevant.
    pub(crate) fn resolve(
        &self,
        node: &Node,
        held: &HeldSpace,
        gpu: u32,
        epoch: u64,
        retiring: bool,
    ) -> Result<(u32, u32, u64), NvStatus> {
        let h = held.native;
        let Some(d) = self
            .devices
            .iter()
            .flatten()
            .find(|d| d.gpu == gpu && d.epoch == epoch && d.handle == h.device)
        else {
            return Err(status::INVALID_STATE);
        };
        if h.client != self.client
            || h.gpu_id != gpu
            || held.epoch != epoch
            || !held.ready
            || held.firmware_retired
            || d.firmware_retired
            || d.root_retired
            || !Self::subdevice_ready(node, self.client, d)
            || epoch == 0
            || (if retiring {
                ga10x::flush_epoch(gpu)
            } else {
                ga10x::mapping_epoch(gpu)
            }) != Some(epoch)
            || gsp_route::private_uvm_object_pending(gpu, h.client, h.device, h.handle, 0x90f1)
                != Some(false)
        {
            return Err(status::INVALID_STATE);
        }
        let identity = node.private_space_identity(&h)?;
        Ok((h.client, h.handle, identity))
    }

    /// Caller has retired directory walks, cache, TLB and backing pins (or has
    /// exact whole-runtime stop evidence). Successful firmware free is durable
    /// before native free, which can fail independently and must remain retryable.
    pub(crate) fn release(
        &mut self,
        node: &mut Node,
        held: &mut Option<HeldSpace>,
        stopped: bool,
    ) -> NvStatus {
        let Some(state) = held.as_mut() else {
            return status::OK;
        };
        let h = state.native;
        if h.client != self.client
            || state.epoch == 0
            || (if stopped {
                !ga10x::stopped_epoch_matches(h.gpu_id, state.epoch)
            } else {
                ga10x::flush_epoch(h.gpu_id) != Some(state.epoch)
            })
        {
            return status::INVALID_STATE;
        }
        if let Err(st) = node.private_space_identity(&h) {
            return st;
        }
        if !stopped && node.classes.page_directory(h.client, h.handle).is_some() {
            return status::IN_USE;
        }
        if !state.firmware_retired {
            let st = NvStatus(gsp_route::private_uvm_free_leaf(
                &mut node.gpu_nice,
                h.gpu_id,
                state.epoch,
                h.client,
                h.device,
                h.handle,
                0x90f1,
                stopped,
            ));
            if st != status::OK {
                return st;
            }
            state.firmware_retired = true;
        }
        let st = node.release_private_space_after_retirement(&h);
        if st == status::OK {
            *held = None;
        }
        st
    }

    fn retire_device(&mut self, node: &mut Node, index: usize, stopped: bool) -> NvStatus {
        let d = self.devices.as_mut_slice()[index].as_mut().unwrap();
        if if stopped {
            !ga10x::stopped_epoch_matches(d.gpu, d.epoch)
        } else {
            ga10x::flush_epoch(d.gpu) != Some(d.epoch)
        } {
            return status::INVALID_STATE;
        }
        if node
            .server
            .has_children_except(self.client, d.handle, d.subdevice)
        {
            return status::IN_USE;
        }
        if d.subdevice != 0 {
            if node.server.has_children(self.client, d.subdevice) {
                return status::IN_USE;
            }
            if !d.subdevice_retired {
                let st = NvStatus(gsp_route::private_uvm_free_leaf(
                    &mut node.gpu_nice,
                    d.gpu,
                    d.epoch,
                    self.client,
                    d.handle,
                    d.subdevice,
                    0x2080,
                    stopped,
                ));
                if st != status::OK {
                    return st;
                }
                d.subdevice_retired = true;
            }
            let st =
                node.release_private_subdevice_after_retirement(self.client, d.handle, d.subdevice);
            if st != status::OK {
                return st;
            }
            d.subdevice = 0;
        }
        if !d.firmware_retired {
            let st = NvStatus(gsp_route::private_uvm_free_leaf(
                &mut node.gpu_nice,
                d.gpu,
                d.epoch,
                self.client,
                self.client,
                d.handle,
                0x80,
                stopped,
            ));
            if st != status::OK {
                return st;
            }
            d.firmware_retired = true;
        }
        if !d.root_retired {
            let st = NvStatus(gsp_route::private_uvm_free_root(
                &mut node.gpu_nice,
                d.gpu,
                d.epoch,
                self.client,
                stopped,
            ));
            if st != status::OK {
                return st;
            }
            d.root_retired = true;
        }
        let st = node.release_private_device_after_retirement(self.client, d.handle);
        if st != status::OK {
            return st;
        }
        self.devices.as_mut_slice()[index] = None;
        self.release_empty_client(node)
    }

    /// Retire an unused cache before releasing a registration's native GPU hold.
    /// Other files' live VA aliases own their own holds and keep the cache alive.
    pub(crate) fn retire_gpu(
        &mut self,
        node: &mut Node,
        gpu: u32,
        epoch: u64,
        stopped: bool,
    ) -> NvStatus {
        let Some(index) = self
            .devices
            .iter()
            .position(|d| d.is_some_and(|d| d.gpu == gpu))
        else {
            return self.release_empty_client(node);
        };
        let d = self.devices.as_slice()[index].unwrap();
        if d.epoch != epoch {
            return status::INVALID_STATE;
        }
        if !stopped
            && node
                .server
                .has_children_except(self.client, d.handle, d.subdevice)
        {
            return status::OK;
        }
        self.retire_device(node, index, stopped)
    }

    /// Called after all runtime stops, before the RM node itself is destroyed.
    pub(crate) fn finish(&mut self, node: &mut Node) -> NvStatus {
        if self.devices.iter().any(Option::is_some) {
            return status::IN_USE;
        }
        let st = self.release_empty_client(node);
        if st == status::OK {
            self.devices.clear_and_free();
        }
        st
    }
}
