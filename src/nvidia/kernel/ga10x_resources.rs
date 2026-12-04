//! Native retained channel descriptors. Published R620 nv_gpu_ops.c retained channel/resource path
//! shadows host descriptors while c574 owns the firmware channel. These opaque
//! IDs describe OUR actual backing; they are neither physical addresses nor RM
//! handles. Caller holds the RM lock and the private Session's device/runtime pin.
//! Callback wiring is separate; these primitives must not infer quiescence.
#![allow(dead_code)]
use super::*;
use core::sync::atomic::{AtomicU64, Ordering};

pub(crate) const MAX_RESOURCES: usize = 14; // nv_uvm_types.h, not GR control's 64
pub(crate) const GR_INFO_BYTES: usize = 5136;
pub(crate) const FLCN_INFO_BYTES: usize = 80;
pub(crate) const GR_INFO_COMMAND: u32 = 0x2080_1219;
pub(crate) const FLCN_INFO_COMMAND: u32 = 0x2080_3124;
const PAGE: u64 = 4096;
// Not reset at GPU/runtime retirement or slot/handle reuse. Overflow closes admission.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
fn next_id() -> Result<u64, i32> {
    loop {
        let value = NEXT_ID.load(Ordering::Relaxed);
        let next = value.checked_add(1).ok_or(ENOSPC)?;
        if NEXT_ID
            .compare_exchange_weak(value, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return Ok(value);
        }
    }
}

/// Exact NV2080_CTRL_GR_CTX_BUFFER_INFO layout (verified by compiled R620 C oracle).
/// buffer_handle is a native opaque descriptor; never a user-supplied address.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Metadata {
    pub alignment: u64,
    pub size: u64,
    pub buffer_handle: u64,
    pub page_count: u64,
    pub phys_addr: u64,
    pub buffer_type: u32,
    pub aperture: u32,
    pub kind: u32,
    pub page_size: u32,
    pub contiguous: u8,
    pub global: u8,
    pub local: u8,
    pub device_descendant: u8,
    pub uuid: [u8; 16],
}
/// Exact control envelopes, for adapters which need the published host ABI.
/// Allocate GrInfo/PtesInfo off-stack; metadata queries do not issue GSP RPCs.
#[repr(C)]
pub(crate) struct GrInfo {
    pub client: u32,
    pub channel: u32,
    pub count: u32,
    pub buffers: [Metadata; 64],
}
#[repr(C)]
pub(crate) struct FalconInfo {
    pub client: u32,
    pub channel: u32,
    pub alignment: u64,
    pub size: u64,
    pub buffer_handle: u64,
    pub page_count: u64,
    pub phys_addr: u64,
    pub aperture: u32,
    pub kind: u32,
    pub page_size: u32,
    pub contiguous: u8,
    pub device_descendant: u8,
    pub uuid: [u8; 16],
}
#[repr(C)]
pub(crate) struct PtesInfo {
    pub client: u32,
    pub channel: u32,
    pub buffer_type: u32,
    pub first_page: u32,
    pub num_pages: u32,
    pub phys_addrs: [u64; 128],
    pub no_more_pages: u8,
}
const _: () = {
    assert!(core::mem::size_of::<Metadata>() == 80);
    assert!(core::mem::offset_of!(Metadata, buffer_handle) == 16);
    assert!(core::mem::offset_of!(Metadata, uuid) == 60);
    assert!(core::mem::size_of::<GrInfo>() == GR_INFO_BYTES);
    assert!(core::mem::offset_of!(GrInfo, buffers) == 16);
    assert!(core::mem::size_of::<FalconInfo>() == FLCN_INFO_BYTES);
    assert!(core::mem::offset_of!(FalconInfo, uuid) == 62);
    assert!(core::mem::size_of::<PtesInfo>() == 1056);
    assert!(core::mem::offset_of!(PtesInfo, phys_addrs) == 24);
    assert!(core::mem::offset_of!(PtesInfo, no_more_pages) == 1048);
};
#[derive(Clone, Copy)]
struct Lease {
    token: u64,
    published: bool,
}
/// Valid zeroed; no allocation or by-value resource arrays on kernel stack.
pub(crate) struct Resources {
    leases: [Lease; MAX_ALIASES],
    group: [[u64; 3]; MAX_TSG],
    falcon: [u64; MAX_CHAN],
    global: [u64; 12],
}
impl Resources {
    pub(super) fn leased(&self, alias: usize) -> bool {
        self.leases[alias].token != 0
    }
    pub(super) fn clear_group(&mut self, group: usize) {
        self.group[group] = [0; 3];
    }
    pub(super) fn clear_falcon(&mut self, channel: usize) {
        self.falcon[channel] = 0;
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResourceSet {
    pub lease: u64,
    pub count: usize,
    /// UVM engine type, not NV2080 engine type: GR1, CE2, SEC2=3.
    pub engine: u32,
    pub instance: u64,
    pub space_id: u64,
    pub chid: u32,
    pub runlist: u32,
    pub has_group: bool,
    pub group: u32,
    pub subcontext: Option<u32>,
}
/// Saved with the private Session channel; every operation rechecks epoch and
/// exact c574 mirror. None of these numbers independently conveys ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResourceKey {
    pub gpu: u32,
    pub epoch: u64,
    pub client: u32,
    pub retainer: u32,
    pub space: u64,
    pub lease: u64,
}
/// Only the callback owner can provide retirement evidence. Uncertain failures
/// keep both host pins AND the firmware retainer. Retired means every published
/// mapping/bind is quiesced and invalidated, or that exact runtime is stopped.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retirement {
    Unpublished,
    Retired,
    Uncertain,
}

