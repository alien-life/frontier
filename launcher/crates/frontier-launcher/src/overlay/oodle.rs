//! Package block decoding with the game's own decoder (OVL-SHIP): build 41375's LZH code, run from the player's own default.xex
//! (xex.rs) in the interpreter (ppc.rs). The same call sequence as the client's file job and as the dev-side reference
//! research/content/scripts/pkgx_oodle.py:
//!     0x82522FE0(ctx, sink)  arena + window set up, sink at ctx+0x3C
//!     0x82522CB8(ctx, raw length)   OodleLZDecoder_Create
//!     0x82522ED0(ctx, stored bytes, stored length)   decode (loops OodleLZDecoder_DecodeSome)
//!     0x82522CF8(ctx)   flush the last window through the sink
//! with the allocator, the CRT memset / memcpy (Xenon vector code) and a cache helper replaced by host stubs. Every block gets a
//! fresh machine (a copy of the image), so blocks decode independently and in parallel.

use super::ppc::{Cpu, Stub, Trap};

pub const NAME: &str = "oodle-lzh-41375/1";
const F_ALLOC: u32 = 0x8252_50E8;
const F_ARENA_INIT: u32 = 0x8252_2FE0;
const F_CREATE: u32 = 0x8252_2CB8;
const F_DECODE: u32 = 0x8252_2ED0;
const F_FINISH: u32 = 0x8252_2CF8;
const F_MEMSET: u32 = 0x82CD_58C0;
const F_MEMCPY: u32 = 0x8312_75A0;
const F_CACHE: u32 = 0x82CD_8018;
const CB_ADDR: u32 = 0x7FFF_FF00;
const SCRATCH: usize = 0x400_0000;
/// One block is 1.5-8 million instructions (pkgx_oodle.py measurements); the bound only stops a runaway.
const MAX_STEPS: u64 = 400_000_000;

/// Decodes one stored block (Oodle, flag 0x100) to at most `raw_len` bytes.
pub fn decode(image: &[u8], base: u32, stored: &[u8], raw_len: u32) -> Result<Vec<u8>, String> {
    let t = |e: Trap| format!("the decoder stopped: {e}");
    let mut c = Cpu::new(image.to_vec(), base, SCRATCH);
    c.stub(F_ALLOC, Stub::Alloc);
    c.stub(F_MEMSET, Stub::Memset);
    c.stub(F_MEMCPY, Stub::Memcpy);
    c.stub(F_CACHE, Stub::Zero);
    c.stub(CB_ADDR, Stub::Sink);
    let tls = c.alloc(0x1000, 256).map_err(t)?;
    let r13 = c.alloc(0x100, 256).map_err(t)?;
    c.r[13] = u64::from(r13);
    c.w32(r13, tls).map_err(t)?;
    let ctx = c.alloc(0x100, 16).map_err(t)?;
    c.call(F_ARENA_INIT, &[ctx, CB_ADDR], MAX_STEPS).map_err(t)?;
    c.out.clear();
    c.call(F_CREATE, &[ctx, raw_len], MAX_STEPS).map_err(t)?;
    let len = u32::try_from(stored.len()).map_err(|_| "block too large")?;
    let cbuf = c.alloc(len + 0x1000, 256).map_err(t)?;
    c.wr(cbuf, stored).map_err(t)?;
    let ok = c.call(F_DECODE, &[ctx, cbuf, len], MAX_STEPS).map_err(t)?;
    c.call(F_FINISH, &[ctx], MAX_STEPS).map_err(t)?;
    if ok & 0xFF == 0 {
        return Err("the decoder refused the block".into());
    }
    if c.out.len() > raw_len as usize {
        return Err("the decoder wrote more than a block".into());
    }
    Ok(std::mem::take(&mut c.out))
}
