//! Actual Rust close/free helpers with a scripted firmware boundary. Single
//! thread only; mirrors/backing are observed separately after every failure.
#![allow(dead_code)]
use std::cell::UnsafeCell;
mod ga10x_mem {
    pub struct Params(Vec<u8>);
    impl Params {
        pub fn get(&mut self) -> &mut [u8] {
            &mut self.0
        }
    }
    pub fn params(n: usize) -> Result<Params, i32> {
        if let Some(e) = super::gpu(0).params_error {
            return Err(e);
        }
        Ok(Params(vec![0; n]))
    }
}

mod ga10x_gsp {
    pub const ENOSPC: i32 = -28;
    pub const EINVAL: i32 = -22;
}
const CLASS_ROOT: u32 = 0;
const ST_INVALID_STATE: u32 = 0x40;
const ST_INVALID_ARGUMENT: u32 = 0x1f;
const ST_NO_MEMORY: u32 = 0x51;
const ST_NOT_SUPPORTED: u32 = 0x56;
struct Local<T>(UnsafeCell<T>);
unsafe impl<T> Sync for Local<T> {}
mod nv_rs_core {
    pub mod rmapi {
        pub mod memory {
            pub trait OsMemory {}
            impl OsMemory for () {}
        }
        pub mod node {
            include!("status_offset_production.inc");
        }
    }
    pub mod gpu {
        pub mod gsp_reply {
            include!("ambiguous_production.inc");
        }
    }
    pub mod gpu_nice {
        #[derive(Default)]
        pub struct GpuNiceTable {
            pub clients: Vec<u32>,
            pub objects: Vec<(u32, u32)>,
        }
        impl GpuNiceTable {
            pub fn remove_client(&mut self, c: u32) {
                self.clients.push(c);
            }
            pub fn remove_object(&mut self, c: u32, o: u32) {
                self.objects.push((c, o));
            }
        }
    }
}
#[derive(Default)]
struct Ga10xGpu {
    gpu_id: u32,
    objs: Objects,
    mem: Mem,
    params_error: Option<i32>,
    directory_script: std::collections::VecDeque<Result<u32, (i32, bool)>>,
    directory_result: Option<Result<u32, (i32, bool)>>,
    directory_calls: Vec<(u32, u32, u32, Vec<u8>)>,
    alloc_result: Option<Result<u32, (i32, bool)>>,
    device_result: Option<Result<u32, (i32, bool)>>,
    subdevice_result: Option<Result<u32, (i32, bool)>>,
    retainer_result: Option<Result<u32, (i32, bool)>>,
    device_params: Vec<Vec<u8>>,
    dup_result: Option<Result<u32, (i32, bool)>>,
    alias_result: Option<Result<(), i32>>,
    object_aliases: Vec<(u32, u32, u32)>,
    held_resources: Vec<(u32, u32)>,
    alloc_calls: usize,
    dup_calls: usize,
    freed_roots: Vec<u64>,
    available: bool,
    retiring: bool,
    stopped: bool,
    epoch: u64,
    dup_flags: Vec<u32>,
    result: ResultStatus,
    calls: Vec<u32>,
    freed_backing: Vec<u32>,
    object_calls: Vec<(u32, u32, u32)>,
    users: Vec<(u32, u32, u32)>, // channel, group, memory (client 100)
    fail_object: Option<u32>,
    control_replies: Vec<Result<u32, (i32, bool)>>,
    control_calls: Vec<(u32, u32, u32, Vec<u8>)>,
    retained_live: Option<bool>,
    retained_engine: Option<u32>,
    resource_count: Option<usize>,
}
#[derive(Default)]
struct ResultStatus(Option<Result<u32, i32>>);
#[derive(Default)]
struct Objects {
    tsg: Vec<RootOwner>,
    chan: Vec<Chan>,
    vas: Vec<Vas>,
}
#[derive(Default)]
struct Mem {
    v3: bool,
}
struct RootOwner {
    handle: u32,
    ctx_map_root: u64,
    flcn_map_root: u64,
}
impl Ga10xGpu {
    fn rm_control_staged(
        &mut self,
        c: u32,
        o: u32,
        cmd: u32,
        p: &mut [u8],
    ) -> Result<u32, (i32, bool)> {
        if matches!(cmd, 0x2080110b | 0x801813 | 0x801814) {
            self.directory_calls.push((c, o, cmd, p.to_vec()));
            let result = self
                .directory_script
                .pop_front()
                .unwrap_or_else(|| self.directory_result.unwrap_or(Ok(0)));
            // Successful replies can overwrite the input; re-enable regenerates it.
            p.fill(0xa5);
            return result;
        }
        self.control_calls.push((c, o, cmd, p.to_vec()));
        if self.control_replies.is_empty() {
            Ok(0)
        } else {
            self.control_replies.remove(0)
        }
    }
    fn rm_alloc_staged(
        &mut self,
        c: u32,
        p: u32,
        o: u32,
        class: u32,
        params: &mut [u8],
    ) -> Result<u32, (i32, bool)> {
        self.alloc_calls += 1;
        if class == CLASS_ROOT {
            assert_eq!((p, o), (0, c));
            assert_eq!(rd(params, 0), c);
            assert!(find_root(self.gpu_id, c).unwrap().pending);
            self.alloc_result.unwrap_or(Ok(0))
        } else if class == 0xc574 {
            assert_eq!(params.len(), 8);
            assert_eq!((rd(params, 0), rd(params, 4)), (100, 103));
            let m = find(c, o).unwrap();
            assert!(m.pending && m.parent == p && m.owner == 0);
            assert!(self.object_aliases.contains(&(c, o, 0xc574)));
            self.retainer_result.unwrap_or(Ok(0))
        } else if class == 0x2080 {
            assert_eq!(params, &[0; 4]);
            let m = find(c, o).unwrap();
            assert!(m.pending && m.parent == p && m.gpu == self.gpu_id);
            assert_eq!(find(c, p).unwrap().class, 0x80);
            self.subdevice_result.unwrap_or(Ok(0))
        } else {
            assert_eq!((p, class, params.len(), rd(params, 0)), (c, 0x80, 56, 0));
            let mirror = find(c, o).unwrap();
            assert!(mirror.pending && mirror.gpu == self.gpu_id && mirror.parent == c);
            assert!(!find_root(self.gpu_id, c).unwrap().pending);
            self.device_params.push(params.to_vec());
            self.device_result.unwrap_or(Ok(0))
        }
    }
    fn rm_dup_object_staged(
        &mut self,
        c: u32,
        _: u32,
        o: u32,
        sc: u32,
        so: u32,
        flags: u32,
    ) -> Result<u32, (i32, bool)> {
        self.dup_flags.push(flags);
        if matches!(find(c, o).unwrap().class, 0xa06c | 0x9067) {
            assert!(self.object_aliases.iter().any(|a| a.0 == c && a.1 == o));
        }
        assert!(find(c, o).unwrap().pending);
        if let Some(src) = self
            .objs
            .vas
            .iter()
            .find(|v| (v.client, v.handle) == (sc, so))
        {
            assert!(self
                .objs
                .vas
                .iter()
                .any(|v| (v.client, v.handle, v.root) == (c, o, src.root)));
        }
        self.dup_calls += 1;
        self.dup_result.unwrap_or(Ok(0))
    }
    fn rm_free(&mut self, client: u32, parent: u32, object: u32) -> Result<u32, i32> {
        self.calls.push(client);
        self.object_calls.push((client, parent, object));
        if self.fail_object.is_none_or(|h| h == object) {
            self.result.0.unwrap_or(Ok(0))
        } else {
            Ok(0)
        }
    }
}
static GPUS: Local<Option<[Ga10xGpu; 2]>> = Local(UnsafeCell::new(None));
fn gpu(index: usize) -> &'static mut Ga10xGpu {
    unsafe { &mut (*GPUS.0.get()).as_mut().unwrap()[index] }
}
mod ga10x {
    pub(super) fn mapping_epoch(id: u32) -> Option<u64> {
        let g = super::gpu(id as usize);
        (g.available && !g.retiring && !g.stopped).then_some(g.epoch)
    }
    pub(super) fn flush_epoch(id: u32) -> Option<u64> {
        let g = super::gpu(id as usize);
        (g.available && !g.stopped).then_some(g.epoch)
    }
    pub(super) fn stopped_epoch_matches(id: u32, epoch: u64) -> bool {
        let g = super::gpu(id as usize);
        g.stopped && g.epoch == epoch
    }
    pub(super) fn any_active() -> bool {
        (0..2).any(|i| super::gpu(i).available)
    }
    pub(super) fn get(id: u32) -> Option<&'static mut super::Ga10xGpu> {
        let g = super::gpu(id as usize);
        g.available.then_some(g)
    }
}
mod objs {
    pub mod resources {
        include!("resources_api.inc");
        pub fn acquire(
            g: &mut super::Ga10xGpu,
            c: u32,
            h: u32,
            s: u64,
        ) -> Result<ResourceSet, i32> {
            if s != 9 || held(g, c, h) {
                return Err(-22);
            }
            g.held_resources.push((c, h));
            let mut result: ResourceSet = unsafe { core::mem::zeroed() };
            result.lease = 71;
            result.count = g.resource_count.unwrap_or(1);
            Ok(result)
        }
        pub fn read(
            g: &super::Ga10xGpu,
            c: u32,
            h: u32,
            s: u64,
            t: u64,
            i: usize,
        ) -> Result<Metadata, i32> {
            if !held(g, c, h) || s != 9 || t != 71 || i >= g.resource_count.unwrap_or(1) {
                return Err(-22);
            }
            let mut result: Metadata = unsafe { core::mem::zeroed() };
            result.buffer_handle = 83;
            result.buffer_type = i as u32;
            result.alignment = 4096;
            result.page_size = 4096;
            Ok(result)
        }
        pub fn span(
            g: &super::Ga10xGpu,
            c: u32,
            h: u32,
            s: u64,
            t: u64,
            d: u64,
            o: u64,
            n: u64,
        ) -> Result<(u64, bool), i32> {
            read(g, c, h, s, t, 0)?;
            if (d, o, n) != (83, 0, 4096) {
                return Err(-22);
            }
            Ok((0x10000, false))
        }
        pub fn publishing(
            g: &mut super::Ga10xGpu,
            c: u32,
            h: u32,
            s: u64,
            t: u64,
        ) -> Result<(), i32> {
            if !held(g, c, h) || s != 9 || t != 71 {
                return Err(-22);
            }
            Ok(())
        }
        pub fn release(
            g: &mut super::Ga10xGpu,
            c: u32,
            h: u32,
            s: u64,
            t: u64,
            e: Retirement,
        ) -> Result<(), i32> {
            read(g, c, h, s, t, 0)?;
            if e == Retirement::Uncertain {
                return Err(-22);
            }
            g.held_resources.retain(|x| *x != (c, h));
            Ok(())
        }
        pub fn held(g: &super::Ga10xGpu, c: u32, h: u32) -> bool {
            g.held_resources.contains(&(c, h))
        }
    }

