//! Native UVM channel callbacks. RM-node then UVM locks serialize every entry.
//! Ownership is installed before PTE/RPC publication and survives ioctl failure.
use super::*;
use crate::ga10x_objects::resources::{Metadata, ResourceKey, ResourceSet, Retirement};

#[derive(Clone, Copy)]
struct Use {
    descriptor: u64,
    range: MappingRange,
}
struct Channel {
    token: u64,
    tree: u64,
    published: bool,
    bind_attempted: bool,
    stopped: bool,
    retired: bool,
    failed: bool,
    uses: KernelVec<Use>,
}
#[derive(Clone, Copy)]
struct Map {
    descriptor: u64,
    range: MappingRange,
    cache_on_unmap: bool,
    ready: bool,
}
pub(super) struct Channels {
    channels: KernelVec<Option<Channel>>,
    maps: KernelVec<Option<Map>>,
}
impl Channels {
    pub(super) const fn new() -> Self {
        Self {
            channels: KernelVec::new(),
            maps: KernelVec::new(),
        }
    }
    pub(super) fn clear(&mut self) {
        for c in self.channels.iter_mut().flatten() {
            c.uses.clear_and_free();
        }
        self.channels.clear_and_free();
        self.maps.clear_and_free();
    }
    fn index(&self, token: u64) -> Result<usize, NvStatus> {
        self.channels
            .iter()
            .position(|c| c.as_ref().is_some_and(|c| c.token == token))
            .ok_or(status::INVALID_CHANNEL)
    }
    fn channel_slot(&mut self) -> Option<usize> {
        self.channels
            .iter()
            .position(Option::is_none)
            .or_else(|| self.channels.push(None))
    }
    fn map_slot(&mut self) -> Option<usize> {
        self.maps
            .iter()
            .position(Option::is_none)
            .or_else(|| self.maps.push(None))
    }
}

impl SysmemPageTree {
    fn channel_key(
        &self,
        index: usize,
        retiring: bool,
    ) -> Result<(ResourceKey, ResourceSet), NvStatus> {
        let c = self.channels.channels.as_slice()[index]
            .as_ref()
            .ok_or(status::INVALID_CHANNEL)?;
        if c.retired || (!retiring && (c.failed || c.stopped)) {
            return Err(status::INVALID_STATE);
        }
        let result = unsafe {
            rmapi_node::uvm_private_resources(self.owner as u64, c.tree, c.token, retiring)
        }?;
        if result.0.gpu != self.gpu_id
            || result.0.epoch != self.epoch
            || result.0.space != self.rm_space_id
        {
            return Err(status::INVALID_STATE);
        }
        Ok(result)
    }

    fn channel_metadata(
        &self,
        index: usize,
        id: u32,
        retiring: bool,
    ) -> Result<Metadata, NvStatus> {
        let (key, set) = self.channel_key(index, retiring)?;
        for i in 0..set.count {
            let m = crate::gsp_route::private_uvm_resource_info(&key, i).map_err(NvStatus)?;
            if m.buffer_type == id {
                return Ok(m);
            }
        }
        Err(status::INVALID_ARGUMENT)
    }

    fn channel_publish(&mut self, index: usize) -> Result<(), NvStatus> {
        let c = self.channels.channels.as_slice()[index].as_ref().unwrap();
        let st = unsafe {
            rmapi_node::uvm_publish_private_resources(self.owner as u64, c.tree, c.token)
        };
        if st != status::OK {
            return Err(st);
        }
        self.channels.channels.as_mut_slice()[index]
            .as_mut()
            .unwrap()
            .published = true;
        Ok(())
    }

