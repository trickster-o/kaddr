/*
 * kaddr GUI에서 화면(DOM)과 상관없는 계산 함수.
 * 브라우저에서는 window.KaddrLogic으로, Node 테스트에서는 require()로 쓴다.
 */
(function (root) {
  "use strict";

  function escapeHtml(s) {
    return String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function fmtConf(p) {
    return typeof p === "number" ? p.toFixed(4) : "—";
  }

  function confClass(p) {
    if (typeof p !== "number") return "low";
    if (p >= 0.95) return "";
    if (p >= 0.60) return "mid";
    return "low";
  }

  /** 쉬운 보기에서 신뢰도 숫자 대신 보여 주는 말. 구간은 confClass와 같고 0.99 이상만 따로 나눈다. */
  function plainConfidence(p) {
    if (typeof p !== "number") return "—";
    if (p >= 0.99) return "거의 확실";
    if (p >= 0.95) return "높음";
    if (p >= 0.60) return "확인 권장";
    return "낮음";
  }

  /** 쉬운 보기에서 엔진 판정(확정·모호·없음) 대신 보여 주는 말. */
  function plainStatus(statusKey) {
    switch (statusKey) {
      case "confirmed": return "찾음";
      case "ambiguous": return "후보 여럿";
      default: return "못 찾음";
    }
  }

  /** 화면의 ? 도움말 문구. 쉬운 보기와 자세히 보기에서 같이 쓴다. */
  const TERM_HELP = {
    "신뢰도": "엔진이 고른 결과를 얼마나 확신하는지 0~1 사이 점수로 나타냅니다. 1에 가까울수록 확실합니다. 쉬운 보기에서는 0.99 이상을 '거의 확실', 0.95 이상을 '높음', 0.60 이상을 '확인 권장', 그 아래를 '낮음'으로 보여 줍니다.",
    "자동 승인": "엔진이 하나로 정했고 신뢰도가 자동 승인 기준(기본 0.99) 이상이라 검토 없이 바로 쓰는 행입니다. 기준보다 낮거나 후보가 여럿인 행은 '검토 필요'로 모입니다.",
    "자동 승인 기준": "신뢰도가 이 값 이상인 확정 행은 검토 없이 바로 씁니다. 값을 낮추면 검토할 행이 줄지만 잘못 고른 결과가 섞일 수 있습니다.",
    "후보 여럿": "조건에 맞는 주소가 여럿이라 하나로 정하지 않았습니다. 엔진은 확실하지 않으면 임의로 고르지 않습니다. 맞는 후보를 직접 골라 주세요.",
    "법정동·행정동": "법정동은 법으로 정한 동·리 이름이고, 행정동은 주민센터가 맡는 구역 이름입니다. 같은 곳이라도 이름이 다를 수 있습니다.",
    "지번": "동·리 이름과 땅 번호로 위치를 나타내는 예전 방식 주소입니다. 한 건물이 여러 땅에 걸쳐 있으면 대표 지번과 관련 지번으로 나눠 보여 줍니다.",
    "공동주택": "아파트·연립주택처럼 여러 세대가 함께 사는 건물입니다. 그 밖의 건물은 일반건물로 표시합니다.",
    "건물관리번호": "건물마다 하나씩 붙는 25자리 고유 번호입니다. 다른 시스템과 주소를 맞춰 볼 때 씁니다.",
    "도로명코드": "도로마다 붙는 12자리 번호입니다. 뒤의 두 자리는 읍·면·동 일련번호입니다.",
    "법정동코드": "법정동마다 붙는 10자리 번호입니다.",
    "PNU": "땅(필지)마다 붙는 19자리 번호입니다. 토지·건축물 자료와 연결할 때 씁니다.",
    "비슷한 주소 추천": "정확히 맞는 주소를 찾지 못했을 때 비슷한 주소를 참고로 보여 줍니다. 자동으로 정해지지 않으니 맞는지 확인하고 골라 주세요. 퍼센트는 입력과 비슷한 정도입니다.",
    "판정과 승인 상태": "판정은 엔진 결과(확정·모호·없음)이고, 승인 상태는 그 결과를 바로 써도 되는지(자동 승인·수동 승인·검토 대기·미해결)입니다.",
    "같은 건물·배송지": "같은 건물은 건물이 같은 행을 B001처럼, 같은 배송지는 건물과 동·층·호까지 같은 행을 D001처럼 같은 번호로 묶습니다. 한 곳으로 가는 주문을 찾을 때 씁니다.",
    "자료건수": "주소DB 압축 파일에 함께 들어 있는, 파일별 건수를 적은 파일입니다. 내려받은 파일이 빠짐없는지 건수로 확인할 때 씁니다.",
  };

  /** 내보내기용 승인 상태. 엔진 판정(확정·모호·없음)과 별개로 업무상 승인 여부를 나타낸다. */
  function approvalLabel(eff) {
    switch (eff.category) {
      case "auto": return "자동 승인";
      case "manual": return "수동 승인";
      case "review": return "검토 대기";
      default: return "미해결";
    }
  }

  /**
   * 행의 후보 목록. 일괄 정제 응답은 확정 행의 후보(1순위 하나)를 행 필드와 겹쳐 생략하므로,
   * 필요할 때 행 필드로 후보를 만들어 붙인다.
   */
  function rowCandidates(row) {
    if (!row) return [];
    if (row.candidates && row.candidates.length > 0) return row.candidates;
    if (row.status_key === "confirmed" && row.normalized) {
      row.candidates = [{
        road_address: row.normalized,
        english_address: row.english_address || "",
        jibun_address: row.jibun || "",
        postal_code: row.postal_code || "",
        mgmt_no: row.mgmt_no || "",
        road_code: row.road_code || "",
        legal_dong_code: row.legal_dong_code || "",
        pnu: row.pnu || "",
        building_name: row.building_name || "",
        admin_dong: row.admin_dong || "",
        building_key: row.building_key || "",
        delivery_key: row.delivery_key || "",
        delivery_state: row.delivery_state || "none",
      }];
      return row.candidates;
    }
    return row.candidates || [];
  }

  function emptyFields(row) {
    return {
      road: "",
      english: "",
      jibun: "",
      postal: "",
      detail: row.detail || "",
      detailOther: row.detail_other || "",
      mgmt_no: "",
      road_code: "",
      legal_dong_code: "",
      pnu: "",
      building: "",
      admin_dong: "",
      buildingKey: "",
      deliveryKey: "",
      deliveryState: "none",
    };
  }

  /**
   * 모호한 행에서 후보 전부가 같은 값을 가지는 지번주소·우편번호.
   * 한 지번에 건물이 여럿이라 도로명주소는 정하지 못해도, 후보가 모두 같은 지번·우편번호를 쓰면 그 값은 확실하다.
   * 후보가 잘려(total보다 적게) 왔으면 나머지를 알 수 없으므로 채우지 않는다.
   */
  function sharedCandidateFields(row) {
    const cands = (row && row.candidates) || [];
    const none = { jibun: "", postal: "" };
    if (cands.length < 2 || cands.length !== Number(row.total)) return none;
    const same = (key) => {
      const first = cands[0][key] || "";
      return first && cands.every((c) => (c[key] || "") === first) ? first : "";
    };
    return { jibun: same("jibun_address"), postal: same("postal_code") };
  }

  /**
   * 화면·내보내기에 쓰는 행의 최종 결과.
   * override: 수동 확정한 후보 번호, 채택한 추천 객체, 또는 undefined
   * threshold: 자동 승인 신뢰도 임계값
   */
  function effectiveRow(row, override, threshold) {
    const ov = override;
    if (typeof ov === "number" && rowCandidates(row)[ov]) {
      const c = rowCandidates(row)[ov];
      return {
        category: "manual",
        badgeClass: "manual",
        badgeText: "수동 확정",
        plainText: "직접 고름",
        road: c.road_address,
        english: c.english_address || "",
        jibun: c.jibun_address || "",
        postal: c.postal_code || "",
        detail: row.detail || "",
        detailOther: row.detail_other || "",
        mgmt_no: c.mgmt_no || "",
        road_code: c.road_code || "",
        legal_dong_code: c.legal_dong_code || "",
        pnu: c.pnu || "",
        building: c.building_name || "",
        admin_dong: c.admin_dong || "",
        buildingKey: c.building_key || "",
        deliveryKey: c.delivery_key || "",
        deliveryState: c.delivery_state || "none",
        confText: "수동",
        plainConf: "직접",
      };
    }
    if (ov && typeof ov === "object" && ov.road_address) {
      return {
        category: "manual",
        badgeClass: "manual",
        badgeText: "추천 채택",
        plainText: "추천에서 고름",
        road: ov.road_address,
        english: ov.english_address || "",
        jibun: ov.jibun_address || "",
        postal: ov.postal_code || "",
        detail: ov.detail ?? row.detail ?? "",
        detailOther: ov.detail_other ?? row.detail_other ?? "",
        mgmt_no: ov.mgmt_no || "",
        road_code: ov.road_code || "",
        legal_dong_code: ov.legal_dong_code || "",
        pnu: ov.pnu || "",
        building: ov.building_name || "",
        admin_dong: ov.admin_dong || "",
        buildingKey: ov.building_key || "",
        deliveryKey: ov.delivery_key || "",
        deliveryState: ov.delivery_state || "none",
        confText: "추천",
        plainConf: "추천",
      };
    }
    if (row.status_key === "confirmed") {
      const isDict = Boolean(row.from_dict || row.code === "user_dict");
      const isAuto = typeof row.confidence === "number" && row.confidence >= threshold;
      return {
        category: isAuto ? "auto" : "review",
        badgeClass: isDict ? "dict" : "confirmed",
        badgeText: isDict ? "내 사전" : (isAuto ? "확정" : "저신뢰 확정"),
        plainText: isDict ? "내 사전" : (isAuto ? "찾음" : "찾음 · 확인 필요"),
        road: row.normalized || "",
        english: row.english_address || "",
        jibun: row.jibun || "",
        postal: row.postal_code || "",
        detail: row.detail || "",
        detailOther: row.detail_other || "",
        mgmt_no: row.mgmt_no || "",
        road_code: row.road_code || "",
        legal_dong_code: row.legal_dong_code || "",
        pnu: row.pnu || "",
        building: row.building_name || "",
        admin_dong: row.admin_dong || "",
        buildingKey: row.building_key || "",
        deliveryKey: row.delivery_key || "",
        deliveryState: row.delivery_state || "none",
        confText: fmtConf(row.confidence),
        plainConf: plainConfidence(row.confidence),
      };
    }
    if (row.status_key === "ambiguous") {
      return Object.assign(emptyFields(row), sharedCandidateFields(row), {
        category: "review",
        badgeClass: "ambiguous",
        badgeText: `모호 (${row.total})`,
        plainText: `후보 ${row.total}개`,
        confText: fmtConf(row.confidence),
        // 모호 행의 신뢰도는 1순위 후보의 점수라 쉬운 보기에서는 숫자 대신 고를 일이 남았음을 보여 준다.
        plainConf: "골라 주세요",
      });
    }
    const isEncErr = Boolean(row.encoding_error);
    return Object.assign(emptyFields(row), {
      category: "not_found",
      badgeClass: isEncErr ? "enc-err" : "not_found",
      badgeText: isEncErr ? "인코딩 오류" : "없음",
      plainText: isEncErr ? "글자 깨짐" : "못 찾음",
      confText: "—",
      plainConf: "—",
    });
  }

  /**
   * 같은 건물(B001…)·같은 배송 지점(D001…) 묶음을 계산한다. effRows[i]는 i번째 행의 effectiveRow 결과다.
   * 배송 지점 키는 서버가 만든다. 미해석 상세가 있는 행은 글자가 같은 꼬리끼리만 같은 키를 받는다.
   */
  function groupDuplicates(effRows) {
    const byBuilding = new Map();
    const byDelivery = new Map();
    const needsCheckCandidates = [];
    const push = (map, key, idx) => {
      let list = map.get(key);
      if (!list) {
        list = [];
        map.set(key, list);
      }
      list.push(idx);
    };

    effRows.forEach((eff, idx) => {
      if (eff.buildingKey) push(byBuilding, eff.buildingKey, idx);
      if (eff.deliveryKey && (eff.deliveryState === "exact" || eff.deliveryState === "needs_check")) {
        push(byDelivery, eff.deliveryKey, idx);
      }
      if (eff.deliveryState === "needs_check" && eff.buildingKey) needsCheckCandidates.push(idx);
    });

    const label = (prefix, groups) => {
      const info = new Map();
      let num = 0;
      let rows = 0;
      for (const indices of groups.values()) {
        if (indices.length < 2) continue;
        num++;
        rows += indices.length;
        const group = `${prefix}${String(num).padStart(3, "0")}`;
        for (const idx of indices) info.set(idx, { group, count: indices.length });
      }
      return { info, num, rows };
    };
    const building = label("B", byBuilding);
    const delivery = label("D", byDelivery);

    // 같은 건물에 다른 주문이 있는데 글자가 같은 주문이 없으면 사람이 확인한다.
    const deliveryCheckIndices = new Set(
      needsCheckCandidates.filter((idx) => building.info.has(idx) && !delivery.info.has(idx))
    );

    return {
      buildingInfo: building.info,
      buildingGroupsCount: building.num,
      buildingRowsCount: building.rows,
      deliveryInfo: delivery.info,
      deliveryGroupsCount: delivery.num,
      deliveryRowsCount: delivery.rows,
      deliveryCheckIndices,
    };
  }

  function sanitizeCell(s) {
    return String(s ?? "").replace(/[\t\r\n]/g, " ");
  }

  /** 스프레드시트가 수식으로 해석하는 첫 글자(= + - @ 탭 CR) 앞에 작은따옴표를 붙인다. CSV·TSV 전용. */
  function neutralizeFormula(s) {
    const str = String(s ?? "");
    return /^[=+\-@\t\r]/.test(str) ? `'${str}` : str;
  }

  function csvQuote(s) {
    const str = String(s ?? "");
    if (/[",\r\n]/.test(str)) {
      return `"${str.replace(/"/g, '""')}"`;
    }
    return str;
  }

  const api = {
    escapeHtml,
    fmtConf,
    confClass,
    plainConfidence,
    plainStatus,
    TERM_HELP,
    approvalLabel,
    rowCandidates,
    effectiveRow,
    sharedCandidateFields,
    groupDuplicates,
    sanitizeCell,
    neutralizeFormula,
    csvQuote,
  };
  if (typeof module !== "undefined" && module.exports) {
    module.exports = api;
  } else {
    root.KaddrLogic = api;
  }
})(typeof window !== "undefined" ? window : globalThis);
