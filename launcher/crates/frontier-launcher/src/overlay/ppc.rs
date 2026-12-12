//! A small exact PowerPC64 integer interpreter (OVL-SHIP): runs the game's own block decoder from the player's own default.xex.
//! A port of research/content/scripts/pkgx_ppc.py (the dev-side reference the overlay recipes are made with): 64-bit GPRs, 32-bit
//! effective addresses (as on the console), XER.CA, CR, LR, CTR; the integer / load-store / branch subset the LZ decoder uses.
//! An instruction outside that subset stops the run with its address: nothing is silently wrong, and every decoded block is
//! checked against the recipe's sha256 anyway.

pub const SCR_BASE: u32 = 0x2000_0000;
pub const SENTINEL: u32 = 0x7FFF_FFF0;
const M32: u64 = 0xFFFF_FFFF;

#[derive(Debug)]
pub struct Trap(pub String);

impl std::fmt::Display for Trap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Host functions at guest addresses: run when the pc reaches the address, then return to LR.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stub {
    /// (heap, align, size r5, flags, name, &handle r8) -> a pointer from the scratch heap
    Alloc,
    /// memset(r3, r4, r5) -> r3
    Memset,
    /// memcpy(r3, r4, r5) -> r3
    Memcpy,
    /// returns 0
    Zero,
    /// the decoder's output window (r3, r4 bytes) is appended to `Cpu::out`
    Sink,
}

pub struct Cpu {
    pub r: [u64; 32],
    cr: u32,
    lr: u64,
    ctr: u64,
    ca: u64,
    pc: u32,
    resv: Option<u32>,
    img: Vec<u8>,
    base: u32,
    scr: Vec<u8>,
    pub heap: u32,
    pub steps: u64,
    stubs: Vec<(u32, Stub)>,
    pub out: Vec<u8>,
}

#[inline]
fn sx16(w: u32) -> u64 {
    (w as u16 as i16) as i64 as u64
}
#[inline]
fn sx32(v: u64) -> i64 {
    v as u32 as i32 as i64
}
#[inline]
fn mask64(mb: u32, me: u32) -> u64 {
    let hi = u64::MAX >> mb;
    let lo = u64::MAX << (63 - me);
    if mb <= me {
        hi & lo
    } else {
        hi | lo
    }
}

impl Cpu {
    pub fn new(image: Vec<u8>, base: u32, scratch: usize) -> Cpu {
        Cpu {
            r: [0; 32],
            cr: 0,
            lr: 0,
            ctr: 0,
            ca: 0,
            pc: 0,
            resv: None,
            img: image,
            base,
            scr: vec![0u8; scratch],
            heap: SCR_BASE + 0x10_0000,
            steps: 0,
            stubs: Vec::new(),
            out: Vec::new(),
        }
    }

    pub fn stub(&mut self, addr: u32, s: Stub) {
        self.stubs.retain(|x| x.0 != addr);
        self.stubs.push((addr, s));
    }

    fn scr_end(&self) -> u64 {
        u64::from(SCR_BASE) + self.scr.len() as u64
    }

    // ------------------------------------------------------------ memory
    #[inline]
    fn loc(&mut self, ea: u32, n: usize) -> Result<(&mut [u8], usize), Trap> {
        let e = u64::from(ea);
        let b = u64::from(self.base);
        if e >= b && e + n as u64 <= b + self.img.len() as u64 {
            return Ok((&mut self.img, (e - b) as usize));
        }
        let s = u64::from(SCR_BASE);
        if e >= s && e + n as u64 <= s + self.scr.len() as u64 {
            return Ok((&mut self.scr, (e - s) as usize));
        }
        Err(Trap(format!("memory access at 0x{ea:08x} ({n} bytes), pc=0x{:08x}", self.pc)))
    }

    #[inline]
    fn ld(&mut self, ea: u32, n: usize) -> Result<u64, Trap> {
        let (b, o) = self.loc(ea, n)?;
        let mut v = 0u64;
        for x in &b[o..o + n] {
            v = (v << 8) | u64::from(*x);
        }
        Ok(v)
    }

    #[inline]
    fn ld_le(&mut self, ea: u32, n: usize) -> Result<u64, Trap> {
        let (b, o) = self.loc(ea, n)?;
        let mut v = 0u64;
        for x in b[o..o + n].iter().rev() {
            v = (v << 8) | u64::from(*x);
        }
        Ok(v)
    }

