use nv_rs_core::gpu::gsp_reply;
use std::io::{self, Read};
fn main() {
    println!(
        "[{},{},{},{},{},{},{}]",
        gsp_reply::ALLOC_HEADER,
        16,
        20,
        gsp_reply::FREE_BYTES,
        12,
        gsp_reply::DUP_BYTES,
        24
    );
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let lines: Vec<_> = input.lines().collect();
    assert_eq!(lines.len(), 3);
    for (kind, line) in lines.into_iter().enumerate() {
        let p: Vec<u8> = line
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
            .collect();
        let mut rejected = 0;
        for n in 0..p.len() {
            let mut out = [0xa5; 4];
            let result = match kind {
                0 => gsp_reply::alloc_reply(0, &p[..n], &mut out),
                1 => gsp_reply::free_reply(0, &p[..n]),
                _ => gsp_reply::dup_reply(0, &p[..n]),
            };
            assert!(result.is_err());
            assert_eq!(out, [0xa5; 4]);
            rejected += 1;
        }
        let mut out = [0xa5; 4];
        let result = match kind {
            0 => gsp_reply::alloc_reply(0, &p, &mut out),
            1 => gsp_reply::free_reply(0, &p),
            _ => gsp_reply::dup_reply(0, &p),
        };
        assert_eq!(result, Ok(0));
        if kind == 0 {
            assert_eq!(out, [1, 2, 3, 4]);
        }
        println!("{rejected}");
    }
}