    use super::fw;
    use super::{Ga10xGpu, Vas};
    const EINVAL: i32 = -22;
    pub fn object_dup(
        g: &mut Ga10xGpu,
        class: u32,
        _: u32,
        _: u32,
        c: u32,
        _: u32,
        h: u32,
    ) -> Result<(), i32> {
        g.alias_result.unwrap_or(Ok(()))?;
        g.object_aliases.push((c, h, class));
        Ok(())
    }
    pub struct ChannelSource {
        pub space_id: u64,
    }
    pub fn channel_source(_: &Ga10xGpu, c: u32, h: u32) -> Option<ChannelSource> {
        (c == 100 && h == 103).then_some(ChannelSource { space_id: 9 })
    }
    pub struct RetainedChannel {
        pub live: bool,
        pub instance: u64,
        pub chid: u32,
        pub space_id: u64,
        pub client: u32,
        pub channel: u32,
        pub engine: u32,
    }
    pub fn channel_retain(
        g: &mut Ga10xGpu,
        sc: u32,
        sh: u32,
        c: u32,
        p: u32,
        h: u32,
        group: bool,
    ) -> Result<(), i32> {
        assert_eq!((sc, sh), (100, 103));
        assert_eq!(p, if group { 202 } else { 201 });
        g.alias_result.unwrap_or(Ok(()))?;
        g.object_aliases.push((c, h, 0xc574));
        Ok(())
    }
    pub fn retained_channel(g: &Ga10xGpu, c: u32, h: u32) -> Option<RetainedChannel> {
        g.object_aliases
            .contains(&(c, h, 0xc574))
            .then_some(RetainedChannel {
                live: g.retained_live.unwrap_or(true),
                instance: 0x30000,
                chid: 7,
                space_id: 9,
                client: 100,
                channel: 103,
                engine: g.retained_engine.unwrap_or(1),
            })
    }
    const ENOSPC: i32 = -28;
    include!("vas_alias_production.inc");
    fn free_space(g: &mut Ga10xGpu, root: u64) {
        g.freed_roots.push(root);
    }
    pub(super) fn client_free(g: &mut super::Ga10xGpu, c: u32) {
        g.freed_backing.push(c);
        g.object_aliases.retain(|a| a.0 != c);
        for i in 0..g.objs.vas.len() {
            if g.objs.vas[i].handle != 0 && g.objs.vas[i].client == c {
                vas_release(g, i);
            }
        }
    }
    pub(super) fn obj_free(g: &mut super::Ga10xGpu, c: u32, h: u32) {
        if !g.freed_backing.contains(&h) {
            g.freed_backing.push(h);
        }
        g.users.retain(|(ch, _, _)| *ch != h);
        g.object_aliases.retain(|a| !(a.0 == c && a.1 == h));
        if let Some(i) = g
            .objs
            .vas
            .iter()
            .position(|v| v.handle == h && v.client == c)
        {
            vas_release(g, i);
        }
    }
    pub(super) fn channel_using_memory(g: &super::Ga10xGpu, c: u32, m: u32) -> Option<(u32, u32)> {
        assert_eq!(c, 100);
        g.users
            .iter()
            .find(|(_, _, mem)| *mem == m)
            .map(|(ch, t, _)| (*ch, *t))
    }
}
#[derive(Default)]
struct Server {
    clients: Vec<(u32, u64)>,
}
impl Server {
    fn client_owner(&self, c: u32) -> Option<u64> {
        self.clients
            .iter()
            .find(|(id, _)| *id == c)
            .map(|(_, o)| *o)
    }
}
#[derive(Default)]
struct Classes {
    objects: Vec<(u32, u32)>,
}
impl Classes {
    fn find(&self, c: u32, h: u32) -> Option<()> {
        self.objects.contains(&(c, h)).then_some(())
    }
}
#[derive(Default)]
struct Node {
    server: Server,
    classes: Classes,
    gpu_nice: nv_rs_core::gpu_nice::GpuNiceTable,
}
impl Node {
    fn drop_failed_alloc(
        &mut self,
        _: &mut dyn nv_rs_core::rmapi::memory::OsMemory,
        _: u64,
        c: u32,
        o: u32,
    ) {
        self.classes
            .objects
            .retain(|&(client, object)| (client, object) != (c, o));
    }
}
mod fw {
    pub fn wr16(p: &mut [u8], at: usize, v: u16) -> Result<(), ()> {
        p.get_mut(at..at + 2)
            .ok_or(())?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    pub fn wr32(p: &mut [u8], at: usize, v: u32) -> Result<(), ()> {
        p.get_mut(at..at + 4)
            .ok_or(())?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    pub fn zero(p: &mut [u8]) {
        p.fill(0);
    }
    pub fn wr64(p: &mut [u8], at: usize, v: u64) -> Result<(), ()> {
        p.get_mut(at..at + 8)
            .ok_or(())?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    pub fn copy(out: &mut [u8], input: &[u8]) {
        out[..input.len()].copy_from_slice(input);
    }
}
static SCRATCH: Local<[u8; 120]> = Local(UnsafeCell::new([0; 120]));
fn scratch(n: usize) -> &'static mut [u8] {
    let b = unsafe { &mut *SCRATCH.0.get() };
    b.fill(0);
    &mut b[..n]
}
fn rd(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn wr(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn trace(_: &'static [u8], _: u32, _: u32, _: u32, _: u32) {}
fn err(r: Result<u32, i32>) -> u32 {
    r.unwrap_or(ST_INVALID_STATE)
}
fn status(r: Result<u32, i32>) -> u32 {
    r.unwrap_or(ST_INVALID_STATE)
}
include!("gsp_close_production.inc");
static MIRRORS: Local<Vec<Mirror>> = Local(UnsafeCell::new(Vec::new()));
fn table() -> &'static mut [Mirror] {
    unsafe { &mut *MIRRORS.0.get() }
}
fn fixture_client(client: u32, gpu: u32, owner: u64) {
    for (object, class, parent) in [(client, CLASS_ROOT, 0), (client + 1, 0x80, client)] {
        unsafe {
            (*MIRRORS.0.get()).push(Mirror {
                used: true,
                pending: false,
                gpu,
                owner,
                client,
                parent,
                object,
                class,
            });
        }
    }
}
fn roots() -> usize {
    table()
        .iter()
        .filter(|m| m.used && m.class == CLASS_ROOT)
        .count()
}
fn reset() -> nv_rs_core::gpu_nice::GpuNiceTable {
    unsafe {
        (*MIRRORS.0.get()).clear();
        *GPUS.0.get() = Some(std::array::from_fn(|i| Ga10xGpu {
            gpu_id: i as u32,
            available: true,
            ..Default::default()
        }));
    }
    Default::default()
}
fn object(handle: u32, parent: u32, class: u32) {
    unsafe {
        (*MIRRORS.0.get()).push(Mirror {
            used: true,
            pending: false,
            gpu: 0,
            owner: 7,
            client: 100,
            parent,
            object: handle,
            class,
        });
    }
}
fn node() -> Node {
    let nice = reset();
    fixture_client(100, 0, 7);
    Node {
        server: Server {
            clients: vec![(100, 7)],
        },
        classes: Classes {
            objects: vec![(100, 101)],
        },
        gpu_nice: nice,
    }
}
// The native/OS boundary is intentionally scripted: reaching it records whether
// the actual preflight branch allowed destruction. Native dependency traversal
// is covered separately by the existing core tests, not reimplemented here.
fn dispatch(n: &mut Node, owner: u64, object: u32) -> u32 {
    dispatch_client(n, owner, 100, object)
}
fn dispatch_client(n: &mut Node, owner: u64, client: u32, object: u32) -> u32 {
    let mut top = [0; 16];
    wr(&mut top, 0, client);
    wr(&mut top, 4, 0xdeadbeef);
    wr(&mut top, 8, object);
    assert!(needs_preflight(0x29));
    if free_pre(n, owner, 0x29, &mut top).is_none() && n.server.client_owner(client) == Some(owner)
    {
        n.classes
            .objects
            .retain(|&(c, h)| (c, h) != (client, object));
    }
    rd(&top, 12)
}
fn object_free_cases() {
    for class in [0x80, 0x90f1, 0xc56f, 0x9067] {
        for failure in [Err(-5), Ok(0x65), Ok(0x40), Ok(0x57)] {
            let mut n = node();
            object(102, 101, class);
            object(103, 102, 0xc5c0);
            object(104, 101, 0x90f1);
            n.classes.objects.push((100, 102));
            gpu(0).result.0 = Some(failure);
            assert_eq!(dispatch(&mut n, 7, 102), status(failure));
            assert!(n.classes.find(100, 102).is_some());
            assert!(find(100, 102).is_some() && find(100, 103).is_some());
            assert!(gpu(0).freed_backing.is_empty());
            assert_eq!(gpu(0).object_calls, vec![(100, 0, 102)]);
            gpu(0).result.0 = Some(Ok(0));
            assert_eq!(dispatch(&mut n, 7, 102), 0);
            assert!(n.classes.find(100, 102).is_none());
            assert!(find(100, 102).is_none() && find(100, 103).is_none());
            assert!(find(100, 101).is_some() && find(100, 104).is_some());
            assert_eq!(gpu(0).freed_backing, vec![102, 103]);
            assert_eq!(gpu(0).object_calls, vec![(100, 0, 102), (100, 0, 102)]);
        }
    }
    let mut n = node();
    object(102, 101, 0x90f1);
    n.classes.objects.push((100, 102));
    dispatch(&mut n, 99, 102);
    dispatch(&mut n, 99, 100);
    assert!(gpu(0).calls.is_empty() && n.classes.find(100, 102).is_some());
    gpu(0).available = false;
    gpu(1).available = false;
    assert!(!needs_preflight(0x2a));
    assert_eq!(dispatch(&mut n, 7, 102), ST_INVALID_STATE);
    assert!(find(100, 102).is_some() && n.classes.find(100, 102).is_some());
    assert!(gpu(0).calls.is_empty());
    gpu(0).available = true;
    assert_eq!(dispatch(&mut n, 7, 102), 0);
    // Detached-native fallback: finite retry, with the firmware mirror/backing retained.
    n.classes.objects.clear();
    gpu(0).result.0 = Some(Err(-19));
    let before = gpu(0).calls.len();
    sync_gpu(&mut n, 0);
    assert_eq!(gpu(0).calls.len(), before + 1);
    assert!(find(100, 101).is_some());
    gpu(0).result.0 = Some(Ok(0));
    sync_gpu(&mut n, 0);
    assert!(find(100, 101).is_none());
    // A missing runtime may still own channels using native-only memory.
    let mut n = node();
    n.classes.objects.push((100, 200));
    gpu(0).available = false;
    assert_eq!(dispatch(&mut n, 7, 200), ST_INVALID_STATE);
    assert!(n.classes.find(100, 200).is_some());
    // Partial dependent-channel retirement preserves the memory until all finish.
    gpu(0).available = true;
    object(102, 101, 0xc56f);
    object(103, 101, 0xc56f);
    gpu(0).users = vec![(102, 101, 200), (103, 101, 200)];
    gpu(0).fail_object = Some(103);
    gpu(0).result.0 = Some(Err(-5));
    assert_eq!(dispatch(&mut n, 7, 200), ST_INVALID_STATE);
    assert!(n.classes.find(100, 200).is_some());
    assert!(find(100, 102).is_none());
    assert!(find(100, 103).is_some());
    assert_eq!(gpu(0).freed_backing, vec![102]);
    gpu(0).result.0 = Some(Ok(0));
    assert_eq!(dispatch(&mut n, 7, 200), 0);
    assert!(n.classes.find(100, 200).is_none());
    assert_eq!(gpu(0).freed_backing, vec![102, 103]);
    // A native-only client has no firmware roots and still uses native free.
    let mut n = node();
    unsafe {
        (*MIRRORS.0.get()).clear();
    }
    gpu(0).available = false;
    gpu(1).available = false;
    assert_eq!(dispatch(&mut n, 7, 101), 0);
    assert!(n.classes.objects.is_empty());
    assert!(gpu(0).calls.is_empty());
}
fn private_channel_source_cases() {
    let _ = node();
    gpu(0).epoch = 10;
    object(103, 101, 0xc46f);
    assert_eq!(
        private_uvm_channel_source(0, 10, 100, 103)
            .unwrap()
            .space_id,
        9
    );
    for (gpu, epoch, client, handle) in [
        (1, 10, 100, 103),
        (0, 11, 100, 103),
        (0, 0, 100, 103),
        (0, 10, 100, 999),
        (0, 10, 101, 103),
    ] {
        assert!(private_uvm_channel_source(gpu, epoch, client, handle).is_none());
    }
    table()
        .iter_mut()
        .find(|m| m.used && m.client == 100 && m.object == 103)
        .unwrap()
        .pending = true;
    assert!(private_uvm_channel_source(0, 10, 100, 103).is_none());
}
fn private_channel_stop_cases() {
    fn setup() {
        let _ = node();
        fixture_client(200, 0, 0);
        gpu(0).epoch = 10;
        object(103, 101, 0xc46f);
        reserve_room(2);
        assert_eq!(
            private_uvm_alloc_channel_retainer(0, 10, 200, 201, 204, 100, 103),
            0
        );
        assert_eq!(private_uvm_alloc_subdevice(0, 10, 200, 201, 205), 0);
    }
    let outcomes = [
        Ok(0),
        Ok(0x1f),
        Ok(0x65),
        Err((-5, false)),
        Err((-5, true)),
        Err((-110, true)),
    ];
    for stop in outcomes {
        for evict in outcomes {
            setup();
            gpu(0).control_replies = vec![stop, evict];
            let result =
                private_uvm_stop_channel(0, 10, 200, 205, 204, 0x30000, 7, 9, false, false, true);
            assert_eq!(result, (stop == Ok(0), evict == Ok(0)));
            let calls = &gpu(0).control_calls;
            assert_eq!(calls[0], (100, 103, 0xa06f0112, vec![1]));
            let mut expected = vec![0u8; 20];
            for (at, v) in [(0, 1), (4, 200), (12, 100), (16, 103)] {
                wr(&mut expected, at, v);
            }
            assert_eq!(calls[1], (200, 205, 0x2080012c, expected));
            gpu(0).control_calls.clear();
            assert_eq!(
                private_uvm_stop_channel(
                    0, 10, 200, 205, 204, 0x30000, 7, 9, result.0, result.1, false
                ),
                (true, true)
            );
            assert_eq!(
                gpu(0).control_calls.len(),
                usize::from(!result.0) + usize::from(!result.1)
            );
        }
    }
    for engine in [9, 10, 0x26] {
        setup();
        gpu(0).retained_engine = Some(engine);
        assert_eq!(
            private_uvm_stop_channel(0, 10, 200, 205, 204, 0x30000, 7, 9, false, false, false),
            (true, true)
        );
        assert_eq!(gpu(0).control_calls, vec![(100, 103, 0xa06f0112, vec![0])]);
    }
    for engine in 1..=8 {
        setup();
        gpu(0).retained_engine = Some(engine);
        assert_eq!(
            private_uvm_stop_channel(0, 10, 200, 205, 204, 0x30000, 7, 9, false, false, false),
            (true, true)
        );
        assert_eq!(gpu(0).control_calls.len(), 2);
    }
    for bad in 0..10 {
        setup();
        let (mut epoch, mut sub, mut ret, mut inst, mut chid, mut space) =
            (10, 205, 204, 0x30000, 7, 9);
        match bad {
            0 => epoch = 11,
            1 => sub = 999,
            2 => ret = 999,
            3 => inst += 0x1000,
            4 => chid += 1,
            5 => space += 1,
            6 => find_mut_for_test(200, 205).pending = true,
            7 => find_mut_for_test(200, 205).owner = 7,
            8 => find_mut_for_test(100, 103).pending = true,
            9 => gpu(0).available = false,
            _ => unreachable!(),
        }
        assert_eq!(
            private_uvm_stop_channel(
                0, epoch, 200, sub, ret, inst, chid, space, false, false, false
            ),
            (false, false)
        );
        assert!(gpu(0).control_calls.is_empty());
    }
    setup();
    gpu(0).retained_live = Some(false);
    find_mut_for_test(100, 103).used = false; // Explicit canonical retired state, not absence alone.
    assert_eq!(
        private_uvm_stop_channel(0, 10, 200, 205, 204, 0x30000, 7, 9, false, false, false),
        (true, true)
    );
    assert!(gpu(0).control_calls.is_empty());
    gpu(0).object_aliases.clear();
    assert_eq!(
        private_uvm_stop_channel(0, 10, 200, 205, 204, 0x30000, 7, 9, false, false, false),
        (false, false)
    );
    println!("Private retained stop bridge: 36 status/publication pairs, exact private-subdevice ABI, durable per-control progress, CE/SEC2, stale identity and explicit canonical retirement passed");
}

fn private_channel_bind_cases() {
    fn setup(engine: u32, count: usize) -> objs::resources::ResourceKey {
        let _ = node();
        fixture_client(200, 0, 0);
        gpu(0).epoch = 10;
        object(103, 101, 0xc46f);
        reserve_room(2);
        assert_eq!(
            private_uvm_alloc_channel_retainer(0, 10, 200, 201, 204, 100, 103),
            0
        );
        assert_eq!(private_uvm_alloc_subdevice(0, 10, 200, 201, 205), 0);
        gpu(0).retained_engine = Some(engine);
        gpu(0).resource_count = Some(count);
        private_uvm_acquire_resources(0, 10, 200, 204, 9).unwrap().0
    }
    for engine in [1, 2, 8, 0x26] {
        for result in [
            Ok(0),
            Ok(0x1f),
            Err((-5, false)),
            Err((-5, true)),
            Err((-110, true)),
        ] {
            let key = setup(engine, 1);
            gpu(0).control_replies = vec![result];
            assert_eq!(
                private_uvm_bind_resources(&key, 205, &[(0, 0x10000)]),
                result
            );
            let mut expected = vec![0; 0x230];
            for (at, v) in [(0, engine), (12, 100), (16, 103), (40, 1)] {
                wr(&mut expected, at, v);
            }
            expected[56..64].copy_from_slice(&0x10000u64.to_le_bytes());
            assert_eq!(gpu(0).control_calls, vec![(200, 205, 0x2080012b, expected)]);
            assert!(gpu(0).held_resources.contains(&(200, 204)));
        }
    }
    // Full620 capacity, reversed IDs, and no truncation to hardware entries.
    let key = setup(1, 14);
    let bindings: Vec<_> = (0..14)
        .rev()
        .map(|i| (i, 0x10000 + u64::from(i) * 4096))
        .collect();
    assert_eq!(private_uvm_bind_resources(&key, 205, &bindings), Ok(0));
    let bytes = &gpu(0).control_calls[0].3;
    for (i, &(id, va)) in bindings.iter().enumerate() {
        assert_eq!(
            u16::from_le_bytes(
                bytes[48 + 32 * i + 28..48 + 32 * i + 30]
                    .try_into()
                    .unwrap()
            ),
            id as u16
        );
        assert_eq!(
            u64::from_le_bytes(bytes[48 + 32 * i + 8..48 + 32 * i + 16].try_into().unwrap()),
            va
        );
    }
    for bad in 0..12 {
        let mut key = setup(1, 2);
        let mut bindings = vec![(0, 0x10000), (1, 0x20000)];
        let mut sub = 205;
        match bad {
            0 => key.epoch += 1,
            1 => key.lease += 1,
            2 => key.space += 1,
            3 => sub = 201,
            4 => gpu(0).retained_live = Some(false),
            5 => bindings[1].0 = 0,
            6 => bindings[1].0 = 65536,
            7 => bindings[0].1 += 1,
            8 => {
                bindings.pop();
            }
            9 => bindings.push((2, 0x30000)),
            10 => gpu(0).retiring = true,
            _ => {
                table()
                    .iter_mut()
                    .find(|m| m.used && m.client == 200 && m.object == 204)
                    .unwrap()
                    .pending = true
            }
        }
        assert_ne!(
            private_uvm_bind_resources(&key, sub, &bindings),
            Ok(0),
            "case {bad}"
        );
        assert!(gpu(0).control_calls.is_empty());
    }
    for engine in [9, 10, 0x34, 0x40] {
        let key = setup(engine, 0);
        assert_eq!(private_uvm_bind_resources(&key, 205, &[]), Ok(0));
        assert!(gpu(0).control_calls.is_empty());
    }
    let key = setup(1, 1);
    gpu(0).params_error = Some(-12);
    assert_eq!(
        private_uvm_bind_resources(&key, 205, &[(0, 0x10000)]),
        Err((-12, false))
    );
    assert!(gpu(0).control_calls.is_empty());
    println!("Actual private bind: canonical c574/source/runtime/lease, exact private subdevice, full14 buffers, engine-specific staged PROMOTE, CE0 and preserved publication errors passed");
}
fn find_mut_for_test(c: u32, h: u32) -> &'static mut Mirror {
    table()
        .iter_mut()
        .find(|m| m.used && m.client == c && m.object == h)
        .unwrap()
}
fn directory_quiescence_cases() {
    let channel = |c, h, identity| {
        let mut ch: Chan = unsafe { std::mem::zeroed() };
        ch.live = h != 0;
        ch.client = c;
        ch.handle = h;
        ch.space_id = identity;
        ch
    };
    for root in [Some(0x80000), None] {
        reset();
        fixture_client(100, 0, 7);
        object(102, 101, 0x90f1);
        object(103, 101, 0x2080);
        gpu(0).objs.chan = vec![
            channel(200, 201, 77),
            channel(300, 301, 88),
            channel(400, 401, 77),
            channel(500, 0, 77),
        ];
        assert_eq!(ga10x_page_directory(0, 100, 102, 77, root, true), Ok(0));
        let calls = &gpu(0).directory_calls;
        assert_eq!(calls.len(), 3);
        for (index, disabled) in [(0, 1), (2, 0)] {
            let (c, h, cmd, p) = &calls[index];
            assert_eq!((*c, *h, *cmd, p.len()), (100, 103, 0x2080110b, 536));
            assert_eq!((p[0], rd(p, 4)), (disabled, 2));
            assert_eq!(
                (rd(p, 24), rd(p, 28), rd(p, 280), rd(p, 284)),
                (200, 400, 201, 401)
            );
            assert!(p[8..24].iter().all(|b| *b == 0));
        }
    }
    for root in [Some(0x80000), None] {
        reset();
        fixture_client(100, 0, 7);
        object(102, 101, 0x90f1);
        object(103, 101, 0x2080);
        gpu(0).params_error = Some(-12);
        assert_eq!(
            ga10x_page_directory(0, 100, 102, 77, root, true),
            Err((-12, false))
        );
        assert!(gpu(0).directory_calls.is_empty());
    }
    // Exactly 64 channels fit; 65 is rejected before any disable/SET RPC.
    for n in [64, 65] {
        reset();
        fixture_client(100, 0, 7);
        object(102, 101, 0x90f1);
        object(103, 101, 0x2080);
        gpu(0).objs.chan = (0..n).map(|i| channel(200, 201 + i, 77)).collect();
        assert_eq!(
            ga10x_page_directory(0, 100, 102, 77, Some(0x80000), true),
            if n == 64 { Ok(0) } else { Err((-28, false)) }
        );
        assert_eq!(gpu(0).directory_calls.len(), if n == 64 { 3 } else { 0 });
    }
    for root in [Some(0x80000), None] {
        for failure in [
            Ok(0x1f),
            Ok(0x65),
            Err((-5, false)),
            Err((-5, true)),
            Err((-110, true)),
        ] {
            for phase in 0..3 {
                reset();
                fixture_client(100, 0, 7);
                object(102, 101, 0x90f1);
                object(103, 101, 0x2080);
                gpu(0).objs.chan = vec![channel(200, 201, 77)];
                gpu(0).directory_script = (0..3)
                    .map(|i| if i == phase { failure } else { Ok(0) })
                    .collect();
                let result = ga10x_page_directory(0, 100, 102, 77, root, true);
                assert_eq!(result, if phase == 2 { Err((-5, true)) } else { failure });
                let calls = &gpu(0).directory_calls;
                assert_eq!(calls.len(), if phase == 0 { 2 } else { 3 });
                assert_eq!(calls.last().unwrap().2, 0x2080110b);
                assert_eq!(calls.last().unwrap().3[0], 0);
            }
        }
    }
}
fn directory_wire_cases() {
    reset();
    fixture_client(100, 0, 7);

    object(102, 101, 0x90f1);
    object(103, 101, 0x2080);
    for v3 in [false, true] {
        gpu(0).mem.v3 = v3;
        for sysmem in [false, true] {
            for result in [
                Ok(0),
                Ok(0x1f),
                Ok(0x65),
                Err((-12, false)),
                Err((-5, true)),
                Err((-110, true)),
            ] {
                gpu(0).directory_result = Some(result);
                assert_eq!(
                    ga10x_page_directory(0, 100, 102, 77, Some(0x12345678000), sysmem),
                    result
                );
                let (c, h, cmd, p) = gpu(0).directory_calls.last().unwrap();
                assert_eq!((*c, *h, *cmd, p.len()), (100, 101, 0x801813, 32));
                assert_eq!(
                    u64::from_le_bytes(p[0..8].try_into().unwrap()),
                    0x12345678000
                );
                assert_eq!(rd(p, 8), if v3 { 2 } else { 4 });
                assert_eq!(rd(p, 12), 8 | u32::from(sysmem));
                assert_eq!(
                    (rd(p, 16), rd(p, 20), rd(p, 24), rd(p, 28)),
                    (102, 0, 1, u32::MAX)
                );
                assert_eq!(ga10x_page_directory(0, 100, 102, 77, None, sysmem), result);
                let (c, h, cmd, p) = gpu(0).directory_calls.last().unwrap();
                assert_eq!((*c, *h, *cmd, p.len()), (100, 101, 0x801814, 8));
                assert_eq!((rd(p, 0), rd(p, 4)), (102, 1));
            }
        }
    }
    gpu(0).directory_result = Some(Ok(0));
    for case in 0..8 {
        reset();
        fixture_client(100, 0, 7);
        object(102, 101, 0x90f1);
        object(103, 101, 0x2080);
        match case {
            0 => {
                gpu(0).available = false;
            }
            1 => {
                gpu(0).retiring = true;
            }
            2 => {
                let i = table()
                    .iter()
                    .position(|m| m.used && m.object == 102)
                    .unwrap();
                table()[i].pending = true;
            }
            3 => {
                let i = table()
                    .iter()
                    .position(|m| m.used && m.object == 101)
                    .unwrap();
                table()[i].pending = true;
            }
            4 => {
                let i = table()
                    .iter()
                    .position(|m| m.used && m.object == 101)
                    .unwrap();
                table()[i].class = 0x2080;
            }
            5 => {
                let i = table()
                    .iter()
                    .position(|m| m.used && m.object == 102)
                    .unwrap();
                table()[i].gpu = 1;
            }
            6 => {
                let i = table()
                    .iter()
                    .position(|m| m.used && m.object == 102)
                    .unwrap();
                table()[i].class = 0x80;
            }
            _ => {
                let i = table()
                    .iter()
                    .position(|m| m.used && m.object == 101)
                    .unwrap();
                table()[i].parent = 999;
            }
        }
        assert_eq!(
            ga10x_page_directory(0, 100, 102, 77, Some(0x80000), true),
            Err((-22, false)),
            "case {case}"
        );
        assert!(gpu(0).directory_calls.is_empty());
        if case == 1 {
            assert_eq!(ga10x_page_directory(0, 100, 102, 77, None, true), Ok(0));
        }
    }
    reset();
    assert_eq!(
        ga10x_page_directory(0, 100, 999, 77, Some(0x80000), true),
        Err((-22, false))
    );
    assert!(gpu(0).directory_calls.is_empty());
    // Pending siblings close new admission, but cannot deadlock UNSET before
    // Session retries an abandoned channel's private leaf retirement.
    reset();
    fixture_client(100, 0, 7);
    object(102, 101, 0x90f1);
    object(103, 101, 0x2080);
    object(104, 101, 0xc574);
    find_mut_for_test(100, 104).pending = true;
    assert_eq!(
        ga10x_page_directory(0, 100, 102, 77, Some(0x80000), true),
        Err((-22, false))
    );
    assert!(gpu(0).directory_calls.is_empty());
    assert_eq!(ga10x_page_directory(0, 100, 102, 77, None, true), Ok(0));
    gpu(0).stopped = true;
    let before = gpu(0).directory_calls.len();
    assert_eq!(
        ga10x_page_directory(0, 100, 102, 77, None, true),
        Err((-22, false))
    );
    assert_eq!(gpu(0).directory_calls.len(), before);
    println!("Directory protocol: exact-VA64/65 channels, v2/v3 wire ABI, disable/SET/UNSET/resume failures, pending-sibling cleanup and runtime retirement passed");
}
fn main() {
    private_channel_bind_cases();
    let _ = node();
    object(103, 101, 0xc56f);
    for class in [0x95a1, 0xcba2] {
        assert_eq!(
            sec2_native_alloc_status(100, 103, class),
            Some(ST_NOT_SUPPORTED)
        );
        assert_eq!(sec2_native_alloc_status(101, 103, class), None);
        assert_eq!(sec2_native_alloc_status(100, 104, class), None);
    }
    for class in [0xc5c0, 0xc5b5, 0xc4b0, 0xc574] {
        assert_eq!(sec2_native_alloc_status(100, 103, class), None);
    }
    assert!(gpu(0).calls.is_empty());
    descriptor_routing_cases();
    resource_free_preflight_cases();
    directory_quiescence_cases();
    directory_wire_cases();
    private_channel_source_cases();
    private_channel_stop_cases();
    group_duplicate_cases();
    private_channel_retainer_cases();
    private_subdevice_cases();
    private_uvm_bridge_cases();
    for failure in [Err(-5), Ok(0x65), Ok(0x40)] {
        let mut nice = reset();
        fixture_client(100, 0, 7);
        fixture_client(100, 1, 7);
        gpu(1).result.0 = Some(failure);
        assert!(close(&mut nice, 7).is_err());
        assert_eq!(roots(), 1);
        assert_eq!(gpu(0).freed_backing, vec![100]);
        assert!(gpu(1).freed_backing.is_empty());
        assert!(nice.clients.is_empty());
        assert_eq!(gpu(1).calls.len(), 1); // Failed attempt returned, not a tight retry loop.
        gpu(1).result.0 = Some(Ok(0));
        assert_eq!(close(&mut nice, 7), Ok(()));
        assert_eq!(roots(), 0);
        assert_eq!(gpu(0).calls.len(), 1);
        assert_eq!(gpu(1).freed_backing, vec![100]);
        assert_eq!(nice.clients, vec![100]);
    }
    let mut nice = reset();
    fixture_client(100, 0, 7);
    gpu(0).available = false;
    assert_eq!(close(&mut nice, 9), Ok(()));
    assert_eq!(roots(), 1); // Other owner untouched.
    assert!(close(&mut nice, 7).is_err());
    assert_eq!(roots(), 1);
    assert!(gpu(0).calls.is_empty() && gpu(0).freed_backing.is_empty());
    gpu(0).available = true;
    assert_eq!(close(&mut nice, 7), Ok(()));
    assert_eq!(roots(), 0);

    let mut nice = reset();
    fixture_client(100, 0, 7);
    fixture_client(200, 0, 8);
    fixture_client(100, 1, 7);
    gpu(0).result.0 = Some(Err(-19));
    assert!(prepare_gpu_close(&mut nice, 0).is_err());
    assert_eq!(roots(), 3);
    gpu(0).result.0 = Some(Ok(0));
    assert_eq!(prepare_gpu_close(&mut nice, 0), Ok(()));
    assert_eq!(roots(), 1);
    assert_eq!(gpu(0).freed_backing, vec![100, 200]);
    assert!(gpu(1).calls.is_empty() && gpu(1).freed_backing.is_empty());
    assert!(nice.clients.is_empty()); // Other-GPU client ownership is retained.
    object_free_cases();
    duplicate_cases();
    device_allocation_cases();
    println!("GSP close production helpers: transport/RM/timeout/unavailable retention, finite attempts, partial multi-GPU retry and last-device isolation passed");
    println!("GSP object-free production preflight: four object classes, error/timeout/absent-runtime retention, retry, owner gate, R620 null parent, descendant/sibling isolation, detached-device retry and dependent-memory partial cleanup passed");
}

fn device_allocation_cases() {
    for outcome in [Ok(0), Ok(0x1f), Err((-5, false)), Err((-5, true)), Ok(0x65)] {
        reset();
        reserve_room(2);
        let mut node = Node::default();
        node.server.clients.push((200, 0));
        node.classes.objects.push((200, 201));
        gpu(0).device_result = Some(outcome);
        let mut params = [0u8; 56];
        wr(&mut params, 0, 7);
        wr(&mut params, 4, 200);
        wr(&mut params, 16, 0x1234);
        wr(&mut params, 48, 9);
        let st = alloc_device_mirror(gpu(0), 200, 200, 201, &params, 0);
        assert_eq!(st, status(outcome.map_err(|(e, _)| e)));
        if st != 0 {
            post_alloc_failed(&mut node, &mut (), 0, 200, 201);
        }
        let retained = outcome == Ok(0) || is_ga10x_ambiguous_staged(outcome);
        assert_eq!(node.classes.find(200, 201).is_some(), retained);
        assert_eq!(find(200, 201).is_some(), retained);
        assert_eq!(client_pending(200), is_ga10x_ambiguous_staged(outcome));
        let mut expected = params;
        wr(&mut expected, 0, 0);
        assert_eq!(gpu(0).device_params, vec![expected.to_vec()]);
        assert_eq!(gpu(0).alloc_calls, 2);
        if retained {
            // Repeating a creation never republishes an uncertain handle.
            assert_eq!(
                alloc_device_mirror(gpu(0), 200, 200, 201, &params, 0),
                ST_INVALID_STATE
            );
            assert_eq!(gpu(0).alloc_calls, 2);
            gpu(0).result.0 = Some(Err(-5));
            assert_ne!(dispatch_client(&mut node, 0, 200, 201), 0);
            assert!(find(200, 201).is_some() && node.classes.find(200, 201).is_some());
            gpu(0).result.0 = Some(Ok(0));
            assert_eq!(dispatch_client(&mut node, 0, 200, 201), 0);
            assert!(find(200, 201).is_none() && node.classes.find(200, 201).is_none());
        }
    }
    // All storage must exist before the corresponding firmware allocation.
    for capacity in [0, 1] {
        reset();
        reserve_room(capacity);
        let mut node = Node::default();
        node.classes.objects.push((200, 201));
        assert_ne!(alloc_device_mirror(gpu(0), 200, 200, 201, &[0; 56], 0), 0);
        post_alloc_failed(&mut node, &mut (), 0, 200, 201);
        assert!(node.classes.objects.is_empty() && gpu(0).device_params.is_empty());
        assert_eq!(gpu(0).alloc_calls, capacity);
        assert_eq!(find_root(0, 200).is_some(), capacity == 1);
    }
    // An uncertain root can remain, but the never-published native device goes.
    reset();
    reserve_room(2);
    let mut node = Node::default();
    node.classes.objects.push((200, 201));
    gpu(0).alloc_result = Some(Err((-5, true)));
    assert_eq!(
        alloc_device_mirror(gpu(0), 200, 200, 201, &[0; 56], 0),
        ST_INVALID_STATE
    );
    post_alloc_failed(&mut node, &mut (), 0, 200, 201);
    assert!(node.classes.objects.is_empty() && gpu(0).device_params.is_empty());
    assert!(find_root(0, 200).unwrap().pending);
    // Validate share roots with find_root; find intentionally excludes roots.
    for target_gpu in [0, 1] {
        for pending in [false, true] {
            reset();
            fixture_client(300, target_gpu, 7);
            reserve_room(2);
            for mirror in table().iter_mut().filter(|m| m.client == 300) {
                mirror.pending = pending;
            }
            let mut params = [0u8; 56];
            wr(&mut params, 4, 300);
            wr(&mut params, 8, 300);
            wr(&mut params, 12, 301);
            assert_eq!(alloc_device_mirror(gpu(0), 200, 200, 201, &params, 0), 0);
            let expected = target_gpu == 0 && !pending;
            let sent = &gpu(0).device_params[0];
            assert_eq!(rd(sent, 4), if expected { 300 } else { 0 });
            assert_eq!(rd(sent, 8), if expected { 300 } else { 0 });
            assert_eq!(rd(sent, 12), if expected { 301 } else { 0 });
        }
    }
    reset();
    reserve_room(2);
    assert_eq!(
        alloc_device_mirror(gpu(0), 200, 199, 201, &[0; 56], 0),
        ST_INVALID_ARGUMENT
    );
    assert_eq!(
        alloc_device_mirror(gpu(0), 200, 200, 201, &[0; 55], 0),
        ST_INVALID_ARGUMENT
    );
    assert_eq!(gpu(0).alloc_calls, 0);
    println!("Device allocation production transaction: prepublication capacity, ready/uncertain/rejected ownership, native retention, checked free retry, share-root/device translation and no repeated publication passed");
}

fn reserve_room(n: usize) {
    unsafe {
        (*MIRRORS.0.get()).extend(std::iter::repeat_n(EMPTY, n));
    }
}
fn duplicate_node() -> Node {
    let mut n = node();
    object(102, 101, 0x90f1);
    n.classes.objects.push((100, 102));
    reserve_room(4);
    gpu(0).objs.vas = vec![
        Vas {
            client: 100,
            handle: 102,
            gsp_handle: 102,
            root: 0x10000,
        },
        Vas {
            client: 0,
            handle: 0,
            gsp_handle: 0,
            root: 0,
        },
    ];
    n
}
fn duplicate(n: &mut Node, dst: u32) -> u32 {
    duplicate_to(n, 100, 101, dst)
}
fn duplicate_to(n: &mut Node, client: u32, parent: u32, dst: u32) -> u32 {
    let mut top = [0u8; 28];
    for (i, v) in [client, parent, dst, 100, 102, 1, 0].iter().enumerate() {
        wr(&mut top, i * 4, *v);
    }
    if pending_pre(n, 7, 0x34, &mut top).is_some() {
        return rd(&top, 24);
    }
    assert!(!n.classes.objects.contains(&(client, dst))); // native handle reservation boundary
    n.classes.objects.push((client, dst));
    post_dup_object(n, &mut (), &top, 7).unwrap_or(0)
}
fn duplicate_cases() {
    for result in [
        Ok(0),
        Err((-5, false)),
        Ok(0x1f),
        Ok(0x40),
        Err((-5, true)),
        Err((-19, true)),
        Ok(0x65),
    ] {
        let mut n = duplicate_node();
        gpu(0).dup_result = Some(result);
        assert_eq!(duplicate(&mut n, 103), status(result.map_err(|(e, _)| e)));
        assert_eq!(gpu(0).dup_calls, 1);
        let held = result == Ok(0) || is_ga10x_ambiguous_staged(result);
        assert_eq!(find(100, 103).is_some(), held);
        assert_eq!(n.classes.objects.contains(&(100, 103)), held);
        assert_eq!(gpu(0).objs.vas.iter().any(|v| v.handle == 103), held);
        assert_eq!(client_pending(100), is_ga10x_ambiguous_staged(result));
        assert!(gpu(0).freed_roots.is_empty() && gpu(0).calls.is_empty());
        if !held {
            continue;
        }
        if client_pending(100) {
            assert_eq!(duplicate(&mut n, 103), ST_INVALID_STATE);
            assert_eq!(duplicate(&mut n, 104), ST_INVALID_STATE);
            assert_eq!(gpu(0).dup_calls, 1);
            let mut top = [0; 32];
            wr(&mut top, 0, 100);
            assert_eq!(pending_pre(&n, 7, 0x2a, &mut top), Some(0));
            assert_eq!(rd(&top, 28), ST_INVALID_STATE);
            assert_eq!(pending_pre(&n, 9, 0x2a, &mut top), None);
            assert_eq!(pending_pre(&n, 7, 0xd1, &mut top), None);
            assert_eq!(pending_pre(&n, 7, 0x2a, &mut top[..12]), None);
            n.server.clients.push((200, 7));
            wr(&mut top, 0, 200);
            assert_eq!(pending_pre(&n, 7, 0x2a, &mut top), None);
            wr(&mut top, 12, 100);
            assert_eq!(pending_pre(&n, 7, 0x34, &mut top[..28]), Some(0));
            gpu(0).available = false;
            gpu(1).available = false;
            assert!(needs_preflight(0x2a));
            assert_eq!(dispatch(&mut n, 7, 103), ST_INVALID_STATE);
            gpu(0).available = true;
        }
        // The source may close while the duplicate still owns its private root.
        assert_eq!(dispatch(&mut n, 7, 102), 0);
        assert!(gpu(0).freed_roots.is_empty());
        gpu(0).result.0 = Some(Err(-5));
        assert_eq!(dispatch(&mut n, 7, 103), ST_INVALID_STATE);
        assert!(find(100, 103).is_some() && gpu(0).freed_roots.is_empty());
        gpu(0).result.0 = Some(Ok(0));
        assert_eq!(dispatch(&mut n, 7, 103), 0);
        assert!(!client_pending(100));
        assert_eq!(gpu(0).freed_roots, vec![0x10000]);
    }
    // An alias under another client must retain its shared root after the
    // original client's confirmed firmware close, including uncertain DUP.
    for result in [Ok(0), Err((-5, true)), Ok(0x65)] {
        let mut n = duplicate_node();
        fixture_client(200, 0, 7);
        n.server.clients.push((200, 7));
        n.classes.objects.push((200, 201));
        gpu(0).dup_result = Some(result);
        assert_eq!(
            duplicate_to(&mut n, 200, 201, 202),
            status(result.map_err(|(e, _)| e))
        );
        assert_eq!(free_client(&mut n.gpu_nice, 100), Ok(()));
        assert!(find(100, 102).is_none() && find(200, 202).is_some());
        assert!(gpu(0).freed_roots.is_empty());
        assert!(gpu(0)
            .objs
            .vas
            .iter()
            .any(|v| (v.client, v.handle, v.root) == (200, 202, 0x10000)));
        gpu(0).result.0 = Some(Err(-5));
        assert_eq!(dispatch_client(&mut n, 7, 200, 202), ST_INVALID_STATE);
        assert!(find(200, 202).is_some() && gpu(0).freed_roots.is_empty());
        gpu(0).result.0 = Some(Ok(0));
        assert_eq!(dispatch_client(&mut n, 7, 200, 202), 0);
        assert!(!client_pending(200));
        assert_eq!(gpu(0).freed_roots, vec![0x10000]);
        assert_eq!(free_client(&mut n.gpu_nice, 200), Ok(()));
        assert_eq!(gpu(0).freed_roots, vec![0x10000]);
    }
    // External page tables have no driver-private root to alias. Publication
    // ownership still needs a pending mirror; external UVM retention is separate.
    let mut n = duplicate_node();
    gpu(0).objs.vas.clear();
    gpu(0).dup_result = Some(Err((-5, true)));
    assert_eq!(duplicate(&mut n, 103), ST_INVALID_STATE);
    assert!(client_pending(100) && find(100, 103).is_some());
    assert_eq!(dispatch(&mut n, 7, 103), 0);
    assert!(gpu(0).freed_roots.is_empty());
    // A destination parent on a different GPU is rejected before either RPC.
    let mut n = duplicate_node();
    fixture_client(200, 1, 7);
    n.server.clients.push((200, 7));
    n.classes.objects.push((200, 201));
    assert_eq!(duplicate_to(&mut n, 200, 201, 202), ST_INVALID_ARGUMENT);
    assert!(find(200, 202).is_none() && !n.classes.objects.contains(&(200, 202)));
    assert_eq!(
        (gpu(0).dup_calls, gpu(0).alloc_calls, gpu(1).dup_calls),
        (0, 0, 0)
    );
    for fail_mirror in [true, false] {
        let mut n = duplicate_node();
        if fail_mirror {
            unsafe {
                (*MIRRORS.0.get()).retain(|m| m.used);
            }
        } else {
            gpu(0).objs.vas.truncate(1);
        }
        assert_eq!(duplicate(&mut n, 103), ST_NO_MEMORY);
        assert_eq!(gpu(0).dup_calls, 0);
        assert!(find(100, 103).is_none() && !n.classes.objects.contains(&(100, 103)));
        assert!(!client_pending(100) && gpu(0).freed_roots.is_empty());
    }
    for result in [Ok(0), Err((-5, false)), Ok(0x1f), Err((-5, true)), Ok(0x65)] {
        let mut nice = reset();
        reserve_room(1);
        gpu(0).alloc_result = Some(result);
        assert_eq!(ensure_client(gpu(0), 200, 7), result == Ok(0));
        assert_eq!(gpu(0).alloc_calls, 1);
        let held = result == Ok(0) || is_ga10x_ambiguous_staged(result);
        assert_eq!(find_root(0, 200).is_some(), held);
        if !held {
            continue;
        }
        assert!(!ensure_client(gpu(0), 200, 8));
        assert_eq!(ensure_client(gpu(0), 200, 7), result == Ok(0));
        assert_eq!(gpu(0).alloc_calls, 1);
        gpu(0).result.0 = Some(Err(-5));
        assert!(free_client(&mut nice, 200).is_err());
        assert!(find_root(0, 200).is_some());
        gpu(0).result.0 = Some(Ok(0));
        assert_eq!(free_client(&mut nice, 200), Ok(()));
        assert!(find_root(0, 200).is_none());
    }
    reset();
    assert!(!ensure_client(gpu(0), 200, 7));
    assert_eq!(gpu(0).alloc_calls, 0);
    println!("Duplicate/client production ownership: reservation before publication, exact success/rejection/uncertainty, mirror/private capacity, cross-client source-close VA retention, external-VA boundary, GPU parent isolation, pending admission, absent runtime and failed-free retry passed");
}

fn private_uvm_bridge_cases() {
    fn prepare() -> Node {
        let n = duplicate_node();
        gpu(0).epoch = 10;
        gpu(1).epoch = 11;
        reserve_room(5);
        assert_eq!(private_uvm_alloc_device(0, 10, 200, 201), 0);
        assert_eq!(
            private_uvm_object_pending(0, 200, 200, 201, 0x80),
            Some(false)
        );
        assert_eq!(gpu(0).device_params.last().map(|p| rd(p, 4)), Some(200));
        n
    }
    // Every publication outcome shares the exact public duplicate transaction.
    for outcome in [Ok(0), Ok(0x1f), Err((-5, false)), Err((-5, true)), Ok(0x65)] {
        let mut n = prepare();
        gpu(0).dup_result = Some(outcome);
        assert_eq!(
            private_uvm_duplicate(0, 10, 200, 201, 202, 100, 102),
            status(outcome.map_err(|(e, _)| e))
        );
        assert_eq!(gpu(0).dup_flags, vec![1]);
        let held = outcome == Ok(0) || is_ga10x_ambiguous_staged(outcome);
        assert_eq!(
            private_uvm_object_pending(0, 200, 201, 202, 0x90f1),
            held.then_some(outcome != Ok(0))
        );
        if !held {
            continue;
        }
        // Source close must leave the private firmware alias and shared root.
        assert_eq!(free_client(&mut n.gpu_nice, 100), Ok(()));
        assert!(find(200, 202).is_some() && gpu(0).freed_roots.is_empty());
        // Children, including pending duplicates, block device/session release.
        let before = gpu(0).object_calls.len();
        assert_eq!(
            private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 200, 201, 0x80, false),
            ST_INVALID_STATE
        );
        assert_eq!(
            private_uvm_free_root(&mut n.gpu_nice, 0, 10, 200, false),
            ST_INVALID_STATE
        );
        assert_eq!(gpu(0).object_calls.len(), before);
        for (id, epoch, parent, class, stopped) in [
            (1, 11, 201, 0x90f1, false),
            (0, 11, 201, 0x90f1, false),
            (0, 10, 299, 0x90f1, false),
            (0, 10, 201, 0x80, false),
            (0, 10, 201, 0x90f1, true),
        ] {
            assert_eq!(
                private_uvm_free_leaf(&mut n.gpu_nice, id, epoch, 200, parent, 202, class, stopped),
                ST_INVALID_STATE
            );
        }
        assert_eq!(gpu(0).object_calls.len(), before);
        gpu(0).retiring = true; // New imports refused; cleanup remains legal.
        assert!(!private_uvm_source_ready(0, 10, 200, 202));
        gpu(0).result.0 = Some(Err(-5));
        assert_eq!(
            private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 201, 202, 0x90f1, false),
            ST_INVALID_STATE
        );
        assert!(find(200, 202).is_some() && gpu(0).freed_roots.is_empty());
        gpu(0).result.0 = Some(Ok(0));
        assert_eq!(
            private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 201, 202, 0x90f1, false),
            0
        );
        assert_eq!(gpu(0).freed_roots, vec![0x10000]);
        // An absent mirror cannot certify a second native retirement.
        assert_eq!(
            private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 201, 202, 0x90f1, false),
            ST_INVALID_STATE
        );
        assert_eq!(
            private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 200, 201, 0x80, false),
            0
        );
        gpu(0).result.0 = Some(Err(-5));
        assert_eq!(
            private_uvm_free_root(&mut n.gpu_nice, 0, 10, 200, false),
            ST_INVALID_STATE
        );
        assert!(find_root(0, 200).is_some());
        gpu(0).result.0 = Some(Ok(0));
        assert_eq!(private_uvm_free_root(&mut n.gpu_nice, 0, 10, 200, false), 0);
        assert_eq!(
            private_uvm_free_root(&mut n.gpu_nice, 0, 10, 200, false),
            ST_INVALID_STATE
        );
    }
    // Missing source mirror, device/root mismatch and stale epochs cannot be
    // interpreted as the public native-only duplicate path's success.
    for scenario in 0..13 {
        let _n = prepare();
        match scenario {
            0 => {
                gpu(0).epoch = 12;
            }
            1 => {
                gpu(0).available = false;
            }
            2 => {
                gpu(0).retiring = true;
            }
            3 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 102)
                    .unwrap()
                    .used = false;
            }
            4 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 102)
                    .unwrap()
                    .class = 0x40;
            }
            5 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 101)
                    .unwrap()
                    .gpu = 1;
            }
            6 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 100)
                    .unwrap()
                    .pending = true;
            }
            7 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 201)
                    .unwrap()
                    .owner = 7;
            }
            8 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 200)
                    .unwrap()
                    .owner = 7;
            }
            9 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 201)
                    .unwrap()
                    .pending = true;
            }
            10 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 201)
                    .unwrap()
                    .gpu = 1;
            }
            11 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 101)
                    .unwrap()
                    .class = 0x2080;
            }
            12 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 100)
                    .unwrap()
                    .used = false;
            }
            _ => unreachable!(),
        }
        assert_eq!(
            private_uvm_duplicate(0, 10, 200, 201, 202, 100, 102),
            ST_INVALID_STATE,
            "scenario {scenario}"
        );
        assert_eq!(gpu(0).dup_calls, 0);
    }
    let mut n = prepare();
    for handle in [0, 200, 201] {
        assert_eq!(
            private_uvm_duplicate(0, 10, 200, 201, handle, 100, 102),
            ST_INVALID_STATE
        );
        assert_eq!(
            private_uvm_alloc_device(0, 10, 200, if handle == 201 { 200 } else { handle }),
            ST_INVALID_STATE
        );
    }
    assert_eq!(private_uvm_alloc_device(0, 0, 300, 301), ST_INVALID_STATE);
    assert_eq!(private_uvm_duplicate(0, 10, 200, 201, 202, 100, 102), 0);
    // Post-stop cleanup issues no RPC and never reuses pre-stop private roots.
    let before = gpu(0).object_calls.len();
    gpu(0).stopped = true;
    gpu(0).available = false;
    gpu(0).objs.vas.clear(); // Runtime stop owns private-root teardown.
    assert_eq!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 11, 200, 201, 202, 0x90f1, true),
        ST_INVALID_STATE
    );
    assert_eq!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 201, 202, 0x90f1, true),
        0
    );
    assert_eq!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 200, 201, 0x80, true),
        0
    );
    fixture_client(200, 1, 0); // Same session's other GPU remains untouched.
    assert_eq!(private_uvm_free_root(&mut n.gpu_nice, 0, 10, 200, true), 0);
    assert!(find_root(1, 200).is_some() && find(200, 201).is_some());
    assert_eq!(gpu(0).object_calls.len(), before);
    // An absent mirror after verified stop is safe, but a foreign same-number
    // handle on another GPU must still be rejected instead of dropping it.
    assert_eq!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 200, 201, 0x80, true),
        ST_INVALID_STATE
    );
    assert_eq!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 201, 202, 0x90f1, true),
        0
    );
    assert_eq!(
        private_uvm_free_root(&mut n.gpu_nice, 0, 11, 200, true),
        ST_INVALID_STATE
    );
    println!("Private UVM firmware bridge: exact runtime/source/device/root, flag1, staged outcomes, original-client close, retained failed free, child guards, absent-mirror refusal, verified-stop cleanup and multi-GPU root isolation passed");
}

