//! Actual ownership graph with observed memory/TLB boundaries. No GPU access.
#![allow(dead_code)]
const EINVAL: i32 = -22;
const ENOSPC: i32 = -28;
include!("object_ownership_production.inc");
#[derive(Default)]
struct Memory {
    freed: Vec<(u64, u64)>,
    unmapped: Vec<(u64, u64)>,
    flushed: Vec<u64>,
    fail: bool,
}
impl Memory {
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
        if self.fail {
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
}
fn free_space(g: &mut Ga10xGpu, r: u64) {
    assert!(!g.roots.contains(&r), "double root free");
    g.roots.push(r);
}
fn gpu() -> Ga10xGpu {
    Ga10xGpu {
        objs: unsafe { core::mem::zeroed() },
        mem: Memory::default(),
        sys: Memory::default(),
        roots: vec![],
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
fn main() {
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
