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
      };
    }
    if (ov && typeof ov === "object" && ov.road_address) {
      return {
        category: "manual",
        badgeClass: "manual",
        badgeText: "추천 채택",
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
      };
    }
    if (row.status_key === "confirmed") {
      const isDict = Boolean(row.from_dict || row.code === "user_dict");
      const isAuto = typeof row.confidence === "number" && row.confidence >= threshold;
      return {
        category: isAuto ? "auto" : "review",
        badgeClass: isDict ? "dict" : "confirmed",
        badgeText: isDict ? "내 사전" : (isAuto ? "확정" : "저신뢰 확정"),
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
      };
    }
    if (row.status_key === "ambiguous") {
      return Object.assign(emptyFields(row), sharedCandidateFields(row), {
        category: "review",
        badgeClass: "ambiguous",
        badgeText: `모호 (${row.total})`,
        confText: fmtConf(row.confidence),
      });
    }
    const isEncErr = Boolean(row.encoding_error);
    return Object.assign(emptyFields(row), {
      category: "not_found",
      badgeClass: isEncErr ? "enc-err" : "not_found",
      badgeText: isEncErr ? "인코딩 오류" : "없음",
      confText: "—",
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
