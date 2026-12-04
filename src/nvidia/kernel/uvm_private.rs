//! One protected UVM RM session with per-runtime firmware devices. All callers
//! hold RM then UVM locks. Native and firmware retirement are separate proofs.
use super::Node;
use crate::ga10x_objects::resources::{ResourceKey, ResourceSet, Retirement};
use crate::{ga10x, gsp_route, kernel_vec::KernelVec};
use nv_rs_abi::NvStatus;
use nv_rs_core::rmapi::{gpu::Kind, node::PrivateVaSpace, server::Caller, status};
use nv_rs_core::uvm::channel_stop::ChannelStop;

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

#[derive(Clone, Copy)]
struct ChannelLeaf {
    handle: u32,
    parent: u32,
    class: u32,
    firmware_retired: bool,
}
impl ChannelLeaf {
    const EMPTY: Self = Self {
        handle: 0,
        parent: 0,
        class: 0,
        firmware_retired: true,
    };
}
#[derive(Clone, Copy)]
struct HeldResources {
    key: ResourceKey,
    set: ResourceSet,
    published: bool,
    retired: bool,
}

#[derive(Clone, Copy)]
struct HeldChannel {
    token: u64,
    owner: u64,
    tree: u64,
    space: HeldSpace,
    ready: bool,
    source_client: u32,
    source_channel: u32,
    instance: u64,
    chid: u32,
    leaves: [ChannelLeaf; 3],
    stopping: bool,
    stop_confirmed: bool,
    evict_confirmed: bool,
    resources: Option<HeldResources>,
}
#[derive(Clone, Copy)]
pub(crate) struct ChannelIdentity {
    pub gpu: u32,
    pub epoch: u64,
    pub client: u32,
    pub subdevice: u32,
    pub retainer: u32,
    pub source_client: u32,
    pub source_channel: u32,
    pub instance: u64,
    pub chid: u32,
    pub space_id: u64,
    pub live: bool,
}

pub(crate) struct Session {
    client: u32,
    devices: KernelVec<Option<Device>>,
    channels: KernelVec<Option<HeldChannel>>,
    next_channel: u64,
}

impl Session {
    pub(crate) const fn new() -> Self {
        Self {
            client: 0,
            devices: KernelVec::new(),
            channels: KernelVec::new(),
            next_channel: 1,
        }
    }

