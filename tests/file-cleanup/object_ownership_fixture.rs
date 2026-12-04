//! Actual ownership graph with observed memory/TLB boundaries. No GPU access.
#![allow(dead_code)]
const EINVAL: i32 = -22;
const ENOSPC: i32 = -28;
const ENOMEM: i32 = -12;
const ST_INVALID_STATE: u32 = 0x40;
const ST_NO_MEMORY: u32 = 0x51;
const ST_OUT_OF_RANGE: u32 = 0x5b;
const KERNEL_CTX_TSG_VA_BASE: u64 = 0xf100000000;
const KERNEL_CTX_VA_START: u64 = 0xf000000000;
mod ga10x_gsp {
    pub fn note(_: usize, _: &[u8], _: u64, _: u64, _: u64, _: u64) {}
    pub fn error(_: usize, _: &[u8], _: u64, _: u64, _: u64, _: u64) {}
}
mod ga10x_mem {
    pub struct Params(Vec<u8>);
    impl Params {
        pub fn get(&mut self) -> &mut [u8] {
            &mut self.0
        }
    }
    pub fn params(n: usize) -> Result<Params, i32> {
        Ok(Params(vec![0; n]))
    }
}
mod fw {
    include!("engine_type.inc");
    pub fn wr8(b: &mut [u8], o: usize, v: u8) -> Result<(), ()> {
        *b.get_mut(o).ok_or(())? = v;
        Ok(())
    }
    pub fn wr16(b: &mut [u8], o: usize, v: u16) -> Result<(), ()> {
        b.get_mut(o..o + 2)
            .ok_or(())?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    pub fn wr32(b: &mut [u8], o: usize, v: u32) -> Result<(), ()> {
        b.get_mut(o..o + 4)
            .ok_or(())?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    pub fn wr64(b: &mut [u8], o: usize, v: u64) -> Result<(), ()> {
        b.get_mut(o..o + 8)
            .ok_or(())?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    pub fn rd32(b: &[u8], o: usize) -> Result<u32, ()> {
        Ok(u32::from_le_bytes(
            b.get(o..o + 4).ok_or(())?.try_into().unwrap(),
        ))
    }
    pub fn align_up(v: u64, a: u64) -> u64 {
        (v + a - 1) & !(a - 1)
    }
    pub fn media_eng_desc(e: u32) -> Option<u32> {
        (e == 9).then_some(1)
    }
}
#[derive(Default)]
struct Info {
    client: u32,
    subdevice: u32,
    uuid: Option<[u8; 16]>,
}
struct Golden {
    held: bool,
}
fn golden(_: &mut Ga10xGpu) -> Result<(), i32> {
    panic!("golden capture outside this fixture")
}
include!("object_ownership_production.inc");
#[derive(Default)]
struct Memory {
    info: Info,
    next: u64,
    map_calls: usize,
    map_fail_at: Option<usize>,
    invalidate_fail_at: Option<usize>,
    fb_fail: bool,

    freed: Vec<(u64, u64)>,
    unmapped: Vec<(u64, u64)>,
    flushed: Vec<u64>,
    fail: bool,
}
impl Memory {
    fn alloc(&mut self, n: u64, _: u64) -> Option<u64> {
        let p = 0x1000000 + self.next;
        self.next += n;
        Some(p)
    }
    fn map4k_flags(
        &mut self,
        _: u64,
        _: u64,
        _: u64,
        _: bool,
        _: u32,
        _: bool,
        _: bool,
    ) -> Result<(), i32> {
        self.map_calls += 1;
        if self.map_fail_at == Some(self.map_calls) {
            Err(-12)
        } else {
            Ok(())
        }
    }
    fn map4k(&mut self, r: u64, v: u64, p: u64, sys: bool) -> Result<(), i32> {
        self.map4k_flags(r, v, p, sys, 0, true, false)
    }
    fn fb_flush(&mut self) -> Result<(), i32> {
        if self.fb_fail {
            Err(-110)
        } else {
            Ok(())
        }
    }

    fn free(&mut self, p: u64, n: u64) {
        if p != 0 {
            assert!(!self.freed.iter().any(|x| x.0 == p), "double free {p:x}");
            self.freed.push((p, n));
        }
    }
    fn unmap4k(&mut self, r: u64, v: u64) {
        self.unmapped.push((r, v));
    }
    fn tlb_invalidate(&mut self, r: u64) -> Result<(), i32> {
        self.flushed.push(r);
        if self.fail || self.invalidate_fail_at == Some(self.flushed.len()) {
            Err(-110)
        } else {
            Ok(())
        }
    }
}
struct Ga10xGpu {
    objs: Objects,
    mem: Memory,
    sys: Memory,
    roots: Vec<u64>,
    pci: usize,
    golden_done: bool,
    golden_held: Golden,
    gr_global_pa: [u64; 12],
    gr_global_size: [u64; 12],
    gr_global_init: bool,
    gr_align: [u32; 26],
    runlist: [u8; 64],
    runlist_valid: [bool; 64],
    rpc: Option<Result<u32, (i32, bool)>>,
    promotions: usize,
    allocations: usize,
}
fn free_space(g: &mut Ga10xGpu, r: u64) {
    assert!(!g.roots.contains(&r), "double root free");
    g.roots.push(r);
}
impl Ga10xGpu {
    fn ctx_sizes(&self) -> [u64; 3] {
        [8192; 3]
    }
    fn rm_control_staged(
        &mut self,
        _: u32,
        _: u32,
        cmd: u32,
        _: &mut [u8],
    ) -> Result<u32, (i32, bool)> {
        assert_eq!(cmd, 0x2080012b);
        self.promotions += 1;
        self.rpc.unwrap_or(Ok(0))
    }
    fn rm_control(&mut self, _: u32, _: u32, _: u32, _: &mut [u8]) -> Result<u32, i32> {
        panic!("context size was preloaded")
    }
    fn rm_alloc(&mut self, _: u32, _: u32, _: u32, _: u32, _: &mut [u8]) -> Result<u32, i32> {
        self.allocations += 1;
        Ok(0)
    }
}
fn gpu() -> Ga10xGpu {
    Ga10xGpu {
        objs: unsafe { core::mem::zeroed() },
        mem: Memory::default(),
        sys: Memory::default(),
        roots: vec![],
        pci: 0,
        golden_done: true,
        golden_held: Golden { held: false },
        gr_global_pa: [0; 12],
        gr_global_size: [0; 12],
        gr_global_init: false,
        gr_align: [4096; 26],
        runlist: [3; 64],
        runlist_valid: [true; 64],
        rpc: None,
        promotions: 0,
        allocations: 0,
    }
}
fn populated() -> Ga10xGpu {
    let mut g = gpu();
    let t = &mut g.objs.tsg[0];
    t.live = true;
    t.client = 100;
    t.handle = 101;
    t.mthd = [0x10000, 0x11000];
    t.mthd_size = 4096;
    t.ctx = [0x20000, 0x21000, 0x22000];
    t.ctx_size = [4096; 3];
    t.ctx_map_root = 0x4000;
    t.ctx_map_va = [0x8000, 0x9000, 0xa000];
    t.ctx_map_len = [4096; 3];
    t.ctx_promotion = PromotionState::Ready;
    t.subctx = 1 << 7;
    let s = &mut g.objs.share[0];
    s.live = true;
    s.client = 100;
    s.handle = 102;
    s.tsg_slot = 1;
    s.id = 7;
    let c = &mut g.objs.chan[0];
    c.live = true;
    c.client = 100;
    c.handle = 103;
    c.tsg_slot = 1;
    c.share_slot = 1;
    c.inst = 0x30000;
    c.chid = 8;
    c.flcn_ctx_pa = 0x31000;
    c.flcn_ctx_size = 4096;
    c.flcn_ctx_va = 0xb000;
    c.flcn_map_root = 0x4000;
    c.flcn_promotion = PromotionState::Ready;
    g.objs.chid_set(8, true);
    g.objs.vas[0] = Vas {
        client: 100,
        handle: 104,
        gsp_handle: 104,
        root: 0x4000,
    };
    assert_eq!(object_dup(&mut g, 0xa06c, 100, 101, 200, 201, 202), Ok(()));
    assert_eq!(object_dup(&mut g, 0x9067, 100, 102, 200, 202, 203), Ok(()));
    g
}
fn all_orders(prefix: &mut Vec<u32>, left: &mut Vec<u32>, count: &mut usize) {
    if left.is_empty() {
        let mut g = populated();
        for &a in prefix.iter() {
            let (c, h) = if a < 4 {
                (100, 101 + a)
            } else {
                (200, 202 + a - 4)
            };
            obj_free(&mut g, c, h);
            if g.objs.tsg[0].handle != 0 {
                assert!(!g.sys.freed.iter().any(|x| x.0 == 0x10000));
            }
            if g.objs.share[0].handle != 0 {
                assert_ne!(g.objs.tsg[0].subctx & (1 << 7), 0);
            }
        }
        assert_eq!(g.mem.freed.len(), 5);
        assert_eq!(g.sys.freed.len(), 2);
        assert_eq!(g.roots, [0x4000]);
        assert_eq!(g.objs.tsg[0].handle, 0);
        assert_eq!(g.objs.share[0].handle, 0);
        assert_eq!(g.objs.chan[0].handle, 0);
        assert!(!g.objs.chid_used(8));
        *count += 1;
        return;
    }
    for i in 0..left.len() {
        let a = left.remove(i);
        prefix.push(a);
        all_orders(prefix, left, count);
        prefix.pop();
        left.insert(i, a);
    }
}
fn publication_gpu(media: bool) -> Ga10xGpu {
    let mut g = gpu();
    let ch = &mut g.objs.chan[0];
    ch.live = true;
    ch.client = 100;
    ch.handle = 101;
    ch.vas = 102;
    ch.chid = 8;
    ch.inst = 0x30000;
    ch.engine = if media { 9 } else { 1 };
    ch.tsg_slot = 1;
    ch.tsg = 105;
    let t = &mut g.objs.tsg[0];
    t.live = true;
    t.client = 100;
    t.handle = 105;
    g.objs.chid_set(8, true);
    g.objs.vas[0] = Vas {
        client: 100,
        handle: 102,
        gsp_handle: 102,
        root: 0x4000,
    };
    g.objs.flcn_loaded = true;
    g.objs.flcn_count = 1;
    g.objs.flcn_desc[0] = 1;
    g.objs.flcn_ctx_size[0] = 8192;
    g
}
fn publish(g: &mut Ga10xGpu, media: bool) -> Result<u32, i32> {
    if media {
        media_object_alloc(g, 100, 103, 101, 104, 0xc6b0, &mut [])
    } else {
        gr_object_alloc(g, 100, 103, 101, 104, 0xc6c0, &mut [])
    }
}
fn promotion(g: &Ga10xGpu, media: bool) -> PromotionState {
    if media {
        g.objs.chan[0].flcn_promotion
    } else {
        g.objs.tsg[g.objs.chan_tsg(0).unwrap()].ctx_promotion
    }
}
fn publication_cases() {
    for media in [false, true] {
        // First/partial PTE failure: checked rollback frees only after successful invalidate.
        for fail_at in [1, 2] {
            for fail_retirement in [false, true] {
                let mut g = publication_gpu(media);
                g.mem.map_fail_at = Some(fail_at);
                g.mem.fail = fail_retirement;
                assert_eq!(publish(&mut g, media), Err(-12));
                assert_eq!(g.promotions, 0);
                assert_eq!(g.allocations, 0);
                assert_eq!(
                    promotion(&g, media),
                    if fail_retirement {
                        PromotionState::Held
                    } else {
                        PromotionState::Empty
                    }
                );
                assert_eq!(g.mem.freed.is_empty(), fail_retirement);
                if fail_retirement {
                    let allocated = g.mem.next;
                    assert_eq!(publish(&mut g, media), Ok(ST_INVALID_STATE));
                    assert_eq!(g.mem.next, allocated);
                }
                g.mem.fail = false;
                client_free(&mut g, 100);
                assert_eq!(g.roots, [0x4000]);
                assert_eq!(g.objs.chan[0].handle, 0);
            }
        }
        // Successful PTE stores followed by failed invalidate must not promote.
        let mut g = publication_gpu(media);
        g.mem.fail = true;
        assert_eq!(publish(&mut g, media), Err(-110));
        assert_eq!(g.promotions, 0);
        assert_eq!(promotion(&g, media), PromotionState::Held);
        assert!(g.mem.freed.is_empty());
        g.mem.fail = false;
        client_free(&mut g, 100);
        assert_eq!(g.roots, [0x4000]);
        // Failed unpublished RPC followed by failed rollback also remains Held.
        let mut g = publication_gpu(media);
        g.rpc = Some(Err((-12, false)));
        g.mem.invalidate_fail_at = Some(2);
        assert_eq!(publish(&mut g, media), Err(-12));
        assert_eq!(g.promotions, 1);
        assert_eq!(promotion(&g, media), PromotionState::Held);
        assert!(g.mem.freed.is_empty());
        g.mem.invalidate_fail_at = None;
        client_free(&mut g, 100);
        assert_eq!(g.roots, [0x4000]);
        for reply in [Ok(0), Ok(0x1f), Ok(0x65), Err((-5, true))] {
            let mut g = publication_gpu(media);
            g.rpc = Some(reply);
            assert_eq!(publish(&mut g, media), reply.map_err(|(e, _)| e));
            assert_eq!(
                promotion(&g, media),
                if reply == Ok(0) {
                    PromotionState::Ready
                } else {
                    PromotionState::Held
                }
            );
            assert!(g.mem.freed.is_empty());
            assert_eq!(g.allocations, usize::from(reply == Ok(0)));
            client_free(&mut g, 100);
            assert_eq!(g.roots, [0x4000]);
        }
    }
    let mut g = publication_gpu(false);
    g.mem.fb_fail = true;
    assert_eq!(publish(&mut g, false), Err(-110));
    assert_eq!(g.promotions, 0);
    assert_eq!(promotion(&g, false), PromotionState::Held);
    assert!(g.mem.freed.is_empty());
    g.mem.fb_fail = false;
    client_free(&mut g, 100);
    assert_eq!(g.roots, [0x4000]);
    println!("Actual GR/Falcon allocation: partial maps, rollback/invalidate/fb-flush failures, blocked replacement, staged promotion outcomes and checked final cleanup passed");
}
fn channel_source_cases() {
    let mut g = populated();
    g.objs.chan[0].space_id = 99;
    let source = channel_source(&g, 100, 103).unwrap();
    assert_eq!(
        (source.space_id, source.group, source.share),
        (99, 101, 102)
    );
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 205, true),
        Ok(())
    );
    obj_free(&mut g, 100, 103);
    assert!(channel_source(&g, 100, 103).is_none());
    assert_eq!(retained_channel(&g, 200, 205).unwrap().space_id, 99);
    let mut g = populated();
    g.objs.chan[0].space_id = 99;
    g.objs.share[0].live = false;
    assert!(channel_source(&g, 100, 103).is_none());
    g.objs.chan[0].share_slot = 0;
    g.objs.chan[0].tsg_slot = 0;
    assert_eq!(channel_source(&g, 100, 103).unwrap().group, 0);
    g.objs.chan[0].space_id = 0;
    assert!(channel_source(&g, 100, 103).is_none());
}
fn main() {
    descriptor_cases();
    channel_source_cases();
    publication_cases();
    channel_retainer_cases();
    let mut count = 0;
    all_orders(&mut vec![], &mut vec![0, 1, 2, 3, 4, 5], &mut count);
    assert_eq!(count, 720);
    let mut g = populated();
    client_free(&mut g, 100);
    assert!(g.mem.freed.iter().all(|x| x.0 >= 0x30000));
    assert!(g.sys.freed.is_empty() && g.roots.is_empty());
    assert_eq!(g.objs.tsg(100, 101), None);
    assert_eq!(g.objs.tsg(200, 202), Some(0));
    assert_eq!(g.objs.share(100, 102), None);
    assert_eq!(g.objs.share(200, 203), Some(0));
    // Reusing application numbers cannot retarget retained slots or VEIDs.
    g.objs.tsg[1].live = true;
    g.objs.tsg[1].client = 100;
    g.objs.tsg[1].handle = 101;
    assert_eq!(g.objs.tsg(100, 101), Some(1));
    assert_eq!(g.objs.tsg(200, 202), Some(0));
    assert_eq!(
        object_dup(&mut g, 0x9067, 200, 203, 100, 101, 105),
        Err(EINVAL)
    );
    assert_eq!(object_dup(&mut g, 0xa06c, 200, 202, 300, 301, 302), Ok(()));
    assert_eq!(object_dup(&mut g, 0x9067, 200, 203, 300, 302, 303), Ok(()));
    client_free(&mut g, 200);
    assert!(g.sys.freed.is_empty());
    client_free(&mut g, 300);
    assert_eq!(g.sys.freed.len(), 2);
    assert_eq!(g.roots, [0x4000]);
    assert!(g.objs.tsg[1].live); // the new unrelated group survived
    let mut g = populated();
    g.mem.fail = true;
    client_free(&mut g, 100);
    client_free(&mut g, 200);
    assert!(g.mem.freed.is_empty() && g.sys.freed.is_empty() && g.roots.is_empty());
    assert!(!g.objs.chan[0].live && g.objs.chan[0].handle != 0 && g.objs.chid_used(8));
    assert_eq!(g.objs.chan(100, 103), None);
    assert_eq!(g.objs.chan_tsg(0), Some(0));
    g.mem.fail = false;
    client_free(&mut g, 100);
    assert_eq!(g.mem.freed.len(), 5);
    assert_eq!(g.roots, [0x4000]);
    let mut g = populated();
    obj_free(&mut g, 100, 103);
    obj_free(&mut g, 100, 104);
    obj_free(&mut g, 100, 101);
    obj_free(&mut g, 100, 102);
    obj_free(&mut g, 200, 203);
    g.mem.fail = true;
    obj_free(&mut g, 200, 202);
    assert_eq!(g.objs.tsg[0].ctx_promotion, PromotionState::Held);
    assert!(g.sys.freed.is_empty() && g.roots.is_empty());
    g.mem.fail = false;
    client_free(&mut g, 100);
    assert_eq!(g.mem.freed.len(), 5);
    assert_eq!(g.roots, [0x4000]);
    let mut g = populated();
    for i in 2..MAX_ALIASES {
        g.objs.aliases[i] = ObjectAlias {
            client: 300,
            handle: 1000 + i as u32,
            class: 0xa06c,
            slot: 0,
        };
    }
    assert_eq!(
        object_dup(&mut g, 0xa06c, 100, 101, 400, 401, 402),
        Err(ENOSPC)
    );
    assert_eq!(
        object_dup(&mut g, 0xa06c, 100, 101, 200, 201, 202),
        Err(EINVAL)
    );
    assert_eq!(
        object_dup(&mut g, 0x9067, 100, 999, 200, 202, 204),
        Err(EINVAL)
    );
    assert_eq!(
        object_dup(&mut g, 0xc574, 100, 103, 200, 202, 204),
        Err(EINVAL)
    );
    println!("Object ownership: 720 close orders; retained group/share/VEID/roots; numeric-handle reuse; alias-to-alias duplicates; exact-parent/capacity rejection; failed GR/Falcon invalidation and retry passed");
}

fn channel_retainer_cases() {
    let mut g = populated();
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 204, true),
        Ok(())
    );
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 205, true),
        Ok(())
    );
    assert_eq!(retained_channel(&g, 200, 204).unwrap().instance, 0x30000);
    let slot = retained_channel(&g, 200, 204).unwrap().group_slot.unwrap();
    for engine in [0, 1, 9, 0x26] {
        g.objs.tsg[slot].engine = engine;
        assert_eq!(
            retained_channel(&g, 200, 204).unwrap().engine,
            if engine == 0 { 1 } else { engine }
        );
    }
    g.objs.tsg[slot].engine = 0;
    client_free(&mut g, 100);
    assert!(g.mem.freed.is_empty() && g.sys.freed.is_empty() && g.roots.is_empty());
    assert!(g.objs.chid_used(8));
    assert!(!retained_channel(&g, 200, 204).unwrap().live);
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 206, true),
        Err(EINVAL)
    );
    let replacement = &mut g.objs.chan[1];
    replacement.live = true;
    replacement.client = 100;
    replacement.handle = 103;
    replacement.inst = 0x999000;
    replacement.chid = 9;
    assert_eq!(g.objs.chan(100, 103), Some(1));
    assert_eq!(retained_channel(&g, 200, 204).unwrap().instance, 0x30000);
    obj_free(&mut g, 200, 204);
    assert!(g.mem.freed.is_empty());
    obj_free(&mut g, 200, 202);
    obj_free(&mut g, 200, 203);
    assert!(g.sys.freed.is_empty());
    obj_free(&mut g, 200, 205);
    assert_eq!(g.mem.freed.len(), 5);
    assert_eq!(g.sys.freed.len(), 2);
    assert_eq!(g.roots, [0x4000]);
    assert!(!g.objs.chid_used(8));
    assert!(g.objs.chan[1].live);
    let mut g = populated();
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 204, true),
        Ok(())
    );
    obj_free(&mut g, 200, 204);
    assert!(g.mem.freed.is_empty());
    assert!(g.objs.chan[0].live);
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 201, 204, false),
        Ok(())
    );
    obj_free(&mut g, 200, 204);
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 999, 204, true),
        Err(EINVAL)
    );
    g.objs.chid_set(8, false);
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 204, true),
        Err(EINVAL)
    );
    g.objs.chid_set(8, true);
    g.objs.chan[0].inst = 0;
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 204, true),
        Err(EINVAL)
    );
    let mut g = gpu();
    let c = &mut g.objs.chan[0];
    c.live = true;
    c.client = 100;
    c.handle = 103;
    c.inst = 0x30000;
    c.chid = 8;
    g.objs.chid_set(8, true);
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 201, 204, false),
        Ok(())
    );
    client_free(&mut g, 100);
    assert!(g.mem.freed.is_empty());
    obj_free(&mut g, 200, 204);
    assert_eq!(g.mem.freed, [(0x30000, 4096)]);
    let mut g = populated();
    channel_retain(&mut g, 100, 103, 200, 202, 204, true).unwrap();
    g.mem.fail = true;
    client_free(&mut g, 100);
    client_free(&mut g, 200);
    assert!(g.mem.freed.is_empty() && g.objs.chid_used(8));
    g.mem.fail = false;
    client_free(&mut g, 100);
    assert_eq!(g.mem.freed.len(), 5);
    let mut g = populated();
    for i in 2..MAX_ALIASES {
        g.objs.aliases[i] = ObjectAlias {
            client: 300,
            handle: 1000 + i as u32,
            class: 0xa06c,
            slot: 0,
        };
    }
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 204, true),
        Err(ENOSPC)
    );
    assert!(g.objs.chan[0].live && g.objs.chid_used(8) && g.mem.freed.is_empty());
    assert!(retained_channel(&g, 200, 204).is_none());
    println!("Channel retainer host ownership: multiple retainers, original-close/number reuse, live-channel alias release, group/standalone identity, CHID/instance validation, deferred failed cleanup and retry passed");
}