    #[inline]
    fn st(&mut self, ea: u32, n: usize, v: u64) -> Result<(), Trap> {
        let (b, o) = self.loc(ea, n)?;
        for i in 0..n {
            b[o + i] = (v >> (8 * (n - 1 - i))) as u8;
        }
        Ok(())
    }

    #[inline]
    fn st_le(&mut self, ea: u32, n: usize, v: u64) -> Result<(), Trap> {
        let (b, o) = self.loc(ea, n)?;
        for i in 0..n {
            b[o + i] = (v >> (8 * i)) as u8;
        }
        Ok(())
    }

    pub fn rd(&mut self, ea: u32, n: usize) -> Result<Vec<u8>, Trap> {
        let (b, o) = self.loc(ea, n)?;
        Ok(b[o..o + n].to_vec())
    }

    pub fn wr(&mut self, ea: u32, data: &[u8]) -> Result<(), Trap> {
        let (b, o) = self.loc(ea, data.len())?;
        b[o..o + data.len()].copy_from_slice(data);
        Ok(())
    }

    pub fn w32(&mut self, ea: u32, v: u32) -> Result<(), Trap> {
        self.st(ea, 4, u64::from(v))
    }

    /// A bump allocation from the scratch heap.
    pub fn alloc(&mut self, n: u32, align: u32) -> Result<u32, Trap> {
        let a = (u64::from(self.heap) + u64::from(align) - 1) & !(u64::from(align) - 1);
        let end = a + u64::from(n);
        if end > self.scr_end() - 0x10_0000 {
            return Err(Trap("scratch heap exhausted".into()));
        }
        self.heap = end as u32;
        Ok(a as u32)
    }

    // ------------------------------------------------------------ CR
    #[inline]
    fn cr0(&mut self, v: u64) {
        let s = v as i64;
        let f = if s < 0 {
            8
        } else if s > 0 {
            4
        } else {
            2
        };
        self.cr = (self.cr & 0x0FFF_FFFF) | (f << 28);
    }
    #[inline]
    fn setcr(&mut self, n: u32, lt: bool, gt: bool, eq: bool) {
        let f = (if lt { 8 } else { 0 }) | (if gt { 4 } else { 0 }) | (if eq { 2 } else { 0 });
        let sh = 28 - 4 * n;
        self.cr = (self.cr & !(0xF << sh)) | (f << sh);
    }
    #[inline]
    fn crbit(&self, i: u32) -> u32 {
        (self.cr >> (31 - i)) & 1
    }
    #[inline]
    fn rc(&mut self, w: u32, v: u64) {
        if w & 1 != 0 {
            self.cr0(v);
        }
    }

    // ------------------------------------------------------------ run
    /// Calls the guest function at `addr` with r3.. = `args` and runs it to its return; returns r3 (low 32 bits).
    pub fn call(&mut self, addr: u32, args: &[u32], max_steps: u64) -> Result<u32, Trap> {
        let sp = ((self.scr_end() - 0x8_0000) & !0xF) as u32;
        self.r[1] = u64::from(sp);
        self.wr(sp - 0x400, &[0u8; 0x800])?;
        for (i, a) in args.iter().enumerate() {
            self.r[3 + i] = u64::from(*a);
        }
        self.lr = u64::from(SENTINEL);
        self.pc = addr;
        self.run(max_steps)
    }

    fn run(&mut self, max_steps: u64) -> Result<u32, Trap> {
        let mut n = 0u64;
        loop {
            let pc = self.pc;
            if pc == SENTINEL {
                self.steps += n;
                return Ok((self.r[3] & M32) as u32);
            }
            if let Some(&(_, s)) = self.stubs.iter().find(|x| x.0 == pc) {
                self.run_stub(s)?;
                self.pc = (self.lr & M32) as u32;
                continue;
            }
            let w = self.ld(pc, 4)? as u32;
            self.pc = self.exec(w, pc)?;
            n += 1;
            if n > max_steps {
                return Err(Trap(format!("step limit at pc=0x{pc:08x}")));
            }
        }
    }