fn private_subdevice_cases() {
    // No mirror capacity means no firmware publication, even with valid parents.
    let _n = node();
    fixture_client(200, 0, 0);
    gpu(0).epoch = 10;
    assert_eq!(
        private_uvm_alloc_subdevice(0, 10, 200, 201, 202),
        ST_NO_MEMORY
    );
    assert_eq!(gpu(0).alloc_calls, 0);
    // Native sharing policy may authorize a different invoking file owner for
    // public allocation. Only the private entry point requires private parents.
    let mut n = node();
    reserve_room(1);
    assert_eq!(alloc_subdevice_mirror(gpu(0), 100, 101, 102, 9), 0);
    assert_eq!(find(100, 102).unwrap().owner, 9);
    assert_eq!(
        free_mirrored_object(&mut n.gpu_nice, find(100, 102).unwrap()),
        Ok(())
    );
    for outcome in [
        Ok(0),
        Ok(0x56),
        Err((-5, false)),
        Err((-5, true)),
        Err((-110, true)),
        Err((-71, true)),
    ] {
        let mut n = node();
        fixture_client(200, 0, 0);
        gpu(0).epoch = 10;
        reserve_room(1);
        gpu(0).subdevice_result = Some(outcome);
        let st = private_uvm_alloc_subdevice(0, 10, 200, 201, 202);
        assert_eq!(st, status(outcome.map_err(|(e, _)| e)));
        let kept = outcome == Ok(0) || is_ga10x_ambiguous_staged(outcome);
        assert_eq!(
            private_uvm_object_pending(0, 200, 201, 202, 0x2080),
            kept.then_some(outcome != Ok(0))
        );
        if kept {
            assert_eq!(
                private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 200, 201, 0x80, false),
                ST_INVALID_STATE
            );
            gpu(0).result.0 = Some(Err(-5));
            assert_ne!(
                private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 201, 202, 0x2080, false),
                0
            );
            assert!(find(200, 202).is_some());
            gpu(0).result.0 = Some(Ok(0));
            assert_eq!(
                private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 201, 202, 0x2080, false),
                0
            );
        }
        assert_eq!(
            private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 200, 201, 0x80, false),
            0
        );
        assert_eq!(private_uvm_free_root(&mut n.gpu_nice, 0, 10, 200, false), 0);
    }
    for scenario in 0..10 {
        let _n = node();
        fixture_client(200, 0, 0);
        gpu(0).epoch = 10;
        reserve_room(1);
        match scenario {
            0 => gpu(0).epoch += 1,
            1 => gpu(0).retiring = true,
            2 => gpu(0).available = false,
            3 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.class == CLASS_ROOT)
                    .unwrap()
                    .owner = 7
            }
            4 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 201)
                    .unwrap()
                    .pending = true
            }
            5 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 201)
                    .unwrap()
                    .class = 0x2080
            }
            6 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 201)
                    .unwrap()
                    .gpu = 1
            }
            7..=9 => (),
            _ => unreachable!(),
        }
        let object = match scenario {
            7 => 0,
            8 => 200,
            9 => 201,
            _ => 202,
        };
        assert_eq!(
            private_uvm_alloc_subdevice(0, 10, 200, 201, object),
            ST_INVALID_STATE
        );
        assert_eq!(gpu(0).alloc_calls, 0);
    }
    let mut n = node();
    fixture_client(200, 0, 0);
    gpu(0).epoch = 10;
    reserve_room(1);
    assert_eq!(private_uvm_alloc_subdevice(0, 10, 200, 201, 202), 0);
    let before = gpu(0).alloc_calls;
    assert_eq!(
        private_uvm_alloc_subdevice(0, 10, 200, 201, 202),
        ST_INVALID_STATE
    );
    assert_eq!(gpu(0).alloc_calls, before);
    gpu(0).stopped = true;
    let before = gpu(0).object_calls.len();
    assert_ne!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 11, 200, 201, 202, 0x2080, true),
        0
    );
    assert_eq!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 201, 202, 0x2080, true),
        0
    );
    assert_eq!(gpu(0).object_calls.len(), before);
    println!("Private subdevice bridge: staged allocation/free, parent/epoch/owner guards and exact-stop cleanup pass");
}

