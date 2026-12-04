//! Actual duplicate encoder/decoder; transport publication and scratch are scripted.
#![allow(dead_code)]
const SCRATCH_BYTES: usize = 64;
include!("dup_size_production.inc");
const EINVAL: i32 = -22;
const EIO: i32 = -5;
mod function {
    include!("dup_function_production.inc");
}
mod fw {
    pub fn wr32(b: &mut [u8], o: usize, v: u32) -> Result<(), ()> {
        b.get_mut(o..o + 4)
            .ok_or(())?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
}
mod gsp_reply {
    type Result<T> = core::result::Result<T, ()>;
    include!("dup_reply_size_production.inc");
    fn span(b: &[u8], o: usize, n: usize) -> Result<&[u8]> {
        b.get(o..o + n).ok_or(())
    }
    fn rd32(b: &[u8], o: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(span(b, o, 4)?.try_into().unwrap()))
    }
    include!("dup_reply_production.inc");
}
struct Ga10xGpu {
    scratch: *mut u8,
    storage: Box<[u8; SCRATCH_BYTES]>,
    scratch_limit: usize,
    scratch_error: Option<i32>,
    result: Result<(u32, usize), (i32, bool)>,
    inner_status: u32,
    calls: usize,
}
impl Ga10xGpu {
    fn new() -> Self {
        let mut storage = Box::new([0; SCRATCH_BYTES]);
        Self {
            scratch: storage.as_mut_ptr(),
            storage,
            scratch_limit: SCRATCH_BYTES,
            scratch_error: None,
            result: Ok((0, 28)),
            inner_status: 0,
            calls: 0,
        }
    }
    fn scratch(&mut self, n: usize) -> Result<&mut [u8], i32> {
        if let Some(e) = self.scratch_error {
            return Err(e);
        }
        self.storage.fill(0);
        Ok(&mut self.storage[..n.min(self.scratch_limit)])
    }
    fn rpc_scratch_staged(&mut self, f: u32, n: usize) -> Result<(u32, usize), (i32, bool)> {
        assert_eq!((f, n), (21, 28)); // R620 DUP_OBJECT RPC, NVOS55 payload.
        for (i, v) in [200u32, 201, 202, 100, 102, 1, 0].iter().enumerate() {
            assert_eq!(&self.storage[4 * i..4 * i + 4], &v.to_le_bytes());
        }
        self.calls += 1;
        fw::wr32(&mut self.storage[..], 24, self.inner_status).unwrap();
        self.result
    }
    fn call(&mut self) -> Result<u32, (i32, bool)> {
        self.rm_dup_object_staged(200, 201, 202, 100, 102, 1)
    }
}
include!("dup_rpc_production.inc");
fn main() {
    let mut g = Ga10xGpu::new();
    g.scratch_error = Some(-12);
    assert_eq!(g.call(), Err((-12, false)));
    assert_eq!(g.calls, 0);
    g.scratch_error = None;
    g.scratch_limit = 24;
    assert_eq!(g.call(), Err((EINVAL, false)));
    assert_eq!(g.calls, 0);
    g.scratch_limit = SCRATCH_BYTES;
    for err in [
        (-5, false),
        (-19, false),
        (-5, true),
        (-19, true),
        (-110, true),
    ] {
        g.result = Err(err);
        assert_eq!(g.call(), Err(err));
    }
    for n in 0..28 {
        g.result = Ok((0, n));
        assert_eq!(g.call(), Err((EIO, true)));
    }
    g.result = Ok((0, SCRATCH_BYTES + 1));
    assert_eq!(g.call(), Err((EIO, true)));
    for n in [28, SCRATCH_BYTES] {
        for st in [0, 0x1f, 0x40, 0x65] {
            g.result = Ok((0, n));
            g.inner_status = st;
            assert_eq!(g.call(), Ok(st));
        }
    }
    g.result = Ok((0x56, 0));
    assert_eq!(g.call(), Ok(0x56));
    println!("Duplicate RPC production wrapper: exact six-field request, pre-publication scratch errors, five transport outcomes, 28 short replies, oversized reply, complete/padded statuses and outer rejection passed");
}
