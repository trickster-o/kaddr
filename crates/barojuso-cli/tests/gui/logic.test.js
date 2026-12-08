// GUI 계산 함수(logic.js) 테스트. 실행: node --test crates/barojuso-cli/tests/gui/logic.test.js
"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");

const L = require(path.join(__dirname, "../../src/ui/assets/logic.js"));

function confirmedRow(extra = {}) {
  return Object.assign(
    {
      status_key: "confirmed",
      confidence: 0.999,
      normalized: "가상특별시 가상구 가나다로 12",
      jibun: "가상특별시 가상구 가상동 1",
      postal_code: "09901",
      mgmt_no: "1199010100100010000000001",
      detail: "3층",
      building_key: "b1",
      delivery_key: "d1",
      delivery_state: "exact",
      candidates: [],
    },
    extra
  );
}

test("확정 행의 후보는 행 필드로 만들어진다", () => {
  const row = confirmedRow();
  const cands = L.rowCandidates(row);
  assert.equal(cands.length, 1);
  assert.equal(cands[0].road_address, row.normalized);
  assert.equal(cands[0].mgmt_no, row.mgmt_no);
  assert.equal(cands[0].delivery_state, "exact");
});

test("모호·없음 행은 후보를 지어내지 않는다", () => {
  assert.deepEqual(L.rowCandidates({ status_key: "ambiguous", total: 2 }), []);
  assert.deepEqual(L.rowCandidates({ status_key: "not_found", normalized: "x" }), []);
  assert.deepEqual(L.rowCandidates(null), []);
});

test("확정은 임계값 이상일 때만 자동 승인이다", () => {
  const row = confirmedRow({ confidence: 0.97 });
  assert.equal(L.effectiveRow(row, undefined, 0.95).category, "auto");
  const low = L.effectiveRow(row, undefined, 0.99);
  assert.equal(low.category, "review");
  assert.equal(low.badgeText, "저신뢰 확정");
  assert.equal(L.approvalLabel(low), "검토 대기");
});

test("모호 행은 주소를 채우지 않고 검토 대기로 남는다", () => {
  const row = {
    status_key: "ambiguous",
    total: 2,
    confidence: 0.5,
    detail: "101호",
    candidates: [
      { road_address: "가상특별시 가상구 중앙로 10", mgmt_no: "a" },
      { road_address: "누리시 누리구 중앙로 10", mgmt_no: "b" },
    ],
  };
  const eff = L.effectiveRow(row, undefined, 0.95);
  assert.equal(eff.category, "review");
  assert.equal(eff.road, "");
  assert.equal(eff.mgmt_no, "");
  assert.equal(eff.detail, "101호");
  assert.equal(eff.badgeText, "모호 (2)");
});

test("모호 행은 후보 전부가 같은 지번·우편번호만 채운다", () => {
  const base = {
    status_key: "ambiguous",
    total: 2,
    confidence: 0.5,
    candidates: [
      { road_address: "가상특별시 가상구 가나다로 10", jibun_address: "가상특별시 가상구 가상동 5", postal_code: "09901", mgmt_no: "a" },
      { road_address: "가상특별시 가상구 라마바로 3", jibun_address: "가상특별시 가상구 가상동 5", postal_code: "09901", mgmt_no: "b" },
    ],
  };
  const eff = L.effectiveRow(base, undefined, 0.95);
  assert.equal(eff.category, "review");
  assert.equal(eff.road, "");
  assert.equal(eff.mgmt_no, "");
  assert.equal(eff.jibun, "가상특별시 가상구 가상동 5");
  assert.equal(eff.postal, "09901");

  // 지번이 다르면 지번은 비우고, 우편번호만 같으면 우편번호만 채운다.
  const diffLot = structuredClone(base);
  diffLot.candidates[1].jibun_address = "가상특별시 가상구 가상동 6";
  const eff2 = L.effectiveRow(diffLot, undefined, 0.95);
  assert.equal(eff2.jibun, "");
  assert.equal(eff2.postal, "09901");

  // 후보가 잘려 왔으면(total보다 적으면) 나머지를 모르므로 채우지 않는다.
  const truncated = Object.assign(structuredClone(base), { total: 12 });
  const eff3 = L.effectiveRow(truncated, undefined, 0.95);
  assert.equal(eff3.jibun, "");
  assert.equal(eff3.postal, "");
});