fn group_duplicate_cases() {
    for class in [0xa06c, 0x9067] {
        for outcome in [
            Ok(0),
            Ok(0x1f),
            Err((-5, false)),
            Err((-5, true)),
            Err((-110, true)),
            Ok(0x65),
        ] {
            let mut n = node();
            object(102, 101, class);
            reserve_room(1);
            gpu(0).dup_result = Some(outcome);
            assert_eq!(
                duplicate_mirror(find(100, 102).unwrap(), 100, 101, 103, 1, 7),
                status(outcome.map_err(|(e, _)| e))
            );
            assert_eq!(gpu(0).dup_calls, 1);
            let held = outcome == Ok(0) || is_ga10x_ambiguous_staged(outcome);
            assert_eq!(gpu(0).object_aliases.contains(&(100, 103, class)), held);
            assert_eq!(find(100, 103).is_some(), held);
            if held {
                gpu(0).result.0 = Some(Err(-5));
                assert!(free_mirrored_object(&mut n.gpu_nice, find(100, 103).unwrap()).is_err());
                assert!(gpu(0).object_aliases.contains(&(100, 103, class)));
                gpu(0).result.0 = Some(Ok(0));
                assert_eq!(
                    free_mirrored_object(&mut n.gpu_nice, find(100, 103).unwrap()),
                    Ok(())
                );
                assert!(gpu(0).object_aliases.is_empty());
            }
        }
        for error in [-22, -28] {
            let _n = node();
            object(102, 101, class);
            reserve_room(1);
            gpu(0).alias_result = Some(Err(error));
            assert_eq!(
                duplicate_mirror(find(100, 102).unwrap(), 100, 101, 103, 1, 7),
                if error == -22 {
                    ST_INVALID_ARGUMENT
                } else {
                    ST_NO_MEMORY
                }
            );
            assert_eq!(gpu(0).dup_calls, 0);
            assert!(find(100, 103).is_none());
            assert!(gpu(0).object_aliases.is_empty());
        }
    }
    println!("Group/share duplicate bridge: host reservation before RPC, six staged outcomes, checked-free retention and prepublication capacity/identity errors passed");
}