    fn run_stub(&mut self, s: Stub) -> Result<(), Trap> {
        let r = |c: &Cpu, i: usize| (c.r[i] & M32) as u32;
        match s {
            Stub::Alloc => {
                let size = r(self, 5);
                let a = self.alloc(size.wrapping_add(256), 256)?;
                let h = r(self, 8);
                if h != 0 {
                    self.wr(h, &[0, 0])?;
                }
                self.r[3] = u64::from(a);
            }
            Stub::Memset => {
                let (d, v, n) = (r(self, 3), (self.r[4] & 0xFF) as u8, r(self, 5) as usize);
                let (b, o) = self.loc(d, n)?;
                b[o..o + n].fill(v);
                self.r[3] = u64::from(d);
            }
            Stub::Memcpy => {
                let (d, sr, n) = (r(self, 3), r(self, 4), r(self, 5) as usize);
                let data = self.rd(sr, n)?;
                self.wr(d, &data)?;
                self.r[3] = u64::from(d);
            }
            Stub::Zero => self.r[3] = 0,
            Stub::Sink => {
                let (buf, n) = (r(self, 3), r(self, 4) as usize);
                let data = self.rd(buf, n)?;
                self.out.extend_from_slice(&data);
            }
        }
        Ok(())
    }

    fn unimpl(&self, w: u32, pc: u32) -> Trap {
        Trap(format!("unimplemented instruction {w:08x} (op {}) at 0x{pc:08x}", w >> 26))
    }

    #[inline]
    fn ea_d(&self, w: u32) -> u32 {
        let ra = ((w >> 16) & 31) as usize;
        ((if ra != 0 { self.r[ra] } else { 0 }).wrapping_add(sx16(w)) & M32) as u32
    }
    #[inline]
    fn ea_ds(&self, w: u32) -> u32 {
        let ra = ((w >> 16) & 31) as usize;
        ((if ra != 0 { self.r[ra] } else { 0 }).wrapping_add(sx16(w & 0xFFFC)) & M32) as u32
    }
    #[inline]
    fn ea_x(&self, w: u32) -> u32 {
        let (ra, rb) = (((w >> 16) & 31) as usize, ((w >> 11) & 31) as usize);
        ((if ra != 0 { self.r[ra] } else { 0 }).wrapping_add(self.r[rb]) & M32) as u32
    }

    fn trap_if(&self, to: u32, a: i64, b: i64, ua: u64, ub: u64, pc: u32) -> Result<(), Trap> {
        if (to & 16 != 0 && a < b) || (to & 8 != 0 && a > b) || (to & 4 != 0 && a == b) || (to & 2 != 0 && ua < ub) || (to & 1 != 0 && ua > ub) {
            return Err(Trap(format!("trap at 0x{pc:08x}")));
        }
        Ok(())
    }