    /// A failed retain which never returned a token remains in this tree and in
    /// Session. Its next admission or VA teardown can finish checked cleanup.
    pub(super) fn retain_native_channel(
        &mut self,
        source: &RmUserObject,
        out: &mut ChannelInfo,
    ) -> NvStatus {
        out.token = 0;
        out.resource_count = 0;
        if !self.can_map() || self.rm_handle(false).is_err() {
            return status::INVALID_STATE;
        }
        for i in 0..self.channels.channels.len() {
            if self.channels.channels.as_slice()[i]
                .as_ref()
                .is_some_and(|c| c.failed)
                && self.release_native_channel_at(i).is_err()
            {
                return nv_rs_core::rmapi::status::IN_USE;
            }
        }
        let Some(index) = self.channels.channel_slot() else {
            return status::NO_MEMORY;
        };
        let Some(held) = self.private_space.as_ref() else {
            return status::INVALID_STATE;
        };
        let token = match unsafe {
            rmapi_node::uvm_retain_private_channel(
                held,
                self.owner as u64,
                self.token,
                source.control_fd,
                source.client,
                source.object,
            )
        } {
            Ok(t) => t,
            Err(st) => return st, // Session owns any partial leaf reservations.
        };
        self.channels.channels.as_mut_slice()[index] = Some(Channel {
            token,
            tree: self.token,
            published: false,
            bind_attempted: false,
            stopped: false,
            retired: false,
            failed: true,
            uses: KernelVec::new(),
        });
        let st = self.fill_native_channel(index, out);
        if st != status::OK {
            // Failed cleanup remains discoverable even though no token escapes.
            let _ = self.release_native_channel_at(index);
            out.token = 0;
            out.resource_count = 0;
        }
        st
    }

    #[inline(never)]
    fn fill_native_channel(&mut self, index: usize, out: &mut ChannelInfo) -> NvStatus {
        let c = self.channels.channels.as_slice()[index].as_ref().unwrap();
        let set = match unsafe {
            rmapi_node::uvm_acquire_private_resources(self.owner as u64, c.tree, c.token)
        } {
            Ok(set) => set,
            Err(st) => return st,
        };
        if set.count > out.resources.len() {
            return status::INVALID_STATE;
        }
        let (key, _) = match unsafe {
            rmapi_node::uvm_private_resources(self.owner as u64, c.tree, c.token, false)
        } {
            Ok(value) => value,
            Err(st) => return st,
        };
        if key.gpu != self.gpu_id || key.epoch != self.epoch || key.space != self.rm_space_id {
            return status::INVALID_STATE;
        }
        for i in 0..set.count {
            let m = match crate::gsp_route::private_uvm_resource_info(&key, i) {
                Ok(m) => m,
                Err(st) => return NvStatus(st),
            };
            if m.page_size != PAGE_4K as u32
                || m.contiguous == 0
                || m.kind != 0
                || m.page_count
                    .checked_mul(PAGE_4K)
                    .is_none_or(|n| n == 0 || n < m.size)
                || !matches!(m.aperture, 1 | 2)
            {
                return status::NOT_SUPPORTED;
            }
            out.resources[i] = ChannelResource {
                id: m.buffer_type,
                descriptor: m.buffer_handle,
                alignment: m.alignment,
                size: m.size,
                page_size: u64::from(m.page_size),
            };
        }
        out.token = c.token;
        out.runlist_id = set.runlist;
        out.tsg = set.has_group.then_some(set.group);
        out.resource_count = set.count;
        self.channels.channels.as_mut_slice()[index]
            .as_mut()
            .unwrap()
            .failed = false;
        status::OK
    }

    fn add_channel_use(
        &mut self,
        index: usize,
        descriptor: u64,
        range: MappingRange,
    ) -> Result<(), NvStatus> {
        let c = self.channels.channels.as_mut_slice()[index]
            .as_mut()
            .unwrap();
        if let Some(old) = c.uses.iter().find(|u| u.descriptor == descriptor) {
            return if old.range == range {
                Ok(())
            } else {
                Err(status::INVALID_ARGUMENT)
            };
        }
        c.uses
            .push(Use { descriptor, range })
            .ok_or(status::NO_MEMORY)?;
        Ok(())
    }