fn private_channel_retainer_cases() {
    fn setup(group: bool) -> Node {
        let n = node();
        fixture_client(200, 0, 0);
        gpu(0).epoch = 10;
        object(102, 101, 0xa06c);
        object(103, 102, 0xc46f);
        if group {
            unsafe {
                (*MIRRORS.0.get()).push(Mirror {
                    used: true,
                    pending: false,
                    gpu: 0,
                    owner: 0,
                    client: 200,
                    parent: 201,
                    object: 202,
                    class: 0xa06c,
                });
            }
        }
        reserve_room(2);
        n
    }
    for group in [false, true] {
        for outcome in [
            Ok(0),
            Ok(0x1f),
            Err((-5, false)),
            Err((-5, true)),
            Err((-110, true)),
            Ok(0x65),
        ] {
            let mut n = setup(group);
            let parent = if group { 202 } else { 201 };
            gpu(0).retainer_result = Some(outcome);
            let st = private_uvm_alloc_channel_retainer(0, 10, 200, parent, 204, 100, 103);
            assert_eq!(st, status(outcome.map_err(|(e, _)| e)));
            assert_eq!(gpu(0).alloc_calls, 1);
            let held = outcome == Ok(0) || is_ga10x_ambiguous_staged(outcome);
            assert_eq!(find(200, 204).is_some(), held);
            assert_eq!(gpu(0).object_aliases.contains(&(200, 204, 0xc574)), held);
            assert_eq!(
                private_uvm_retained_channel(0, 10, 200, 204).is_some(),
                outcome == Ok(0)
            );
            if held {
                gpu(0).result.0 = Some(Err(-5));
                assert_ne!(
                    private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, parent, 204, 0xc574, false),
                    0
                );
                assert!(gpu(0).object_aliases.contains(&(200, 204, 0xc574)));
                gpu(0).result.0 = Some(Ok(0));
                assert_eq!(
                    private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, parent, 204, 0xc574, false),
                    0
                );
                assert!(gpu(0).object_aliases.is_empty());
            }
        }
    }
    for scenario in 0..11 {
        let _n = setup(true);
        let mut epoch = 10;
        match scenario {
            0 => epoch = 0,
            1 => epoch = 11,
            2 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 200)
                    .unwrap()
                    .owner = 7
            }
            3 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 200 && m.object == 202)
                    .unwrap()
                    .pending = true
            }
            4 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 103)
                    .unwrap()
                    .pending = true
            }
            5 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 103)
                    .unwrap()
                    .class = 0x9067
            }
            6 => {
                table()
                    .iter_mut()
                    .find(|m| m.client == 100 && m.object == 103)
                    .unwrap()
                    .gpu = 1
            }
            7 => gpu(0).available = false,
            8 => gpu(0).alias_result = Some(Err(-22)),
            9 => gpu(0).alias_result = Some(Err(-28)),
            10 => unsafe { (*MIRRORS.0.get()).retain(|m| m.used) },
            _ => unreachable!(),
        }
        assert_ne!(
            private_uvm_alloc_channel_retainer(0, epoch, 200, 202, 204, 100, 103),
            0
        );
        assert_eq!(gpu(0).alloc_calls, 0);
        assert!(gpu(0).object_aliases.is_empty());
    }
    let mut n = setup(true);
    assert_eq!(
        private_uvm_alloc_channel_retainer(0, 10, 200, 202, 204, 100, 103),
        0
    );
    let r = private_uvm_retained_channel(0, 10, 200, 204).unwrap();
    assert!(r.live);
    assert_eq!(r.instance, 0x30000);
    assert!(private_uvm_retained_channel(0, 11, 200, 204).is_none());
    let before = gpu(0).object_calls.len();
    gpu(0).stopped = true;
    gpu(0).available = false;
    assert_eq!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 11, 200, 202, 204, 0xc574, true),
        ST_INVALID_STATE
    );
    assert_eq!(
        private_uvm_free_leaf(&mut n.gpu_nice, 0, 10, 200, 202, 204, 0xc574, true),
        0
    );
    assert_eq!(gpu(0).object_calls.len(), before);
    let _n = setup(false);
    assert_eq!(
        private_uvm_duplicate_channel_object(0, 10, 200, 201, 202, 100, 102, 0xa06c),
        0
    );
    assert_eq!(gpu(0).dup_flags, [1]);
    println!("Private channel-retainer bridge: Device/TSG parents, six staged outcomes, host-before-firmware ownership, failed free, exact stop, stale runtime and eleven bad-admission/capacity cases passed");
}