    #[inline]
    fn exec(&mut self, w: u32, pc: u32) -> Result<u32, Trap> {
        let op = w >> 26;
        let rt = ((w >> 21) & 31) as usize;
        let ra = ((w >> 16) & 31) as usize;
        let rb = ((w >> 11) & 31) as usize;
        let ra0 = if ra != 0 { self.r[ra] } else { 0 };
        let next = pc.wrapping_add(4);
        match op {
            14 => self.r[rt] = ra0.wrapping_add(sx16(w)),
            15 => self.r[rt] = ra0.wrapping_add(sx16(w) << 16),
            12 | 13 => {
                let s = u128::from(self.r[ra]) + u128::from(sx16(w));
                self.ca = (s >> 64) as u64 & 1;
                self.r[rt] = s as u64;
                if op == 13 {
                    self.cr0(self.r[rt]);
                }
            }
            8 => {
                let s = u128::from(!self.r[ra]) + u128::from(sx16(w)) + 1;
                self.ca = (s >> 64) as u64 & 1;
                self.r[rt] = s as u64;
            }
            7 => self.r[rt] = (self.r[ra] as i64).wrapping_mul(sx16(w) as i64) as u64,
            24 => self.r[ra] = self.r[rt] | u64::from(w & 0xFFFF),
            25 => self.r[ra] = self.r[rt] | (u64::from(w & 0xFFFF) << 16),
            26 => self.r[ra] = self.r[rt] ^ u64::from(w & 0xFFFF),
            27 => self.r[ra] = self.r[rt] ^ (u64::from(w & 0xFFFF) << 16),
            28 => {
                self.r[ra] = self.r[rt] & u64::from(w & 0xFFFF);
                self.cr0(self.r[ra]);
            }
            29 => {
                self.r[ra] = self.r[rt] & (u64::from(w & 0xFFFF) << 16);
                self.cr0(self.r[ra]);
            }
            11 => {
                let (bf, l) = ((w >> 23) & 7, (w >> 21) & 1);
                let a = if l != 0 { self.r[ra] as i64 } else { sx32(self.r[ra]) };
                let b = sx16(w) as i64;
                self.setcr(bf, a < b, a > b, a == b);
            }
            10 => {
                let (bf, l) = ((w >> 23) & 7, (w >> 21) & 1);
                let a = if l != 0 { self.r[ra] } else { self.r[ra] & M32 };
                let b = u64::from(w & 0xFFFF);
                self.setcr(bf, a < b, a > b, a == b);
            }
            // D-form loads / stores
            32..=45 => {
                let ea = self.ea_d(w);
                match op {
                    32 | 33 => self.r[rt] = self.ld(ea, 4)?,
                    34 | 35 => self.r[rt] = self.ld(ea, 1)?,
                    40 | 41 => self.r[rt] = self.ld(ea, 2)?,
                    42 | 43 => self.r[rt] = self.ld(ea, 2)? as u16 as i16 as i64 as u64,
                    36 | 37 => self.st(ea, 4, self.r[rt])?,
                    38 | 39 => self.st(ea, 1, self.r[rt])?,
                    44 | 45 => self.st(ea, 2, self.r[rt])?,
                    _ => return Err(self.unimpl(w, pc)),
                }
                if op & 1 == 1 {
                    self.r[ra] = u64::from(ea);
                }
            }
            46 => {
                let mut ea = self.ea_d(w);
                for i in rt..32 {
                    self.r[i] = self.ld(ea, 4)?;
                    ea = ea.wrapping_add(4);
                }
            }
            47 => {
                let mut ea = self.ea_d(w);
                for i in rt..32 {
                    self.st(ea, 4, self.r[i])?;
                    ea = ea.wrapping_add(4);
                }
            }
            58 => {
                let ea = self.ea_ds(w);
                match w & 3 {
                    0 => self.r[rt] = self.ld(ea, 8)?,
                    1 => {
                        self.r[rt] = self.ld(ea, 8)?;
                        self.r[ra] = u64::from(ea);
                    }
                    2 => self.r[rt] = sx32(self.ld(ea, 4)?) as u64,
                    _ => return Err(self.unimpl(w, pc)),
                }
            }
            62 => {
                let ea = self.ea_ds(w);
                match w & 3 {
                    0 => self.st(ea, 8, self.r[rt])?,
                    1 => {
                        self.st(ea, 8, self.r[rt])?;
                        self.r[ra] = u64::from(ea);
                    }
                    _ => return Err(self.unimpl(w, pc)),
                }
            }
            // branches
            18 => {
                let li = ((w & 0x03FF_FFFC) as i32) << 6 >> 6;
                let tgt = if w & 2 != 0 { li as u32 } else { pc.wrapping_add(li as u32) };
                if w & 1 != 0 {
                    self.lr = u64::from(next);
                }
                return Ok(tgt);
            }
            16 => {
                let (bo, bi) = ((w >> 21) & 31, (w >> 16) & 31);
                let bd = sx16(w & 0xFFFC) as u32;
                let mut ok = true;
                if bo & 4 == 0 {
                    self.ctr = self.ctr.wrapping_sub(1);
                    ok = (self.ctr != 0) != (bo & 2 != 0);
                }
                if ok && bo & 16 == 0 {
                    ok = self.crbit(bi) == (bo >> 3) & 1;
                }
                if w & 1 != 0 {
                    self.lr = u64::from(next);
                }
                if ok {
                    return Ok(if w & 2 != 0 { bd } else { pc.wrapping_add(bd) });
                }
            }
            19 => {
                let xo = (w >> 1) & 0x3FF;
                let (bo, bi) = ((w >> 21) & 31, (w >> 16) & 31);
                match xo {
                    16 => {
                        let mut ok = true;
                        if bo & 4 == 0 {
                            self.ctr = self.ctr.wrapping_sub(1);
                            ok = (self.ctr != 0) != (bo & 2 != 0);
                        }
                        if ok && bo & 16 == 0 {
                            ok = self.crbit(bi) == (bo >> 3) & 1;
                        }
                        let tgt = (self.lr & !3 & M32) as u32;
                        if w & 1 != 0 {
                            self.lr = u64::from(next);
                        }
                        return Ok(if ok { tgt } else { next });
                    }
                    528 => {
                        let mut ok = true;
                        if bo & 16 == 0 {
                            ok = self.crbit(bi) == (bo >> 3) & 1;
                        }
                        let tgt = (self.ctr & !3 & M32) as u32;
                        if w & 1 != 0 {
                            self.lr = u64::from(next);
                        }
                        return Ok(if ok { tgt } else { next });
                    }
                    150 => {}
                    0 => {
                        let (bf, bfa) = ((w >> 23) & 7, (w >> 18) & 7);
                        let v = (self.cr >> (28 - 4 * bfa)) & 0xF;
                        let sh = 28 - 4 * bf;
                        self.cr = (self.cr & !(0xF << sh)) | (v << sh);
                    }
                    257 | 449 | 193 | 289 | 129 | 225 | 33 | 417 => {
                        let (bt, ba, bb) = ((w >> 21) & 31, (w >> 16) & 31, (w >> 11) & 31);
                        let (a, b) = (self.crbit(ba), self.crbit(bb));
                        let v = match xo {
                            257 => a & b,
                            449 => a | b,
                            193 => a ^ b,
                            289 => !(a ^ b),
                            129 => a & !b,
                            225 => !(a & b),
                            33 => !(a | b),
                            _ => a | !b,
                        } & 1;
                        let sh = 31 - bt;
                        self.cr = (self.cr & !(1 << sh)) | (v << sh);
                    }
                    _ => return Err(self.unimpl(w, pc)),
                }
            }
            // rotates
            21 | 20 | 23 => {
                let (mb, me) = ((w >> 6) & 31, (w >> 1) & 31);
                let sh = if op == 23 { (self.r[rb] & 31) as u32 } else { (w >> 11) & 31 };
                let r = u64::from((self.r[rt] as u32).rotate_left(sh));
                let m = mask64(mb + 32, me + 32);
                let v = if op == 20 { (((r << 32) | r) & m) | (self.r[ra] & !m) } else { ((r << 32) | r) & m };
                self.r[ra] = v;
                self.rc(w, v);
            }
            30 => {
                let sh = ((w >> 11) & 31) | (((w >> 1) & 1) << 5);
                let m = ((w >> 6) & 31) | (((w >> 5) & 1) << 5);
                let k = (w >> 2) & 7;
                let v = if k < 4 {
                    let rot = self.r[rt].rotate_left(sh);
                    match k {
                        0 => rot & mask64(m, 63),
                        1 => rot & mask64(0, m),
                        2 => rot & mask64(m, 63 - sh),
                        _ => {
                            let mm = mask64(m, 63 - sh);
                            (rot & mm) | (self.r[ra] & !mm)
                        }
                    }
                } else {
                    let rot = self.r[rt].rotate_left((self.r[rb] & 63) as u32);
                    match (w >> 1) & 0xF {
                        8 => rot & mask64(m, 63),
                        9 => rot & mask64(0, m),
                        _ => return Err(self.unimpl(w, pc)),
                    }
                };
                self.r[ra] = v;
                self.rc(w, v);
            }
            31 => return self.exec31(w, pc, rt, ra, rb),
            3 => {
                let (a, b) = (sx32(self.r[ra]), sx16(w) as i64);
                self.trap_if(rt as u32, a, b, a as u64 & M32, b as u64 & M32, pc)?;
            }
            2 => {
                let (a, b) = (self.r[ra] as i64, sx16(w) as i64);
                self.trap_if(rt as u32, a, b, a as u64, b as u64, pc)?;
            }
            _ => return Err(self.unimpl(w, pc)),
        }
        Ok(next)
    }