    #[inline(never)]
    pub(super) fn map_native_channel_resource(
        &mut self,
        token: u64,
        resource: &ChannelResource,
        va: u64,
    ) -> NvStatus {
        if !self.can_map() || self.rm_handle(false).is_err() {
            return status::INVALID_STATE;
        }
        let index = match self.channels.index(token) {
            Ok(i) => i,
            Err(st) => return st,
        };
        let meta = match self.channel_metadata(index, resource.id, false) {
            Ok(m) => m,
            Err(st) => return st,
        };
        if resource.descriptor != meta.buffer_handle
            || meta.page_count.checked_mul(PAGE_4K) != Some(resource.size)
            || resource.page_size != PAGE_4K
            || va % meta.alignment.max(PAGE_4K) != 0
        {
            return status::INVALID_ARGUMENT;
        }
        let range = match MappingRange::new(va, resource.size, PAGE_4K) {
            Ok(r) => r,
            Err(st) => return st,
        };
        if self
            .channels
            .maps
            .iter()
            .flatten()
            .any(|m| m.range.start <= range.end && range.start <= m.range.end)
        {
            return nv_rs_core::rmapi::status::IN_USE;
        }
        let (key, _) = match self.channel_key(index, false) {
            Ok(k) => k,
            Err(st) => return st,
        };
        let (pa, sysmem) = match crate::gsp_route::private_uvm_resource_span(
            &key,
            resource.descriptor,
            0,
            resource.size,
        ) {
            Ok(span) => span,
            Err(st) => return NvStatus(st),
        };
        let (cache_on_map, cache_on_unmap) =
            match unsafe { rmapi_node::uvm_external_cache_policy(self.gpu_id, sysmem) } {
                Ok(policy) => policy,
                Err(st) => return st,
            };
        let Some(slot) = self.channels.map_slot() else {
            return status::NO_MEMORY;
        };
        if let Err(st) = self.add_channel_use(index, resource.descriptor, range) {
            return st;
        }
        if let Err(st) = self.channel_publish(index) {
            return st;
        }
        self.channels.maps.as_mut_slice()[slot] = Some(Map {
            descriptor: resource.descriptor,
            range,
            cache_on_unmap,
            ready: false,
        });
        let mut st = status::OK;
        if cache_on_map && !unsafe { rmapi_node::evict_gpu_cache(self.gpu_id, self.epoch, false) } {
            st = status::INVALID_STATE;
        } else {
            for offset in (0..resource.size).step_by(PAGE_4K as usize) {
                if !self.map_page_4k(
                    va + offset,
                    pa + offset,
                    !sysmem,
                    Protection::ReadWriteAtomic,
                    true,
                ) {
                    st = status::NO_MEMORY;
                    break;
                }
            }
            if st == status::OK
                && !unsafe { rmapi_node::flush_gpu_tlb(self.gpu_id, self.root_phys) }
            {
                st = status::INVALID_STATE;
            }
        }
        if st == status::OK {
            self.channels.maps.as_mut_slice()[slot]
                .as_mut()
                .unwrap()
                .ready = true;
        } else {
            self.channels.channels.as_mut_slice()[index]
                .as_mut()
                .unwrap()
                .failed = true;
            // Full attempted range, including a partial current PTE page. Failed
            // invalidate preserves the map and its lease for a later retry.
            let _ = self.retire_channel_map(slot);
        }
        st
    }

    fn retire_channel_map(&mut self, slot: usize) -> Result<(), Unavailable> {
        let Some(m) = self.channels.maps.as_slice()[slot] else {
            return Ok(());
        };
        if !self.active || self.hold != TreeHold::Normal || !self.source_epoch_matches() {
            return Err(Unavailable(
                "channel mapping runtime/hold is not retireable",
            ));
        }
        for c in self.channels.channels.iter().flatten() {
            if c.bind_attempted && !c.stopped && c.uses.iter().any(|u| u.range == m.range) {
                return Err(Unavailable("channel binding is not confirmed stopped"));
            }
        }
        // A failed cache/TLB retirement must never be reused as a ready shared
        // map by a later bind, even if some stale translations still exist.
        self.channels.maps.as_mut_slice()[slot]
            .as_mut()
            .unwrap()
            .ready = false;
        if m.cache_on_unmap
            && !unsafe { rmapi_node::evict_gpu_cache(self.gpu_id, self.epoch, false) }
        {
            return Err(Unavailable("channel cache retirement failed"));
        }
        self.unmap_range(m.range.start, m.range.length());
        if !unsafe { rmapi_node::flush_gpu_tlb(self.gpu_id, self.root_phys) } {
            return Err(Unavailable("channel range invalidate failed"));
        }
        self.channels.maps.as_mut_slice()[slot] = None;
        Ok(())
    }

