//! 재현 가능한 난수 (SplitMix64).
//!
//! 같은 시드면 같은 테스트셋이 나와야 해서, 외부 크레이트 없이 간단한 생성기를 쓴다.
//! 통계적 품질은 테스트셋 표본 추출에 충분하다.

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// `0..n` 사이의 수. `n`은 0보다 커야 한다.
    pub fn below(&mut self, n: usize) -> usize {
        assert!(n > 0);
        // n이 작아서 나머지 연산의 치우침은 무시할 만하다.
        (self.next_u64() % n as u64) as usize
    }

    /// `lo..=hi` 사이의 수.
    pub fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + self.below((hi - lo + 1) as usize) as u32
    }

    /// `0..len`에서 서로 다른 번호 `count`개를 뽑는다 (부분 Fisher–Yates).
    pub fn sample_indices(&mut self, len: usize, count: usize) -> Vec<usize> {
        let count = count.min(len);
        let mut pool: Vec<usize> = (0..len).collect();
        for i in 0..count {
            let j = i + self.below(len - i);
            pool.swap(i, j);
        }
        pool.truncate(count);
        pool
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        let a: Vec<u64> = (0..5)
            .map({
                let mut r = Rng::new(42);
                move |_| r.next_u64()
            })
            .collect();
        let b: Vec<u64> = (0..5)
            .map({
                let mut r = Rng::new(42);
                move |_| r.next_u64()
            })
            .collect();
        assert_eq!(a, b);
        assert_ne!(Rng::new(1).next_u64(), Rng::new(2).next_u64());
    }

    #[test]
    fn samples_distinct_indices() {
        let mut picked = Rng::new(7).sample_indices(100, 30);
        assert_eq!(picked.len(), 30);
        picked.sort_unstable();
        picked.dedup();
        assert_eq!(picked.len(), 30);
        assert!(picked.iter().all(|&i| i < 100));
        assert_eq!(Rng::new(7).sample_indices(3, 10).len(), 3);
    }
}
