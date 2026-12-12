//! A seeded random source for the sandbox's draws ("pick", groups). The Python used an unseeded `random.Random()`; here the
//! seed is part of the instance's state (FeatureCtx.seed), so an instance replays the same draws (frontier-instance rule: no
//! RNG without a seed in the state).

#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    /// SplitMix64.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// [0, 1)
    pub fn random(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// 0..n (n > 0)
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next_u64() % n as u64) as usize
    }

    /// `randint(lo, hi)` inclusive.
    pub fn randint(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        lo + self.below((hi - lo + 1) as usize) as i64
    }

    /// `sorted(rng.sample(range(n), k))`: k distinct indices of 0..n, ascending.
    pub fn sample(&mut self, n: usize, k: usize) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..n).collect();
        let k = k.min(n);
        for i in 0..k {
            let j = i + self.below(n - i);
            idx.swap(i, j);
        }
        let mut out = idx[..k].to_vec();
        out.sort_unstable();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_distinct() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        assert_eq!(a.next_u64(), b.next_u64());
        let s = a.sample(10, 4);
        assert_eq!(s.len(), 4);
        assert!(s.windows(2).all(|w| w[0] < w[1]));
        assert!((0..1000).all(|_| (3..=5).contains(&a.randint(3, 5))));
    }
}

/// CPython's `random.Random(seed)` (MT19937, `init_by_array` of the seed's 32-bit words), for handlers whose draws a parity test
/// replays: `random()` and `uniform(a, b)` give the Python's exact values.
#[derive(Clone, Debug)]
pub struct PyRandom {
    mt: Box<[u32; 624]>,
    i: usize,
}

impl PyRandom {
    pub fn new(seed: u64) -> PyRandom {
        let mut r = PyRandom {
            mt: Box::new([0; 624]),
            i: 624,
        };
        r.init_genrand(19_650_218);
        let key: Vec<u32> = if seed >> 32 == 0 {
            vec![seed as u32]
        } else {
            vec![seed as u32, (seed >> 32) as u32]
        };
        let (mut i, mut j) = (1usize, 0usize);
        let n = 624usize;
        for _ in 0..n.max(key.len()) {
            let prev = r.mt[i - 1] ^ (r.mt[i - 1] >> 30);
            r.mt[i] = (r.mt[i] ^ prev.wrapping_mul(1_664_525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= n {
                r.mt[0] = r.mt[n - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..n - 1 {
            let prev = r.mt[i - 1] ^ (r.mt[i - 1] >> 30);
            r.mt[i] = (r.mt[i] ^ prev.wrapping_mul(1_566_083_941)).wrapping_sub(i as u32);
            i += 1;
            if i >= n {
                r.mt[0] = r.mt[n - 1];
                i = 1;
            }
        }
        r.mt[0] = 0x8000_0000;
        r
    }

    fn init_genrand(&mut self, s: u32) {
        self.mt[0] = s;
        for i in 1..624 {
            let prev = self.mt[i - 1] ^ (self.mt[i - 1] >> 30);
            self.mt[i] = 1_812_433_253u32.wrapping_mul(prev).wrapping_add(i as u32);
        }
        self.i = 624;
    }

    fn next_u32(&mut self) -> u32 {
        if self.i >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x8000_0000) | (self.mt[(k + 1) % 624] & 0x7FFF_FFFF);
                let mut v = self.mt[(k + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    v ^= 0x9908_B0DF;
                }
                self.mt[k] = v;
            }
            self.i = 0;
        }
        let mut y = self.mt[self.i];
        self.i += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^ (y >> 18)
    }

    /// `random()`: 53 bits in [0, 1)
    pub fn random(&mut self) -> f64 {
        let a = (self.next_u32() >> 5) as f64;
        let b = (self.next_u32() >> 6) as f64;
        (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// `getrandbits(k)` for k in 1..=32
    pub fn getrandbits(&mut self, k: u32) -> u32 {
        self.next_u32() >> (32 - k.clamp(1, 32))
    }

    /// `_randbelow(n)` (`_randbelow_with_getrandbits`): uniform in 0..n, n >= 1
    pub fn randbelow(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let k = usize::BITS - n.leading_zeros();
        for _ in 0..10_000 {
            let r = self.getrandbits(k) as usize;
            if r < n {
                return r;
            }
        }
        0
    }

    /// `shuffle(x)`: Fisher-Yates from the end with `_randbelow`
    pub fn shuffle<T>(&mut self, x: &mut [T]) {
        for i in (1..x.len()).rev() {
            let j = self.randbelow(i + 1);
            x.swap(i, j);
        }
    }

    /// `sample(population, k)` (CPython 3.10): the pool method for small populations (n <= 21 + 4 ** ceil(log4(3k)) for k > 5),
    /// else the selected-set method. -> the chosen elements in draw order.
    pub fn sample<T: Clone>(&mut self, population: &[T], k: usize) -> Vec<T> {
        let n = population.len();
        let k = k.min(n);
        let mut setsize = 21usize;
        if k > 5 {
            let e = ((k * 3) as f64).log(4.0).ceil() as u32;
            setsize += 4usize.pow(e);
        }
        let mut out = Vec::with_capacity(k);
        if n <= setsize {
            let mut pool = population.to_vec();
            for i in 0..k {
                let j = self.randbelow(n - i);
                out.push(pool[j].clone());
                pool[j] = pool[n - i - 1].clone();
            }
        } else {
            let mut selected = std::collections::BTreeSet::new();
            for _ in 0..k {
                let mut j = self.randbelow(n);
                while selected.contains(&j) {
                    j = self.randbelow(n);
                }
                selected.insert(j);
                out.push(population[j].clone());
            }
        }
        out
    }

    /// `uniform(a, b)` = a + (b - a) * random()
    pub fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }
}

#[cfg(test)]
mod py_tests {
    use super::PyRandom;

    #[test]
    fn python_random_values() {
        // python3 -c "import random; r = random.Random(22); print([r.random() for _ in range(3)])"
        let mut r = PyRandom::new(22);
        let want = [0.9582093798172728, 0.1403685900763948, 0.02361614713882554];
        for w in want {
            assert_eq!(r.random(), w);
        }
    }

    const PY_SAMPLE: [&[i64]; 8] = [
        &[3, 4, 6],
        &[2, 3, 4],
        &[1, 3, 4, 6, 7],
        &[1, 2, 3, 6, 7],
        &[1, 2, 3, 4, 5, 6, 7],
        &[1, 2, 3, 4, 5, 6, 7],
        &[2, 3, 6],
        &[3, 4],
    ];

    #[test]
    fn python_sample() {
        // python3 -c "import random; r = random.Random(16); print([sorted(r.sample(range(1, 8), k)) for k in (3, 3, 5, 5, 7, 7, 3, 2)])"
        let mut r = PyRandom::new(16);
        let pop: Vec<i64> = (1..8).collect();
        let got: Vec<Vec<i64>> = [3, 3, 5, 5, 7, 7, 3, 2]
            .into_iter()
            .map(|k| {
                let mut s = r.sample(&pop, k);
                s.sort();
                s
            })
            .collect();
        assert_eq!(
            got,
            PY_SAMPLE.iter().map(|s| s.to_vec()).collect::<Vec<_>>()
        );
    }
}
