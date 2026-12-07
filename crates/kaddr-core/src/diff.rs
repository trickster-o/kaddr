//! 주소DB 두 판 사이의 건물 변경 영향 비교 (`AddressDb::diff`).
//!
//! 도로명주소 관리번호(`addr_mgmt`) 정렬 배열을 선형 머지 스캔해, 전국 640만 건 규모에서도
//! 추가 해시 맵이나 행당 문자열 할당 없이 추가·폐지·변경 건수와 시도별 요약을 계산한다.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::db::{AddressDb, AddressEntry};

/// 시도별 갱신 영향 요약.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidoDiff {
    /// 시도명
    pub sido: String,
    /// 이전 DB의 유효 건물 수
    pub old_total: usize,
    /// 새 DB의 유효 건물 수
    pub new_total: usize,
    /// 새로 추가(또는 폐지에서 복원)된 건물 수
    pub added: usize,
    /// 폐지되거나 새 DB에서 빠진 건물 수
    pub abolished: usize,
    /// 관리번호는 같으나 도로명주소·건물명·우편번호·대표지번 등이 바뀐 건물 수
    pub changed: usize,
}

impl SidoDiff {
    /// 이 시도에 변경(추가·폐지·변경)이 하나라도 있는지.
    pub fn has_changes(&self) -> bool {
        self.added > 0 || self.abolished > 0 || self.changed > 0
    }
}

/// 이전 DB 대비 새 DB의 갱신 영향 요약.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DbDiff {
    pub old_base_date: Option<String>,
    pub new_base_date: Option<String>,
    /// 이전 DB의 유효(비폐지) 건물 수
    pub old_total: usize,
    /// 새 DB의 유효(비폐지) 건물 수
    pub new_total: usize,
    /// 추가된 건물 수 (관리번호 기준)
    pub added: usize,
    /// 폐지되거나 사라진 건물 수 (관리번호 기준)
    pub abolished: usize,
    /// 속성이 바뀐 건물 수 (관리번호 기준)
    pub changed: usize,
    /// 변경 없는 건물 수
    pub unchanged: usize,
    /// 시도별 요약 (시도명 가나다순)
    pub by_sido: Vec<SidoDiff>,
}

impl DbDiff {
    /// 변경(추가·폐지·변경)이 하나도 없는지.
    pub fn is_empty(&self) -> bool {
        self.added == 0 && self.abolished == 0 && self.changed == 0
    }
}

