//! Offline differential probe; no driver or GPU access.
use nv_rs_core::gpu::{ga10x_gsp as fw, gsp_rpc::GspAbiVersion};
use std::io::{self, BufRead};

fn main() {
    let q = fw::Queues::for_abi(GspAbiVersion::R620);
    println!(
        "{} {} {} {} {} {}",
        q.queue_bytes,
        q.status_bytes,
        q.count,
        q.status_count,
        q.ptes,
        q.total_bytes()
    );
    let mut memory = vec![0u8; (q.cmdq + fw::GSP_PAGE) as usize];
    q.write_headers_620(&mut memory, 0x1000_0000).unwrap();
    for b in &memory[q.cmdq as usize..q.cmdq as usize + 32] {
        print!("{b:02x}");
    }
    println!();
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let v: Vec<u32> = line
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(v.len(), 5);
        let (direction, count, observed, local, cached) = (v[0], v[1], v[2], v[3], v[4]);
        let peer = if direction == 0 {
            fw::msgq_v2_read_counter(observed, local, cached, count).unwrap()
        } else {
            fw::msgq_v2_write_counter(observed, local, cached, count).unwrap()
        };
        let space = if direction == 0 {
            count - local.wrapping_sub(peer)
        } else {
            peer.wrapping_sub(local)
        };
        println!("{peer} {space}");
    }
}