test("수동 확정은 고른 후보의 값을 쓴다", () => {
  const row = {
    status_key: "ambiguous",
    total: 2,
    detail: "101호",
    candidates: [
      { road_address: "가상특별시 가상구 중앙로 10", mgmt_no: "a", building_key: "ka" },
      { road_address: "누리시 누리구 중앙로 10", mgmt_no: "b", building_key: "kb" },
    ],
  };
  const eff = L.effectiveRow(row, 1, 0.95);
  assert.equal(eff.category, "manual");
  assert.equal(eff.road, "누리시 누리구 중앙로 10");
  assert.equal(eff.mgmt_no, "b");
  assert.equal(eff.buildingKey, "kb");
  assert.equal(eff.detail, "101호");
  assert.equal(L.approvalLabel(eff), "수동 승인");
  // 없는 후보 번호는 무시한다.
  assert.equal(L.effectiveRow(row, 5, 0.95).category, "review");
});

test("채택한 추천은 추천의 상세주소를 우선한다", () => {
  const row = { status_key: "not_found", detail: "원래 상세" };
  const eff = L.effectiveRow(
    row,
    { road_address: "가상특별시 가상구 가나다로 12", detail: "2층", postal_code: "09901" },
    0.95
  );
  assert.equal(eff.badgeText, "추천 채택");
  assert.equal(eff.detail, "2층");
  assert.equal(eff.postal, "09901");
});

test("없음·인코딩 오류 행은 미해결이다", () => {
  const nf = L.effectiveRow({ status_key: "not_found" }, undefined, 0.95);
  assert.equal(nf.category, "not_found");
  assert.equal(L.approvalLabel(nf), "미해결");
  const enc = L.effectiveRow({ status_key: "not_found", encoding_error: true }, undefined, 0.95);
  assert.equal(enc.badgeText, "인코딩 오류");
});

test("같은 건물·같은 배송 지점 묶음은 두 행 이상일 때만 만든다", () => {
  const eff = (buildingKey, deliveryKey, deliveryState) => ({
    buildingKey,
    deliveryKey,
    deliveryState,
  });
  const rows = [
    eff("b1", "d1", "exact"), // 0
    eff("b1", "d1", "exact"), // 1  같은 배송 지점
    eff("b1", "d2", "exact"), // 2  같은 건물, 다른 호
    eff("b2", "d3", "exact"), // 3  혼자
    eff("b1", "d4", "needs_check"), // 4  상세를 해석하지 못함 → 사람이 확인
    eff("b3", "d5", "none"), // 5  배송 키 없음
    eff("", "", "none"), // 6  주소 없음
  ];
  const g = L.groupDuplicates(rows);
  assert.equal(g.buildingGroupsCount, 1);
  assert.equal(g.buildingRowsCount, 4);
  assert.deepEqual(g.buildingInfo.get(0), { group: "B001", count: 4 });
  assert.equal(g.buildingInfo.has(3), false);
  assert.equal(g.deliveryGroupsCount, 1);
  assert.equal(g.deliveryRowsCount, 2);
  assert.deepEqual(g.deliveryInfo.get(1), { group: "D001", count: 2 });
  assert.equal(g.deliveryInfo.has(2), false);
  assert.deepEqual([...g.deliveryCheckIndices], [4]);
});

test("needs_check 행도 꼬리가 같은 행이 있으면 같은 배송 지점이 된다", () => {
  const rows = [
    { buildingKey: "b1", deliveryKey: "dx", deliveryState: "needs_check" },
    { buildingKey: "b1", deliveryKey: "dx", deliveryState: "needs_check" },
  ];
  const g = L.groupDuplicates(rows);
  assert.equal(g.deliveryGroupsCount, 1);
  assert.equal(g.deliveryCheckIndices.size, 0);
});

