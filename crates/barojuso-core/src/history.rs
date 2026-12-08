//! 주소DB 판 사이에 바뀐 도로명주소의 기록과, 옛 도로명주소로 다시 찾기.
//!
//! 주소DB 전체분에는 변경 이력이 들어 있지 않다(변경사유코드·변경전 도로명주소가 비어 있다). 그래서 판을
//! 바꿀 때 이전 판과 새 판을 관리번호로 맞춰 보고, 도로명주소(시도·시군구·도로명·지하여부·건물번호)가
//! 바뀌었거나 새 판에서 없어진 건물의 **옛 주소**를 기록해 둔다([`AddressDb::address_changes`]).
//!
//! 검색이 도로명주소로 건물을 찾지 못하면, 입력의 도로명과 건물번호가 기록의 옛 주소와 같은지 본다. 같으면
//! 그 부분을 지금 주소로 바꿔 다시 찾고, 다시 찾은 건물이 기록의 관리번호와 같을 때만 확정한다
//! ([`Code::OldAddress`]). 관리번호는 건물이 없어지기 전까지 바뀌지 않으므로, 옛 주소를 쓰던 고객 주소록도
//! 지금 건물로 이어진다.

use std::collections::HashMap;

use crate::db::{AddressDb, mgmt_key};
use crate::model::BuildingLevel;
use crate::search::{Code, MatchResult, Status};

/// 바뀌거나 없어진 건물의 옛 도로명주소 한 건.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AddressChange {
    /// 이 주소가 쓰이지 않게 된 주소DB의 기준일 (새 판의 기준일, 모르면 빈 문자열)
    pub changed_on: String,
    /// 건물관리번호(도로명주소 관리번호, 25자리)
    pub mgmt_no: String,
    /// 옛 시도명
    pub sido: String,
    /// 옛 시군구명 (세종특별자치시처럼 없으면 빈 문자열)
    pub sigungu: String,
    /// 옛 도로명
    pub road_name: String,
    /// 옛 지하여부
    pub level: BuildingLevel,
    /// 옛 건물본번
    pub main_no: u32,
    /// 옛 건물부번 (없으면 0)
    pub sub_no: u32,
}

impl AddressChange {
    /// 도로명과 건물번호 (`동탄대로 100`, `은하로 지하7-1`).
    pub fn road_and_number(&self) -> String {
        number_text(&self.road_name, self.level, self.main_no, self.sub_no)
    }

    fn same_address(&self, other: &AddressChange) -> bool {
        self.mgmt_no == other.mgmt_no
            && self.sido == other.sido
            && self.sigungu == other.sigungu
            && self.road_name == other.road_name
            && self.level == other.level
            && self.main_no == other.main_no
            && self.sub_no == other.sub_no
    }
}

fn number_text(road: &str, level: BuildingLevel, main_no: u32, sub_no: u32) -> String {
    let mut out = format!("{road} {}{main_no}", level.label());
    if sub_no > 0 {
        out.push_str(&format!("-{sub_no}"));
    }
    out
}

fn level_code(level: BuildingLevel) -> &'static str {
    match level {
        BuildingLevel::Ground => "0",
        BuildingLevel::Underground => "1",
        BuildingLevel::Aerial => "2",
        BuildingLevel::Water => "3",
    }
}

fn level_from_code(code: &str) -> Option<BuildingLevel> {
    Some(match code {
        "0" => BuildingLevel::Ground,
        "1" => BuildingLevel::Underground,
        "2" => BuildingLevel::Aerial,
        "3" => BuildingLevel::Water,
        _ => return None,
    })
}

/// 옛 도로명주소 기록 전체. 도로명으로 찾는 색인을 함께 둔다.
#[derive(Debug, Clone, Default)]
pub struct AddressHistory {
    changes: Vec<AddressChange>,
    by_road: HashMap<String, Vec<u32>>,
}

/// 기록 파일의 머리 줄.
pub const HISTORY_HEADER: &str =
    "기준일\t관리번호\t시도\t시군구\t도로명\t지하여부\t건물본번\t건물부번";