fn alias(g: &Ga10xGpu, client: u32, retainer: u32, space: u64) -> Result<usize, i32> {
    let a = g.objs.alias(client, retainer).ok_or(EINVAL)?;
    let entry = g.objs.aliases[a];
    let c = g.objs.chan[entry.slot];
    if entry.class != 0xc574
        || space == 0
        || c.space_id != space
        || c.inst == 0
        || c.chid as usize >= CHIDS
        || !g.objs.chid_used(c.chid as usize)
    {
        return Err(EINVAL);
    }
    Ok(a)
}
fn engine(g: &Ga10xGpu, c: usize) -> Result<(u32, usize), i32> {
    let ch = g.objs.chan[c];
    let e = if ch.engine != 0 {
        ch.engine
    } else {
        g.objs
            .chan_tsg(c)
            .map_or(1, |t| g.objs.tsg[t].engine.max(1))
    };
    let kind = match e {
        1 => 1,
        9..=0x12 | 0x34..=0x3d | 0x40..=0x53 => 2,
        0x26 => 3,
        _ => return Err(EINVAL),
    };
    let rm = nv2080_to_rm_engine_type(e).ok_or(EINVAL)?;
    if rm >= g.runlist.len() || !g.runlist_valid[rm] {
        return Err(EINVAL);
    }
    Ok((kind, rm))
}
/// Canonical backing at an RM resource id. GR includes every allocated global
/// descriptor (including both access maps), as kgrctxGetCtxBuffers does. Binding
/// permissions/selection remain the PROMOTE_CTX caller's responsibility.
fn metadata(g: &Ga10xGpu, c: usize, kind: u32, id: usize) -> Result<Option<Metadata>, i32> {
    let ch = g.objs.chan[c];
    let (pa, size, alignment, descriptor, global, sys) = match kind {
        2 => return Ok(None),
        3 => {
            if id != 0 {
                return Ok(None);
            }
            if ch.flcn_promotion != PromotionState::Ready
                || ch.flcn_ctx_pa == 0
                || ch.flcn_ctx_size == 0
            {
                return Err(EINVAL);
            }
            (
                ch.flcn_ctx_pa,
                ch.flcn_ctx_size,
                PAGE,
                g.objs.resources.falcon[c],
                false,
                false,
            )
        }
        1 => {
            let t = g.objs.chan_tsg(c).ok_or(EINVAL)?;
            let group = g.objs.tsg[t];
            if group.ctx_promotion != PromotionState::Ready {
                return Err(EINVAL);
            }
            if id < 3 {
                if group.ctx[id] == 0 || group.ctx_size[id] == 0 {
                    return Err(EINVAL);
                }
                (
                    group.ctx[id],
                    group.ctx_size[id],
                    PAGE,
                    g.objs.resources.group[t][id],
                    false,
                    false,
                )
            } else {
                let eng = match id {
                    3 => 0x11,
                    4 => 0x12,
                    5 => 0x13,
                    6 => 0x14,
                    9 => 0x17,
                    10 | 11 => 0x18,
                    _ => return Ok(None),
                };
                let (pa, size) = (g.gr_global_pa[id], g.gr_global_size[id]);
                if pa == 0 && size == 0 {
                    return Ok(None);
                }
                if pa == 0 || size == 0 {
                    return Err(EINVAL);
                }
                // SysPool FECS allocation is 4K aligned; other global allocations
                // use the exact firmware-provided gr_align in gr_buffer_info.
                let alignment = if id == 9 {
                    PAGE
                } else {
                    u64::from(g.gr_align[eng]).max(PAGE)
                };
                (
                    pa,
                    size,
                    alignment,
                    g.objs.resources.global[id],
                    true,
                    id == 9,
                )
            }
        }
        _ => return Err(EINVAL),
    };
    if !alignment.is_power_of_two()
        || pa & (alignment - 1) != 0
        || size == 0
        || size.checked_add(PAGE - 1).is_none()
    {
        return Err(EINVAL);
    }
    // Native VRAM allocator and SysPool reserve whole4K pages. UVM rounds the
    // reported logical size before mapping; validate that complete allocation,
    // including its final partial logical page, without exposing another buffer.
    let allocation_size = size.checked_add(PAGE - 1).ok_or(EINVAL)? & !(PAGE - 1);
    pa.checked_add(allocation_size).ok_or(EINVAL)?;
    let uuid = g.mem.info.uuid.ok_or(EINVAL)?;
    Ok(Some(Metadata {
        alignment,
        size,
        buffer_handle: descriptor,
        page_count: (size + PAGE - 1) / PAGE,
        phys_addr: pa,
        buffer_type: id as u32,
        aperture: if sys { 1 } else { 2 },
        kind: 0,
        page_size: PAGE as u32,
        contiguous: 1,
        global: u8::from(global),
        local: u8::from(!global),
        device_descendant: 1,
        uuid,
    }))
}

