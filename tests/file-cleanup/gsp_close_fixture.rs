//! Actual Rust root-close helpers with a scripted firmware boundary. Single
//! thread only; mirrors/backing are observed separately after every failure.
#![allow(dead_code)]
use std::cell::UnsafeCell;
const CLASS_ROOT: u32 = 0x41;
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
            pub fn remove_client(&mut self, c: u32) { self.clients.push(c); }
            pub fn remove_object(&mut self, c: u32, o: u32) { self.objects.push((c,o)); }
        }
    }
}
#[derive(Default)]
struct Ga10xGpu {
    available: bool,
    result: ResultStatus,
    calls: Vec<u32>,
    freed_backing: Vec<u32>,
}
#[derive(Default)]
struct ResultStatus(Option<Result<u32, i32>>);
impl Ga10xGpu {
    fn rm_free(&mut self, client: u32, parent: u32, object: u32) -> Result<u32,i32> {
        assert_eq!(parent,0); assert_eq!(object,client);
        self.calls.push(client); self.result.0.unwrap_or(Ok(0))
    }
}
static GPUS: Local<Option<[Ga10xGpu;2]>> = Local(UnsafeCell::new(None));
fn gpu(index:usize) -> &'static mut Ga10xGpu {
    unsafe { &mut (*GPUS.0.get()).as_mut().unwrap()[index] }
}
mod ga10x {
    pub(super) fn get(id:u32) -> Option<&'static mut super::Ga10xGpu> {
        let g=super::gpu(id as usize); g.available.then_some(g)
    }
}
mod objs {
    pub(super) fn client_free(g:&mut super::Ga10xGpu,c:u32) { g.freed_backing.push(c); }
}
fn trace(_: &'static [u8],_:u32,_:u32,_:u32,_:u32) {}
fn err(r:Result<u32,i32>) -> u32 { r.unwrap_or(ST_INVALID_STATE) }
fn status(r:Result<u32,i32>) -> u32 { r.unwrap_or(ST_INVALID_STATE) }
include!("gsp_close_production.inc");
static MIRRORS: Local<Vec<Mirror>> = Local(UnsafeCell::new(Vec::new()));
fn table() -> &'static mut [Mirror] { unsafe { &mut *MIRRORS.0.get() } }
fn add(client:u32,gpu:u32,owner:u64) {
    for (object,class,parent) in [(client,CLASS_ROOT,0),(client+1,0x80,client)] {
        unsafe { (*MIRRORS.0.get()).push(Mirror{used:true,gpu,owner,client,parent,object,class}); }
    }
}
fn roots() -> usize { table().iter().filter(|m|m.used && m.class==CLASS_ROOT).count() }
fn reset() -> nv_rs_core::gpu_nice::GpuNiceTable {
    unsafe {
        (*MIRRORS.0.get()).clear();
        *GPUS.0.get()=Some(std::array::from_fn(|_|Ga10xGpu{available:true,..Default::default()}));
    }
    Default::default()
}
fn main() {
    for failure in [Err(-5),Ok(0x65),Ok(0x40)] {
        let mut nice=reset(); add(100,0,7); add(100,1,7);
        gpu(1).result.0=Some(failure);
        assert!(close(&mut nice,7).is_err());
        assert_eq!(roots(),1); assert_eq!(gpu(0).freed_backing,vec![100]);
        assert!(gpu(1).freed_backing.is_empty()); assert!(nice.clients.is_empty());
        assert_eq!(gpu(1).calls.len(),1); // Failed attempt returned, not a tight retry loop.
        gpu(1).result.0=Some(Ok(0)); assert_eq!(close(&mut nice,7),Ok(()));
        assert_eq!(roots(),0); assert_eq!(gpu(0).calls.len(),1);
        assert_eq!(gpu(1).freed_backing,vec![100]); assert_eq!(nice.clients,vec![100]);
    }
    let mut nice=reset(); add(100,0,7); gpu(0).available=false;
    assert_eq!(close(&mut nice,9),Ok(())); assert_eq!(roots(),1); // Other owner untouched.
    assert!(close(&mut nice,7).is_err()); assert_eq!(roots(),1);
    assert!(gpu(0).calls.is_empty() && gpu(0).freed_backing.is_empty());
    gpu(0).available=true; assert_eq!(close(&mut nice,7),Ok(())); assert_eq!(roots(),0);

    let mut nice=reset(); add(100,0,7); add(200,0,8); add(100,1,7);
    gpu(0).result.0=Some(Err(-19));
    assert!(prepare_gpu_close(&mut nice,0).is_err()); assert_eq!(roots(),3);
    gpu(0).result.0=Some(Ok(0));
    assert_eq!(prepare_gpu_close(&mut nice,0),Ok(())); assert_eq!(roots(),1);
    assert_eq!(gpu(0).freed_backing,vec![100,200]);
    assert!(gpu(1).calls.is_empty() && gpu(1).freed_backing.is_empty());
    assert!(nice.clients.is_empty()); // Other-GPU client ownership is retained.
    println!("GSP close production helpers: transport/RM/timeout/unavailable retention, finite attempts, partial multi-GPU retry and last-device isolation passed");
}