    fn release_empty_client(&mut self, node: &mut Node) -> NvStatus {
        if self.client == 0
            || self.devices.iter().any(Option::is_some)
            || self.channels.iter().any(Option::is_some)
        {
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

    /// Reserve durable ownership before the first native DUP or firmware RPC.
    /// A failure may leave a non-ready record; the VA owner retries its cleanup.
    pub(crate) fn retain_channel(
        &mut self,
        node: &mut Node,
        caller: &Caller,
        held: &HeldSpace,
        owner: u64,
        tree: u64,
        src_client: u32,
        src_channel: u32,
    ) -> Result<u64, NvStatus> {
        let h = held.native;
        if owner == 0 || tree == 0 {
            return Err(status::INVALID_ARGUMENT);
        }
        let (_, _, identity) = self.resolve(node, held, h.gpu_id, held.epoch, false)?;
        node.server.may_share(caller, src_client, src_channel)?;
        let source =
            gsp_route::private_uvm_channel_source(h.gpu_id, held.epoch, src_client, src_channel)
                .ok_or(status::INVALID_STATE)?;
        if source.space_id != identity {
            return Err(status::INVALID_CHANNEL);
        }
        let next = self.next_channel.checked_add(1).ok_or(status::NO_MEMORY)?;
        let position = if let Some(i) = self.channels.iter().position(Option::is_none) {
            i
        } else {
            self.channels.push(None).ok_or(status::NO_MEMORY)?
        };
        let token = self.next_channel;
        self.next_channel = next; // Never recycle a token, including failed attempts.
        self.channels.as_mut_slice()[position] = Some(HeldChannel {
            token,
            owner,
            tree,
            space: *held,
            ready: false,
            source_client: src_client,
            source_channel: src_channel,
            instance: source.instance,
            chid: source.chid,
            leaves: [ChannelLeaf::EMPTY; 3],
            stopping: false,
            stop_confirmed: false,
            evict_confirmed: false,
            resources: None,
        });
        let result =
            self.acquire_channel_leaves(node, caller, position, source.group, source.share);
        if let Err(st) = result {
            // Cleanup is checked, and failure leaves the record and exact flags.
            let _ = self.retire_channel(node, position, false);
            return Err(st);
        }
        self.channels.as_mut_slice()[position]
            .as_mut()
            .unwrap()
            .ready = true;
        Ok(token)
    }

    fn acquire_channel_leaves(
        &mut self,
        node: &mut Node,
        caller: &Caller,
        index: usize,
        group: u32,
        share: u32,
    ) -> Result<(), NvStatus> {
        let state = self.channels.as_mut_slice()[index].as_mut().unwrap();
        let h = state.space.native;
        let mut parent = h.device;
        for (slot, source, class) in [
            (0, group, 0xa06c),
            (1, share, 0x9067),
            (2, state.source_channel, 0xc574),
        ] {
            if source == 0 {
                continue;
            }
            let handle = if class == 0xc574 {
                node.create_private_channel_retainer(
                    caller,
                    h.client,
                    parent,
                    state.source_client,
                    source,
                    h.gpu_id,
                )?
            } else {
                node.retain_private_channel_object(
                    caller,
                    h.client,
                    parent,
                    state.source_client,
                    source,
                    h.gpu_id,
                    class,
                )?
            };
            // Native ownership and failure state precede publication.
            state.leaves[slot] = ChannelLeaf {
                handle,
                parent,
                class,
                firmware_retired: false,
            };
            let st = NvStatus(if class == 0xc574 {
                gsp_route::private_uvm_alloc_channel_retainer(
                    h.gpu_id,
                    state.space.epoch,
                    h.client,
                    parent,
                    handle,
                    state.source_client,
                    source,
                )
            } else {
                gsp_route::private_uvm_duplicate_channel_object(
                    h.gpu_id,
                    state.space.epoch,
                    h.client,
                    parent,
                    handle,
                    state.source_client,
                    source,
                    class,
                )
            });
            state.leaves[slot].firmware_retired =
                gsp_route::private_uvm_object_pending(h.gpu_id, h.client, parent, handle, class)
                    .is_none();
            if st != status::OK {
                return Err(st);
            }
            if class == 0xa06c {
                parent = handle;
            }
        }
        // The actual host pin must name the original canonical instance, even
        // if application numbers are subsequently reused.
        let retained = gsp_route::private_uvm_retained_channel(
            h.gpu_id,
            state.space.epoch,
            h.client,
            state.leaves[2].handle,
        )
        .ok_or(status::INVALID_STATE)?;
        if retained.instance != state.instance
            || retained.chid != state.chid
            || retained.space_id != node.private_space_identity(&h)?
        {
            return Err(status::INVALID_STATE);
        }
        Ok(())
    }

    /// Resolves a ready private record, never a numeric application handle.
    pub(crate) fn channel_identity(
        &self,
        node: &Node,
        owner: u64,
        tree: u64,
        token: u64,
        retiring: bool,
    ) -> Result<ChannelIdentity, NvStatus> {
        let c = self
            .channels
            .iter()
            .flatten()
            .find(|c| c.token == token && c.owner == owner && c.tree == tree)
            .ok_or(status::INVALID_OBJECT_HANDLE)?;
        let h = c.space.native;
        if !c.ready || (!retiring && c.stopping) {
            return Err(status::INVALID_STATE);
        }
        let (_, _, space_id) = self.resolve(node, &c.space, h.gpu_id, c.space.epoch, retiring)?;
        let leaf = c.leaves[2];
        if leaf.handle == 0 || leaf.firmware_retired {
            return Err(status::INVALID_STATE);
        }
        let retained =
            gsp_route::private_uvm_retained_channel(h.gpu_id, c.space.epoch, h.client, leaf.handle)
                .ok_or(status::INVALID_STATE)?;
        if retained.instance != c.instance
            || retained.chid != c.chid
            || retained.space_id != space_id
        {
            return Err(status::INVALID_STATE);
        }
        let d = self
            .devices
            .iter()
            .flatten()
            .find(|d| d.handle == h.device && d.gpu == h.gpu_id && d.epoch == c.space.epoch)
            .ok_or(status::INVALID_STATE)?;
        Ok(ChannelIdentity {
            gpu: h.gpu_id,
            epoch: c.space.epoch,
            client: h.client,
            subdevice: d.subdevice,
            retainer: leaf.handle,
            source_client: retained.client,
            source_channel: retained.channel,
            instance: c.instance,
            chid: c.chid,
            space_id,
            live: retained.live,
        })
    }

    /// Acquire once and commit the lease before metadata lookup or PTE writes.
    /// A failed later step must retire this saved record, not reacquire a lease.
    pub(crate) fn acquire_resources(
        &mut self,
        node: &Node,
        owner: u64,
        tree: u64,
        token: u64,
    ) -> Result<ResourceSet, NvStatus> {
        let id = self.channel_identity(node, owner, tree, token, false)?;
        let index = self.channel_index(owner, tree, token)?;
        if self.channels.as_slice()[index].unwrap().resources.is_some() {
            return Err(status::IN_USE);
        }
        let (key, set) = gsp_route::private_uvm_acquire_resources(
            id.gpu,
            id.epoch,
            id.client,
            id.retainer,
            id.space_id,
        )
        .map_err(NvStatus)?;
        self.channels.as_mut_slice()[index]
            .as_mut()
            .unwrap()
            .resources = Some(HeldResources {
            key,
            set,
            published: false,
            retired: false,
        });
        // Ownership is already saved if a malformed lower-layer result appears.
        if set.lease != key.lease
            || set.instance != id.instance
            || set.chid != id.chid
            || set.space_id != id.space_id
            || key.gpu != id.gpu
            || key.epoch != id.epoch
            || key.client != id.client
            || key.retainer != id.retainer
            || key.space != id.space_id
        {
            return Err(status::INVALID_STATE);
        }
        Ok(set)
    }

    fn channel_index(&self, owner: u64, tree: u64, token: u64) -> Result<usize, NvStatus> {
        self.channels
            .iter()
            .position(|c| c.is_some_and(|c| c.owner == owner && c.tree == tree && c.token == token))
            .ok_or(status::INVALID_OBJECT_HANDLE)
    }

    /// Exact private scope and canonical channel still gate metadata/mapping.
    /// Cached retirement is deliberately handled separately below: partial FREE
    /// may already have removed the ready c574 by the time cleanup retries.
    pub(crate) fn channel_resources(
        &self,
        node: &Node,
        owner: u64,
        tree: u64,
        token: u64,
        retiring: bool,
    ) -> Result<(ResourceKey, ResourceSet), NvStatus> {
        let id = self.channel_identity(node, owner, tree, token, retiring)?;
        let c = self.channels.as_slice()[self.channel_index(owner, tree, token)?].unwrap();
        let r = c.resources.ok_or(status::INVALID_STATE)?;
        if r.retired
            || r.key.gpu != id.gpu
            || r.key.epoch != id.epoch
            || r.key.client != id.client
            || r.key.retainer != id.retainer
            || r.key.space != id.space_id
        {
            return Err(status::INVALID_STATE);
        }
        Ok((r.key, r.set))
    }

    /// Call before the first potentially visible PTE/PROMOTE. On success both
    /// Session and native alias own publication; retries cannot downgrade it.
    pub(crate) fn publish_resources(
        &mut self,
        node: &Node,
        owner: u64,
        tree: u64,
        token: u64,
    ) -> NvStatus {
        let (key, _) = match self.channel_resources(node, owner, tree, token, false) {
            Ok(value) => value,
            Err(st) => return st,
        };
        if let Err(st) = gsp_route::private_uvm_resources_publishing(&key) {
            return NvStatus(st);
        }
        let index = self.channel_index(owner, tree, token).unwrap();
        self.channels.as_mut_slice()[index]
            .as_mut()
            .unwrap()
            .resources
            .as_mut()
            .unwrap()
            .published = true;
        status::OK
    }

    /// Retired is trusted evidence from the mapping owner of COMPLETE range and
    /// binding retirement. Successful channel STOP/eviction alone does not call
    /// this or authorize dropping still-published mappings. Save success before
    /// any separately fallible firmware/native FREE.
    pub(crate) fn retire_resources(
        &mut self,
        owner: u64,
        tree: u64,
        token: u64,
        evidence: Retirement,
    ) -> NvStatus {
        let index = match self.channel_index(owner, tree, token) {
            Ok(i) => i,
            Err(st) => return st,
        };
        self.retire_resources_at(index, evidence, false)
    }

    fn retire_resources_at(
        &mut self,
        index: usize,
        evidence: Retirement,
        stopped: bool,
    ) -> NvStatus {
        let c = self.channels.as_mut_slice()[index].as_mut().unwrap();
        let h = c.space.native;
        if h.client != self.client
            || c.space.epoch == 0
            || (if stopped {
                !ga10x::stopped_epoch_matches(h.gpu_id, c.space.epoch)
            } else {
                ga10x::flush_epoch(h.gpu_id) != Some(c.space.epoch)
            })
        {
            return status::INVALID_STATE;
        }
        let Some(r) = c.resources.as_mut() else {
            return status::OK;
        };
        if r.retired {
            return status::OK;
        }
        if stopped {
            // Exact whole-runtime stop owns retirement of the complete native
            // arena. Never resolve this old key on an absent/replacement runtime.
            r.retired = true;
            return status::OK;
        }
        if evidence == Retirement::Uncertain
            || (r.published && evidence == Retirement::Unpublished)
            || (r.published && !(c.stop_confirmed && c.evict_confirmed))
        {
            return status::IN_USE;
        }
        if let Err(st) = gsp_route::private_uvm_release_resources(&r.key, evidence) {
            return NvStatus(st);
        }
        r.retired = true;
        status::OK
    }

    /// Scope lookup remains available after partial leaf retirement. It grants
    /// no identity or stop proof; the backend still checks this file's page tree.
    pub(crate) fn channel_tree(&self, owner: u64, token: u64) -> Option<u64> {
        self.channels
            .iter()
            .flatten()
            .find(|c| c.owner == owner && c.token == token)
            .map(|c| c.tree)
    }

    /// A completed stop survives partial firmware/native free. Requiring a live
    /// c574 on that retry would strand the record after its own successful free.
    pub(crate) fn stop_channel(
        &mut self,
        node: &Node,
        owner: u64,
        tree: u64,
        token: u64,
        immediate: bool,
    ) -> Result<ChannelStop, NvStatus> {
        let i = self
            .channels
            .iter()
            .position(|c| c.is_some_and(|c| c.owner == owner && c.tree == tree && c.token == token))
            .ok_or(status::INVALID_OBJECT_HANDLE)?;
        let c = self.channels.as_slice()[i].unwrap();
        let h = c.space.native;
        if h.client != self.client || c.space.epoch == 0 {
            return Err(status::INVALID_STATE);
        }
        let runtime_stopped = ga10x::stopped_epoch_matches(h.gpu_id, c.space.epoch);
        if !runtime_stopped && ga10x::flush_epoch(h.gpu_id) != Some(c.space.epoch) {
            return Err(status::INVALID_STATE);
        }
        if runtime_stopped || (c.stop_confirmed && c.evict_confirmed) {
            let state = self.channels.as_mut_slice()[i].as_mut().unwrap();
            state.stopping = true;
            state.stop_confirmed = true;
            state.evict_confirmed = true;
            return Ok(ChannelStop::Stopped);
        }
        let id = self.channel_identity(node, owner, tree, token, true)?;
        self.channels.as_mut_slice()[i].as_mut().unwrap().stopping = true;
        let (stop, evict) = gsp_route::private_uvm_stop_channel(
            id.gpu,
            id.epoch,
            id.client,
            id.subdevice,
            id.retainer,
            id.instance,
            id.chid,
            id.space_id,
            c.stop_confirmed,
            c.evict_confirmed,
            immediate,
        );
        let state = self.channels.as_mut_slice()[i].as_mut().unwrap();
        state.stop_confirmed = stop;
        state.evict_confirmed = evict;
        Ok(if stop && evict {
            ChannelStop::Stopped
        } else {
            ChannelStop::Unconfirmed
        })
    }

    /// Caller must first retire retained descriptors and mapped/bound resources.
    /// Native frees can fail independently after firmware frees; flags survive.
    pub(crate) fn release_channel(
        &mut self,
        node: &mut Node,
        owner: u64,
        tree: u64,
        token: u64,
        stopped: bool,
    ) -> NvStatus {
        let Some(i) = self.channels.iter().position(|c| {
            c.is_some_and(|c| c.token == token && c.owner == owner && c.tree == tree)
        }) else {
            return status::INVALID_OBJECT_HANDLE;
        };
        self.retire_channel(node, i, stopped)
    }

    fn retire_channel(&mut self, node: &mut Node, index: usize, stopped: bool) -> NvStatus {
        let c = self.channels.as_mut_slice()[index].as_mut().unwrap();
        let h = c.space.native;
        if h.client != self.client
            || c.space.epoch == 0
            || (if stopped {
                !ga10x::stopped_epoch_matches(h.gpu_id, c.space.epoch)
            } else {
                ga10x::flush_epoch(h.gpu_id) != Some(c.space.epoch)
            })
        {
            return status::INVALID_STATE;
        }
        if c.stopping && !(c.stop_confirmed && c.evict_confirmed) && !stopped {
            return status::IN_USE;
        }
        // Published mappings/binding need explicit callback retirement, even
        // after STOP. Keep their ready identity available for pending STOP.
        if !stopped && c.resources.is_some_and(|r| r.published && !r.retired) {
            return status::IN_USE;
        }
        // Close admission before fallible unpublished lease cleanup. Failed
        // registration may lose its portable token, so VA cleanup must be able
        // to retry this record through retire_space_channels.
        c.ready = false;
        let st = self.retire_resources_at(index, Retirement::Unpublished, stopped);
        if st != status::OK {
            return st;
        }
        let c = self.channels.as_mut_slice()[index].as_mut().unwrap();
        // Retainer, context share, then group: exact child-before-parent order.
        for i in [2, 1, 0] {
            let leaf = &mut c.leaves[i];
            if leaf.handle == 0 {
                continue;
            }
            if !leaf.firmware_retired {
                let st = NvStatus(gsp_route::private_uvm_free_leaf(
                    &mut node.gpu_nice,
                    h.gpu_id,
                    c.space.epoch,
                    h.client,
                    leaf.parent,
                    leaf.handle,
                    leaf.class,
                    stopped,
                ));
                if st != status::OK {
                    return st;
                }
                leaf.firmware_retired = true;
            }
            let st = node.release_private_channel_object_after_retirement(
                h.client,
                leaf.parent,
                leaf.handle,
                leaf.class,
            );
            if st != status::OK {
                return st;
            }
            *leaf = ChannelLeaf::EMPTY;
        }
        self.channels.as_mut_slice()[index] = None;
        status::OK
    }

    fn retire_space_channels(
        &mut self,
        node: &mut Node,
        held: &HeldSpace,
        stopped: bool,
    ) -> NvStatus {
        let h = held.native;
        for i in 0..self.channels.len() {
            let Some(c) = self.channels.as_slice()[i] else {
                continue;
            };
            if c.space.native.client != h.client
                || c.space.native.handle != h.handle
                || c.space.epoch != held.epoch
            {
                continue;
            }
            if c.ready && !stopped {
                return status::IN_USE;
            }
            let st = self.retire_channel(node, i, stopped);
            if st != status::OK {
                return st;
            }
        }
        status::OK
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
        let st = self.retire_space_channels(node, state, stopped);
        if st != status::OK {
            return st;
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
        if self.devices.iter().any(Option::is_some) || self.channels.iter().any(Option::is_some) {
            return status::IN_USE;
        }
        let st = self.release_empty_client(node);
        if st == status::OK {
            self.devices.clear_and_free();
            self.channels.clear_and_free();
        }
        st
    }
}
