//! 문자열 풀: 같은 문자열을 한 번만 저장하고 번호([`Sym`])로 가리킨다.
//!
//! 주소DB에는 시도·시군구·도로명·건물명처럼 같은 문자열이 수백만 번 되풀이된다.
//! 행마다 `String`으로 들고 있으면 전국 데이터가 10GB를 넘어서, 문자열은 여기에 한 번만 둔다.
//!
//! 문자열은 버퍼 하나에 이어 붙이고 끝 위치만 기록한다. 문자열마다 따로 할당하지 않으므로
//! 문자열 하나에 드는 추가 메모리는 끝 위치(4바이트)와 해시 표 칸(4바이트 남짓)뿐이다.

/// 풀 안의 문자열 번호.
pub(crate) type Sym = u32;

/// 빈 문자열의 번호. 풀을 만들 때 먼저 넣는다.
pub(crate) const EMPTY: Sym = 0;

#[derive(Debug, Clone)]
pub(crate) struct StrPool {
    buf: String,
    /// `ends[i]`: `i`번 문자열이 끝나는 위치. 시작은 `ends[i - 1]` (0번은 0).
    ends: Vec<u32>,
    /// 열린 주소법 해시 표. 0은 빈 칸, 나머지는 `Sym + 1`. 길이는 2의 거듭제곱.
    table: Vec<u32>,
}

impl Default for StrPool {
    fn default() -> Self {
        let mut pool = StrPool {
            buf: String::new(),
            ends: Vec::new(),
            table: vec![0; 16],
        };
        let empty = pool.intern("");
        debug_assert_eq!(empty, EMPTY);
        pool
    }
}

impl StrPool {
    /// 저장한 문자열 수. 번호는 `0..len()`이다.
    pub(crate) fn len(&self) -> usize {
        self.ends.len()
    }

    /// 번호의 문자열.
    pub(crate) fn get(&self, sym: Sym) -> &str {
        let i = sym as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.buf[start..self.ends[i] as usize]
    }

    /// 이미 저장한 문자열의 번호. 없으면 `None`.
    pub(crate) fn lookup(&self, s: &str) -> Option<Sym> {
        self.find(s).ok()
    }

    /// 문자열의 번호. 처음 보는 문자열이면 저장한다.
    pub(crate) fn intern(&mut self, s: &str) -> Sym {
        let slot = match self.find(s) {
            Ok(sym) => return sym,
            Err(slot) => slot,
        };
        let sym = Sym::try_from(self.ends.len()).expect("문자열은 40억 개를 넘지 않는다");
        self.buf.push_str(s);
        self.ends
            .push(u32::try_from(self.buf.len()).expect("문자열 풀은 4GB를 넘지 않는다"));
        self.table[slot] = sym + 1;
        // 표가 3/4 넘게 차면 두 배로 늘린다.
        if self.ends.len() * 4 > self.table.len() * 3 {
            self.grow();
        }
        sym
    }

    /// 적재가 끝난 뒤 남는 용량을 돌려준다.
    pub(crate) fn shrink_to_fit(&mut self) {
        self.buf.shrink_to_fit();
        self.ends.shrink_to_fit();
    }

    pub(crate) fn raw_parts(&self) -> (&str, &[u32], &[u32]) {
        (&self.buf, &self.ends, &self.table)
    }

    /// 직렬화된 버퍼·끝 위치·해시 테이블을 검증하고 문자열 풀을 복원한다.
    pub(crate) fn from_raw_parts(buf: String, ends: Vec<u32>, table: Vec<u32>) -> Option<Self> {
        if ends.is_empty() || ends[0] != 0 {
            return None;
        }
        let mut prev = 0u32;
        for &end in &ends {
            if end < prev || !buf.is_char_boundary(end as usize) {
                return None;
            }
            prev = end;
        }
        if prev as usize != buf.len() {
            return None;
        }
        if table.len() < 16 || !table.len().is_power_of_two() {
            return None;
        }
        // intern()이 유지하는 최대 적재율(3/4)을 넘으면 grow() 시 무한 루프가 생길 수 있다.
        if (ends.len() as u64) * 4 > (table.len() as u64) * 3 {
            return None;
        }
        let max_val = ends.len();
        let mut has_empty = false;
        for &v in &table {
            if v == 0 {
                has_empty = true;
            } else if v as usize > max_val {
                return None;
            }
        }
        if !has_empty {
            return None;
        }
        Some(StrPool { buf, ends, table })
    }

    /// 있으면 `Ok(번호)`, 없으면 `Err(넣을 칸)`.
    fn find(&self, s: &str) -> Result<Sym, usize> {
        let mask = self.table.len() - 1;
        let mut slot = hash(s) as usize & mask;
        loop {
            match self.table[slot] {
                0 => return Err(slot),
                v if self.get(v - 1) == s => return Ok(v - 1),
                _ => slot = (slot + 1) & mask,
            }
        }
    }

    fn grow(&mut self) {
        let mut table = vec![0u32; self.table.len() * 2];
        let mask = table.len() - 1;
        for sym in 0..self.ends.len() {
            let sym = sym as Sym;
            let mut slot = hash(self.get(sym)) as usize & mask;
            while table[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            table[slot] = sym + 1;
        }
        self.table = table;
    }
}

/// 짧은 문자열용 해시. 8바이트씩 섞은 뒤 마지막에 비트를 고루 퍼뜨린다 (splitmix64 마무리).
fn hash(s: &str) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let bytes = s.as_bytes();
    let mut h = bytes.len() as u64;
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let word = u64::from_le_bytes(chunk.try_into().expect("8바이트"));
        h = (h.rotate_left(5) ^ word).wrapping_mul(K);
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut word = [0u8; 8];
        word[..rest.len()].copy_from_slice(rest);
        h = (h.rotate_left(5) ^ u64::from_le_bytes(word)).wrapping_mul(K);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_string_gets_same_number() {
        let mut pool = StrPool::default();
        let a = pool.intern("서울특별시");
        let b = pool.intern("종로구");
        assert_eq!(pool.intern("서울특별시"), a);
        assert_ne!(a, b);
        assert_eq!(pool.get(a), "서울특별시");
        assert_eq!(pool.get(b), "종로구");
        assert_eq!(pool.intern(""), EMPTY);
        assert_eq!(pool.get(EMPTY), "");
        assert_eq!(pool.lookup("종로구"), Some(b));
        assert_eq!(pool.lookup("중구"), None);
        assert_eq!(pool.len(), 3);
    }

    #[test]
    fn keeps_every_string_through_growth() {
        let mut pool = StrPool::default();
        let words: Vec<String> = (0..10_000).map(|i| format!("가상{i}로")).collect();
        let syms: Vec<Sym> = words.iter().map(|w| pool.intern(w)).collect();
        for (w, &sym) in words.iter().zip(&syms) {
            assert_eq!(pool.get(sym), w);
            assert_eq!(pool.lookup(w), Some(sym));
        }
        assert_eq!(pool.len(), words.len() + 1);
    }

    #[test]
    fn from_raw_parts_rejects_overloaded_table() {
        // 문자열 13개에 해시 테이블 16칸(13 * 4 > 16 * 3)이면 로드 시 거부해야 한다.
        let mut buf = String::new();
        let mut ends = vec![0u32];
        for i in 0..12 {
            buf.push_str(&format!("s{i}"));
            ends.push(buf.len() as u32);
        }
        let mut table = vec![0u32; 16];
        for (slot, val) in table.iter_mut().take(13).enumerate() {
            *val = (slot + 1) as u32;
        }
        assert!(StrPool::from_raw_parts(buf, ends, table).is_none());
    }
}