/// Called only after the routing wrapper verifies successful firmware c574
/// publication and exact live epoch. Original handles may already have closed.
#[inline(never)]
pub(crate) fn acquire(
    g: &mut Ga10xGpu,
    client: u32,
    retainer: u32,
    space: u64,
) -> Result<ResourceSet, i32> {
    let a = alias(g, client, retainer, space)?;
    if g.objs.resources.leased(a) {
        return Err(EINVAL);
    }
    let c = g.objs.aliases[a].slot;
    let (kind, rm) = engine(g, c)?;
    let mut count = 0;
    for id in 0..12 {
        if metadata(g, c, kind, id)?.is_some() {
            count += 1;
        }
    }
    if count > MAX_RESOURCES {
        return Err(ENOSPC);
    }
    // Validate all metadata before reserving/publishing a lease. Unused opaque
    // IDs after exhaustion are harmless; no backing or ownership is discarded.
    for id in 0..12 {
        if metadata(g, c, kind, id)?.is_some_and(|m| m.buffer_handle == 0) {
            let token = next_id()?;
            let resources = &mut g.objs.resources;
            if kind == 3 {
                resources.falcon[c] = token;
            } else if id < 3 {
                resources.group[g.objs.chan[c].tsg_slot - 1][id] = token;
            } else {
                resources.global[id] = token;
            }
        }
    }
    let token = next_id()?;
    let ch = g.objs.chan[c];
    let group = g.objs.chan_tsg(c);
    let share = if kind == 1 && group.is_some() {
        ch.share_slot.checked_sub(1).map(|s| g.objs.share[s].id)
    } else {
        None
    };
    g.objs.resources.leases[a] = Lease {
        token,
        published: false,
    };
    Ok(ResourceSet {
        lease: token,
        count,
        engine: kind,
        instance: ch.inst,
        space_id: ch.space_id,
        chid: ch.chid,
        runlist: u32::from(g.runlist[rm]),
        has_group: group.is_some(),
        group: group.map_or(0, |t| t as u32),
        subcontext: share,
    })
}
fn lease_alias(
    g: &Ga10xGpu,
    client: u32,
    retainer: u32,
    space: u64,
    token: u64,
) -> Result<usize, i32> {
    let a = alias(g, client, retainer, space)?;
    if token == 0 || g.objs.resources.leases[a].token != token {
        return Err(EINVAL);
    }
    Ok(a)
}
/// Metadata in descending alignment order, then resource ID. No 14-entry array
/// on the kernel stack. Descriptors are stable for the backing's whole lifetime.
#[inline(never)]
pub(crate) fn read(
    g: &Ga10xGpu,
    client: u32,
    retainer: u32,
    space: u64,
    token: u64,
    index: usize,
) -> Result<Metadata, i32> {
    let a = lease_alias(g, client, retainer, space, token)?;
    let c = g.objs.aliases[a].slot;
    let (kind, _) = engine(g, c)?;
    for id in 0..12 {
        let Some(m) = metadata(g, c, kind, id)? else {
            continue;
        };
        let mut rank = 0;
        for other in 0..12 {
            if let Some(n) = metadata(g, c, kind, other)? {
                if n.alignment > m.alignment || (n.alignment == m.alignment && other < id) {
                    rank += 1;
                }
            }
        }
        if rank == index {
            return Ok(m);
        }
    }
    Err(EINVAL)
}
/// Must run BEFORE any mapping/PROMOTE_CTX may become visible. Transport error,
/// RM error or timeout after this point cannot authorize Unpublished release.
pub(crate) fn publishing(
    g: &mut Ga10xGpu,
    client: u32,
    retainer: u32,
    space: u64,
    token: u64,
) -> Result<(), i32> {
    let a = lease_alias(g, client, retainer, space, token)?;
    g.objs.resources.leases[a].published = true;
    Ok(())
}
pub(crate) fn release(
    g: &mut Ga10xGpu,
    client: u32,
    retainer: u32,
    space: u64,
    token: u64,
    evidence: Retirement,
) -> Result<(), i32> {
    let a = lease_alias(g, client, retainer, space, token)?;
    if evidence == Retirement::Uncertain
        || (evidence == Retirement::Unpublished && g.objs.resources.leases[a].published)
    {
        return Err(EINVAL);
    }
    g.objs.resources.leases[a].token = 0;
    // c574 remains owned until its separately checked firmware FREE. Failed FREE
    // retries therefore never touch descriptor refs or release backing twice.
    Ok(())
}
pub(crate) fn held(g: &Ga10xGpu, client: u32, retainer: u32) -> bool {
    g.objs
        .alias(client, retainer)
        .is_some_and(|a| g.objs.resources.leased(a))
}
/// Resolve a descriptor only through its exact live lease. Offset is in bytes,
/// never a user-supplied physical address. Supports the current contiguous native
/// backing; noncontiguous/system scatter must not be falsely described this way.
pub(crate) fn span(
    g: &Ga10xGpu,
    client: u32,
    retainer: u32,
    space: u64,
    token: u64,
    descriptor: u64,
    offset: u64,
    bytes: u64,
) -> Result<(u64, bool), i32> {
    if descriptor == 0 || bytes == 0 || offset & (PAGE - 1) != 0 {
        return Err(EINVAL);
    }
    for index in 0..MAX_RESOURCES {
        let m = read(g, client, retainer, space, token, index)?;
        if m.buffer_handle == descriptor {
            let allocation_size = m.page_count.checked_mul(PAGE).ok_or(EINVAL)?;
            if !offset
                .checked_add(bytes)
                .is_some_and(|end| end <= allocation_size)
            {
                return Err(EINVAL);
            }
            return Ok((
                m.phys_addr.checked_add(offset).ok_or(EINVAL)?,
                m.aperture == 1,
            ));
        }
    }
    Err(EINVAL)
}
