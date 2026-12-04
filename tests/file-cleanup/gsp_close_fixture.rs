//! Actual Rust close/free helpers with a scripted firmware boundary. Single
//! thread only; mirrors/backing are observed separately after every failure.
#![allow(dead_code)]
use std::cell::UnsafeCell;
const CLASS_ROOT: u32 = 0;
const ST_INVALID_STATE: u32 = 0x40;
struct Local<T>(UnsafeCell<T>);
unsafe impl<T> Sync for Local<T> {}
mod nv_rs_core {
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
    available: bool,
    result: ResultStatus,
    calls: Vec<u32>,
    freed_backing: Vec<u32>,
    object_calls: Vec<(u32, u32, u32)>,
    users: Vec<(u32, u32, u32)>, // channel, group, memory (client 100)
    fail_object: Option<u32>,
}
#[derive(Default)]
struct ResultStatus(Option<Result<u32, i32>>);
impl Ga10xGpu {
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
    pub(super) fn any_active() -> bool {
        (0..2).any(|i| super::gpu(i).available)
    }
    pub(super) fn get(id: u32) -> Option<&'static mut super::Ga10xGpu> {
        let g = super::gpu(id as usize);
        g.available.then_some(g)
    }
}
mod objs {
    pub(super) fn client_free(g: &mut super::Ga10xGpu, c: u32) {
        g.freed_backing.push(c);
    }
    pub(super) fn obj_free(g: &mut super::Ga10xGpu, _: u32, h: u32) {
        if !g.freed_backing.contains(&h) {
            g.freed_backing.push(h);
        }
        g.users.retain(|(ch, _, _)| *ch != h);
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
fn add(client: u32, gpu: u32, owner: u64) {
    for (object, class, parent) in [(client, CLASS_ROOT, 0), (client + 1, 0x80, client)] {
        unsafe {
            (*MIRRORS.0.get()).push(Mirror {
                used: true,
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
        *GPUS.0.get() = Some(std::array::from_fn(|_| Ga10xGpu {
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
    add(100, 0, 7);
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
    let mut top = [0; 16];
    wr(&mut top, 0, 100);
    wr(&mut top, 4, 0xdeadbeef);
    wr(&mut top, 8, object);
    assert!(needs_preflight(0x29));
    if free_pre(n, owner, 0x29, &mut top).is_none() && n.server.client_owner(100) == Some(owner) {
        n.classes.objects.retain(|&(c, h)| (c, h) != (100, object));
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
fn main() {
    for failure in [Err(-5), Ok(0x65), Ok(0x40)] {
        let mut nice = reset();
        add(100, 0, 7);
        add(100, 1, 7);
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
    add(100, 0, 7);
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
    add(100, 0, 7);
    add(200, 0, 8);
    add(100, 1, 7);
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
    println!("GSP close production helpers: transport/RM/timeout/unavailable retention, finite attempts, partial multi-GPU retry and last-device isolation passed");
    println!("GSP object-free production preflight: four object classes, error/timeout/absent-runtime retention, retry, owner gate, R620 null parent, descendant/sibling isolation, detached-device retry and dependent-memory partial cleanup passed");
}