impl AddressDb {
    /// 현재 DB(`self`)를 기준으로 새 DB(`next`)로 바꿨을 때의 건물 추가·폐지·변경 영향을 계산한다.
    pub fn diff(&self, next: &AddressDb) -> DbDiff {
        let old_order = self.mgmt_order();
        let new_order = next.mgmt_order();

        let mut diff = DbDiff {
            old_base_date: self.base_date().map(str::to_owned),
            new_base_date: next.base_date().map(str::to_owned),
            ..DbDiff::default()
        };

        let mut sido_slots: HashMap<String, usize> = HashMap::new();
        let mut by_sido: Vec<SidoDiff> = Vec::new();
        // 행마다 String을 할당하지 않기 위해 최근 시도 키를 &str로 조회한다.
        let mut sido_idx_cache: HashMap<&str, usize> = HashMap::new();

        let mut oi = 0usize;
        let mut ni = 0usize;

        while oi < old_order.len() || ni < new_order.len() {
            let old_key = old_order.get(oi).map(|&row| self.addr_mgmt[row as usize]);
            let new_key = new_order.get(ni).map(|&row| next.addr_mgmt[row as usize]);

            let (old_entry, new_entry) = match (old_key, new_key) {
                (Some(ok), Some(nk)) => match ok.cmp(&nk) {
                    Ordering::Less => {
                        let row = old_order[oi];
                        oi = advance_same_key(&self.addr_mgmt, old_order, oi, ok);
                        (self.active_entry_at(row), None)
                    }
                    Ordering::Greater => {
                        let row = new_order[ni];
                        ni = advance_same_key(&next.addr_mgmt, new_order, ni, nk);
                        (None, next.active_entry_at(row))
                    }
                    Ordering::Equal => {
                        let orow = old_order[oi];
                        let nrow = new_order[ni];
                        oi = advance_same_key(&self.addr_mgmt, old_order, oi, ok);
                        ni = advance_same_key(&next.addr_mgmt, new_order, ni, nk);
                        (self.active_entry_at(orow), next.active_entry_at(nrow))
                    }
                },
                (Some(ok), None) => {
                    let row = old_order[oi];
                    oi = advance_same_key(&self.addr_mgmt, old_order, oi, ok);
                    (self.active_entry_at(row), None)
                }
                (None, Some(nk)) => {
                    let row = new_order[ni];
                    ni = advance_same_key(&next.addr_mgmt, new_order, ni, nk);
                    (None, next.active_entry_at(row))
                }
                (None, None) => break,
            };

            match (old_entry, new_entry) {
                (None, None) => {}
                (None, Some(n)) => {
                    diff.new_total += 1;
                    diff.added += 1;
                    let idx =
                        sido_slot(n.sido(), &mut sido_idx_cache, &mut sido_slots, &mut by_sido);
                    by_sido[idx].new_total += 1;
                    by_sido[idx].added += 1;
                }
                (Some(o), None) => {
                    diff.old_total += 1;
                    diff.abolished += 1;
                    let idx =
                        sido_slot(o.sido(), &mut sido_idx_cache, &mut sido_slots, &mut by_sido);
                    by_sido[idx].old_total += 1;
                    by_sido[idx].abolished += 1;
                }
                (Some(o), Some(n)) => {
                    diff.old_total += 1;
                    diff.new_total += 1;
                    let o_idx =
                        sido_slot(o.sido(), &mut sido_idx_cache, &mut sido_slots, &mut by_sido);
                    by_sido[o_idx].old_total += 1;
                    let n_idx = if o.sido() == n.sido() {
                        o_idx
                    } else {
                        sido_slot(n.sido(), &mut sido_idx_cache, &mut sido_slots, &mut by_sido)
                    };
                    by_sido[n_idx].new_total += 1;

                    if building_changed(o, n) {
                        diff.changed += 1;
                        by_sido[n_idx].changed += 1;
                    } else {
                        diff.unchanged += 1;
                    }
                }
            }
        }

        by_sido.sort_by(|a, b| a.sido.cmp(&b.sido));
        diff.by_sido = by_sido;
        diff
    }

    fn active_entry_at(&self, row: u32) -> Option<AddressEntry<'_>> {
        if self.addrs[row as usize].abolished {
            return None;
        }
        self.entry_at(row)
    }
}

/// 같은 관리번호가 중복돼 있으면 첫 행만 쓰고 나머지는 건너뛴다 (`AddressDb::get`과 같은 규칙).
#[inline]
fn advance_same_key(mgmt: &[u128], order: &[u32], mut idx: usize, key: u128) -> usize {
    idx += 1;
    while idx < order.len() && mgmt[order[idx] as usize] == key {
        idx += 1;
    }
    idx
}

#[inline]
fn sido_slot<'a>(
    sido: &'a str,
    fast_cache: &mut HashMap<&'a str, usize>,
    owned_map: &mut HashMap<String, usize>,
    slots: &mut Vec<SidoDiff>,
) -> usize {
    if let Some(&idx) = fast_cache.get(sido) {
        return idx;
    }
    let idx = if let Some(&existing) = owned_map.get(sido) {
        existing
    } else {
        let idx = slots.len();
        slots.push(SidoDiff {
            sido: sido.to_owned(),
            ..SidoDiff::default()
        });
        owned_map.insert(sido.to_owned(), idx);
        idx
    };
    fast_cache.insert(sido, idx);
    idx
}