impl AddressHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// 기록 건수
    pub fn len(&self) -> usize {
        self.changes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// 기록 전체 (추가한 순서)
    pub fn changes(&self) -> &[AddressChange] {
        &self.changes
    }

    /// 기록을 더한다. 같은 건물의 같은 옛 주소가 이미 있으면 먼저 기록한 것을 남긴다. 더한 건수를 돌려준다.
    pub fn extend(&mut self, changes: impl IntoIterator<Item = AddressChange>) -> usize {
        let mut added = 0;
        for change in changes {
            let ids = self.by_road.entry(change.road_name.clone()).or_default();
            if ids
                .iter()
                .any(|&i| self.changes[i as usize].same_address(&change))
            {
                continue;
            }
            ids.push(self.changes.len() as u32);
            self.changes.push(change);
            added += 1;
        }
        added
    }

    /// 기록 파일(UTF-8 TSV, 머리 줄 [`HISTORY_HEADER`])을 읽는다. 형식이 틀린 줄이 있으면 그 줄 번호와 함께 오류를 돌려준다.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut history = Self::new();
        let mut changes = Vec::new();
        for (no, line) in text.lines().enumerate() {
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty()
                || (no == 0 && line.trim_start_matches('\u{feff}') == HISTORY_HEADER)
            {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            let bad = |what: &str| format!("{}번째 줄: {what}", no + 1);
            if f.len() != 8 {
                return Err(bad(&format!("칸이 8개여야 하는데 {}개입니다", f.len())));
            }
            if mgmt_key(f[1]).is_none() {
                return Err(bad("관리번호가 올바르지 않습니다"));
            }
            if f[4].is_empty() {
                return Err(bad("도로명이 비어 있습니다"));
            }
            let level = level_from_code(f[5]).ok_or_else(|| bad("지하여부가 올바르지 않습니다"))?;
            let main_no = f[6]
                .parse()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| bad("건물본번이 올바르지 않습니다"))?;
            let sub_no = f[7]
                .parse()
                .map_err(|_| bad("건물부번이 올바르지 않습니다"))?;
            changes.push(AddressChange {
                changed_on: f[0].to_owned(),
                mgmt_no: f[1].to_owned(),
                sido: f[2].to_owned(),
                sigungu: f[3].to_owned(),
                road_name: f[4].to_owned(),
                level,
                main_no,
                sub_no,
            });
        }
        history.extend(changes);
        Ok(history)
    }

    /// 기록 파일 내용(UTF-8 TSV). 머리 줄을 포함한다.
    pub fn to_tsv(&self) -> String {
        let mut out = String::with_capacity(64 + self.changes.len() * 80);
        out.push_str(HISTORY_HEADER);
        out.push('\n');
        for c in &self.changes {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                c.changed_on,
                c.mgmt_no,
                c.sido,
                c.sigungu,
                c.road_name,
                level_code(c.level),
                c.main_no,
                c.sub_no
            ));
        }
        out
    }

    fn on_road(&self, road: &str) -> impl Iterator<Item = &AddressChange> {
        self.by_road
            .get(road)
            .into_iter()
            .flatten()
            .map(|&i| &self.changes[i as usize])
    }
}

/// 입력에서 찾은 옛 도로명주소 한 곳: 바꿀 바이트 범위와 기록.
struct OldHit<'h> {
    start: usize,
    end: usize,
    change: &'h AddressChange,
}

/// 도로명 끝에 오는 말. 주소DB의 도로명은 모두 이 중 하나로 끝난다.
fn ends_like_road(name: &str) -> bool {
    ["로", "길", "거리", "고개"]
        .iter()
        .any(|s| name.ends_with(s))
}