    pub(super) fn unmap_native_channel_resource(
        &mut self,
        va: u64,
        size: u64,
    ) -> Result<(), Unavailable> {
        let range = MappingRange::new(va, size, PAGE_4K)
            .map_err(|_| Unavailable("invalid channel unmap range"))?;
        if !self.active || self.hold != TreeHold::Normal || !self.source_epoch_matches() {
            return Err(Unavailable("stale or held channel page tree"));
        }
        for i in 0..self.channels.maps.len() {
            let Some(m) = self.channels.maps.as_slice()[i] else {
                continue;
            };
            if m.range == range {
                return self.retire_channel_map(i);
            }
            if m.range.start <= range.end && range.start <= m.range.end {
                return Err(Unavailable(
                    "channel unmap must cover its exact recorded range",
                ));
            }
        }
        Ok(()) // Never attempted, or already successfully invalidated.
    }

    #[inline(never)]
    pub(super) fn bind_native_channel(&mut self, token: u64, bindings: &[(u32, u64)]) -> NvStatus {
        if !self.can_map() || self.rm_handle(false).is_err() {
            return status::INVALID_STATE;
        }
        let index = match self.channels.index(token) {
            Ok(i) => i,
            Err(st) => return st,
        };
        let (key, set) = match self.channel_key(index, false) {
            Ok(k) => k,
            Err(st) => return st,
        };
        if bindings.len() != set.count
            || self.channels.channels.as_slice()[index]
                .as_ref()
                .unwrap()
                .bind_attempted
        {
            return status::INVALID_ARGUMENT;
        }
        for (i, &(id, va)) in bindings.iter().enumerate() {
            if bindings[..i].iter().any(|b| b.0 == id) {
                return status::INVALID_ARGUMENT;
            }
            let m = match self.channel_metadata(index, id, false) {
                Ok(m) => m,
                Err(st) => return st,
            };
            let Some(bytes) = m.page_count.checked_mul(PAGE_4K) else {
                return status::INVALID_ARGUMENT;
            };
            let range = match MappingRange::new(va, bytes, PAGE_4K) {
                Ok(r) => r,
                Err(st) => return st,
            };
            if va % m.alignment.max(PAGE_4K) != 0
                || !self
                    .channels
                    .maps
                    .iter()
                    .flatten()
                    .any(|map| map.ready && map.descriptor == m.buffer_handle && map.range == range)
            {
                return status::INVALID_STATE;
            }
            if let Err(st) = self.add_channel_use(index, m.buffer_handle, range) {
                return st;
            }
        }
        let c = self.channels.channels.as_slice()[index].as_ref().unwrap();
        let id = match unsafe {
            rmapi_node::uvm_private_channel_identity(self.owner as u64, c.tree, token, false)
        } {
            Ok(id) => id,
            Err(st) => return st,
        };
        if id.gpu != self.gpu_id || id.epoch != self.epoch || id.space_id != self.rm_space_id {
            return status::INVALID_STATE;
        }
        if let Err(st) = self.channel_publish(index) {
            return st;
        }
        // Even a failed RPC may have published binding; STOP must precede any
        // rollback. CE also records binding, despite having zero resources/RPCs.
        self.channels.channels.as_mut_slice()[index]
            .as_mut()
            .unwrap()
            .bind_attempted = true;
        let result = crate::gsp_route::private_uvm_bind_resources(&key, id.subdevice, bindings);
        let st = match result {
            Ok(st) => NvStatus(st),
            Err(_) => status::INVALID_STATE,
        };
        if st != status::OK {
            self.channels.channels.as_mut_slice()[index]
                .as_mut()
                .unwrap()
                .failed = true;
        }
        st
    }