test("수식으로 해석될 첫 글자는 무력화한다", () => {
  for (const s of ["=SUM(A1)", "+1", "-1", "@x", "\tx", "\rx"]) {
    assert.equal(L.neutralizeFormula(s), `'${s}`);
  }
  assert.equal(L.neutralizeFormula("가나다로 12"), "가나다로 12");
  assert.equal(L.neutralizeFormula(null), "");
});

test("CSV 따옴표와 셀 정리", () => {
  assert.equal(L.csvQuote("가나다로 12"), "가나다로 12");
  assert.equal(L.csvQuote('a,"b"'), '"a,""b"""');
  assert.equal(L.csvQuote("a\nb"), '"a\nb"');
  assert.equal(L.sanitizeCell("a\tb\r\nc"), "a b  c");
});

test("HTML 이스케이프", () => {
  assert.equal(L.escapeHtml('<b a="1">&</b>'), "&lt;b a=&quot;1&quot;&gt;&amp;&lt;/b&gt;");
  assert.equal(L.escapeHtml(undefined), "");
});

test("신뢰도 표시", () => {
  assert.equal(L.fmtConf(0.5), "0.5000");
  assert.equal(L.fmtConf(undefined), "—");
  assert.equal(L.confClass(0.99), "");
  assert.equal(L.confClass(0.7), "mid");
  assert.equal(L.confClass(0.1), "low");
});

test("쉬운 보기의 신뢰도는 숫자 대신 말로 보여 준다", () => {
  assert.equal(L.plainConfidence(0.999), "거의 확실");
  assert.equal(L.plainConfidence(0.99), "거의 확실");
  assert.equal(L.plainConfidence(0.97), "높음");
  assert.equal(L.plainConfidence(0.7), "확인 권장");
  assert.equal(L.plainConfidence(0.1), "낮음");
  assert.equal(L.plainConfidence(undefined), "—");
  assert.equal(L.plainStatus("confirmed"), "찾음");
  assert.equal(L.plainStatus("ambiguous"), "후보 여럿");
  assert.equal(L.plainStatus("not_found"), "못 찾음");
});

test("행마다 쉬운 보기 상태와 신뢰도를 함께 만든다", () => {
  const auto = L.effectiveRow(confirmedRow(), undefined, 0.99);
  assert.equal(auto.plainText, "찾음");
  assert.equal(auto.plainConf, "거의 확실");
  const low = L.effectiveRow(confirmedRow({ confidence: 0.97 }), undefined, 0.99);
  assert.equal(low.plainText, "찾음 · 확인 필요");
  assert.equal(low.plainConf, "높음");
  const dict = L.effectiveRow(confirmedRow({ from_dict: true }), undefined, 0.99);
  assert.equal(dict.plainText, "내 사전");
  const amb = L.effectiveRow({ status_key: "ambiguous", total: 3, confidence: 0.4, candidates: [] }, undefined, 0.99);
  assert.equal(amb.plainText, "후보 3개");
  assert.equal(amb.plainConf, "골라 주세요");
  const manual = L.effectiveRow(confirmedRow(), 0, 0.99);
  assert.equal(manual.plainText, "직접 고름");
  const sug = L.effectiveRow({ status_key: "not_found" }, { road_address: "가상특별시 가상구 가나다로 12" }, 0.99);
  assert.equal(sug.plainText, "추천에서 고름");
  assert.equal(L.effectiveRow({ status_key: "not_found" }, undefined, 0.99).plainText, "못 찾음");
  assert.equal(L.effectiveRow({ status_key: "not_found", encoding_error: true }, undefined, 0.99).plainText, "글자 깨짐");
});