/// `text`의 맨 앞에서 건물번호를 읽는다: 공백, 선택적 `지하`, 본번, 선택적 `-부번`.
/// (지하 여부, 본번, 부번, 읽은 바이트 수)
fn read_number(text: &str) -> Option<(bool, u32, u32, usize)> {
    let trimmed = text.trim_start();
    let mut at = text.len() - trimmed.len();
    let mut rest = trimmed;
    let underground = rest.starts_with("지하");
    if underground {
        rest = &rest["지하".len()..];
        at += "지하".len();
    }
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let n = digits(rest);
    if n == 0 {
        return None;
    }
    let main_no: u32 = rest[..n].parse().ok()?;
    at += n;
    rest = &rest[n..];
    let mut sub_no = 0;
    if let Some(after) = rest.strip_prefix('-') {
        let m = digits(after);
        if m > 0 {
            sub_no = after[..m].parse().ok()?;
            at += 1 + m;
            rest = &after[m..];
        }
    }
    // `100번길`처럼 번호 뒤에 도로명이 이어지면 건물번호가 아니다.
    if rest.starts_with(|c: char| c.is_ascii_digit() || c == '번' || c == '길' || c == '로') {
        return None;
    }
    Some((underground, main_no, sub_no, at))
}

impl AddressDb {
    /// 지금 DB(`self`, 이전 판)에서 새 판(`next`)으로 바꿀 때 쓰이지 않게 되는 도로명주소를 모은다.
    ///
    /// 관리번호가 같은데 시도·시군구·도로명·지하여부·건물번호가 바뀐 건물과, 새 판에서 없어지거나 폐지된
    /// 건물의 이전 판 주소다. 건물명·우편번호·지번만 바뀐 건물은 넣지 않는다.
    pub fn address_changes(&self, next: &AddressDb) -> Vec<AddressChange> {
        let changed_on = next.base_date().unwrap_or_default().to_owned();
        let mut out = Vec::new();
        for (row, &key) in self.addr_mgmt.iter().enumerate() {
            let Some(old) = self.entry_at(row as u32) else {
                continue;
            };
            if old.is_abolished() {
                continue;
            }
            let now = next.entry_by_key(key).filter(|e| !e.is_abolished());
            let same = now.is_some_and(|n| {
                n.sido() == old.sido()
                    && n.sigungu() == old.sigungu()
                    && n.road_name() == old.road_name()
                    && n.level() == old.level()
                    && n.main_no() == old.main_no()
                    && n.sub_no() == old.sub_no()
            });
            if same {
                continue;
            }
            out.push(AddressChange {
                changed_on: changed_on.clone(),
                mgmt_no: old.mgmt_no(),
                sido: old.sido().to_owned(),
                sigungu: old.sigungu().to_owned(),
                road_name: old.road_name().to_owned(),
                level: old.level(),
                main_no: old.main_no(),
                sub_no: old.sub_no(),
            });
        }
        out
    }

    /// 옛 도로명주소 기록을 붙인다. 붙인 뒤에는 [`AddressDb::search`]가 도로명주소로 찾지 못한 입력을
    /// 기록으로 한 번 더 찾는다.
    pub fn set_history(&mut self, history: AddressHistory) {
        self.history = history;
    }

    /// 붙인 옛 도로명주소 기록.
    pub fn history(&self) -> &AddressHistory {
        &self.history
    }

    /// 입력에서 기록에 있는 옛 도로명 + 건물번호를 찾는다.
    fn old_hits(&self, input: &str) -> Vec<OldHit<'_>> {
        // 토큰의 (시작, 끝) 바이트 위치. 쉼표·공백으로 나눈다.
        let mut spans = Vec::new();
        let mut start = None;
        for (i, c) in input.char_indices() {
            if c.is_whitespace() || c == ',' {
                if let Some(s) = start.take() {
                    spans.push((s, i));
                }
            } else if start.is_none() {
                start = Some(i);
            }
        }
        if let Some(s) = start {
            spans.push((s, input.len()));
        }