fn descriptor_cases() {
    use resources::{acquire, publishing, read, release, span, Retirement};
    let mut g = populated();
    g.mem.info.uuid = Some([0x58; 16]);
    g.objs.chan[0].space_id = 17;
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 204, true),
        Ok(())
    );
    assert_eq!(
        channel_retain(&mut g, 100, 103, 200, 202, 205, true),
        Ok(())
    );
    g.gr_global_pa[3] = 0x80000;
    g.gr_global_size[3] = 8192;
    g.gr_align[0x11] = 65536;
    g.gr_global_pa[9] = 0x90000;
    g.gr_global_size[9] = 4096;
    let a = acquire(&mut g, 200, 204, 17).unwrap();
    let b = acquire(&mut g, 200, 205, 17).unwrap();
    assert_eq!(
        (a.count, a.engine, a.has_group, a.group, a.subcontext),
        (5, 1, true, 0, Some(7))
    );
    let first = read(&g, 200, 204, 17, a.lease, 0).unwrap();
    assert_eq!(
        (first.buffer_type, first.alignment, first.size),
        (3, 65536, 8192)
    );
    for i in 0..a.count {
        let x = read(&g, 200, 204, 17, a.lease, i).unwrap();
        let y = read(&g, 200, 205, 17, b.lease, i).unwrap();
        assert_eq!(x, y);
        assert_ne!(x.buffer_handle, x.phys_addr);
        assert_eq!(x.uuid, [0x58; 16]);
        assert_eq!(
            span(&g, 200, 204, 17, a.lease, x.buffer_handle, 0, 4096),
            Ok((x.phys_addr, x.aperture == 1))
        );
        assert!(span(&g, 200, 204, 17, a.lease, x.buffer_handle, 4096, x.size).is_err());
        assert!(span(&g, 200, 204, 17, a.lease, x.buffer_handle, 1, 1).is_err());
    }
    assert!(acquire(&mut g, 200, 204, 17).is_err());
    for (client, handle, space, token) in [
        (201, 204, 17, a.lease),
        (200, 206, 17, a.lease),
        (200, 204, 18, a.lease),
        (200, 204, 17, b.lease),
        (200, 204, 17, 0),
    ] {
        assert!(read(&g, client, handle, space, token, 0).is_err());
        assert!(release(&mut g, client, handle, space, token, Retirement::Retired).is_err());
    }
    assert_eq!(publishing(&mut g, 200, 204, 17, a.lease), Ok(()));
    assert!(release(&mut g, 200, 204, 17, a.lease, Retirement::Unpublished).is_err());
    assert!(release(&mut g, 200, 204, 17, a.lease, Retirement::Uncertain).is_err());
    // Original close, numeric reuse and even incorrect direct host alias cleanup
    // cannot drop pins. Routing fixture separately proves firmware FREE is blocked.
    client_free(&mut g, 100);
    obj_free(&mut g, 200, 204);
    obj_free(&mut g, 200, 202);
    obj_free(&mut g, 200, 203);
    assert!(g.mem.freed.is_empty());
    assert_eq!(read(&g, 200, 204, 17, a.lease, 0), Ok(first));
    g.objs.chan[1] = g.objs.chan[0];
    g.objs.chan[1].live = true;
    g.objs.chan[1].inst = 0x70000;
    g.objs.chan[1].chid = 9;
    g.objs.chid_set(9, true);
    assert_eq!(read(&g, 200, 204, 17, a.lease, 0), Ok(first));
    // Retire each lease once. The other c574 independently holds shared buffers.
    assert_eq!(
        release(&mut g, 200, 204, 17, a.lease, Retirement::Retired),
        Ok(())
    );
    obj_free(&mut g, 200, 204);
    assert!(g.mem.freed.is_empty());
    assert_eq!(
        release(&mut g, 200, 205, 17, b.lease, Retirement::Unpublished),
        Ok(())
    );
    assert!(release(&mut g, 200, 205, 17, b.lease, Retirement::Retired).is_err());
    // A new lease never accepts the previous token but preserves shared descriptor.
    let newer = acquire(&mut g, 200, 205, 17).unwrap();
    assert_ne!(newer.lease, b.lease);
    assert_eq!(read(&g, 200, 205, 17, newer.lease, 0), Ok(first));
    assert!(publishing(&mut g, 200, 205, 17, b.lease).is_err());
    release(&mut g, 200, 205, 17, newer.lease, Retirement::Unpublished).unwrap();
    // Remove reused source slot without duplicating its shared backing in fixture.
    g.objs.chan[1].handle = 0;
    g.objs.chid_set(9, false);
    obj_free(&mut g, 200, 205);
    assert!(!g.mem.freed.is_empty());
    assert!(read(&g, 200, 205, 17, newer.lease, 0).is_err());
    // Actual backing collection clears its canonical IDs before slot reuse.
    assert_eq!(g.objs.tsg[0].handle, 0);
    // CE standalone has no group, no UUID-dependent buffers, and zero resources.
    let mut ce = gpu();
    let c = &mut ce.objs.chan[0];
    c.live = true;
    c.client = 10;
    c.handle = 11;
    c.inst = 0x4000;
    c.chid = 8;
    c.space_id = 19;
    c.engine = 9;
    ce.objs.chid_set(8, true);
    channel_retain(&mut ce, 10, 11, 20, 21, 22, false).unwrap();
    let z = acquire(&mut ce, 20, 22, 19).unwrap();
    assert_eq!((z.engine, z.count, z.has_group), (2, 0, false));
    assert!(read(&ce, 20, 22, 19, z.lease, 0).is_err());
    release(&mut ce, 20, 22, 19, z.lease, Retirement::Unpublished).unwrap();
    // SEC2's one descriptor exists only with real native promoted backing.
    ce.objs.chan[0].engine = 0x26;
    assert!(acquire(&mut ce, 20, 22, 19).is_err());
    ce.mem.info.uuid = Some([0x58; 16]);
    ce.objs.chan[0].flcn_ctx_pa = 0x5000;
    ce.objs.chan[0].flcn_ctx_size = 8192;
    ce.objs.chan[0].flcn_promotion = PromotionState::Ready;
    let sec = acquire(&mut ce, 20, 22, 19).unwrap();
    assert_eq!((sec.engine, sec.count, sec.has_group), (3, 1, false));
    let m = read(&ce, 20, 22, 19, sec.lease, 0).unwrap();
    assert_eq!(
        (m.buffer_type, m.size, m.phys_addr, m.aperture),
        (0, 8192, 0x5000, 2)
    );
    publishing(&mut ce, 20, 22, 19, sec.lease).unwrap();
    client_free(&mut ce, 10);
    obj_free(&mut ce, 20, 22);
    assert!(ce.mem.freed.is_empty());
    release(&mut ce, 20, 22, 19, sec.lease, Retirement::Retired).unwrap();
    obj_free(&mut ce, 20, 22);
    assert!(ce.mem.freed.contains(&(0x5000, 8192)));
    // Invalid/missing native metadata never publishes a lease.
    let mut bad = populated();
    bad.objs.chan[0].space_id = 17;
    channel_retain(&mut bad, 100, 103, 200, 202, 204, true).unwrap();
    assert!(acquire(&mut bad, 200, 204, 17).is_err());
    assert!(!resources::held(&bad, 200, 204));
    bad.mem.info.uuid = Some([1; 16]);
    bad.objs.tsg[0].ctx_promotion = PromotionState::Held;
    assert!(acquire(&mut bad, 200, 204, 17).is_err());
    bad.objs.tsg[0].ctx_promotion = PromotionState::Ready;
    bad.runlist_valid[1] = false;
    assert!(acquire(&mut bad, 200, 204, 17).is_err());
    // Real PM sizes may be non-page-aligned (e.g.0x11b00). Native alloc reserves
    //0x12000 and portable UVM maps every page, including the final partial page.
    let mut partial = populated();
    partial.mem.info.uuid = Some([1; 16]);
    partial.objs.chan[0].space_id = 17;
    partial.objs.tsg[0].ctx_size[1] = 0x11b00;
    channel_retain(&mut partial, 100, 103, 200, 202, 204, true).unwrap();
    let set = acquire(&mut partial, 200, 204, 17).unwrap();
    let pm = (0..set.count)
        .map(|i| read(&partial, 200, 204, 17, set.lease, i).unwrap())
        .find(|m| m.buffer_type == 1)
        .unwrap();
    assert_eq!((pm.size, pm.page_count), (0x11b00, 18));
    assert_eq!(
        span(
            &partial,
            200,
            204,
            17,
            set.lease,
            pm.buffer_handle,
            0x11000,
            4096
        ),
        Ok((pm.phys_addr + 0x11000, false))
    );
    assert!(span(
        &partial,
        200,
        204,
        17,
        set.lease,
        pm.buffer_handle,
        0x12000,
        1
    )
    .is_err());
    assert!(span(
        &partial,
        200,
        204,
        17,
        set.lease,
        pm.buffer_handle,
        u64::MAX - 4095,
        4096
    )
    .is_err());
    release(
        &mut partial,
        200,
        204,
        17,
        set.lease,
        Retirement::Unpublished,
    )
    .unwrap();
    println!("actual resource leases: GR sharing/alignment, source close/reuse, uncertain publication, stale tokens, CE0 standalone, SEC2 metadata/backing, checked release pass");
}