fn resource_free_preflight_cases() {
    for ancestor in [100, 101, 102, 103] {
        let mut n = node();
        object(101, 100, 0x80);
        object(102, 101, 0xa06c);
        object(103, 102, 0xc574);
        gpu(0).held_resources.push((100, 103));
        assert_eq!(
            prepare_object_free(&mut n, 7, 100, ancestor),
            Some(ST_INVALID_STATE)
        );
        assert!(
            gpu(0).calls.is_empty()
                && gpu(0).object_calls.is_empty()
                && gpu(0).freed_backing.is_empty()
        );
        assert!(find(100, 103).is_some());
        gpu(0).held_resources.clear();
        gpu(0).fail_object = Some(ancestor);
        gpu(0).result.0 = Some(Err(-5));
        assert!(prepare_object_free(&mut n, 7, 100, ancestor).is_some());
        assert!(find(100, 103).is_some());
        gpu(0).fail_object = None;
        gpu(0).result.0 = Some(Ok(0));
        assert_eq!(prepare_object_free(&mut n, 7, 100, ancestor), None);
        assert!(find(100, 103).is_none());
    }
    let mut n = node();
    object(101, 100, 0x80);
    object(102, 101, 0xa06c);
    object(103, 102, 0xc574);
    object(104, 101, 0x2080);
    gpu(0).held_resources.push((100, 103));
    assert_eq!(prepare_object_free(&mut n, 7, 100, 104), None);
    assert!(find(100, 103).is_some());
    // Corrupt/missing/cyclic ancestry cannot bypass firmware lifetime protection.
    let index = table()
        .iter()
        .position(|m| m.used && m.object == 102)
        .unwrap();
    table()[index] = EMPTY;
    assert!(resource_subtree_held(gpu(0), 0, 100, 101));
    object(102, 103, 0xa06c);
    assert!(resource_subtree_held(gpu(0), 0, 100, 101));
    println!("actual resource preflight: c574/group/device/root blocked before firmware; unrelated close allowed; unknown ancestry held; failed/free retry preserves ownership");
}