    fn exec31(&mut self, w: u32, pc: u32, rt: usize, ra: usize, rb: usize) -> Result<u32, Trap> {
        let key = (w >> 1) & 0x3FF;
        let next = pc.wrapping_add(4);
        let (a, b) = (self.r[ra], self.r[rb]);
        // the 10-bit forms first (as pkgx_ppc.py), then the 9-bit XO forms (OE ignored)
        match key {
            75 | 11 => {
                let v = if key == 75 { ((sx32(a) * sx32(b)) >> 32) as u32 as i32 as i64 as u64 } else { ((a & M32) * (b & M32)) >> 32 & M32 };
                self.r[rt] = v;
                self.rc(w, v);
            }
            73 => self.r[rt] = ((i128::from(a as i64) * i128::from(b as i64)) >> 64) as u64,
            9 => self.r[rt] = ((u128::from(a) * u128::from(b)) >> 64) as u64,
            28 | 60 | 444 | 412 | 316 | 284 | 124 | 476 => {
                let s = self.r[rt];
                let v = match key {
                    28 => s & b,
                    60 => s & !b,
                    444 => s | b,
                    412 => s | !b,
                    316 => s ^ b,
                    284 => !(s ^ b),
                    124 => !(s | b),
                    _ => !(s & b),
                };
                self.r[ra] = v;
                self.rc(w, v);
            }
            954 | 922 | 986 => {
                let s = self.r[rt];
                let v = match key {
                    954 => s as i8 as i64 as u64,
                    922 => s as i16 as i64 as u64,
                    _ => s as i32 as i64 as u64,
                };
                self.r[ra] = v;
                self.rc(w, v);
            }
            26 => {
                let v = u64::from((self.r[rt] as u32).leading_zeros());
                self.r[ra] = v;
                self.rc(w, v);
            }
            58 => {
                let v = u64::from(self.r[rt].leading_zeros());
                self.r[ra] = v;
                self.rc(w, v);
            }
            24 | 536 => {
                let n = b & 0x3F;
                let s = self.r[rt];
                let v = if n >= 32 {
                    0
                } else if key == 24 {
                    (s << n) & M32
                } else {
                    (s & M32) >> n
                };
                self.r[ra] = v;
                self.rc(w, v);
            }
            792 => {
                let mut n = b & 0x3F;
                let v = sx32(self.r[rt]);
                if n > 31 {
                    n = 32;
                }
                let res = if n < 32 { v >> n } else if v < 0 { -1 } else { 0 };
                let mask = ((1u64 << n) - 1) as i64;
                self.ca = u64::from(v < 0 && (v & mask) != 0);
                self.r[ra] = res as u64;
                self.rc(w, res as u64);
            }
            824 => {
                let n = (w >> 11) & 31;
                let v = sx32(self.r[rt]);
                let mask = ((1u64 << n) - 1) as i64;
                self.ca = u64::from(v < 0 && n != 0 && (v & mask) != 0);
                self.r[ra] = (v >> n) as u64;
                self.rc(w, self.r[ra]);
            }
            27 | 539 => {
                let n = b & 0x7F;
                let s = self.r[rt];
                let v = if n >= 64 {
                    0
                } else if key == 27 {
                    s << n
                } else {
                    s >> n
                };
                self.r[ra] = v;
                self.rc(w, v);
            }
            794 => {
                let n = b & 0x7F;
                let v = self.r[rt] as i64;
                let res;
                if n > 63 {
                    res = if v < 0 { -1 } else { 0 };
                    self.ca = u64::from(v < 0);
                } else {
                    res = v >> n;
                    let mask = if n == 0 { 0 } else { ((1u64 << n) - 1) as i64 };
                    self.ca = u64::from(v < 0 && (v & mask) != 0);
                }
                self.r[ra] = res as u64;
                self.rc(w, res as u64);
            }
            826 | 827 => {
                let n = ((w >> 11) & 31) | (((w >> 1) & 1) << 5);
                let v = self.r[rt] as i64;
                let mask = if n == 0 { 0 } else { ((1u64 << n) - 1) as i64 };
                self.ca = u64::from(v < 0 && n != 0 && (v & mask) != 0);
                self.r[ra] = (v >> n) as u64;
                self.rc(w, self.r[ra]);
            }
            0 | 32 => {
                let (bf, l) = ((w >> 23) & 7, (w >> 21) & 1);
                if key == 0 {
                    let (x, y) = if l != 0 { (a as i64, b as i64) } else { (sx32(a), sx32(b)) };
                    self.setcr(bf, x < y, x > y, x == y);
                } else {
                    let (x, y) = if l != 0 { (a, b) } else { (a & M32, b & M32) };
                    self.setcr(bf, x < y, x > y, x == y);
                }
            }
            // indexed loads
            23 | 55 | 87 | 119 | 279 | 311 | 343 | 375 | 341 | 373 | 21 | 53 | 534 | 790 => {
                let ea = self.ea_x(w);
                self.r[rt] = match key {
                    23 | 55 => self.ld(ea, 4)?,
                    87 | 119 => self.ld(ea, 1)?,
                    279 | 311 => self.ld(ea, 2)?,
                    343 | 375 => self.ld(ea, 2)? as u16 as i16 as i64 as u64,
                    341 | 373 => sx32(self.ld(ea, 4)?) as u64,
                    21 | 53 => self.ld(ea, 8)?,
                    534 => self.ld_le(ea, 4)?,
                    _ => self.ld_le(ea, 2)?,
                };
                if matches!(key, 55 | 119 | 311 | 375 | 373 | 53) {
                    self.r[ra] = u64::from(ea);
                }
            }
            // indexed stores
            151 | 183 | 215 | 247 | 407 | 439 | 149 | 181 | 662 | 918 => {
                let ea = self.ea_x(w);
                let s = self.r[rt];
                match key {
                    151 | 183 => self.st(ea, 4, s)?,
                    215 | 247 => self.st(ea, 1, s)?,
                    407 | 439 => self.st(ea, 2, s)?,
                    149 | 181 => self.st(ea, 8, s)?,
                    662 => self.st_le(ea, 4, s)?,
                    _ => self.st_le(ea, 2, s)?,
                }
                if matches!(key, 183 | 247 | 439 | 181) {
                    self.r[ra] = u64::from(ea);
                }
            }
            20 | 84 => {
                let ea = self.ea_x(w);
                self.r[rt] = self.ld(ea, if key == 20 { 4 } else { 8 })?;
                self.resv = Some(ea);
            }
            150 | 214 => {
                let ea = self.ea_x(w);
                let ok = self.resv == Some(ea);
                if ok {
                    self.st(ea, if key == 150 { 4 } else { 8 }, self.r[rt])?;
                }
                self.resv = None;
                self.cr = (self.cr & 0x0FFF_FFFF) | ((if ok { 2 } else { 0 }) << 28);
            }
            339 | 467 => {
                let spr = ((w >> 16) & 31) | (((w >> 11) & 31) << 5);
                if key == 339 {
                    self.r[rt] = match spr {
                        8 => self.lr,
                        9 => self.ctr,
                        1 => self.ca << 29,
                        _ => 0,
                    };
                } else {
                    let s = self.r[rt];
                    match spr {
                        8 => self.lr = s,
                        9 => self.ctr = s,
                        1 => self.ca = (s >> 29) & 1,
                        _ => {}
                    }
                }
            }
            19 => self.r[rt] = u64::from(self.cr),
            144 => {
                let fxm = (w >> 12) & 0xFF;
                let v = (self.r[rt] & M32) as u32;
                let mut m = 0u32;
                for i in 0..8 {
                    if fxm & (0x80 >> i) != 0 {
                        m |= 0xF << (28 - 4 * i);
                    }
                }
                self.cr = (self.cr & !m) | (v & m);
            }
            371 => self.r[rt] = self.steps,
            598 | 854 | 982 | 54 | 86 | 246 | 278 | 566 | 22 | 178 | 146 => {}
            1014 => {
                let n: u32 = if (w >> 21) & 1 != 0 { 128 } else { 32 };
                let ea = self.ea_x(w) & !(n - 1);
                self.wr(ea, &vec![0u8; n as usize])?;
            }
            83 => self.r[rt] = 0,
            4 => {
                let (x, y) = (sx32(a), sx32(b));
                self.trap_if(rt as u32, x, y, x as u64 & M32, y as u64 & M32, pc)?;
            }
            68 => {
                let (x, y) = (a as i64, b as i64);
                self.trap_if(rt as u32, x, y, x as u64, y as u64, pc)?;
            }
            _ => return self.exec31_xo(w, pc, rt, ra, rb),
        }
        Ok(next)
    }