    pub(super) fn stop_native_channel(
        &mut self,
        token: u64,
        immediate: bool,
    ) -> Result<ChannelStop, Unavailable> {
        let index = self
            .channels
            .index(token)
            .map_err(|_| Unavailable("unknown retained channel"))?;
        if !self.active || !self.source_epoch_matches() {
            return Err(Unavailable("stale retained channel runtime"));
        }
        let c = self.channels.channels.as_slice()[index].as_ref().unwrap();
        let result = unsafe {
            rmapi_node::uvm_stop_private_channel(self.owner as u64, c.tree, token, immediate)
        }
        .map_err(|_| Unavailable("private channel STOP lookup failed"))?;
        if result == ChannelStop::Stopped {
            self.channels.channels.as_mut_slice()[index]
                .as_mut()
                .unwrap()
                .stopped = true;
        }
        Ok(result)
    }

    /// A shared mapping may outlive this channel only while another exact,
    /// published lease owns the same canonical descriptor and range.
    fn other_channel_pin(&self, index: usize, usage: Use) -> bool {
        for (i, c) in self.channels.channels.iter().enumerate() {
            let Some(c) = c else {
                continue;
            };
            if i == index
                || c.retired
                || !c.published
                || !c
                    .uses
                    .iter()
                    .any(|u| u.descriptor == usage.descriptor && u.range == usage.range)
            {
                continue;
            }
            let Ok((key, set)) = self.channel_key(i, true) else {
                continue;
            };
            for n in 0..set.count {
                if crate::gsp_route::private_uvm_resource_info(&key, n)
                    .is_ok_and(|m| m.buffer_handle == usage.descriptor)
                {
                    return true;
                }
            }
        }
        false
    }

    fn release_native_channel_at(&mut self, index: usize) -> Result<(), Unavailable> {
        let c = self.channels.channels.as_slice()[index].as_ref().unwrap();
        if !self.active || !self.source_epoch_matches() {
            return Err(Unavailable("stale channel release runtime"));
        }
        let token = c.token;
        if c.published
            && !c.stopped
            && self.stop_native_channel(token, true)? != ChannelStop::Stopped
        {
            return Err(Unavailable("channel STOP was not confirmed"));
        }
        let count = self.channels.channels.as_slice()[index]
            .as_ref()
            .unwrap()
            .uses
            .len();
        for n in 0..count {
            let usage = self.channels.channels.as_slice()[index]
                .as_ref()
                .unwrap()
                .uses
                .as_slice()[n];
            if self.other_channel_pin(index, usage) {
                continue;
            }
            let slot = self.channels.maps.iter().position(|m| {
                m.is_some_and(|m| m.descriptor == usage.descriptor && m.range == usage.range)
            });
            if let Some(slot) = slot {
                self.retire_channel_map(slot)?;
            }
        }
        let c = self.channels.channels.as_mut_slice()[index]
            .as_mut()
            .unwrap();
        if c.published && !c.retired {
            let st = unsafe {
                rmapi_node::uvm_retire_private_resources(
                    self.owner as u64,
                    c.tree,
                    token,
                    Retirement::Retired,
                )
            };
            if st != status::OK {
                return Err(Unavailable("descriptor lease retirement failed"));
            }
            c.retired = true;
        }
        if !unsafe {
            rmapi_node::uvm_release_private_channel(self.owner as u64, c.tree, token, false)
        } {
            return Err(Unavailable("private channel leaf retirement failed"));
        }
        c.uses.clear_and_free();
        self.channels.channels.as_mut_slice()[index] = None;
        Ok(())
    }

    pub(super) fn release_native_channel(&mut self, token: u64) -> Result<(), Unavailable> {
        let index = self
            .channels
            .index(token)
            .map_err(|_| Unavailable("unknown channel release token"))?;
        self.release_native_channel_at(index)
    }

    pub(super) fn retire_native_channels(&mut self) -> Result<(), Unavailable> {
        for i in 0..self.channels.channels.len() {
            if self.channels.channels.as_slice()[i].is_some() {
                self.release_native_channel_at(i)?;
            }
        }
        if self.channels.maps.iter().any(Option::is_some) {
            return Err(Unavailable("orphaned channel mapping"));
        }
        Ok(())
    }
}