/// 두 유효 건물 레코드의 주요 속성(도로명주소·우편번호·건물명·행정동·대표지번)이 달라졌는지 비교한다.
#[inline]
fn building_changed(a: AddressEntry<'_>, b: AddressEntry<'_>) -> bool {
    a.main_no() != b.main_no()
        || a.sub_no() != b.sub_no()
        || a.level() != b.level()
        || a.emd_kind() != b.emd_kind()
        || a.is_apartment() != b.is_apartment()
        || a.postal_code() != b.postal_code()
        || a.road_name() != b.road_name()
        || a.sido() != b.sido()
        || a.sigungu() != b.sigungu()
        || a.emd_name() != b.emd_name()
        || a.building_name() != b.building_name()
        || a.building_name_registry() != b.building_name_registry()
        || a.admin_dong_name() != b.admin_dong_name()
        || a.representative_jibun() != b.representative_jibun()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_from(base_date: &str, roads: &str, addrs: &str, jibuns: &str, extras: &str) -> AddressDb {
        let mut db = AddressDb::new();
        db.add_text(roads, "road_code.txt").unwrap();
        db.add_text(addrs, "address.txt").unwrap();
        db.add_text(jibuns, "jibun.txt").unwrap();
        db.add_text(extras, "extra.txt").unwrap();
        db.set_base_date(Some(base_date.to_owned()));
        db.build_index();
        db
    }

    #[test]
    fn diff_classifies_added_abolished_changed_and_unchanged_by_sido() {
        let roads = "\
910001000001|은하로|Eunha-ro|01|가상특별시|Gasang|가상구|Gasang-gu|별빛동|Byeolbit-dong|1|101|0||||\n\
920001000001|들꽃로|Deulkkot-ro|01|누리도|Nuri-do|누리군|Nuri-gun|새솔읍|Saesol-eup|0|250|0||||\n";

        let prev = db_from(
            "2026-10-31",
            roads,
            "9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
             9100010100100020000000001|910001000001|01|0|20|0|91002||||0\n\
             9200025000100010000000001|920001000001|01|0|5|0|92001||||0\n",
            "9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|0|1\n\
             9100010100100020000000001|1|9100010100|가상특별시|가상구|별빛동||0|20|0|1\n\
             9200025000100010000000001|1|9200025021|누리도|누리군|새솔읍|초록리|0|50|0|1\n",
            "9100010100100010000000001|9100051000|별빛1동|91001||||은하빌딩|0\n\
             9100010100100020000000001|9100051000|별빛1동|91002||||구상가|0\n\
             9200025000100010000000001|9200025000|새솔읍|92001||||새솔회관|0\n",
        );

        let next = db_from(
            "2026-11-30",
            roads,
            // 1번: 그대로(유지), 2번: 우편번호·대표지번 변경, 3번: 누리도 폐지, 4번: 가상특별시 추가
            "9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
             9100010100100020000000001|910001000001|01|0|20|0|91099||||0\n\
             9200025000100010000000001|920001000001|01|0|5|0|92001|63|20261110||0\n\
             9100010100100040000000001|910001000001|01|0|40|0|91004||||0\n",
            "9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|0|1\n\
             9100010100100020000000001|1|9100010100|가상특별시|가상구|별빛동||0|20|1|1\n\
             9200025000100010000000001|1|9200025021|누리도|누리군|새솔읍|초록리|0|50|0|1\n\
             9100010100100040000000001|1|9100010100|가상특별시|가상구|별빛동||0|40|0|1\n",
            "9100010100100010000000001|9100051000|별빛1동|91001||||은하빌딩|0\n\
             9100010100100020000000001|9100051000|별빛1동|91099||||구상가|0\n\
             9200025000100010000000001|9200025000|새솔읍|92001||||새솔회관|0\n\
             9100010100100040000000001|9100051000|별빛1동|91004||||별빛도서관|0\n",
        );

        let d = prev.diff(&next);
        assert_eq!(d.old_base_date.as_deref(), Some("2026-10-31"));
        assert_eq!(d.new_base_date.as_deref(), Some("2026-11-30"));
        assert_eq!(d.old_total, 3);
        assert_eq!(d.new_total, 3);
        assert_eq!(d.added, 1);
        assert_eq!(d.abolished, 1);
        assert_eq!(d.changed, 1);
        assert_eq!(d.unchanged, 1);
        assert_eq!(d.old_total, d.unchanged + d.changed + d.abolished);
        assert_eq!(d.new_total, d.unchanged + d.changed + d.added);

        // 같은 DB끼리 비교하면 변경이 0이어야 한다.
        let same = prev.diff(&prev);
        assert!(same.is_empty());
        assert_eq!(same.unchanged, 3);
    }
}