    fn exec31_xo(&mut self, w: u32, pc: u32, rt: usize, ra: usize, rb: usize) -> Result<u32, Trap> {
        let (a, b) = (self.r[ra], self.r[rb]);
        let v = match (w >> 1) & 0x1FF {
            266 => a.wrapping_add(b),
            40 => b.wrapping_sub(a),
            10 => {
                let s = u128::from(a) + u128::from(b);
                self.ca = (s >> 64) as u64 & 1;
                s as u64
            }
            8 => {
                let s = u128::from(!a) + u128::from(b) + 1;
                self.ca = (s >> 64) as u64 & 1;
                s as u64
            }
            138 => {
                let s = u128::from(a) + u128::from(b) + u128::from(self.ca);
                self.ca = (s >> 64) as u64 & 1;
                s as u64
            }
            136 => {
                let s = u128::from(!a) + u128::from(b) + u128::from(self.ca);
                self.ca = (s >> 64) as u64 & 1;
                s as u64
            }
            202 => {
                let s = u128::from(a) + u128::from(self.ca);
                self.ca = (s >> 64) as u64 & 1;
                s as u64
            }
            200 => {
                let s = u128::from(!a) + u128::from(self.ca);
                self.ca = (s >> 64) as u64 & 1;
                s as u64
            }
            234 => {
                let s = u128::from(a) + u128::from(u64::MAX) + u128::from(self.ca);
                self.ca = (s >> 64) as u64 & 1;
                s as u64
            }
            232 => {
                let s = u128::from(!a) + u128::from(u64::MAX) + u128::from(self.ca);
                self.ca = (s >> 64) as u64 & 1;
                s as u64
            }
            104 => a.wrapping_neg(),
            235 => (sx32(a) * sx32(b)) as u64,
            233 => (a as i64).wrapping_mul(b as i64) as u64,
            491 => {
                let (x, y) = (sx32(a), sx32(b));
                (if y == 0 || (x == i64::from(i32::MIN) && y == -1) { 0 } else { x / y }) as u64 & M32
            }
            459 => (a & M32).checked_div(b & M32).unwrap_or(0),
            489 => {
                let (x, y) = (a as i64, b as i64);
                (if y == 0 || (x == i64::MIN && y == -1) { 0 } else { x / y }) as u64
            }
            457 => a.checked_div(b).unwrap_or(0),
            _ => return Err(self.unimpl(w, pc)),
        };
        self.r[rt] = v;
        self.rc(w, v);
        Ok(pc.wrapping_add(4))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(code: &[u32]) -> Cpu {
        // the code at the image base, then blr
        let mut img = Vec::new();
        for w in code.iter().chain([0x4E80_0020u32].iter()) {
            img.extend_from_slice(&w.to_be_bytes());
        }
        img.resize(0x1000, 0);
        let mut c = Cpu::new(img, 0x8200_0000, 0x40_0000);
        c.call(0x8200_0000, &[], 1000).unwrap();
        c
    }

    #[test]
    fn arithmetic_and_rotates() {
        // li r3,-1 ; addi r4,0,5 ; add r5,r3,r4 ; rlwinm r6,r4,4,0,31 ; mulld r7,r4,r4
        let c = run(&[0x3860_FFFF, 0x3880_0005, 0x7CA3_2214, 0x5486_203E, 0x7CE4_21D2]);
        assert_eq!(c.r[3], u64::MAX);
        assert_eq!(c.r[5], 4);
        assert_eq!(c.r[6], 0x50);
        assert_eq!(c.r[7], 25);
        // lis r3,0x8200 (sign-extends) ; lwz r4,0(r3) reads the first instruction word
        let c = run(&[0x3C60_8200, 0x8083_0000]);
        assert_eq!(c.r[3], 0xFFFF_FFFF_8200_0000);
        assert_eq!(c.r[4], 0x3C60_8200);
        // rldicl r4,r3,32,32 (r3 = -1): the low 32 bits
        let c = run(&[0x3860_FFFF, 0x7864_0020]);
        assert_eq!(c.r[4], 0xFFFF_FFFF);
    }

    #[test]
    fn unknown_instruction_is_an_error() {
        let mut img = 0xFC00_0000u32.to_be_bytes().to_vec(); // a floating-point op
        img.resize(0x100, 0);
        let mut c = Cpu::new(img, 0x8200_0000, 0x40_0000);
        assert!(c.call(0x8200_0000, &[], 10).is_err());
    }
}