test("화면에서 쓰는 ? 도움말 용어는 모두 설명이 있다", () => {
  const fs = require("node:fs");
  const assets = path.join(__dirname, "../../src/ui/assets");
  const html = fs.readFileSync(path.join(assets, "index.html"), "utf8");
  const js = fs.readFileSync(path.join(assets, "app.js"), "utf8");
  const used = new Set();
  for (const m of html.matchAll(/data-term="([^"]+)"/g)) used.add(m[1]);
  for (const m of js.matchAll(/helpTip\("([^"]+)"\)/g)) used.add(m[1]);
  assert.ok(used.size >= 10, `용어 ${used.size}개만 찾음`);
  for (const term of used) {
    assert.ok(L.TERM_HELP[term], `도움말 없는 용어: ${term}`);
  }
  for (const [term, text] of Object.entries(L.TERM_HELP)) {
    assert.ok(used.has(term), `화면에서 쓰지 않는 도움말: ${term}`);
    assert.ok(text.endsWith("."), `문장으로 끝나지 않는 도움말: ${term}`);
  }
});

test("못 찾은 행에 고치는 방법을 붙인다", () => {
  assert.equal(L.fixHint({ input: "", code: "not_address" }).key, "empty");
  assert.equal(L.fixHint({ input: "가상구 은하로 ***, ***호", status_key: "not_found", code: "missing_number" }).key, "masked");
  assert.equal(L.fixHint({ input: "가상구 은하로", status_key: "not_found", code: "missing_number" }).key, "missing_number");
  assert.equal(L.fixHint({ input: "은하로 1", status_key: "ambiguous", code: "multiple_regions" }).label, "지역이 여럿");
  assert.equal(L.fixHint({ input: "은하로 1", status_key: "confirmed", code: "road" }), null);
  for (const code of ["no_such_number", "unknown_road", "not_in_region", "missing_region", "multiple_buildings", "region_only", "not_address", "old_address"]) {
    const h = L.fixHint({ input: "은하로 1", status_key: "not_found", code });
    assert.ok(h && h.text.endsWith("."), code);
  }
});

test("결과 요약 문장", () => {
  assert.equal(L.batchSummary({ total: 0 }), "");
  assert.equal(
    L.batchSummary({ total: 8, auto: 5, manual: 1, review: 1, notFound: 1 }),
    "8건 중 6건은 바로 써도 돼요. 1건은 확인해 주세요. 1건은 찾지 못했어요.",
  );
  assert.equal(L.batchSummary({ total: 3, auto: 3, manual: 0, review: 0, notFound: 0 }), "3건 중 3건은 바로 써도 돼요.");
});

test("내보내기 파일 이름은 올린 파일 이름을 따른다", () => {
  assert.equal(L.exportFileName("주문목록.xlsx", "xlsx"), "주문목록_정리됨.xlsx");
  assert.equal(L.exportFileName("C:\\자료\\12월 주문.csv", "csv"), "12월 주문_정리됨.csv");
  assert.equal(L.exportFileName("", "xlsx"), "주소목록_정리됨.xlsx");
  assert.equal(L.exportFileName(null, "tsv"), "주소목록_정리됨.tsv");
  assert.equal(L.exportFileName("barojuso-sample.xlsx", "xlsx"), "주소목록_정리됨.xlsx");
  assert.equal(L.exportFileName("a:b?.xlsx", "xlsx"), "a_b__정리됨.xlsx");
});

test("엑셀 행 색과 주소DB 나이, 여러 줄 붙여 넣기", () => {
  assert.equal(L.rowMark({ category: "auto" }, false), "");
  assert.equal(L.rowMark({ category: "auto" }, true), "check");
  assert.equal(L.rowMark({ category: "review" }, false), "check");
  assert.equal(L.rowMark({ category: "not_found" }, false), "missing");
  assert.equal(L.rowMark({ category: "manual" }, false), "");
  const now = Date.UTC(2026, 11, 8);
  assert.equal(L.dbAgeDays("2026-11-30", now), 8);
  assert.ok(L.dbAgeDays("2026-09-30", now) > L.DB_STALE_DAYS);
  assert.equal(L.dbAgeDays("알 수 없음", now), null);
  assert.deepEqual(L.pastedLines("은하로 1"), []);
  assert.deepEqual(L.pastedLines("은하로 1\r\n\n 미리내로 2 \n"), ["은하로 1", "미리내로 2"]);
});