        let mut hits = Vec::new();
        for (t, &(s, _)) in spans.iter().enumerate() {
            // 도로명은 토큰 하나(`동탄대로`, `동탄대로100`)이거나 띄어 쓴 두 토큰(`세종대로 23길`)이다.
            for len in 1..=2 {
                let Some(&(_, e)) = spans.get(t + len - 1) else {
                    break;
                };
                let written = &input[s..e];
                let compact: String = written.split_whitespace().collect();
                // 이름 끝 후보: 도로명 끝말 바로 뒤 위치마다 본다(`세종대로23길45` → `세종대로`, `세종대로23길`).
                for (cut, _) in compact
                    .char_indices()
                    .map(|(i, c)| (i + c.len_utf8(), c))
                    .filter(|&(i, _)| ends_like_road(&compact[..i]))
                {
                    let name = &compact[..cut];
                    if !self.history.by_road.contains_key(name) {
                        continue;
                    }
                    // 압축하기 전 입력에서 이름이 끝나는 위치를 찾는다(띄어 쓴 공백을 건너뛴다).
                    let mut seen = 0;
                    let mut name_end = s;
                    for (i, c) in input[s..e].char_indices() {
                        if c.is_whitespace() || c == ',' {
                            continue;
                        }
                        seen += c.len_utf8();
                        if seen == cut {
                            name_end = s + i + c.len_utf8();
                            break;
                        }
                    }
                    if seen != cut {
                        continue;
                    }
                    let Some((underground, main_no, sub_no, used)) =
                        read_number(&input[name_end..])
                    else {
                        continue;
                    };
                    for change in self.history.on_road(name) {
                        let level_ok = (change.level == BuildingLevel::Underground) == underground;
                        if level_ok && change.main_no == main_no && change.sub_no == sub_no {
                            hits.push(OldHit {
                                start: s,
                                end: name_end + used,
                                change,
                            });
                        }
                    }
                }
            }
        }
        hits
    }

    /// 도로명주소로 찾지 못했거나, 지금 없는 도로명을 오타로 보고 추측한 결과를 옛 도로명주소 기록으로
    /// 다시 찾는다. 바꿀 결과가 있으면 돌려준다.
    pub(crate) fn search_old_address<'a>(
        &'a self,
        input: &str,
        result: &MatchResult<'a>,
    ) -> Option<MatchResult<'a>> {
        let hits = self.old_hits(input);
        if hits.is_empty() {
            return None;
        }
        let mut confirmed: Vec<(MatchResult<'a>, &AddressChange, String)> = Vec::new();
        let mut gone: Vec<&AddressChange> = Vec::new();
        for hit in &hits {
            let change = hit.change;
            let Some(now) = self.get(&change.mgmt_no).filter(|e| !e.is_abolished()) else {
                gone.push(change);
                continue;
            };
            if confirmed
                .iter()
                .any(|(_, c, _)| c.mgmt_no == change.mgmt_no)
            {
                continue;
            }
            let new_text = number_text(now.road_name(), now.level(), now.main_no(), now.sub_no());
            let rewritten = format!("{}{}{}", &input[..hit.start], new_text, &input[hit.end..]);
            let (found, _) = self.search_plain(&rewritten);
            // 다시 찾은 건물이 기록의 건물과 같을 때만 받아들인다.
            let same = found.is_confirmed()
                && found
                    .confirmed()
                    .is_some_and(|e| e.mgmt_no() == change.mgmt_no);
            if same {
                confirmed.push((found, change, new_text));
            }
        }

        // 오타로 고쳐 읽은 결과보다 옛 도로명 기록이 맞는 결과를 앞세운다. 기록으로도 못 찾으면 그대로 둔다.
        if result.code == Code::CorrectedRoad && confirmed.len() != 1 {
            return None;
        }
        // 모호한 결과는 지금 없는 옛 도로명을 오타로 보고 여러 곳으로 추측한 경우에만 기록으로 바꾼다.
        // 옛 도로명이 지금도 쓰이면 지금 후보들이 맞는 답이다.
        if result.status == Status::Ambiguous
            && (confirmed.len() != 1
                || hits
                    .iter()
                    .any(|h| self.on_road(&h.change.road_name).next().is_some()))
        {
            return None;
        }
        match confirmed.len() {
            1 => {
                let (mut found, change, new_text) = confirmed.pop()?;
                let since = if change.changed_on.is_empty() {
                    String::new()
                } else {
                    format!(" ({} 기준 주소DB부터)", change.changed_on)
                };
                found.explanation.insert(
                    0,
                    format!(
                        "옛 도로명주소로 찾음: {} → {new_text}{since}",
                        change.road_and_number()
                    ),
                );
                found.code = Code::OldAddress;
                found.status = Status::Confirmed;
                // 옛 주소 입력은 따로 측정한 신뢰도가 없다. 자동 승인 기준(0.99) 아래로 두어 사람이 한 번 보게 한다.
                found.confidence = found.confidence.map(|c| c.min(OLD_ADDRESS_CONFIDENCE_CAP));
                Some(found)
            }
            0 => {
                // 지금 없는 건물: 적은 지역이 그 건물의 옛 지역과 맞을 때만 알려 준다.
                let mut gone: Vec<&AddressChange> = gone
                    .into_iter()
                    .filter(|c| region_written(input, &c.sido, &c.sigungu))
                    .collect();
                gone.sort_by(|a, b| a.mgmt_no.cmp(&b.mgmt_no));
                gone.dedup_by(|a, b| a.mgmt_no == b.mgmt_no);
                let [change] = gone.as_slice() else {
                    return None;
                };
                let mut out = result.clone();
                let since = if change.changed_on.is_empty() {
                    "최근".to_owned()
                } else {
                    format!("{} 기준", change.changed_on)
                };
                out.reason = Some(format!(
                    "'{}'의 건물은 {since} 주소DB부터 없습니다(철거·폐지 등). 받는 분께 지금 주소를 확인해 주세요",
                    change.road_and_number()
                ));
                out.explanation.push(format!(
                    "없어진 건물의 옛 도로명주소: {} {} {}",
                    change.sido,
                    change.sigungu,
                    change.road_and_number()
                ));
                Some(out)
            }
            n => {
                let mut out = result.clone();
                out.reason = Some(format!(
                    "옛 도로명주소로 보면 맞는 건물이 {n}곳이라 정하지 않았습니다. 시도·시군구를 함께 적어 주세요"
                ));
                Some(out)
            }
        }
    }
}

