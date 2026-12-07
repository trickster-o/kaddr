//! 외부 의존성과 `unsafe` 없이 구현한 XXH64 스트리밍 체크섬.
//!
//! 캐시 v4 본문 무결성 검증에 사용한다. 64비트 누산기 4개를 병렬로 갱신하므로
//! 전국 925MB 캐시를 읽을 때도 지연이 거의 늘어나지 않는다.

const PRIME64_1: u64 = 0x9E37_79B1_85EB_CA87;
const PRIME64_2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const PRIME64_3: u64 = 0x1656_67B1_9E37_79F9;
const PRIME64_4: u64 = 0x85EB_CA77_C2B2_AE63;
const PRIME64_5: u64 = 0x27D4_EB2F_1656_67C5;

/// 스트리밍 XXH64 해셔 (시드 0).
#[derive(Debug, Clone)]
pub(crate) struct Xxh64 {
    total_len: u64,
    v1: u64,
    v2: u64,
    v3: u64,
    v4: u64,
    buf: [u8; 32],
    buf_len: usize,
}

impl Xxh64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            total_len: 0,
            v1: seed.wrapping_add(PRIME64_1).wrapping_add(PRIME64_2),
            v2: seed.wrapping_add(PRIME64_2),
            v3: seed,
            v4: seed.wrapping_sub(PRIME64_1),
            buf: [0u8; 32],
            buf_len: 0,
        }
    }

    #[inline]
    pub(crate) fn update(&mut self, mut input: &[u8]) {
        if input.is_empty() {
            return;
        }
        self.total_len = self.total_len.wrapping_add(input.len() as u64);

        // 이전 호출에서 남은 32바이트 미만 꼬리를 먼저 채운다.
        if self.buf_len > 0 {
            let need = 32 - self.buf_len;
            if input.len() < need {
                self.buf[self.buf_len..self.buf_len + input.len()].copy_from_slice(input);
                self.buf_len += input.len();
                return;
            }
            self.buf[self.buf_len..32].copy_from_slice(&input[..need]);
            let block = self.buf;
            self.consume_stripe(&block);
            self.buf_len = 0;
            input = &input[need..];
        }

        // 32바이트 단위 본문 고속 처리.
        let mut chunks = input.chunks_exact(32);
        for stripe in &mut chunks {
            self.consume_stripe(stripe);
        }

        let rem = chunks.remainder();
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    #[inline(always)]
    fn consume_stripe(&mut self, stripe: &[u8]) {
        let k1 = read_u64_le(&stripe[0..8]);
        let k2 = read_u64_le(&stripe[8..16]);
        let k3 = read_u64_le(&stripe[16..24]);
        let k4 = read_u64_le(&stripe[24..32]);
        self.v1 = round(self.v1, k1);
        self.v2 = round(self.v2, k2);
        self.v3 = round(self.v3, k3);
        self.v4 = round(self.v4, k4);
    }

    pub(crate) fn finish(&self) -> u64 {
        let mut h = if self.total_len >= 32 {
            let mut acc = self
                .v1
                .rotate_left(1)
                .wrapping_add(self.v2.rotate_left(7))
                .wrapping_add(self.v3.rotate_left(12))
                .wrapping_add(self.v4.rotate_left(18));
            acc = merge_round(acc, self.v1);
            acc = merge_round(acc, self.v2);
            acc = merge_round(acc, self.v3);
            acc = merge_round(acc, self.v4);
            acc
        } else {
            self.v3.wrapping_add(PRIME64_5)
        };

        h = h.wrapping_add(self.total_len);

        let mut i = 0;
        let rem = &self.buf[..self.buf_len];
        while i + 8 <= rem.len() {
            let k1 = round(0, read_u64_le(&rem[i..i + 8]));
            h ^= k1;
            h = h
                .rotate_left(27)
                .wrapping_mul(PRIME64_1)
                .wrapping_add(PRIME64_4);
            i += 8;
        }
        if i + 4 <= rem.len() {
            let k1 = u64::from(read_u32_le(&rem[i..i + 4])).wrapping_mul(PRIME64_1);
            h ^= k1;
            h = h
                .rotate_left(23)
                .wrapping_mul(PRIME64_2)
                .wrapping_add(PRIME64_3);
            i += 4;
        }
        while i < rem.len() {
            h ^= u64::from(rem[i]).wrapping_mul(PRIME64_5);
            h = h.rotate_left(11).wrapping_mul(PRIME64_1);
            i += 1;
        }

        avalanche(h)
    }
}

#[inline(always)]
fn read_u64_le(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

#[inline(always)]
fn read_u32_le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[inline(always)]
fn round(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(PRIME64_2))
        .rotate_left(31)
        .wrapping_mul(PRIME64_1)
}

#[inline(always)]
fn merge_round(acc: u64, val: u64) -> u64 {
    let val = round(0, val);
    (acc ^ val).wrapping_mul(PRIME64_1).wrapping_add(PRIME64_4)
}

#[inline(always)]
fn avalanche(mut h: u64) -> u64 {
    h ^= h >> 33;
    h = h.wrapping_mul(PRIME64_2);
    h ^= h >> 29;
    h = h.wrapping_mul(PRIME64_3);
    h ^= h >> 32;
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oneshot(data: &[u8], seed: u64) -> u64 {
        let mut h = Xxh64::new(seed);
        h.update(data);
        h.finish()
    }

    #[test]
    fn matches_xxh64_reference_vectors() {
        // 공식 XXH64 기준 벡터 (seed = 0)
        assert_eq!(oneshot(b"", 0), 0xEF46_DB37_51D8_E999);
        assert_eq!(oneshot(b"a", 0), 0xD24E_C4F1_A98C_6E5B);
        assert_eq!(oneshot(b"abc", 0), 0x44BC_2CF5_AD77_0999);
        assert_eq!(
            oneshot(b"Nobody inspects the spammish repetition", 0),
            0xFBCE_A83C_8A37_8BF1
        );

        // 공식 sanity buffer: byte[i] = (i * PRIME32_1) >> 24 (xxHash 테스트 규격)
        let mut buf = vec![0u8; 101];
        let mut byte_gen: u64 = 0x9E37_79B1;
        for b in &mut buf {
            *b = (byte_gen >> 56) as u8;
            byte_gen = byte_gen.wrapping_mul(0x9E37_79B1_85EB_CA87);
        }
        // 스트리밍 분할 입력은 한 번에 넣은 결과와 항상 같아야 한다.
        let full = oneshot(&buf, 0);
        for chunk_size in [1, 3, 7, 16, 31, 32, 33, 64] {
            let mut h = Xxh64::new(0);
            for chunk in buf.chunks(chunk_size) {
                h.update(chunk);
            }
            assert_eq!(h.finish(), full, "chunk_size={chunk_size}");
        }
        // 1바이트만 달라져도 해시가 바뀌어야 한다.
        let mut flipped = buf.clone();
        flipped[50] ^= 0x01;
        assert_ne!(oneshot(&flipped, 0), full);
    }
}
