//! CPython's `random.Random(seed).random()` (MT19937, init_by_array of the seed's 32-bit words, 53-bit doubles), so that
//! a seeded loot roll (ws_loot_seed, the loot file's "seed") draws the same numbers as the Python server.

#[derive(Clone, Debug)]
pub struct PyRandom {
    mt: [u32; 624],
    index: usize,
}

impl PyRandom {
    /// random.Random(seed) for an int seed (CPython: the key is abs(seed) in 32-bit words, least significant first).
    pub fn new(seed: i128) -> PyRandom {
        let mut n = seed.unsigned_abs();
        let mut key = Vec::new();
        while n > 0 {
            key.push((n & 0xFFFF_FFFF) as u32);
            n >>= 32;
        }
        if key.is_empty() {
            key.push(0);
        }
        let mut r = PyRandom {
            mt: [0; 624],
            index: 624,
        };
        r.init_by_array(&key);
        r
    }

    /// An unseeded generator (random.Random()): seeded from the clock and the process (not reproducible).
    pub fn unseeded() -> PyRandom {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        PyRandom::new((t ^ u128::from(std::process::id()) << 64) as i128)
    }

    fn init_genrand(&mut self, s: u32) {
        self.mt[0] = s;
        for i in 1..624 {
            let prev = self.mt[i - 1];
            self.mt[i] = 1_812_433_253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        self.index = 624;
    }

    fn init_by_array(&mut self, key: &[u32]) {
        self.init_genrand(19_650_218);
        let (mut i, mut j) = (1usize, 0usize);
        let n = 624usize;
        let mut k = n.max(key.len());
        while k > 0 {
            let prev = self.mt[i - 1];
            self.mt[i] = (self.mt[i] ^ (prev ^ (prev >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= n {
                self.mt[0] = self.mt[n - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
            k -= 1;
        }
        k = n - 1;
        while k > 0 {
            let prev = self.mt[i - 1];
            self.mt[i] = (self.mt[i] ^ (prev ^ (prev >> 30)).wrapping_mul(1_566_083_941))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= n {
                self.mt[0] = self.mt[n - 1];
                i = 1;
            }
            k -= 1;
        }
        self.mt[0] = 0x8000_0000;
        self.index = 624;
    }

    fn next_u32(&mut self) -> u32 {
        if self.index >= 624 {
            for kk in 0..624 {
                let y = (self.mt[kk] & 0x8000_0000) | (self.mt[(kk + 1) % 624] & 0x7FFF_FFFF);
                let mut v = self.mt[(kk + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    v ^= 0x9908_B0DF;
                }
                self.mt[kk] = v;
            }
            self.index = 0;
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^= y >> 18;
        y
    }

    /// random.getrandbits(k) for 0 < k <= 32.
    fn getrandbits32(&mut self, k: u32) -> u64 {
        u64::from(self.next_u32() >> (32 - k))
    }

    /// random._randbelow_with_getrandbits(n): k = n.bit_length(), draw k bits until below n.
    pub fn randbelow(&mut self, n: i64) -> i64 {
        if n <= 0 {
            return 0;
        }
        let k = 64 - (n as u64).leading_zeros();
        loop {
            let r = if k <= 32 {
                self.getrandbits32(k)
            } else {
                // getrandbits(k > 32): 32-bit words, least significant first, the last one shifted
                let mut words = Vec::new();
                let mut left = k;
                while left > 0 {
                    let take = left.min(32);
                    words.push(self.getrandbits32(take));
                    left -= take;
                }
                words
                    .iter()
                    .enumerate()
                    .fold(0u64, |acc, (i, w)| acc | (w << (32 * i)))
            };
            if (r as i64) < n {
                return r as i64;
            }
        }
    }

    /// random.randrange(n).
    pub fn randrange(&mut self, n: i64) -> i64 {
        self.randbelow(n)
    }

    /// random.randint(a, b).
    pub fn randint(&mut self, a: i64, b: i64) -> i64 {
        a + self.randbelow(b - a + 1)
    }

    /// random.uniform(a, b).
    pub fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }

    /// random.choices(population, weights)[0] (k = 1): bisect over the cumulative weights.
    pub fn choice_weighted(&mut self, weights: &[f64]) -> usize {
        let mut cum = Vec::with_capacity(weights.len());
        let mut t = 0.0;
        for w in weights {
            t += w;
            cum.push(t);
        }
        if cum.is_empty() {
            return 0;
        }
        let x = self.random() * t;
        let hi = cum.len() - 1;
        cum[..hi].iter().position(|c| x < *c).unwrap_or(hi)
    }

    /// random.random(): a double in [0, 1) with 53 random bits.
    pub fn random(&mut self) -> f64 {
        let a = f64::from(self.next_u32() >> 5);
        let b = f64::from(self.next_u32() >> 6);
        (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_cpython() {
        // python3 -c "import random; r=random.Random(12345); print([r.random() for _ in range(3)])"
        let mut r = PyRandom::new(12345);
        assert_eq!(r.random(), 0.41661987254534116);
        assert_eq!(r.random(), 0.010169169457068361);
        assert_eq!(r.random(), 0.8252065092537432);
        let mut z = PyRandom::new(0);
        assert_eq!(z.random(), 0.8444218515250481);
        let mut big = PyRandom::new(1 << 40);
        assert_eq!(big.random(), 0.1036394562812375);
    }

    #[test]
    fn integers_match_cpython() {
        // python3 -c "import random; r=random.Random(7); print([r.randint(1, 6) for _ in range(5)], r.randrange(256), r.uniform(0.2, 0.8))"
        let mut r = PyRandom::new(7);
        let v: Vec<i64> = (0..5).map(|_| r.randint(1, 6)).collect();
        assert_eq!(v, vec![3, 2, 4, 6, 1]);
        assert_eq!(r.randrange(256), 37);
        assert_eq!(r.uniform(0.2, 0.8), 0.6927645751947851);
    }
}