fn descriptor_routing_cases() {
    let _ = node();
    fixture_client(200, 0, 0);
    gpu(0).epoch = 10;
    reserve_room(1);
    assert!(add(Mirror {
        used: true,
        pending: false,
        gpu: 0,
        owner: 0,
        client: 200,
        parent: 201,
        object: 204,
        class: 0xc574,
    }));
    for (epoch, client, handle, space) in [
        (0, 200, 204, 9),
        (9, 200, 204, 9),
        (10, 100, 204, 9),
        (10, 200, 205, 9),
        (10, 200, 204, 10),
    ] {
        assert!(private_uvm_acquire_resources(0, epoch, client, handle, space).is_err());
        assert!(gpu(0).held_resources.is_empty());
    }
    let index = table()
        .iter()
        .position(|m| m.used && m.client == 200 && m.object == 204)
        .unwrap();
    table()[index].pending = true;
    assert!(private_uvm_acquire_resources(0, 10, 200, 204, 9).is_err());
    table()[index].pending = false;
    table()[index].owner = 7;
    assert!(private_uvm_acquire_resources(0, 10, 200, 204, 9).is_err());
    table()[index].owner = 0;
    let (key, set) = private_uvm_acquire_resources(0, 10, 200, 204, 9).unwrap();
    assert_eq!(set.lease, key.lease);
    assert_eq!(
        private_uvm_resource_info(&key, 0).unwrap().buffer_handle,
        83
    );
    assert_eq!(
        private_uvm_resource_span(&key, 83, 0, 4096),
        Ok((0x10000, false))
    );
    assert_eq!(private_uvm_resources_publishing(&key), Ok(()));
    for field in 0..6 {
        let mut bad = key;
        match field {
            0 => bad.gpu = 1,
            1 => bad.epoch = 9,
            2 => bad.client = 100,
            3 => bad.retainer = 205,
            4 => bad.space = 10,
            _ => bad.lease = 72,
        }
        assert!(private_uvm_resource_info(&bad, 0).is_err());
        assert!(private_uvm_resources_publishing(&bad).is_err());
        assert!(private_uvm_release_resources(&bad, objs::resources::Retirement::Retired).is_err());
        assert!(objs::resources::held(gpu(0), 200, 204));
    }
    assert!(private_uvm_release_resources(&key, objs::resources::Retirement::Uncertain).is_err());
    gpu(0).retiring = true;
    assert!(private_uvm_resources_publishing(&key).is_err());
    assert!(private_uvm_resource_info(&key, 0).is_ok());
    assert_eq!(
        private_uvm_release_resources(&key, objs::resources::Retirement::Retired),
        Ok(())
    );
    assert!(!objs::resources::held(gpu(0), 200, 204));
    // Complete runtime stop is handled by Session retirement, never by reading
    // descriptors from an unavailable or replacement GPU object.
    gpu(0).stopped = true;
    assert!(private_uvm_resource_info(&key, 0).is_err());
    println!("actual descriptor routing: epoch/ready mirror/kernel owner/VA/lease checks, pending publication and retiring-runtime cleanup pass");
}