/// 옛 도로명주소로 찾은 결과의 신뢰도 상한.
pub const OLD_ADDRESS_CONFIDENCE_CAP: f64 = 0.98;

/// 입력에 그 지역 이름이 적혀 있는지. 시군구가 있으면 시군구의 마지막 이름(`수원시 영통구` → `영통구`)을,
/// 없으면 시도 이름의 앞 두 글자(`세종`)를 본다.
fn region_written(input: &str, sido: &str, sigungu: &str) -> bool {
    match sigungu.split_whitespace().last() {
        Some(last) => {
            let head: String = last
                .chars()
                .take(last.chars().count().saturating_sub(1))
                .collect();
            input.contains(last) || (head.chars().count() >= 2 && input.contains(&head))
        }
        None => {
            let head: String = sido.chars().take(2).collect();
            !head.is_empty() && input.contains(&head)
        }
    }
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

    const A: &str = "9100010100100010000000001";
    const B: &str = "9100010100100020000000001";
    const C: &str = "9100010100100050000000001";
    const D: &str = "9200025000100010000000001";

    const JIBUNS: &str = "\
9100010100100010000000001|1|9100010100|가상특별시|가상구|별빛동||0|10|0|1\n\
9100010100100020000000001|1|9100010100|가상특별시|가상구|별빛동||0|20|0|1\n\
9100010100100050000000001|1|9100010100|가상특별시|가상구|별빛동||0|50|0|1\n\
9200025000100010000000001|1|9200025021|누리도|누리군|새솔읍|초록리|0|50|0|1\n";

    const EXTRAS: &str = "\
9100010100100010000000001|9100051000|별빛1동|91001||||은하빌딩|0\n\
9100010100100020000000001|9100051000|별빛1동|91002||||은하상가|0\n\
9100010100100050000000001|9100051000|별빛1동|91005||||옛창고|0\n\
9200025000100010000000001|9200025000|새솔읍|92001||||새솔회관|0\n";

    /// 이전 판: 은하로 10·20, 별빛로 5(가상구), 들꽃로 5(누리군).
    /// 새 판: 은하로가 미리내로로 이름이 바뀌고 20번은 22번이 되었으며, 별빛로 5는 폐지되었다.
    fn prev_and_next() -> (AddressDb, AddressDb) {
        let prev = db_from(
            "2026-10-31",
            "910001000001|은하로|Eunha-ro|01|가상특별시|Gasang|가상구|Gasang-gu|별빛동|Byeolbit-dong|1|101|0||||\n\
             910001000002|별빛로|Byeolbit-ro|01|가상특별시|Gasang|가상구|Gasang-gu|별빛동|Byeolbit-dong|1|101|0||||\n\
             920001000001|들꽃로|Deulkkot-ro|01|누리도|Nuri-do|누리군|Nuri-gun|새솔읍|Saesol-eup|0|250|0||||\n",
            "9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
             9100010100100020000000001|910001000001|01|0|20|0|91002||||0\n\
             9100010100100050000000001|910001000002|01|0|5|0|91005||||0\n\
             9200025000100010000000001|920001000001|01|0|5|0|92001||||0\n",
            JIBUNS,
            EXTRAS,
        );
        let next = db_from(
            "2026-11-30",
            "910001000001|미리내로|Mirinae-ro|01|가상특별시|Gasang|가상구|Gasang-gu|별빛동|Byeolbit-dong|1|101|0||||\n\
             910001000002|별빛로|Byeolbit-ro|01|가상특별시|Gasang|가상구|Gasang-gu|별빛동|Byeolbit-dong|1|101|0||||\n\
             920001000001|들꽃로|Deulkkot-ro|01|누리도|Nuri-do|누리군|Nuri-gun|새솔읍|Saesol-eup|0|250|0||||\n",
            "9100010100100010000000001|910001000001|01|0|10|0|91001||||0\n\
             9100010100100020000000001|910001000001|01|0|22|0|91002||||0\n\
             9100010100100050000000001|910001000002|01|0|5|0|91005|63|20261110||0\n\
             9200025000100010000000001|920001000001|01|0|5|0|92001||||0\n",
            JIBUNS,
            EXTRAS,
        );
        (prev, next)
    }

    fn next_with_history() -> AddressDb {
        let (prev, mut next) = prev_and_next();
        let mut history = AddressHistory::new();
        history.extend(prev.address_changes(&next));
        next.set_history(history);
        next
    }

    #[test]
    fn address_changes_records_renamed_renumbered_and_abolished() {
        let (prev, next) = prev_and_next();
        let mut changes = prev.address_changes(&next);
        changes.sort_by(|a, b| a.mgmt_no.cmp(&b.mgmt_no));
        let got: Vec<(String, String, String)> = changes
            .iter()
            .map(|c| (c.mgmt_no.clone(), c.road_and_number(), c.changed_on.clone()))
            .collect();
        let day = "2026-11-30".to_owned();
        assert_eq!(
            got,
            vec![
                (A.to_owned(), "은하로 10".to_owned(), day.clone()),
                (B.to_owned(), "은하로 20".to_owned(), day.clone()),
                (C.to_owned(), "별빛로 5".to_owned(), day),
            ]
        );
        assert!(changes.iter().all(|c| c.mgmt_no != D));
        assert!(prev.address_changes(&prev).is_empty());
    }

    #[test]
    fn old_road_address_finds_the_current_building() {
        let db = next_with_history();

        let r = db.search("가상특별시 가상구 은하로 10 101호");
        assert_eq!(r.code, Code::OldAddress);
        assert_eq!(r.status, Status::Confirmed);
        let e = r.confirmed().unwrap();
        assert_eq!(e.mgmt_no(), A);
        assert_eq!(e.road_name(), "미리내로");
        assert!(
            r.explanation[0].contains("은하로 10 → 미리내로 10"),
            "{:?}",
            r.explanation
        );
        assert!(r.confidence.unwrap_or(0.0) <= OLD_ADDRESS_CONFIDENCE_CAP);
        assert_eq!(r.detail.ho.as_deref(), Some("101"));

        // 이름과 번호가 함께 바뀐 건물, 붙여 쓴 번호
        let r = db.search("가상구 은하로20");
        assert_eq!(r.code, Code::OldAddress);
        assert_eq!(r.confirmed().unwrap().mgmt_no(), B);
        assert_eq!(r.confirmed().unwrap().main_no(), 22);

        // 기록에 없는 번호는 그대로 못 찾음
        let r = db.search("가상구 은하로 30");
        assert!(!r.is_confirmed());
        assert_ne!(r.code, Code::OldAddress);

        // 기록을 붙이지 않으면 옛 주소로 찾지 않는다.
        let (_, plain) = prev_and_next();
        assert!(!plain.search("가상구 은하로 10").is_confirmed());
    }

    #[test]
    fn old_address_in_two_regions_stays_unconfirmed() {
        let mut db = next_with_history();
        // 누리군 들꽃로 5도 예전에 은하로 10이었다고 기록에 더한다.
        let mut history = db.history().clone();
        history.extend([AddressChange {
            changed_on: "2026-09-30".to_owned(),
            mgmt_no: D.to_owned(),
            sido: "누리도".to_owned(),
            sigungu: "누리군".to_owned(),
            road_name: "은하로".to_owned(),
            level: BuildingLevel::Ground,
            main_no: 10,
            sub_no: 0,
        }]);
        db.set_history(history);

        let r = db.search("은하로 10");
        assert!(!r.is_confirmed());
        assert!(
            r.reason.as_deref().unwrap_or("").contains("2곳"),
            "{:?}",
            r.reason
        );

        // 지역을 적으면 하나로 정해진다.
        let r = db.search("누리군 은하로 10");
        assert_eq!(r.code, Code::OldAddress);
        assert_eq!(r.confirmed().unwrap().mgmt_no(), D);
        let r = db.search("가상구 은하로 10");
        assert_eq!(r.confirmed().unwrap().mgmt_no(), A);

        // 지금 주소DB에 있는 주소는 기록보다 지금 주소가 앞선다.
        let mut history = db.history().clone();
        history.extend([AddressChange {
            changed_on: "2026-09-30".to_owned(),
            mgmt_no: A.to_owned(),
            sido: "누리도".to_owned(),
            sigungu: "누리군".to_owned(),
            road_name: "들꽃로".to_owned(),
            level: BuildingLevel::Ground,
            main_no: 5,
            sub_no: 0,
        }]);
        db.set_history(history);
        let r = db.search("누리군 들꽃로 5");
        assert_eq!(r.code, Code::Road);
        assert_eq!(r.confirmed().unwrap().mgmt_no(), D);
    }

    #[test]
    fn abolished_building_is_reported_only_with_its_region() {
        let db = next_with_history();
        let r = db.search("가상특별시 가상구 별빛로 5");
        assert!(!r.is_confirmed());
        assert!(
            r.reason.as_deref().unwrap_or("").contains("없습니다"),
            "{:?}",
            r.reason
        );

        // 지역이 다르면 없어진 건물 이야기를 하지 않는다.
        let r = db.search("누리군 별빛로 5");
        assert!(
            !r.reason.as_deref().unwrap_or("").contains("철거"),
            "{:?}",
            r.reason
        );
    }

    #[test]
    fn history_file_round_trips_and_rejects_bad_rows() {
        let (prev, next) = prev_and_next();
        let mut history = AddressHistory::new();
        assert_eq!(history.extend(prev.address_changes(&next)), 3);
        // 같은 기록을 다시 더하면 늘지 않는다.
        assert_eq!(history.extend(prev.address_changes(&next)), 0);

        let text = history.to_tsv();
        assert!(text.starts_with(HISTORY_HEADER));
        let back = AddressHistory::parse(&text).unwrap();
        assert_eq!(back.changes(), history.changes());

        let bad =
            format!("{HISTORY_HEADER}\n2026-11-30\t{A}\t가상특별시\t가상구\t은하로\t9\t10\t0\n");
        let err = AddressHistory::parse(&bad).unwrap_err();
        assert!(
            err.contains("2번째 줄") && err.contains("지하여부"),
            "{err}"
        );
        assert!(AddressHistory::parse("2026-11-30\tx\t가\t나\t은하로\t0\t1\t0").is_err());
    }
}
