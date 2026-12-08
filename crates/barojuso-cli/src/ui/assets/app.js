(() => {
  const EXPORT_COLUMNS = [
    { id: "road", label: "도로명주소", header: "정제_도로명주소", on: true },
    { id: "english", label: "영문 도로명주소", header: "정제_영문주소", on: true },
    { id: "jibun", label: "지번주소", header: "정제_지번주소", on: true },
    { id: "postal", label: "우편번호", header: "정제_우편번호", on: true },
    { id: "detail", label: "상세주소", header: "정제_상세주소", on: true },
    { id: "status", label: "판정 (확정=찾음 · 모호=후보 여럿 · 없음=못 찾음)", header: "정제_상태", on: true },
    { id: "approval", label: "승인 상태", header: "승인_상태", on: true },
    // expert: 쉬운 보기에서는 고르는 칸을 숨기고 내보내지도 않는 숫자·코드 열
    { id: "confidence", label: "신뢰도", header: "정제_신뢰도", on: true, expert: true },
    { id: "building_group", label: "같은 건물 그룹", header: "같은_건물_그룹", on: true },
    { id: "delivery_group", label: "같은 배송지 그룹", header: "같은_배송지_그룹", on: true },
    { id: "code", label: "처리코드", header: "처리_코드", on: false, expert: true },
    { id: "building", label: "건물명", header: "건물명", on: false },
    { id: "admin_dong", label: "행정동", header: "행정동", on: false },
    { id: "mgmt_no", label: "건물관리번호", header: "건물관리번호", on: false, expert: true },
    { id: "road_code", label: "도로명코드", header: "도로명코드", on: false, expert: true },
    { id: "legal_dong_code", label: "법정동코드", header: "법정동코드", on: false, expert: true },
    { id: "pnu", label: "PNU", header: "지번_PNU", on: false, expert: true },
    { id: "reason", label: "사유", header: "검토_사유", on: false },
    { id: "src_row", label: "원본 행 번호", header: "원본_행", on: false },
  ];

  const state = {
    info: null,
    lastSearch: null,
    history: [],
    uploadedBytes: null,
    uploadedName: null,
    batchSheet: "",
    batchSheets: [],
    batchMode: "lines",
    batchEncoding: "auto",
    batchAllowLossy: false,
    batchCol: 0,
    batchHeader: false,
    threshold: 0.99,
    batchMeta: null,
    batchRows: [],
    buildingInfo: new Map(), // rowIndex -> { group: "B001", count: 3 }
    buildingGroupsCount: 0,
    buildingRowsCount: 0,
    deliveryInfo: new Map(), // rowIndex -> { group: "D001", count: 2 }
    deliveryGroupsCount: 0,
    deliveryRowsCount: 0,
    deliveryCheckIndices: new Set(), // 같은 건물 안에 미해석 상세가 있어 배송지 확인이 필요한 행
    overrides: new Map(), // rowIndex -> candidateIndex | suggestionObject
    dictChanges: new Map(), // rowIndex -> { pattern, previous }: 이 배치에서 행 확정과 함께 바꾼 사전 항목(취소 시 복원용)
    filter: "all",
    filterQuery: "",
    page: 0,
    pageSize: 50,
    reviewRowIndex: null,
    keepOrigCols: true,
    exportCols: new Set(EXPORT_COLUMNS.filter((c) => c.on).map((c) => c.id)),
    acItems: [],
    acActive: -1,
    dictEntries: [],
    dictPath: "",
    dictFilter: "",
    // 마지막 내보내기 뒤에 바꾼 검토 결과가 있는지 (새로고침·닫기 전에 경고)
    reviewDirty: false,
  };

  const $ = (id) => document.getElementById(id);

  // 화면과 상관없는 계산은 logic.js(BarojusoLogic)에 있다. 테스트도 그 파일을 직접 읽는다.
  const {
    escapeHtml,
    fmtConf,
    confClass,
    plainConfidence,
    plainStatus,
    TERM_HELP,
    approvalLabel,
    rowCandidates,
    sanitizeCell,
    neutralizeFormula,
    csvQuote,
    fixHint,
    batchSummary,
    exportFileName,
    rowMark,
    dbAgeDays,
    DB_STALE_DAYS,
    pastedLines,
  } = window.BarojusoLogic;

  /** 찾지 못했거나 확인이 필요한 행에 붙이는 "고치는 방법" 한 줄. */
  function hintHtml(row, cls = "fix-hint") {
    const hint = fixHint(row);
    return hint ? `<div class="${cls}">${escapeHtml(hint.text)}</div>` : "";
  }

  function effectiveRow(row, idx) {
    return window.BarojusoLogic.effectiveRow(row, state.overrides.get(idx), state.threshold);
  }

  function recomputeDuplicateGroups() {
    const effRows = state.batchRows.map((row, idx) => effectiveRow(row, idx));
    Object.assign(state, window.BarojusoLogic.groupDuplicates(effRows));
  }

  function showToast(msg) {
    const el = $("toast");
    el.textContent = msg;
    el.classList.add("show");
    clearTimeout(el._timer);
    el._timer = setTimeout(() => el.classList.remove("show"), 2200);
  }

  function fmtNum(n) {
    return Number(n || 0).toLocaleString("ko-KR");
  }

  function fmtMan(n) {
    if (n >= 10000) return `${Math.round(n / 10000).toLocaleString("ko-KR")}만 건`;
    return `${fmtNum(n)}건`;
  }

  async function copyText(text, label = "클립보드에 복사했습니다") {
    try {
      await navigator.clipboard.writeText(text);
      showToast(label);
    } catch {
      const ta = document.createElement("textarea");
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      ta.remove();
      showToast(label);
    }
  }

  // Theme toggle
  const savedTheme = localStorage.getItem("barojuso-theme");
  if (savedTheme === "dark" || savedTheme === "light") {
    document.documentElement.dataset.theme = savedTheme;
  }
  function syncThemeUi() {
    const dark = document.documentElement.dataset.theme === "dark";
    $("themeLabel").textContent = dark ? "어두운 화면" : "밝은 화면";
    $("themeToggle").setAttribute("aria-pressed", dark ? "true" : "false");
  }
  syncThemeUi();
  $("themeToggle").addEventListener("click", () => {
    const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
    document.documentElement.dataset.theme = next;
    localStorage.setItem("barojuso-theme", next);
    syncThemeUi();
  });

  // 큰 글씨: 화면 전체를 조금 키운다. 이 PC 브라우저에 기억한다.
  if (localStorage.getItem("barojuso-text") === "large") {
    document.documentElement.dataset.text = "large";
  }
  function syncTextSizeUi() {
    const large = document.documentElement.dataset.text === "large";
    $("textSizeToggle").setAttribute("aria-pressed", large ? "true" : "false");
  }
  syncTextSizeUi();
  $("textSizeToggle").addEventListener("click", () => {
    const large = document.documentElement.dataset.text !== "large";
    if (large) document.documentElement.dataset.text = "large";
    else delete document.documentElement.dataset.text;
    localStorage.setItem("barojuso-text", large ? "large" : "normal");
    syncTextSizeUi();
    showToast(large ? "글씨를 크게 보여 줍니다" : "보통 글씨로 돌아왔습니다");
  });

  // 보기 방식: 쉬운 보기(기본)는 코드·숫자 대신 쉬운 말을, 자세히 보기는 코드·신뢰도 숫자·정부 코드를 모두 보여 준다.
  if (localStorage.getItem("barojuso-view") === "expert") {
    document.documentElement.dataset.view = "expert";
  }
  function isExpert() {
    return document.documentElement.dataset.view === "expert";
  }
  /** data-easy가 있는 고정 문구를 보기 방식에 맞춰 바꾼다. 원래 문구(자세히 보기)는 처음 한 번 저장해 둔다. */
  function applyViewText() {
    const expert = isExpert();
    document.querySelectorAll("[data-easy]").forEach((el) => {
      if (el.dataset.expertText === undefined) el.dataset.expertText = el.textContent;
      el.textContent = expert ? el.dataset.expertText : el.dataset.easy;
    });
    $("viewToggle").setAttribute("aria-pressed", expert ? "true" : "false");
  }
  applyViewText();
  $("viewToggle").addEventListener("click", () => {
    const next = isExpert() ? "easy" : "expert";
    document.documentElement.dataset.view = next;
    localStorage.setItem("barojuso-view", next);
    applyViewText();
    renderExportColChips();
    if (state.lastSearch) renderHeroResult(state.lastSearch);
    if (state.batchRows.length > 0) refreshBatchUi();
    else renderLowerPreview();
    showToast(next === "expert" ? "자세히 보기: 처리코드·신뢰도 숫자·정부 코드를 함께 보여 줍니다" : "쉬운 보기로 돌아왔습니다");
  });

  // ? 도움말: 화면 어디서나 같은 말풍선 하나를 띄운다(표·카드 안에서 잘리지 않도록 화면 기준 위치를 쓴다).
  function helpTip(term) {
    const text = TERM_HELP[term];
    if (!text) return "";
    return `<button type="button" class="help-tip" data-tip="${escapeHtml(text)}" aria-label="${escapeHtml(`${term} 도움말: ${text}`)}">?</button>`;
  }
  document.querySelectorAll("[data-term]").forEach((el) => {
    el.outerHTML = helpTip(el.dataset.term);
  });
  const tipBox = document.createElement("div");
  tipBox.className = "tip-box";
  tipBox.setAttribute("role", "tooltip");
  document.body.appendChild(tipBox);
  let tipOwner = null;
  function showTip(el) {
    tipOwner = el;
    tipBox.textContent = el.dataset.tip;
    tipBox.classList.add("show");
    const r = el.getBoundingClientRect();
    const w = tipBox.offsetWidth;
    const h = tipBox.offsetHeight;
    const left = Math.max(8, Math.min(window.innerWidth - w - 8, r.left + r.width / 2 - w / 2));
    const below = r.bottom + 8 + h <= window.innerHeight;
    tipBox.style.left = `${left}px`;
    tipBox.style.top = `${below ? r.bottom + 8 : Math.max(8, r.top - h - 8)}px`;
  }
  function hideTip() {
    tipOwner = null;
    tipBox.classList.remove("show");
  }
  document.addEventListener("mouseover", (e) => {
    const el = e.target.closest?.(".help-tip");
    if (el) showTip(el);
  });
  document.addEventListener("mouseout", (e) => {
    const el = e.target.closest?.(".help-tip");
    if (el && el === tipOwner && !el.contains(e.relatedTarget) && document.activeElement !== el) hideTip();
  });
  document.addEventListener("focusin", (e) => {
    const el = e.target.closest?.(".help-tip");
    if (el) showTip(el);
  });
  document.addEventListener("focusout", (e) => {
    if (e.target === tipOwner) hideTip();
  });
  document.addEventListener("click", (e) => {
    const el = e.target.closest?.(".help-tip");
    if (el) {
      // 표 행·칩 안에 있어도 행 열기·칩 선택이 함께 일어나지 않게 한다.
      // 마우스를 올려 이미 떠 있어도 닫지 않는다. 다른 곳을 누르거나 Esc를 누르면 닫힌다.
      e.preventDefault();
      e.stopPropagation();
      showTip(el);
    } else if (tipOwner) {
      hideTip();
    }
  }, true);
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && tipOwner) hideTip();
  });
  window.addEventListener("scroll", hideTip, true);

  /** 엔진이 주소를 읽은 과정. 쉬운 보기에서는 접어 두고, 자세히 보기에서는 펼쳐 보여 준다. */
  function renderExplanation(lines, extraTags = "") {
    const tags = (lines || []).map((line) => `<span class="explain-tag">${escapeHtml(line)}</span>`).join("");
    // 쉬운 보기에서는 보여 주지 않는다. 자세히 보기에서만 펼친다.
    if (isExpert()) {
      return `<div class="explain-row">${tags}${extraTags}</div>`;
    }
    return "";
  }

  // Navigation
  function switchTab(tab) {
    document.querySelectorAll(".nav-btn").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.tab === tab);
    });
    document.querySelectorAll(".view").forEach((v) => {
      v.classList.toggle("active", v.id === `view-${tab}`);
    });
    if (tab === "review") renderReviewView();
    if (tab === "dict") loadUserDict();
    if (tab === "cache") pollDbStatusOnce();
  }
  document.querySelectorAll(".nav-btn").forEach((btn) => {
    btn.addEventListener("click", () => switchTab(btn.dataset.tab));
  });
  $("dbStaleNote").addEventListener("click", () => switchTab("cache"));

  // Load DB Info
  async function loadInfo(runInitial = true) {
    const res = await fetch("/api/info");
    const info = await res.json();
    state.info = info;
    $("appVersion").textContent = `v${info.version}`;
    if (info.needs_setup) {
      enterSetupMode(info);
      return;
    }
    $("dbStatusText").textContent = `오프라인 DB · ${fmtMan(info.stats.road_addresses)}`;
    $("dbBaseDateBadge").textContent = `기준일 ${info.base_date_label || "알 수 없음"}`;
    const age = dbAgeDays(info.base_date_label);
    const staleEl = $("dbStaleNote");
    if (age !== null && age > DB_STALE_DAYS) {
      staleEl.textContent = `주소 자료가 ${fmtNum(age)}일 지났어요. 새 자료가 나왔을 수 있어요`;
      staleEl.style.display = "";
    } else {
      staleEl.style.display = "none";
    }
    $("kpiAddresses").textContent = fmtNum(info.stats.road_addresses);
    $("kpiJibuns").textContent = fmtNum(info.stats.jibuns);
    $("kpiRoadCodes").textContent = fmtNum(info.stats.road_codes);
    $("kpiLoadTime").textContent = info.load_ms < 1000
      ? `${info.load_ms}ms`
      : `${(info.load_ms / 1000).toFixed(2)}초`;
    $("cacheSourcePill").textContent = `${info.from_cache ? "바이너리 캐시" : "원본 폴더"} · ${info.source}`;
    $("cacheBaseDatePill").textContent = `기준일 ${info.base_date_label || "알 수 없음"}`;
    $("cacheVersionPill").textContent = info.cache_version > 0 ? `캐시 v${info.cache_version}` : "원본 폴더";
    const metaParts = [];
    if (info.built_at) metaParts.push(`빌드 시각: ${info.built_at}`);
    if (info.body_checksum) metaParts.push(`체크섬(XXH64): ${info.body_checksum}`);
    $("cacheMetaExtra").textContent = metaParts.length ? ` (${metaParts.join(" · ")})` : "";

    const rollbackBtn = $("dbRollbackBtn");
    if (info.can_update && info.has_backup) {
      // 기준일을 모르면(서버가 "알 수 없음"을 보냄) 날짜 없이 쓴다.
      const bLabel = /^\d{4}-\d{2}-\d{2}/.test(info.backup_base_date_label || "") ? info.backup_base_date_label : "";
      $("dbBackupPill").textContent = bLabel ? `이전 자료 있음 (기준일 ${bLabel})` : "이전 자료 있음";
      rollbackBtn.style.display = "";
      rollbackBtn.textContent = bLabel ? `${bLabel} 자료로 되돌리기` : "이전 자료로 되돌리기";
    } else if (info.can_update) {
      $("dbBackupPill").textContent = "이전 자료 없음";
      rollbackBtn.style.display = "none";
    } else {
      $("dbBackupPill").textContent = "캐시 모드 전용";
      rollbackBtn.style.display = "none";
      $("dbUpdateHint").textContent = "원본 폴더로 실행 중입니다. GUI에서 월별 DB 교체와 되돌리기를 쓰려면 캐시 파일로 실행해 주세요 (예: baro ui data/barojuso.idx).";
      $("dbPreviewBtn").disabled = true;
      $("dbUpdateDirInput").disabled = true;
    }

    const origin = window.location.origin;
    $("apiOriginPill").textContent = origin;
    const sampleQ = info.is_sample ? "가나다로 15-3, 101동" : "서울 종로구 세종대러209, 3층";
    $("apiCurlBlock").textContent =
`# 1. DB 정보·기준일 확인
curl "${origin}/api/info"

# 2. 단건 조회 (영문 도로명주소·정부 코드 포함)
curl -G "${origin}/api/search" --data-urlencode "q=${sampleQ}"

# 3. 실시간 자동완성
curl -G "${origin}/api/autocomplete" --data-urlencode "q=종로 세종" --data-urlencode "limit=8"

# 4. 2층 유연 추천 (어순 뒤바뀜·접미사 생략·심한 오타)
curl -G "${origin}/api/suggest" --data-urlencode "q=세종대로 209 서울 종로구"

# 5. 일괄 정제 (엑셀 .xlsx / CSV / TSV / UTF-8 / CP949 그대로 전송)
curl -X POST "${origin}/api/batch?col=3&header=1&threshold=0.99" --data-binary @주소목록.xlsx

# 6. 내 사전 등록 및 조회 (다음 조회·배치부터 자동 적용)
curl -X POST "${origin}/api/dict" -d '{"pattern":"우리회사 본사","road_address":"서울특별시 종로구 세종대로 209","note":"사내 약칭"}'
curl "${origin}/api/dict"

# 7. DB 갱신 상태 확인
curl "${origin}/api/db/status"`;

    syncDictCount(info.dict_count || 0, info.dict_path || "");
    const auditNote = $("auditPathNote");
    if (auditNote) {
      auditNote.textContent = info.audit_path
        ? `작업 기록(주소 원문 없이 작업 ID·행 번호·관리번호만): ${info.audit_path}`
        : "작업 기록: 끔";
      auditNote.title = info.audit_path || "";
    }
    renderSampleChips(info.is_sample);

    if (runInitial) {
      const initialQuery = info.is_sample
        ? "가나다로 15-3, 101동 1203호"
        : "서울 종로구 세종대러209, 3층";
      $("searchInput").value = initialQuery;
      await runSingleSearch(initialQuery, true);
    }
  }

  function sampleQueries(isSample) {
    if (isSample) {
      return [
        "가나다로 15-3, 101동 1203호",
        "가상구 가나다러 12",
        "가상동 130",
        "하늘로 999",
      ];
    }
    return [
      "서울 종로구 세종대러209, 3F",
      "[배송지] (03171) 서울 종로구 세종대로 209 2o8-5oo1호 / 02-0000-0000 공동현관 비밀번호 #1234*",
      "서울특별시 종로구 정부청사 3층",
      "세종대로 209 서울 종로구",
      "서울특별시 중구 세종대로 110",
      "세종특별자치시 한누리대로 2130",
    ];
  }

  function demoBatchLines(isSample) {
    if (isSample) {
      return [
        "서울특별시 가상구 가나다로 15-3, 101동 1203호",
        "가상구 가나다러 12",
        "서울특별시 가상구 가상동 130",
        "가상구 나가다러 12",
      ];
    }
    return [
      "서울특별시 종로구 세종대로 209 3층",
      "서울 종로구 세종대러209, 3층",
      "[03171] 서울특별시 종로구 세종로 77-6 3층 공동현관 비밀번호 #1234*",
      "서울특별시 종로구 정부청사",
      "세종대로 209 서울 종로구",
      "서울특별시 중구 세종대로 110 (태평로1가)",
      "세종특별자치시 한누리대로 2130 2층",
      "서울특별시 종로구 세종대로 ***, ***호",
    ];
  }

  function renderSampleChips(isSample) {
    const wrap = $("sampleChips");
    wrap.innerHTML = "";
    for (const q of sampleQueries(isSample)) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "chip";
      btn.textContent = q;
      btn.title = q;
      btn.addEventListener("click", () => {
        wrap.querySelectorAll(".chip").forEach((c) => c.classList.toggle("active", c === btn));
        $("searchInput").value = q;
        runSingleSearch(q, true);
      });
      wrap.appendChild(btn);
    }
  }

  // Single Lookup & Live Autocomplete
  let searchTimer = null;
  let acTimer = null;
  let searchSeq = 0;
  let acSeq = 0;

  function closeAutocomplete() {
    state.acItems = [];
    state.acActive = -1;
    const dd = $("acDropdown");
    dd.classList.remove("open");
    dd.innerHTML = "";
  }

  function highlightMatch(text, query) {
    const safe = escapeHtml(text || "");
    const terms = String(query || "")
      .trim()
      .split(/[\s,]+/)
      .filter((t) => t.length >= 2)
      .slice(0, 5);
    if (terms.length === 0) return safe;
    const escapedTerms = terms.map((t) =>
      escapeHtml(t).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
    );
    const re = new RegExp(`(${escapedTerms.join("|")})`, "gi");
    return safe.replace(re, '<mark class="ac-hl">$1</mark>');
  }

  function renderAutocomplete(query, items, elapsedUs) {
    const dd = $("acDropdown");
    state.acItems = items || [];
    state.acActive = -1;
    if (!items || items.length === 0) {
      dd.classList.remove("open");
      dd.innerHTML = "";
      return;
    }
    const msText = typeof elapsedUs === "number"
      ? (elapsedUs < 1000 ? `${elapsedUs}µs` : `${(elapsedUs / 1000).toFixed(1)}ms`)
      : "";
    dd.innerHTML = `
      <div class="ac-head">
        <span>실시간 자동완성 (${items.length}건 · ↑/↓ 선택 · Enter 적용)</span>
        <span class="mono-num">${msText}</span>
      </div>
      ${items.map((item, idx) => `
        <div class="ac-item" role="option" data-ac-idx="${idx}">
          <span class="ac-num">${idx + 1}</span>
          <div class="ac-main">
            <div class="ac-road">
              <span class="ac-tag road">도로명</span>
              ${highlightMatch(item.road_address, query)}
            </div>
            <div class="ac-sub">
              ${item.jibun_address ? `<span class="ac-tag jibun">지번</span><span>${highlightMatch(item.jibun_address, query)}</span>` : ""}
              ${item.postal_code ? `<span>우편번호 <strong class="mono-num">${escapeHtml(item.postal_code)}</strong></span>` : ""}
              ${item.building_name ? `<span>· ${highlightMatch(item.building_name, query)}</span>` : ""}
            </div>
          </div>
        </div>
      `).join("")}
    `;
    dd.classList.add("open");
    dd.querySelectorAll("[data-ac-idx]").forEach((el) => {
      el.addEventListener("mousedown", (e) => {
        e.preventDefault();
        const item = state.acItems[Number(el.dataset.acIdx)];
        if (item) selectAutocompleteItem(item);
      });
    });
  }

  function selectAutocompleteItem(item) {
    $("searchInput").value = item.road_address;
    closeAutocomplete();
    runSingleSearch(item.road_address, true);
  }

  function updateAcActiveUi() {
    const dd = $("acDropdown");
    dd.querySelectorAll(".ac-item").forEach((el, idx) => {
      el.classList.toggle("active", idx === state.acActive);
      if (idx === state.acActive) el.scrollIntoView({ block: "nearest" });
    });
  }

  async function runAutocomplete(raw) {
    const q = raw.trim();
    if (q.length < 2) {
      closeAutocomplete();
      return;
    }
    const mySeq = ++acSeq;
    try {
      const res = await fetch(`/api/autocomplete?q=${encodeURIComponent(q)}&limit=8`);
      const data = await res.json();
      if (mySeq !== acSeq) return;
      if (document.activeElement !== $("searchInput")) return;
      renderAutocomplete(q, data.items || [], data.elapsed_us);
    } catch {
      closeAutocomplete();
    }
  }

  $("searchForm").addEventListener("submit", (e) => {
    e.preventDefault();
    clearTimeout(searchTimer);
    clearTimeout(acTimer);
    if (state.acActive >= 0 && state.acItems[state.acActive]) {
      selectAutocompleteItem(state.acItems[state.acActive]);
      return;
    }
    closeAutocomplete();
    runSingleSearch($("searchInput").value, true);
  });

  $("searchInput").addEventListener("keydown", (e) => {
    if (!state.acItems.length) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      state.acActive = (state.acActive + 1) % state.acItems.length;
      updateAcActiveUi();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      state.acActive = state.acActive <= 0 ? state.acItems.length - 1 : state.acActive - 1;
      updateAcActiveUi();
    } else if (e.key === "Escape") {
      closeAutocomplete();
    }
  });

  document.addEventListener("click", (e) => {
    if (!$("searchWrap").contains(e.target)) closeAutocomplete();
  });

  $("searchInput").addEventListener("input", () => {
    clearTimeout(searchTimer);
    clearTimeout(acTimer);
    const val = $("searchInput").value.trim();
    if (!val) {
      closeAutocomplete();
      $("heroResultCard").innerHTML = `<div class="empty-state">주소를 입력하면 오프라인 엔진이 즉시 정규화하고 영문 주소·정부 코드·신뢰도 점수를 계산합니다.</div>`;
      return;
    }
    acTimer = setTimeout(() => runAutocomplete(val), 100);
    searchTimer = setTimeout(() => runSingleSearch(val, false), 160);
  });

  async function runSingleSearch(raw, recordHistory) {
    const q = raw.trim();
    if (!q) return;
    const mySeq = ++searchSeq;
    const res = await fetch(`/api/search?q=${encodeURIComponent(q)}`);
    const data = await res.json();
    if (mySeq !== searchSeq) return;
    state.lastSearch = data;
    renderHeroResult(data);

    if (recordHistory) {
      // 직접 검색했을 때만 결과가 차례로 떠오르게 한다. 글자를 칠 때마다 움직이면 읽기 어렵다.
      const card = $("heroResultCard");
      card.classList.remove("is-resolving");
      void card.offsetWidth;
      card.classList.add("is-resolving");
      state.history = [data, ...state.history.filter((h) => h.input !== data.input)].slice(0, 8);
      if (state.batchRows.length === 0) renderLowerPreview();
    }
  }

  function renderAttrDetailBox(c, detailText) {
    if (!c || !c.mgmt_no) return "";
    const jibunsText = (c.jibuns && c.jibuns.length > 0)
      ? c.jibuns.join(" / ")
      : (c.jibun_address || "—");
    const regionStr = [c.sido, c.sigungu].filter(Boolean).join(" ") || "—";
    const dongStr = [c.emd_name, c.admin_dong ? `행정동 ${c.admin_dong}` : ""].filter(Boolean).join(" · ") || "—";
    const roadNoStr = [c.road_name, c.level, c.building_no].filter(Boolean).join(" ") || "—";
    const bldgStr = [
      c.building_name || "—",
      c.is_apartment ? "(공동주택)" : "(일반건물)",
    ].join(" ");
    const roadCodeStr = c.road_code ? `${c.road_code}-${c.emd_seq || "01"}` : "—";
    const expert = isExpert();
    // 정부 코드 칸은 자세히 보기에서만 보여 준다.
    const codeCells = expert ? `
          <div class="attr-cell">
            <span class="attr-k">건물관리번호 (25자리) ${helpTip("건물관리번호")}</span>
            <span class="attr-v mono" data-copy-val="${escapeHtml(c.mgmt_no || "")}">${escapeHtml(c.mgmt_no || "—")}</span>
          </div>
          <div class="attr-cell">
            <span class="attr-k">도로명코드 · 일련번호 ${helpTip("도로명코드")}</span>
            <span class="attr-v mono" data-copy-val="${escapeHtml(c.road_code || "")}">${escapeHtml(roadCodeStr)}</span>
          </div>
          <div class="attr-cell">
            <span class="attr-k">법정동코드 (10자리) ${helpTip("법정동코드")}</span>
            <span class="attr-v mono" data-copy-val="${escapeHtml(c.legal_dong_code || "")}">${escapeHtml(c.legal_dong_code || "—")}</span>
          </div>
          <div class="attr-cell">
            <span class="attr-k">지번 PNU (19자리) ${helpTip("PNU")}</span>
            <span class="attr-v mono" data-copy-val="${escapeHtml(c.pnu || "")}">${escapeHtml(c.pnu || "—")}</span>
          </div>` : "";

    return `
      <details class="detail-box" ${expert ? "open" : ""}>
        <summary>
          <span>${expert ? "상세 주소 정보표 (정부 코드 · 행정동 · 지번 목록)" : "주소 정보 더 보기 (동 이름 · 지번 목록 등)"}</span>
          ${expert ? `<span style="font-size:11.5px; color:var(--text-muted); font-weight:600;">코드 클릭 시 복사</span>` : ""}
        </summary>
        <div class="attr-grid">
          <div class="attr-cell">
            <span class="attr-k">시도 · 시군구</span>
            <span class="attr-v">${escapeHtml(regionStr)}</span>
          </div>
          <div class="attr-cell">
            <span class="attr-k">법정동 · 행정동 ${helpTip("법정동·행정동")}</span>
            <span class="attr-v">${escapeHtml(dongStr)}</span>
          </div>
          <div class="attr-cell">
            <span class="attr-k">도로명 · 건물번호</span>
            <span class="attr-v">${escapeHtml(roadNoStr)}</span>
          </div>
          <div class="attr-cell">
            <span class="attr-k">건물명 · 구분 ${helpTip("공동주택")}</span>
            <span class="attr-v">${escapeHtml(bldgStr)}</span>
          </div>
          <div class="attr-cell">
            <span class="attr-k">우편번호</span>
            <span class="attr-v mono" data-copy-val="${escapeHtml(c.postal_code || "")}">${escapeHtml(c.postal_code || "—")}</span>
          </div>
          <div class="attr-cell">
            <span class="attr-k">상세주소</span>
            <span class="attr-v">${escapeHtml(detailText || "—")}</span>
          </div>
${codeCells}
          <div class="attr-cell full">
            <span class="attr-k">대표 · 관련 지번 ${helpTip("지번")}</span>
            <span class="attr-v" title="${escapeHtml(jibunsText)}">${escapeHtml(jibunsText)}</span>
          </div>
        </div>
      </details>
    `;
  }

  const COPY_ICON = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="9" y="9" width="11" height="11" rx="2"></rect><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path></svg>`;

  /** "신뢰도 거의 확실"처럼 보여 주는 신뢰도 글자. 자세히 보기는 숫자, 쉬운 보기는 말로 보여 준다. */
  function confidenceText(p, expert) {
    if (typeof p !== "number") return `<span class="confidence-text low">신뢰도 <strong>없음</strong></span>`;
    const value = expert ? fmtConf(p) : plainConfidence(p);
    return `<span class="confidence-text ${confClass(p)}" title="신뢰도 ${escapeHtml(fmtConf(p))}">신뢰도 <strong>${escapeHtml(value)}</strong></span>`;
  }

  function renderHeroResult(r) {
    const card = $("heroResultCard");
    card.classList.remove("is-resolving");
    const elapsedText = typeof r.elapsed_us === "number"
      ? (r.elapsed_us < 1000 ? `${r.elapsed_us}µs` : `${(r.elapsed_us / 1000).toFixed(2)}ms`)
      : "";
    const expert = isExpert();
    // 쉬운 보기에서는 확정일 때만 신뢰도를 말로 보여 준다. 모호·없음의 점수는 1순위 후보의 점수라 오해하기 쉽다.
    let confPill = "";
    if (expert) {
      confPill = confidenceText(r.confidence, true);
    } else if (r.status_key === "confirmed" && typeof r.confidence === "number") {
      confPill = confidenceText(r.confidence, false);
    }
    if (confPill) confPill += helpTip("신뢰도");

    let mainBlock = "";
    if (r.status_key === "confirmed" && r.normalized) {
      const c0 = r.candidates[0] || {};
      const eng = r.english_address || c0.english_address || "";
      const engHtml = eng ? `
        <div class="english-row">
          <span class="english-text">${escapeHtml(eng)}</span>
          <button type="button" class="copy-btn" id="copyEngBtn">${COPY_ICON}<span>영문 복사</span></button>
        </div>
      ` : "";
      mainBlock = `
        <div class="address-strip">
          <div class="address-main">${escapeHtml(r.normalized)}</div>
          <button type="button" class="copy-btn" id="copyNormBtn">${COPY_ICON}<span>복사</span></button>
        </div>
        <div class="summary-meta${eng ? "" : " no-rule"}">
          <div class="meta-item">
            <span class="meta-label">지번주소</span>
            <span class="meta-value">${escapeHtml(r.jibun || "—")}</span>
          </div>
          <div class="meta-item">
            <span class="meta-label">우편번호</span>
            <span class="meta-value mono">${escapeHtml(r.postal_code || "—")}</span>
          </div>
          <div class="meta-item">
            <span class="meta-label">건물명</span>
            <span class="meta-value">${escapeHtml(c0.building_name || "—")}</span>
          </div>
        </div>
        ${engHtml}
        ${renderAttrDetailBox(c0, r.detail)}
      `;
    } else if (r.status_key === "ambiguous") {
      const candHtml = r.candidates.map((c, idx) => `
        <div class="cand-item">
          <span class="cand-num">${idx + 1}</span>
          <div class="cand-body">
            <div class="cand-road">${escapeHtml(c.road_address)}</div>
            <div class="cand-sub">
              ${c.jibun_address ? `지번 ${escapeHtml(c.jibun_address)} · ` : ""}우편번호 ${escapeHtml(c.postal_code)}${c.building_name ? ` · ${escapeHtml(c.building_name)}` : ""}
              ${c.english_address ? `<br><span class="mono-num" style="opacity:0.85;">${escapeHtml(c.english_address)}</span>` : ""}
            </div>
          </div>
          <button type="button" class="btn sm dict-save" data-remember-cand="${idx}">기억하기</button>
          <button type="button" class="btn sm" data-adopt="${escapeHtml(c.road_address)}">선택</button>
          <button type="button" class="copy-btn" data-copy="${escapeHtml(c.road_address)}">${COPY_ICON}<span>복사</span></button>
        </div>
      `).join("");
      mainBlock = `
        <div class="result-headline">${expert
          ? `후보 ${fmtNum(r.total)}개가 있어 임의로 고르지 않았습니다`
          : `조건에 맞는 주소가 ${fmtNum(r.total)}곳 있습니다. ${r.candidates.length < r.total
            ? "지역(시·군·구)을 더 적으면 좁혀집니다"
            : "아래에서 맞는 주소를 골라 주세요"}`}</div>
        ${r.reason ? `<div class="reason-banner">${escapeHtml(r.reason)}</div>` : ""}
        ${hintHtml(r)}
        <div class="candidates-grid">${candHtml}</div>
      `;
    } else {
      const sugs = r.suggestions || [];
      const sugHtml = sugs.length > 0 ? `
        <div class="suggest-box">
          <div class="suggest-header">
            <span>혹시 이 주소인가요? (비슷한 주소 추천 · 참고용) ${helpTip("비슷한 주소 추천")}</span>
            <span>자동 확정되지 않습니다</span>
          </div>
          <div class="candidates-grid">
            ${sugs.map((s, idx) => `
              <div class="cand-item">
                <span class="cand-num">${idx + 1}</span>
                <div class="cand-body">
                  <div class="cand-road">${escapeHtml(s.road_address)}</div>
                  <div class="cand-sub">
                    ${s.jibun_address ? `지번 ${escapeHtml(s.jibun_address)} · ` : ""}우편번호 ${escapeHtml(s.postal_code)}${s.building_name ? ` · ${escapeHtml(s.building_name)}` : ""}
                  </div>
                  <div class="suggest-reasons">
                    ${(s.reasons || []).map((rs) => `<span class="reason-chip">${escapeHtml(rs)}</span>`).join("")}
                  </div>
                </div>
                <span class="score-pill" title="입력과 비슷한 정도">${Math.round((s.score || 0) * 100)}%</span>
                <button type="button" class="btn sm dict-save" data-remember-sug="${idx}">기억하기</button>
                <button type="button" class="btn sm" data-adopt="${escapeHtml(s.road_address)}">이 주소 쓰기</button>
                <button type="button" class="copy-btn" data-copy="${escapeHtml(s.road_address)}">${COPY_ICON}<span>복사</span></button>
              </div>
            `).join("")}
          </div>
        </div>
      ` : "";
      mainBlock = `
        <div class="result-headline muted">일치하는 주소를 찾지 못했습니다</div>
        ${r.reason ? `<div class="reason-banner">${escapeHtml(r.reason)}</div>` : ""}
        ${hintHtml(r)}
        ${sugHtml}
      `;
    }

    const loadTag = state.info
      ? `<span class="explain-tag">${state.info.from_cache ? `${(state.info.load_ms / 1000).toFixed(2)}초 캐시` : "로컬 색인"}</span>`
      : "";

    const dictPill = (r.from_dict || r.code === "user_dict")
      ? `<span class="pill dict">내 사전</span>`
      : "";

    card.innerHTML = `
      <div class="result-top">
        <div class="verdict-group">
          <span class="pill ${r.status_key}">${escapeHtml(expert ? r.status : plainStatus(r.status_key))}</span>
          ${r.status_key === "ambiguous" ? helpTip("후보 여럿") : ""}
          ${dictPill}
          ${confPill ? `<span>${confPill}</span>` : ""}
        </div>
        <div class="result-top-right">
          ${expert ? `<span class="pill code">${escapeHtml(r.code)}</span>` : ""}
          <span>${escapeHtml(r.code_label)}</span>
          ${expert && elapsedText ? `<span class="mono-num">${elapsedText}</span>` : ""}
        </div>
      </div>
      ${mainBlock}
      ${renderExplanation(r.explanation, loadTag)}
    `;

    $("copyNormBtn")?.addEventListener("click", () => copyText(r.normalized, "표준 도로명주소를 복사했습니다"));
    $("copyEngBtn")?.addEventListener("click", () => {
      const eng = r.english_address || r.candidates?.[0]?.english_address || "";
      if (eng) copyText(eng, "영문 도로명주소를 복사했습니다");
    });
    card.querySelectorAll("[data-copy]").forEach((btn) => {
      btn.addEventListener("click", () => copyText(btn.dataset.copy, "후보 주소를 복사했습니다"));
    });
    card.querySelectorAll("[data-copy-val]").forEach((el) => {
      el.addEventListener("click", () => {
        if (el.dataset.copyVal) copyText(el.dataset.copyVal, `${el.dataset.copyVal} 복사했습니다`);
      });
    });
    card.querySelectorAll("[data-adopt]").forEach((btn) => {
      btn.addEventListener("click", () => {
        $("searchInput").value = btn.dataset.adopt;
        closeAutocomplete();
        runSingleSearch(btn.dataset.adopt, true);
      });
    });
    card.querySelectorAll("[data-remember-cand]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const c = r.candidates?.[Number(btn.dataset.rememberCand)];
        if (!c) return;
        const ok = await saveToUserDict({
          pattern: r.input,
          mgmt_no: c.mgmt_no || "",
          road_address: c.road_address || "",
          detail: r.detail || "",
          note: "주소 찾기에서 기억",
        });
        if (ok) {
          showToast("내 사전에 기억했습니다 — 다음부터 바로 찾아 줍니다");
          runSingleSearch(r.input, true);
        }
      });
    });
    card.querySelectorAll("[data-remember-sug]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const s = r.suggestions?.[Number(btn.dataset.rememberSug)];
        if (!s) return;
        const ok = await saveToUserDict({
          pattern: r.input,
          mgmt_no: s.mgmt_no || "",
          road_address: s.road_address || "",
          detail: r.detail || "",
          note: "추천 후보에서 기억",
        });
        if (ok) {
          showToast("내 사전에 기억했습니다 — 다음부터 바로 찾아 줍니다");
          runSingleSearch(r.input, true);
        }
      });
    });
  }

  // Local User Dictionary ("내 사전")
  function syncDictCount(count, pathStr) {
    const badge = $("dictNavBadge");
    if (count > 0) {
      badge.textContent = String(count);
      badge.style.display = "inline-flex";
    } else {
      badge.style.display = "none";
    }
    $("dictCountPill").textContent = `저장 ${fmtNum(count)}건`;
    if (pathStr) {
      state.dictPath = pathStr;
      $("dictPathPill").textContent = pathStr;
      $("dictPathPill").title = pathStr;
    }
  }

  async function loadUserDict() {
    try {
      const res = await fetch("/api/dict");
      const data = await res.json();
      if (!res.ok) return;
      state.dictEntries = data.entries || [];
      syncDictCount(data.count || state.dictEntries.length, data.path || "");
      renderDictTable();
    } catch {
      showToast("내 사전 목록을 불러오지 못했습니다");
    }
  }

  async function saveToUserDict({ pattern, mgmt_no = "", road_address = "", detail = "", note = "" }) {
    try {
      const res = await fetch("/api/dict", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ pattern, mgmt_no, road_address, detail, note }),
      });
      const data = await res.json();
      if (!res.ok) {
        showToast(data.error || "내 사전에 저장하지 못했습니다");
        return false;
      }
      syncDictCount(data.count || 0, "");
      if ($("view-dict").classList.contains("active")) {
        await loadUserDict();
      }
      return data;
    } catch {
      showToast("내 사전 저장 중 통신 오류가 발생했습니다");
      return false;
    }
  }

  async function deleteFromUserDict(pattern) {
    try {
      const res = await fetch(`/api/dict?pattern=${encodeURIComponent(pattern)}`, {
        method: "DELETE",
      });
      const data = await res.json();
      if (!res.ok) {
        showToast(data.error || "삭제하지 못했습니다");
        return false;
      }
      syncDictCount(data.count || 0, "");
      showToast(`"${pattern}" 항목을 내 사전에서 삭제했습니다`);
      await loadUserDict();
      return true;
    } catch {
      showToast("삭제 중 통신 오류가 발생했습니다");
      return false;
    }
  }

  function renderDictTable() {
    const wrap = $("dictTableWrap");
    const q = state.dictFilter.trim().toLowerCase();
    const list = state.dictEntries.filter((e) => {
      if (!q) return true;
      const hay = `${e.pattern} ${e.resolved_road} ${e.road_address} ${e.detail} ${e.note}`.toLowerCase();
      return hay.includes(q);
    });
    if (list.length === 0) {
      wrap.innerHTML = state.dictEntries.length === 0
        ? `<div class="empty-state">아직 기억해 둔 주소가 없습니다. 위 입력 칸에서 추가하거나, 주소 찾기·확인할 주소 화면에서 <strong>기억하기</strong>를 눌러 보세요.</div>`
        : `<div class="empty-state">검색 조건에 맞는 항목이 없습니다.</div>`;
      return;
    }
    wrap.innerHTML = `
      <table class="glass-table">
        <thead>
          <tr>
            <th>입력 패턴</th>
            <th>연결된 표준 주소</th>
            <th style="width:160px;">메모</th>
            <th style="width:140px; text-align:right;">동작</th>
          </tr>
        </thead>
        <tbody>
          ${list.map((e) => {
            const addr = e.resolved_road || e.road_address || "—";
            const subBits = [
              e.detail ? `고정 상세: ${escapeHtml(e.detail)}` : "뒤쪽 상세주소 자동 이어받기",
              e.postal_code ? `우편번호 ${escapeHtml(e.postal_code)}` : "",
            ].filter(Boolean).join(" · ");
            const linkNote = e.db_state === "abolished"
              ? `<div class="dict-link-warn">연결된 주소가 폐지되어 적용하지 않습니다. 새 주소로 다시 등록해 주세요</div>`
              : e.db_state === "missing"
                ? `<div class="dict-link-warn">주소DB에서 찾을 수 없어 적용하지 않습니다</div>`
                : "";
            return `
              <tr>
                <td><strong>${escapeHtml(e.pattern)}</strong></td>
                <td>
                  <div class="cell-strong">${escapeHtml(addr)}</div>
                  <div class="cell-sub">${subBits}</div>
                  ${linkNote}
                </td>
                <td style="color:var(--text-secondary);">${escapeHtml(e.note || "—")}</td>
                <td style="text-align:right; white-space:nowrap;">
                  <button type="button" class="btn sm" data-dict-test="${escapeHtml(e.pattern)}">조회</button>
                  <button type="button" class="btn sm" data-dict-del="${escapeHtml(e.pattern)}">삭제</button>
                </td>
              </tr>
            `;
          }).join("")}
        </tbody>
      </table>
    `;
    wrap.querySelectorAll("[data-dict-test]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const p = btn.dataset.dictTest;
        $("searchInput").value = p;
        switchTab("single");
        runSingleSearch(p, true);
      });
    });
    wrap.querySelectorAll("[data-dict-del]").forEach((btn) => {
      btn.addEventListener("click", () => deleteFromUserDict(btn.dataset.dictDel));
    });
  }

  $("dictAddForm").addEventListener("submit", async (e) => {
    e.preventDefault();
    const pattern = $("dictPatternInput").value.trim();
    const road = $("dictRoadInput").value.trim();
    const note = $("dictNoteInput").value.trim();
    if (!pattern || !road) return;
    const ok = await saveToUserDict({ pattern, road_address: road, note });
    if (ok) {
      $("dictPatternInput").value = "";
      $("dictRoadInput").value = "";
      $("dictNoteInput").value = "";
      showToast(`"${pattern}" 주소를 내 사전에 기억했습니다`);
      await loadUserDict();
    }
  });

  $("dictFilterInput").addEventListener("input", () => {
    state.dictFilter = $("dictFilterInput").value;
    renderDictTable();
  });

  // Batch helpers (서버가 계산한 building_key / delivery_key / delivery_state를 그대로 사용)
  function showBatchError(msg) {
    const el = $("batchErrorBanner");
    if (!el) return;
    el.textContent = msg;
    el.style.display = "block";
  }

  function clearBatchError() {
    const el = $("batchErrorBanner");
    if (!el) return;
    el.textContent = "";
    el.style.display = "none";
  }

  function showEncodingWarn(errInfo) {
    const el = $("batchEncodingWarn");
    const lossyCtl = $("allowLossyControl");
    if (!el || !lossyCtl) return;
    if (errInfo && errInfo.count > 0) {
      el.textContent = `${errInfo.message}. '손상 행 별도 표시 후 진행'을 체크하면 손상 행만 따로 표시하고 나머지를 정제할 수 있습니다.`
        + (isExpert() ? "" : " 글자 방식(인코딩)을 직접 고르려면 메뉴의 '자세히 보기'를 켜 주세요.");
      el.style.display = "block";
      lossyCtl.style.display = "flex";
    } else {
      el.textContent = "";
      el.style.display = "none";
      lossyCtl.style.display = "none";
      state.batchAllowLossy = false;
      const chk = $("batchAllowLossy");
      if (chk) chk.checked = false;
    }
  }

  /** 화면·알림에 쓰는 행 이름. 서버가 준 원본 행 번호가 있으면 그것을 쓴다. */
  function rowLabel(row, idx) {
    return row && row.src_row ? `${row.src_row}행` : `#${idx + 1}`;
  }

  /** 지금 보기 방식에서 고를 수 있는 내보내기 열. 쉬운 보기에서는 숫자·코드 열을 빼고 내보낸다. */
  function visibleExportColumns() {
    const expert = isExpert();
    return EXPORT_COLUMNS.filter((c) => expert || !c.expert);
  }

  function activeExportColumns() {
    const active = visibleExportColumns().filter((c) => state.exportCols.has(c.id));
    return active.length > 0 ? active : EXPORT_COLUMNS.filter((c) => c.id === "road");
  }

  function renderExportColChips() {
    const wrap = $("exportColChips");
    wrap.innerHTML = visibleExportColumns().map((col) => {
      const on = state.exportCols.has(col.id);
      return `
        <label class="col-chip ${on ? "on" : ""}" data-col-id="${col.id}">
          <input type="checkbox" ${on ? "checked" : ""} />
          <span>${on ? "✓ " : ""}${escapeHtml(col.label)}</span>
        </label>
      `;
    }).join("");
    wrap.querySelectorAll("[data-col-id]").forEach((el) => {
      el.addEventListener("click", (e) => {
        e.preventDefault();
        const id = el.dataset.colId;
        if (state.exportCols.has(id)) {
          // 결과 열이 하나도 없는 파일은 만들지 않는다.
          if (activeExportColumns().length > 1) state.exportCols.delete(id);
        } else {
          state.exportCols.add(id);
        }
        renderExportColChips();
      });
    });
  }
  renderExportColChips();
  $("keepOrigCols").addEventListener("change", () => {
    state.keepOrigCols = $("keepOrigCols").checked;
  });

  function batchCounts() {
    let total = state.batchRows.length;
    let auto = 0, review = 0, manual = 0, notFound = 0, ambiguous = 0;
    state.batchRows.forEach((row, idx) => {
      const eff = effectiveRow(row, idx);
      if (eff.category === "auto") auto++;
      else if (eff.category === "manual") manual++;
      else if (eff.category === "review") {
        review++;
        if (row.status_key === "ambiguous") ambiguous++;
      } else notFound++;
    });
    return { total, auto, review, manual, notFound, ambiguous };
  }

  function renderLowerPreview() {
    const hasBatch = state.batchRows.length > 0;
    const wrap = $("previewTableWrap");
    $("previewExportBtn").disabled = !hasBatch;

    /** 미리보기 제목 옆 건수. 값이 없으면 칸을 비워 숨긴다. */
    const setCount = (id, label, value) => {
      $(id).innerHTML = label ? `${escapeHtml(label)} <strong>${escapeHtml(fmtNum(value))}</strong>` : "";
    };
    const tableHead = `
      <thead>
        <tr>
          <th>행</th>
          <th>입력 주소</th>
          <th>정제된 도로명주소</th>
          <th>상태</th>
          <th>신뢰도</th>
        </tr>
      </thead>
    `;

    if (!hasBatch) {
      $("previewTitle").textContent = state.history.length > 0 ? "최근 조회 내역" : "여러 주소 정리 미리 보기";
      setCount("previewStat1", "", 0);
      setCount("previewStat2", "", 0);
      setCount("previewStat3", "", 0);
      if (state.history.length > 0) {
        const recent = state.history.slice(0, 5);
        const label = (key, expertLabel) => (isExpert() ? expertLabel : plainStatus(key));
        setCount("previewStat1", label("confirmed", "확정"), recent.filter((r) => r.status_key === "confirmed").length);
        setCount("previewStat2", label("ambiguous", "모호"), recent.filter((r) => r.status_key === "ambiguous").length);
        setCount("previewStat3", label("not_found", "없음"), recent.filter((r) => r.status_key === "not_found").length);
      }
      if (state.history.length === 0) {
        wrap.innerHTML = `<div class="empty-state"><strong>여러 주소 정리</strong> 탭에서 파일을 올리거나 <strong>예시로 해 보기</strong>를 눌러 보세요.</div>`;
        return;
      }
      wrap.innerHTML = `
        <table class="bulk-table">
          ${tableHead}
          <tbody>
            ${state.history.slice(0, 5).map((r, i) => `
              <tr style="cursor:pointer;" data-replay="${escapeHtml(r.input)}">
                <td class="cell-num">${i + 1}</td>
                <td>${escapeHtml(r.input)}</td>
                <td class="cell-strong">${escapeHtml(r.normalized || "—")}</td>
                <td><span class="pill ${r.from_dict ? "dict" : r.status_key}">${escapeHtml(r.from_dict ? "내 사전" : (isExpert() ? r.status : plainStatus(r.status_key)))}${r.status_key === "ambiguous" ? ` (${r.total})` : ""}</span></td>
                <td class="cell-conf">${isExpert() ? fmtConf(r.confidence) : (r.status_key === "confirmed" ? plainConfidence(r.confidence) : "—")}</td>
              </tr>
            `).join("")}
          </tbody>
        </table>
      `;
      wrap.querySelectorAll("[data-replay]").forEach((tr) => {
        tr.addEventListener("click", () => {
          $("searchInput").value = tr.dataset.replay;
          runSingleSearch(tr.dataset.replay, false);
        });
      });
      return;
    }

    const c = batchCounts();
    $("previewTitle").textContent = "여러 주소 정리 미리 보기";
    setCount("previewStat1", isExpert() ? `자동 승인 ≥${state.threshold}` : "자동 승인", c.auto + c.manual);
    setCount("previewStat2", "검토 필요", c.review);
    setCount("previewStat3", "없음", c.notFound);

    const sample = state.batchRows.slice(0, 5);
    wrap.innerHTML = `
      <table class="bulk-table">
        ${tableHead}
        <tbody>
          ${sample.map((row, idx) => {
            const eff = effectiveRow(row, idx);
            const expert = isExpert();
            return `
              <tr style="cursor:pointer;" data-open-idx="${idx}">
                <td class="cell-num">${row.src_row ?? idx + 1}</td>
                <td>${escapeHtml(row.input)}</td>
                <td class="${eff.road ? "cell-strong" : ""}">${escapeHtml(eff.road || row.reason || "—")}</td>
                <td><span class="pill ${eff.badgeClass}">${escapeHtml(expert ? eff.badgeText : eff.plainText)}</span></td>
                <td class="cell-conf">${escapeHtml(expert ? eff.confText : eff.plainConf)}</td>
              </tr>
            `;
          }).join("")}
        </tbody>
      </table>
    `;
    wrap.querySelectorAll("[data-open-idx]").forEach((tr) => {
      tr.addEventListener("click", () => {
        const idx = Number(tr.dataset.openIdx);
        const row = state.batchRows[idx];
        if (!row) return;
        $("searchInput").value = row.input;
        runSingleSearch(row.input, false);
      });
    });
  }

  // Batch upload & decode
  const dropzone = $("dropzone");
  const fileInput = $("fileInput");
  dropzone.addEventListener("click", () => fileInput.click());
  dropzone.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") { e.preventDefault(); fileInput.click(); }
  });
  ["dragenter", "dragover"].forEach((ev) => {
    dropzone.addEventListener(ev, (e) => { e.preventDefault(); dropzone.classList.add("dragover"); });
  });
  ["dragleave", "drop"].forEach((ev) => {
    dropzone.addEventListener(ev, (e) => { e.preventDefault(); dropzone.classList.remove("dragover"); });
  });
  dropzone.addEventListener("drop", (e) => {
    const file = e.dataTransfer?.files?.[0];
    if (file) handleUploadedFile(file);
  });
  fileInput.addEventListener("change", () => {
    const file = fileInput.files?.[0];
    if (file) handleUploadedFile(file);
  });

  async function handleUploadedFile(file) {
    const buf = await file.arrayBuffer();
    state.uploadedBytes = new Uint8Array(buf);
    state.uploadedName = file.name;
    state.batchEncoding = "auto";
    $("batchEncoding").value = "auto";
    clearBatchError();
    showEncodingWarn(null);
    $("dropzoneTitle").textContent = `${file.name} (${(file.size / 1024).toFixed(1)} KB)`;
    await inspectUploadedBytes();
  }

  async function inspectUploadedBytes(forcedMode = "", forcedSheet = "") {
    if (!state.uploadedBytes) return;
    clearBatchError();
    const params = new URLSearchParams();
    if (forcedMode) params.set("mode", forcedMode);
    if (forcedSheet) params.set("sheet", forcedSheet);
    if (state.batchEncoding && state.batchEncoding !== "auto") {
      params.set("encoding", state.batchEncoding);
    }
    const qs = params.toString() ? `?${params}` : "";
    const res = await fetch(`/api/decode${qs}`, {
      method: "POST",
      body: state.uploadedBytes,
    });
    const info = await res.json().catch(() => ({}));
    if (!res.ok) {
      const msg = info.error || "파일을 읽을 수 없습니다";
      showBatchError(msg);
      showEncodingWarn(null);
      $("batchEncodingBadge").style.display = "none";
      $("dropzoneSub").textContent = "파일 읽기 오류 — 아래 오류 문구를 확인해 주세요";
      showToast(msg);
      return;
    }
    state.batchMode = info.mode;
    $("batchMode").value = info.mode;
    state.batchSheets = info.sheets || [];
    state.batchSheet = info.active_sheet || "";

    const isXlsx = info.mode === "xlsx";
    $("modeControl").style.display = isXlsx ? "none" : "flex";
    $("encodingControl").style.display = isXlsx ? "none" : "flex";
    $("sheetControl").style.display = isXlsx && state.batchSheets.length > 0 ? "flex" : "none";
    if (isXlsx && state.batchSheets.length > 0) {
      const sSel = $("batchSheet");
      sSel.innerHTML = "";
      for (const name of state.batchSheets) {
        const opt = document.createElement("option");
        opt.value = name;
        opt.textContent = name;
        sSel.appendChild(opt);
      }
      sSel.value = state.batchSheet;
    }

    showEncodingWarn(isXlsx ? null : info.encoding_errors);

    $("batchEncodingBadge").style.display = "inline-flex";
    $("batchEncodingBadge").textContent = `${info.encoding} · ${fmtNum(info.total_rows)}행`;
    $("dropzoneSub").textContent = `${info.encoding}${state.batchSheet ? ` (${state.batchSheet})` : ""} · ${fmtNum(info.total_rows)}행 · ${info.columns}개 열`;

    const multiCol = info.mode !== "lines" && info.columns > 1;
    $("colControl").style.display = multiCol ? "flex" : "none";
    $("headerControl").style.display = multiCol ? "flex" : "none";
    state.batchHeader = multiCol;
    $("batchHeader").checked = multiCol;

    if (multiCol) {
      const sel = $("batchCol");
      sel.innerHTML = "";
      const head = info.preview[0] || [];
      const row1 = info.preview[1] || [];
      let bestCol = 0;
      for (let i = 0; i < info.columns; i++) {
        const h = (head[i] || `열 ${i + 1}`).trim();
        const sample = (row1[i] || "").trim().slice(0, 22);
        if (/주소|소재지|도로명|지번|addr/i.test(h)) bestCol = i;
        const opt = document.createElement("option");
        opt.value = String(i);
        opt.textContent = sample ? `${i + 1}. ${h} (${sample})` : `${i + 1}. ${h}`;
        sel.appendChild(opt);
      }
      sel.value = String(bestCol);
      state.batchCol = bestCol;
    } else {
      state.batchCol = 0;
    }
    showToast(
      info.encoding_errors
        ? `${state.uploadedName} 인코딩 손상 ${fmtNum(info.encoding_errors.count)}개 행 감지`
        : `${state.uploadedName} 준비 완료 (${info.encoding})`
    );
  }

  $("batchSheet").addEventListener("change", () => {
    state.batchSheet = $("batchSheet").value;
    if (state.uploadedBytes) inspectUploadedBytes("", state.batchSheet);
  });
  $("batchMode").addEventListener("change", () => {
    state.batchMode = $("batchMode").value;
    if (state.uploadedBytes && state.batchMode !== "xlsx") inspectUploadedBytes(state.batchMode);
  });
  $("batchEncoding").addEventListener("change", () => {
    state.batchEncoding = $("batchEncoding").value || "auto";
    if (state.uploadedBytes && state.batchMode !== "xlsx") {
      inspectUploadedBytes(state.batchMode, state.batchSheet);
    }
  });
  $("batchAllowLossy").addEventListener("change", () => {
    state.batchAllowLossy = $("batchAllowLossy").checked;
    if (state.batchAllowLossy) clearBatchError();
  });
  $("batchCol").addEventListener("change", () => {
    state.batchCol = Number($("batchCol").value) || 0;
  });
  $("batchHeader").addEventListener("change", () => {
    state.batchHeader = $("batchHeader").checked;
  });
  $("batchTextarea").addEventListener("input", () => {
    if ($("batchTextarea").value.trim().length > 0) {
      state.uploadedBytes = null;
      state.uploadedName = null;
      state.batchSheet = "";
      state.batchSheets = [];
      state.batchEncoding = "auto";
      $("batchEncoding").value = "auto";
      clearBatchError();
      showEncodingWarn(null);
      $("dropzoneTitle").textContent = "엑셀(.xlsx) · CSV · TSV · TXT 파일을 끌어다 놓거나 클릭";
      $("dropzoneSub").textContent = "현재 오른쪽 텍스트 상자의 주소를 사용합니다";
      $("modeControl").style.display = "flex";
      $("encodingControl").style.display = "flex";
      $("sheetControl").style.display = "none";
      $("colControl").style.display = "none";
      $("headerControl").style.display = "none";
      $("batchEncodingBadge").style.display = "none";
      state.batchMode = "lines";
      $("batchMode").value = "lines";
      state.batchCol = 0;
      state.batchHeader = false;
      $("batchHeader").checked = false;
    }
  });

  $("thresholdPills").querySelectorAll("[data-th]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.threshold = Number(btn.dataset.th);
      $("thresholdPills").querySelectorAll("[data-th]").forEach((b) => {
        b.classList.toggle("active", b === btn);
      });
      refreshBatchUi();
    });
  });

  $("loadDemoBatchBtn").addEventListener("click", async () => {
    clearBatchError();
    showEncodingWarn(null);
    if (state.info?.is_sample) {
      useTypedLines(demoBatchLines(true));
      showToast("예시 주소를 채웠습니다");
      return;
    }
    try {
      const res = await fetch("/api/sample/xlsx");
      const buf = await res.arrayBuffer();
      state.uploadedBytes = new Uint8Array(buf);
      state.uploadedName = "barojuso-sample.xlsx";
      $("batchTextarea").value = "";
      $("dropzoneTitle").textContent = `barojuso-sample.xlsx (${(buf.byteLength / 1024).toFixed(1)} KB)`;
      await inspectUploadedBytes();
      await executeBatch();
    } catch {
      showToast("예제 엑셀을 불러오지 못했습니다");
    }
  });

  $("previewDemoBtn").addEventListener("click", async () => {
    clearBatchError();
    showEncodingWarn(null);
    if (!state.info?.is_sample) {
      try {
        const res = await fetch("/api/sample/xlsx");
        const buf = await res.arrayBuffer();
        state.uploadedBytes = new Uint8Array(buf);
        state.uploadedName = "barojuso-sample.xlsx";
        $("batchTextarea").value = "";
        $("dropzoneTitle").textContent = `barojuso-sample.xlsx (${(buf.byteLength / 1024).toFixed(1)} KB)`;
        await inspectUploadedBytes();
        await executeBatch();
        return;
      } catch {}
    }
    useTypedLines(demoBatchLines(state.info?.is_sample));
    await executeBatch();
  });

  $("runBatchBtn").addEventListener("click", executeBatch);

  /** 올린 파일 대신 주소 줄을 정리하도록 바꾼다. 파일에서 쓰던 시트·열·제목 줄 설정은 지운다. */
  function useTypedLines(lines) {
    state.uploadedBytes = null;
    state.uploadedName = null;
    state.batchSheet = "";
    $("batchTextarea").value = lines.join("\n");
    $("dropzoneTitle").textContent = "엑셀(.xlsx) · CSV · TSV · TXT 파일을 끌어다 놓거나 클릭";
    $("sheetControl").style.display = "none";
    $("colControl").style.display = "none";
    $("headerControl").style.display = "none";
    state.batchMode = "lines";
    $("batchMode").value = "lines";
    state.batchCol = 0;
    state.batchHeader = false;
    $("batchHeader").checked = false;
  }

  // 주소 찾기 칸에 여러 줄을 붙여 넣으면 여러 주소 정리로 넘길지 묻는다.
  $("searchInput").addEventListener("paste", (e) => {
    const lines = pastedLines(e.clipboardData?.getData("text") || "");
    if (lines.length === 0) return;
    e.preventDefault();
    const box = $("pasteBanner");
    box.innerHTML = `
      <span>주소 ${fmtNum(lines.length)}줄을 붙여 넣으셨어요. 한 번에 정리할까요?</span>
      <span class="paste-actions">
        <button type="button" class="btn sm primary" id="pasteToBatchBtn">여러 주소 한 번에 정리하기</button>
        <button type="button" class="btn sm" id="pasteFirstBtn">첫 줄만 찾기</button>
      </span>
    `;
    box.style.display = "";
    $("pasteToBatchBtn").addEventListener("click", async () => {
      box.style.display = "none";
      clearBatchError();
      showEncodingWarn(null);
      useTypedLines(lines);
      switchTab("batch");
      await executeBatch();
    });
    $("pasteFirstBtn").addEventListener("click", () => {
      box.style.display = "none";
      $("searchInput").value = lines[0];
      runSingleSearch(lines[0]);
    });
  });

  async function executeBatch() {
    let payload = state.uploadedBytes;
    if (!payload) {
      const txt = $("batchTextarea").value;
      if (!txt.trim()) {
        showToast("정리할 파일을 올리거나 주소를 붙여 넣어 주세요");
        return;
      }
      payload = new TextEncoder().encode(txt);
    }

    const params = new URLSearchParams({
      mode: state.batchMode,
      col: String(state.batchCol),
      header: state.batchHeader ? "1" : "0",
      threshold: String(state.threshold),
    });
    if (state.batchSheet) params.set("sheet", state.batchSheet);
    if (state.batchMode !== "xlsx" && state.batchEncoding && state.batchEncoding !== "auto") {
      params.set("encoding", state.batchEncoding);
    }
    if (state.batchAllowLossy) params.set("allow_lossy", "1");
    clearBatchError();
    $("runBatchBtn").disabled = true;
    $("runBatchBtn").textContent = "정리 중…";
    try {
      const res = await fetch(`/api/batch?${params}`, {
        method: "POST",
        body: payload,
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        const msg = data.error || "주소를 정리하다가 오류가 났습니다";
        showBatchError(msg);
        showToast(msg);
        return;
      }
      state.batchMeta = data;
      state.batchRows = data.rows || [];
      $("batchRestoreBox").style.display = "none";
      $("batchNavBadge").style.display = "none";
      state.overrides.clear();
      state.dictChanges.clear();
      state.reviewDirty = false;
      state.page = 0;
      state.reviewRowIndex = null;
      state.exported = false;
      refreshBatchUi();
      showToast(
        data.truncated
          ? `처리 한도를 넘어 앞 ${fmtNum(data.total)}건만 처리했습니다. 나머지 행은 결과에 없습니다`
          : `${fmtNum(data.total)}건 정리를 마쳤습니다`
      );
    } finally {
      $("runBatchBtn").disabled = false;
      $("runBatchBtn").textContent = "정리 시작";
    }
  }

  /** 여러 주소 정리의 세 단계(파일 넣기 → 확인할 주소 고르기 → 엑셀 받기) 중 어디까지 왔는지 표시한다. */
  function renderBatchSteps(c) {
    const loaded = c.total > 0;
    const reviewed = loaded && c.review === 0;
    const steps = [
      { title: "파일 넣기", done: loaded },
      { title: c.review > 0 ? `확인할 주소 고르기 (${fmtNum(c.review)}건)` : "확인할 주소 고르기", done: reviewed },
      { title: "엑셀 받기", done: loaded && state.exported },
    ];
    const current = steps.findIndex((st) => !st.done);
    $("batchSteps").innerHTML = steps.map((st, i) => `
      <li class="step ${st.done ? "done" : ""} ${i === current ? "current" : ""}">
        <span class="step-num">${st.done ? "✓" : i + 1}</span>
        <span>${escapeHtml(st.title)}</span>
      </li>
    `).join("");
  }

  function refreshBatchUi() {
    scheduleBatchSave();
    recomputeDuplicateGroups();
    const c = batchCounts();
    const badge = $("reviewNavBadge");
    if (c.review > 0) {
      badge.textContent = String(c.review);
      badge.style.display = "inline-flex";
    } else {
      badge.style.display = "none";
    }
    $("reviewExportBtn").disabled = c.total === 0;
    renderLowerPreview();

    renderBatchSteps(c);
    if (c.total === 0) {
      $("batchResultsCard").style.display = "none";
      return;
    }
    $("batchSummary").textContent = batchSummary(c);
    const reasonCounts = new Map();
    state.batchRows.forEach((row, idx) => {
      const eff = effectiveRow(row, idx);
      if (eff.category !== "review" && eff.category !== "not_found") return;
      const hint = fixHint(row);
      if (hint) reasonCounts.set(hint.label, (reasonCounts.get(hint.label) || 0) + 1);
    });
    $("batchReasons").textContent = reasonCounts.size
      ? `이유: ${[...reasonCounts].map(([label, n]) => `${label} ${fmtNum(n)}건`).join(" · ")}`
      : "";
    $("batchResultsCard").style.display = "block";
    const autoPct = ((c.auto + c.manual) * 100 / c.total).toFixed(1);
    const ms = state.batchMeta?.elapsed_ms || 0;
    const rps = ms > 0 ? Math.round((c.total * 1000) / ms) : 0;
    $("bStatTotal").textContent = `전체 ${fmtNum(c.total)}건`;
    $("bStatAuto").textContent = `자동+수동 승인 ${autoPct}%`;
    $("bStatReview").textContent = `검토 필요 ${fmtNum(c.review)}건`;
    const dictEl = $("bStatDict");
    const dictHits = state.batchMeta?.dict_hits || 0;
    if (dictHits > 0) {
      dictEl.style.display = "inline-flex";
      dictEl.textContent = `내 사전 ${fmtNum(dictHits)}건`;
    } else {
      dictEl.style.display = "none";
    }
    const encErrEl = $("bStatEncErr");
    const encErrRows = state.batchMeta?.encoding_error_rows || 0;
    if (encErrRows > 0) {
      encErrEl.style.display = "inline-flex";
      encErrEl.textContent = `인코딩 손상 ${fmtNum(encErrRows)}건`;
      encErrEl.title = "깨진 바이트가 포함된 행입니다. 자동 승인되지 않고 '없음'으로 분리되었습니다";
    } else {
      encErrEl.style.display = "none";
    }
    const bldgEl = $("bStatBldg");
    if (state.buildingRowsCount > 0) {
      bldgEl.style.display = "inline-flex";
      bldgEl.textContent = `같은 건물 ${fmtNum(state.buildingRowsCount)}건 (${fmtNum(state.buildingGroupsCount)}그룹)`;
    } else {
      bldgEl.style.display = "none";
    }
    const dupEl = $("bStatDup");
    if (state.deliveryRowsCount > 0) {
      dupEl.style.display = "inline-flex";
      dupEl.textContent = `같은 배송지 ${fmtNum(state.deliveryRowsCount)}건 (${fmtNum(state.deliveryGroupsCount)}그룹)`;
    } else {
      dupEl.style.display = "none";
    }
    const checkEl = $("bStatDeliveryCheck");
    const checkCount = state.deliveryCheckIndices.size;
    if (checkCount > 0) {
      checkEl.style.display = "inline-flex";
      checkEl.textContent = `배송지 확인 필요 ${fmtNum(checkCount)}건`;
      checkEl.title = "같은 건물에 다른 주문이 있는데, 동·층·호로 해석되지 못한 상세주소가 달라 같은 배송지인지 정하지 못한 행입니다";
    } else {
      checkEl.style.display = "none";
    }
    const truncEl = $("bStatTruncated");
    if (state.batchMeta?.truncated) {
      truncEl.style.display = "inline-flex";
      truncEl.textContent = `처리 한도 초과: 앞 ${fmtNum(c.total)}건만 처리됨`;
      truncEl.title = "나머지 행은 결과와 내보내기 파일에 들어 있지 않습니다. 파일을 나눠 다시 처리해 주세요";
    } else {
      truncEl.style.display = "none";
    }
    const emptyEl = $("bStatEmpty");
    const emptyInputs = state.batchMeta?.empty_inputs || 0;
    if (emptyInputs > 0) {
      emptyEl.style.display = "inline-flex";
      emptyEl.textContent = `주소 빈 행 ${fmtNum(emptyInputs)}건`;
      emptyEl.title = "주소 칸이 비어 있는 행입니다. 결과에는 '없음'으로 남아 있습니다";
    } else {
      emptyEl.style.display = "none";
    }
    $("bStatSpeed").textContent = rps > 0 ? `${ms.toFixed(1)}ms (${fmtNum(rps)}건/초)` : `${ms.toFixed(1)}ms`;

    renderBatchTable();
    renderReviewView();
  }

  $("batchFilterPills").querySelectorAll("[data-filter]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.filter = btn.dataset.filter;
      state.page = 0;
      $("batchFilterPills").querySelectorAll("[data-filter]").forEach((b) => {
        b.classList.toggle("active", b === btn);
      });
      renderBatchTable();
    });
  });

  $("batchFilterQuery").addEventListener("input", () => {
    state.filterQuery = $("batchFilterQuery").value.trim().toLowerCase();
    state.page = 0;
    renderBatchTable();
  });

  function filteredBatchIndices() {
    const out = [];
    for (let i = 0; i < state.batchRows.length; i++) {
      const row = state.batchRows[i];
      const eff = effectiveRow(row, i);
      const bldg = state.buildingInfo.get(i);
      const deliv = state.deliveryInfo.get(i);
      const isCheck = state.deliveryCheckIndices.has(i);
      if (state.filter === "bldg") {
        if (!bldg) continue;
      } else if (state.filter === "dup") {
        if (!deliv) continue;
      } else if (state.filter === "delivery_check") {
        if (!isCheck) continue;
      } else if (state.filter !== "all" && eff.category !== state.filter) {
        continue;
      }
      if (state.filterQuery) {
        const origStr = (row.orig || []).join(" ");
        const grpStr = `${bldg ? bldg.group : ""} ${deliv ? deliv.group : ""} ${isCheck ? "확인 필요" : ""}`;
        const hay = `${origStr} ${row.input} ${eff.road} ${eff.detail} ${eff.english} ${row.code} ${grpStr}`.toLowerCase();
        if (!hay.includes(state.filterQuery)) continue;
      }
      out.push(i);
    }
    return out;
  }

  function renderBatchTable() {
    const indices = filteredBatchIndices();
    const totalPages = Math.max(1, Math.ceil(indices.length / state.pageSize));
    if (state.page >= totalPages) state.page = totalPages - 1;
    const start = state.page * state.pageSize;
    const slice = indices.slice(start, start + state.pageSize);

    const tbody = $("batchTableBody");
    const expert = isExpert();
    if (slice.length === 0) {
      tbody.innerHTML = `<tr><td colspan="6" class="empty-state">조건에 맞는 행이 없습니다.</td></tr>`;
    } else {
      tbody.innerHTML = slice.map((idx) => {
        const row = state.batchRows[idx];
        const eff = effectiveRow(row, idx);
        const bldg = state.buildingInfo.get(idx);
        const deliv = state.deliveryInfo.get(idx);
        const isCheck = state.deliveryCheckIndices.has(idx);
        // 쉬운 보기에서는 묶음 번호(B001·D001) 대신 건수만 말로 보여 준다.
        const bldgBadge = bldg
          ? ` <span class="pill bldg" title="같은 건물(동일 건물관리번호) ${bldg.count}건">${expert ? `건물 ${escapeHtml(bldg.group)} (${bldg.count})` : `같은 건물 ${bldg.count}건`}</span>`
          : "";
        const delivBadge = deliv
          ? ` <span class="pill dup" title="같은 배송 지점(건물+동·층·호 일치) ${deliv.count}건">${expert ? `배송지 ${escapeHtml(deliv.group)} (${deliv.count})` : `같은 배송지 ${deliv.count}건`}</span>`
          : isCheck
            ? ` <span class="pill check" title="미해석 상세주소(${escapeHtml(eff.detailOther || eff.detail)})가 같은 건물의 다른 주문과 달라 같은 배송 지점인지 정하지 못했습니다">배송지 확인 필요</span>`
            : "";
        const canReview = row.status_key === "ambiguous" || row.status_key === "not_found" || eff.category === "review" || eff.category === "manual";
        return `
          <tr ${canReview ? `style="cursor:pointer;" data-review-idx="${idx}"` : ""}>
            <td class="cell-num">${row.src_row ?? idx + 1}</td>
            <td>${escapeHtml(row.input)}</td>
            <td class="${eff.road ? "cell-strong" : ""}">
              ${escapeHtml(eff.road || row.reason || "—")}
              ${eff.category === "review" || eff.category === "not_found" ? hintHtml(row, "cell-sub fix-hint") : ""}
              ${!eff.road && (eff.jibun || eff.postal)
                ? `<div class="cell-sub">후보 공통: ${escapeHtml([eff.jibun ? `지번 ${eff.jibun}` : "", eff.postal ? `우편번호 ${eff.postal}` : ""].filter(Boolean).join(" · "))}</div>`
                : ""}
              ${eff.english ? `<div class="cell-sub">${escapeHtml(eff.english)}</div>` : ""}
            </td>
            <td><span class="pill ${eff.badgeClass}" ${expert ? "" : `title="${escapeHtml(row.code_label || "")}"`}>${escapeHtml(expert ? eff.badgeText : eff.plainText)}</span>${bldgBadge}${delivBadge}</td>
            <td class="expert-only"><span class="pill code" title="${escapeHtml(row.code_label || "")}">${escapeHtml(row.code)}</span></td>
            <td class="cell-conf" style="text-align:right;">${escapeHtml(expert ? eff.confText : eff.plainConf)}</td>
          </tr>
        `;
      }).join("");
      tbody.querySelectorAll("[data-review-idx]").forEach((tr) => {
        tr.addEventListener("click", () => {
          state.reviewRowIndex = Number(tr.dataset.reviewIdx);
          switchTab("review");
        });
      });
    }

    const pag = $("batchPagination");
    pag.innerHTML = `
      <span>표시 ${fmtNum(indices.length)}건 중 ${slice.length ? `${start + 1}–${start + slice.length}` : "0"}</span>
      <div>
        <button class="btn sm" id="prevPageBtn" type="button" ${state.page <= 0 ? "disabled" : ""}>이전</button>
        <span class="mono-num">${state.page + 1} / ${totalPages}</span>
        <button class="btn sm" id="nextPageBtn" type="button" ${state.page + 1 >= totalPages ? "disabled" : ""}>다음</button>
      </div>
    `;
    $("prevPageBtn")?.addEventListener("click", () => { state.page--; renderBatchTable(); });
    $("nextPageBtn")?.addEventListener("click", () => { state.page++; renderBatchTable(); });
  }

  // Review Queue (모호·저신뢰·없음 행 모두 검토 가능)
  function reviewQueueIndices() {
    const out = [];
    for (let i = 0; i < state.batchRows.length; i++) {
      const row = state.batchRows[i];
      const eff = effectiveRow(row, i);
      if (eff.category === "review" || eff.category === "manual" || eff.category === "not_found") {
        out.push(i);
      }
    }
    return out;
  }

  function renderReviewView() {
    const queue = reviewQueueIndices();
    const done = queue.filter((i) => state.overrides.has(i)).length;
    const pending = queue.length - done;
    $("reviewProgressPill").textContent = queue.length
      ? `검토 완료 ${done} / ${queue.length} (남음 ${pending}건)`
      : "검토 대상 없음";

    const listEl = $("reviewList");
    const detailEl = $("reviewDetailCard");
    if (queue.length === 0) {
      listEl.innerHTML = `<div class="empty-state">여러 주소를 정리하면 후보가 여럿이거나, 확인이 필요하거나, 찾지 못한 주소가 여기에 모입니다.</div>`;
      detailEl.innerHTML = `<div class="empty-state">왼쪽 목록에서 주소를 고르면 맞는 후보를 직접 고를 수 있습니다.</div>`;
      return;
    }

    if (state.reviewRowIndex === null || !queue.includes(state.reviewRowIndex)) {
      state.reviewRowIndex = queue.find((i) => !state.overrides.has(i)) ?? queue[0];
    }

    listEl.innerHTML = queue.map((idx) => {
      const row = state.batchRows[idx];
      const eff = effectiveRow(row, idx);
      const active = idx === state.reviewRowIndex ? "active" : "";
      return `
        <div class="review-row ${active}" data-qidx="${idx}">
          <div class="review-row-title">${escapeHtml(rowLabel(row, idx))} ${escapeHtml(row.input)}</div>
          <div class="review-row-meta">
            <span class="pill ${eff.badgeClass}" style="font-size:11px; padding:3px 9px;">${escapeHtml(isExpert() ? eff.badgeText : eff.plainText)}</span>
            <span class="mono-num">${escapeHtml(isExpert() ? eff.confText : eff.plainConf)}</span>
          </div>
        </div>
      `;
    }).join("");

    listEl.querySelectorAll("[data-qidx]").forEach((el) => {
      el.addEventListener("click", () => {
        state.reviewRowIndex = Number(el.dataset.qidx);
        renderReviewView();
      });
    });

    const curIdx = state.reviewRowIndex;
    const row = state.batchRows[curIdx];
    const selectedOv = state.overrides.get(curIdx);
    const hasOverride = selectedOv !== undefined;
    const cands = rowCandidates(row);
    const isNotFound = row.status_key === "not_found";

    if (isNotFound && !row._sugsLoaded) {
      row._sugsLoaded = true;
      fetch(`/api/suggest?q=${encodeURIComponent(row.input)}&limit=5`)
        .then((r) => r.json())
        .then((d) => {
          row.suggestions = d.suggestions || [];
          if (state.reviewRowIndex === curIdx) renderReviewView();
        })
        .catch(() => {});
    }

    const sugs = row.suggestions || [];
    const itemsHtml = isNotFound
      ? (sugs.length > 0
          ? `
            <div class="list-caption">
              <span>비슷한 주소 추천 (맞는 주소를 클릭해 채택) ${helpTip("비슷한 주소 추천")}</span>
            </div>
            <div class="candidates-grid">
              ${sugs.map((s, si) => {
                const isSel = selectedOv && typeof selectedOv === "object" && selectedOv.mgmt_no === s.mgmt_no;
                return `
                  <div class="cand-item clickable ${isSel ? "selected" : ""}" data-pick-sug="${si}">
                    <span class="cand-num">${si + 1}</span>
                    <div class="cand-body">
                      <div class="cand-road">${escapeHtml(s.road_address)}</div>
                      <div class="cand-sub">
                        ${s.jibun_address ? `지번 ${escapeHtml(s.jibun_address)} · ` : ""}우편번호 ${escapeHtml(s.postal_code)}${s.building_name ? ` · ${escapeHtml(s.building_name)}` : ""}
                      </div>
                      <div class="suggest-reasons">
                        ${(s.reasons || []).map((rs) => `<span class="reason-chip">${escapeHtml(rs)}</span>`).join("")}
                      </div>
                    </div>
                    <span class="score-pill" title="입력과 비슷한 정도">${Math.round((s.score || 0) * 100)}%</span>
                    <span class="btn sm ${isSel ? "primary" : ""}">${isSel ? "채택됨" : "이 추천 채택"}</span>
                  </div>
                `;
              }).join("")}
            </div>
          `
          : `<div class="empty-state">${row._sugsLoaded ? "추천할 만한 비슷한 주소가 없습니다." : "비슷한 주소를 찾는 중…"}</div>`)
      : `
        <div class="list-caption">
          <span>맞는 후보를 누르거나 숫자 키(1–${Math.min(9, cands.length)})를 눌러 고르세요</span>
        </div>
        <div class="candidates-grid">
          ${cands.map((c, ci) => `
            <div class="cand-item clickable ${selectedOv === ci ? "selected" : ""}" data-pick="${ci}">
              <span class="cand-num">${ci + 1}</span>
              <div class="cand-body">
                <div class="cand-road">${escapeHtml(c.road_address)}</div>
                <div class="cand-sub">
                  ${c.jibun_address ? `지번 ${escapeHtml(c.jibun_address)} · ` : ""}우편번호 ${escapeHtml(c.postal_code)}${c.building_name ? ` · ${escapeHtml(c.building_name)}` : ""}
                </div>
              </div>
              <span class="btn sm ${selectedOv === ci ? "primary" : ""}">${selectedOv === ci ? "선택됨" : "이 주소로 하기"}</span>
            </div>
          `).join("")}
        </div>
      `;

    const expert = isExpert();
    const curEff = effectiveRow(row, curIdx);
    const reviewConfPill = expert
      ? confidenceText(row.confidence, true)
      : (row.status_key === "confirmed" && !hasOverride
        ? confidenceText(row.confidence, false)
        : "");
    detailEl.innerHTML = `
      <div class="result-top">
        <div class="verdict-group">
          <span class="pill ${hasOverride ? "manual" : row.status_key}">
            ${hasOverride ? "직접 고름" : escapeHtml(expert ? row.status : curEff.plainText)}
          </span>
          ${reviewConfPill ? `<span>${reviewConfPill}${helpTip("신뢰도")}</span>` : ""}
        </div>
        <div class="result-top-right">
          ${expert ? `<span class="pill code">${escapeHtml(row.code)}</span>` : ""}
          <span>${escapeHtml(row.code_label || "")}</span>
          ${hasOverride
            ? `<button type="button" class="btn sm" id="undoOverrideBtn">고른 것 취소</button>`
            : ""}
        </div>
      </div>
      <div class="meta-label">원본 입력 (${escapeHtml(rowLabel(row, curIdx))})</div>
      <div class="result-headline">${escapeHtml(row.input)}</div>
      ${row.reason ? `<div class="reason-banner">${escapeHtml(row.reason)}</div>` : ""}
      ${hasOverride ? "" : hintHtml(row)}
      ${renderExplanation(row.explanation)}
      ${itemsHtml}
    `;

    $("undoOverrideBtn")?.addEventListener("click", async () => {
      const beforeUndo = effectiveRow(row, curIdx).mgmt_no || "";
      state.overrides.delete(curIdx);
      state.reviewDirty = true;
      auditEvent({
        event: "review",
        src_row: row.src_row ?? curIdx + 1,
        method: "undo",
        before: beforeUndo,
        after: effectiveRow(row, curIdx).mgmt_no || "",
        remembered: "0",
      });
      const change = state.dictChanges.get(curIdx);
      if (change) {
        state.dictChanges.delete(curIdx);
        const prev = change.previous;
        const restored = prev
          ? await saveToUserDict({
            pattern: prev.pattern,
            mgmt_no: prev.mgmt_no || "",
            road_address: prev.road_address || "",
            detail: prev.detail || "",
            note: prev.note || "",
          })
          : await deleteFromUserDict(change.pattern);
        showToast(
          restored
            ? "확정을 취소하고 내 사전도 이전 상태로 되돌렸습니다"
            : "확정은 취소했지만 내 사전은 되돌리지 못했습니다. 내 사전 탭에서 확인해 주세요"
        );
      }
      refreshBatchUi();
    });

    detailEl.querySelectorAll("[data-pick]").forEach((el) => {
      el.addEventListener("click", () => pickCandidate(curIdx, Number(el.dataset.pick)));
    });
    detailEl.querySelectorAll("[data-pick-sug]").forEach((el) => {
      el.addEventListener("click", () => {
        const sug = sugs[Number(el.dataset.pickSug)];
        if (sug) pickSuggestion(curIdx, sug);
      });
    });
  }

  /** 검토·내보내기를 서버 작업 기록에 남긴다. 값은 모두 문자열로 보내며, 실패해도 작업은 계속한다. */
  function auditEvent(fields) {
    const job = state.batchMeta?.job_id;
    if (!job) return;
    const body = { job };
    for (const [key, value] of Object.entries(fields)) body[key] = value == null ? "" : String(value);
    fetch("/api/audit", {
      method: "POST",
      headers: { "Content-Type": "application/json; charset=utf-8" },
      body: JSON.stringify(body),
    }).catch(() => {});
  }

  /** 내보내기를 기록하고, 저장하지 않은 검토 결과 경고를 끈다. */
  function auditExport(format, rowCount) {
    state.reviewDirty = false;
    auditEvent({ event: "export", format, rows: rowCount, manual_rows: state.overrides.size });
  }

  window.addEventListener("beforeunload", (e) => {
    if (!state.reviewDirty) return;
    // 자동 저장이 끝났으면 다시 열어 이어서 할 수 있으므로 막지 않는다.
    if (batchSaveState === "saved") return;
    e.preventDefault();
    e.returnValue = "";
  });

  /** 행 확정과 함께 사전에 저장하고, 취소할 때 되돌릴 수 있게 이전 항목을 기록한다. */
  async function rememberRowChoice(rowIdx, entry) {
    const saved = await saveToUserDict(entry);
    if (!saved) return false;
    if (!state.dictChanges.has(rowIdx)) {
      state.dictChanges.set(rowIdx, { pattern: entry.pattern, previous: saved.previous || null });
    }
    return true;
  }

  async function pickSuggestion(rowIdx, sug) {
    const row = state.batchRows[rowIdx];
    const before = row ? effectiveRow(row, rowIdx).mgmt_no || "" : "";
    state.overrides.set(rowIdx, sug);
    state.reviewDirty = true;
    const shouldRemember = $("reviewRememberCheck")?.checked && row;
    let remembered = false;
    if (shouldRemember) {
      remembered = await rememberRowChoice(rowIdx, {
        pattern: row.input,
        mgmt_no: sug.mgmt_no || "",
        road_address: sug.road_address || "",
        detail: sug.detail || row.detail || "",
        note: "확인할 주소에서 추천 고름",
      });
    }
    auditEvent({
      event: "review",
      src_row: row?.src_row ?? rowIdx + 1,
      method: "suggestion",
      before,
      after: sug.mgmt_no || "",
      remembered: remembered ? "1" : "0",
    });
    const queue = reviewQueueIndices();
    const pos = queue.indexOf(rowIdx);
    const nextPending = queue.slice(pos + 1).find((i) => !state.overrides.has(i))
      ?? queue.find((i) => !state.overrides.has(i));
    if (nextPending !== undefined) state.reviewRowIndex = nextPending;
    refreshBatchUi();
    showToast(
      remembered
        ? `${rowLabel(row, rowIdx)} 추천 주소를 채택하고 내 사전에 기억했습니다`
        : `${rowLabel(row, rowIdx)} 2층 추천 주소를 채택했습니다`
    );
  }

  async function pickCandidate(rowIdx, candIdx) {
    const row = state.batchRows[rowIdx];
    const before = row ? effectiveRow(row, rowIdx).mgmt_no || "" : "";
    state.overrides.set(rowIdx, candIdx);
    state.reviewDirty = true;
    const cand = rowCandidates(row)[candIdx];
    const shouldRemember = $("reviewRememberCheck")?.checked && row && cand;
    let remembered = false;
    if (shouldRemember) {
      remembered = await rememberRowChoice(rowIdx, {
        pattern: row.input,
        mgmt_no: cand.mgmt_no || "",
        road_address: cand.road_address || "",
        detail: row.detail || "",
        note: "확인할 주소에서 직접 고름",
      });
    }
    auditEvent({
      event: "review",
      src_row: row?.src_row ?? rowIdx + 1,
      method: "candidate",
      before,
      after: cand?.mgmt_no || "",
      remembered: remembered ? "1" : "0",
    });
    const queue = reviewQueueIndices();
    const pos = queue.indexOf(rowIdx);
    const nextPending = queue.slice(pos + 1).find((i) => !state.overrides.has(i))
      ?? queue.find((i) => !state.overrides.has(i));
    if (nextPending !== undefined) state.reviewRowIndex = nextPending;
    refreshBatchUi();
    showToast(
      remembered
        ? `${rowLabel(row, rowIdx)} 후보 ${candIdx + 1}번으로 확정하고 내 사전에 기억했습니다`
        : `${rowLabel(row, rowIdx)} 후보 ${candIdx + 1}번으로 골랐습니다`
    );
  }

  // Keyboard shortcuts inside Review tab
  document.addEventListener("keydown", (e) => {
    if (!$("view-review").classList.contains("active")) return;
    if (["INPUT", "TEXTAREA", "SELECT"].includes(document.activeElement?.tagName)) return;
    const queue = reviewQueueIndices();
    if (queue.length === 0 || state.reviewRowIndex === null) return;
    const pos = queue.indexOf(state.reviewRowIndex);
    if (e.key === "ArrowDown" && pos + 1 < queue.length) {
      e.preventDefault();
      state.reviewRowIndex = queue[pos + 1];
      renderReviewView();
    } else if (e.key === "ArrowUp" && pos > 0) {
      e.preventDefault();
      state.reviewRowIndex = queue[pos - 1];
      renderReviewView();
    } else if (/^[1-9]$/.test(e.key)) {
      const ci = Number(e.key) - 1;
      const row = state.batchRows[state.reviewRowIndex];
      if (rowCandidates(row)[ci]) {
        e.preventDefault();
        pickCandidate(state.reviewRowIndex, ci);
      }
    }
  });

  // Exports (원본 열 유지 + 선택 출력 열 + 엑셀/CSV/TSV/JSONL)

  function buildExportTable() {
    const origHeadersRaw = state.batchMeta?.orig_headers || [];
    const maxOrigCols = state.batchRows.reduce((m, r) => Math.max(m, (r.orig || []).length), origHeadersRaw.length);
    const keepOrig = state.keepOrigCols && maxOrigCols > 0;
    const origHeaders = [];
    if (keepOrig) {
      for (let i = 0; i < maxOrigCols; i++) {
        origHeaders.push(origHeadersRaw[i] || (maxOrigCols === 1 ? "입력_주소" : `원본열_${i + 1}`));
      }
    }

    const activeCols = activeExportColumns();
    const headers = [...origHeaders, ...activeCols.map((c) => c.header)];

    const marks = [];
    const rows = state.batchRows.map((row, idx) => {
      const eff = effectiveRow(row, idx);
      const bldg = state.buildingInfo.get(idx);
      const deliv = state.deliveryInfo.get(idx);
      const isCheck = state.deliveryCheckIndices.has(idx);
      marks.push(rowMark(eff, isCheck));
      const isManual = eff.category === "manual";
      const statusOut = isManual ? eff.badgeText : row.status;
      const out = [];
      if (keepOrig) {
        const orig = row.orig || [row.input];
        for (let i = 0; i < maxOrigCols; i++) {
          out.push(orig[i] ?? "");
        }
      }
      for (const col of activeCols) {
        switch (col.id) {
          case "road": out.push(eff.road); break;
          case "english": out.push(eff.english); break;
          case "jibun": out.push(eff.jibun); break;
          case "postal": out.push(eff.postal); break;
          case "detail": out.push(eff.detail); break;
          case "status": out.push(statusOut); break;
          case "approval": out.push(approvalLabel(eff)); break;
          // 수동으로 고른 행에 엔진 1순위의 신뢰도·코드를 붙이면 다른 후보의 점수로 오해된다.
          case "confidence": out.push(!isManual && typeof row.confidence === "number" ? row.confidence.toFixed(4) : ""); break;
          case "building_group": out.push(bldg ? `${bldg.group} (${bldg.count})` : ""); break;
          case "delivery_group":
            out.push(deliv ? `${deliv.group} (${deliv.count})` : (isCheck ? "확인 필요 (미해석 상세)" : ""));
            break;
          case "code": out.push(isManual ? "manual" : (row.code || "")); break;
          case "building": out.push(eff.building); break;
          case "admin_dong": out.push(eff.admin_dong); break;
          case "mgmt_no": out.push(eff.mgmt_no); break;
          case "road_code": out.push(eff.road_code); break;
          case "legal_dong_code": out.push(eff.legal_dong_code); break;
          case "pnu": out.push(eff.pnu); break;
          case "reason": out.push(row.reason || ""); break;
          case "src_row": out.push(row.src_row ? String(row.src_row) : ""); break;
          default: out.push("");
        }
      }
      return out;
    });

    return { headers, rows, marks };
  }

  /** 내보낸 뒤 세 단계 안내를 마친 것으로 표시한다. */
  function markExported() {
    state.exported = true;
    renderBatchSteps(batchCounts());
  }

  function downloadBlob(content, filename, mime) {
    const blob = new Blob([content], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  }

  async function exportXlsx() {
    if (state.batchRows.length === 0) return;
    const { headers, rows, marks } = buildExportTable();
    try {
      const res = await fetch("/api/export/xlsx?sheet=%EC%A0%95%EC%A0%9C%EA%B2%B0%EA%B3%BC", {
        method: "POST",
        headers: { "Content-Type": "application/json; charset=utf-8" },
        body: JSON.stringify({ headers, rows, marks }),
      });
      if (!res.ok) {
        const err = await res.json().catch(() => ({}));
        const msg = err.error || "엑셀 생성 중 오류가 발생했습니다";
        showBatchError(msg);
        showToast(msg);
        return;
      }
      const buf = await res.arrayBuffer();
      const name = exportFileName(state.uploadedName, "xlsx");
      downloadBlob(buf, name, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");
      auditExport("xlsx", rows.length);
      markExported();
      showToast(`${name} 파일을 저장했습니다. 확인할 줄은 노란색, 못 찾은 줄은 빨간색이에요`);
    } catch {
      showToast("엑셀 파일을 내려받지 못했습니다");
    }
  }

  function exportCsv() {
    if (state.batchRows.length === 0) return;
    const { headers, rows } = buildExportTable();
    const lines = [
      headers.map((c) => csvQuote(neutralizeFormula(c))).join(","),
      ...rows.map((r) => r.map((c) => csvQuote(neutralizeFormula(c))).join(",")),
    ];
    downloadBlob("\uFEFF" + lines.join("\r\n") + "\r\n", exportFileName(state.uploadedName, "csv"), "text/csv;charset=utf-8");
    auditExport("csv", rows.length);
    markExported();
    showToast(`${exportFileName(state.uploadedName, "csv")} 파일을 저장했습니다`);
  }

  function exportTsv() {
    if (state.batchRows.length === 0) return;
    const { headers, rows } = buildExportTable();
    const lines = [
      headers.map((c) => sanitizeCell(neutralizeFormula(c))).join("\t"),
      ...rows.map((r) => r.map((c) => sanitizeCell(neutralizeFormula(c))).join("\t")),
    ];
    downloadBlob("\uFEFF" + lines.join("\n") + "\n", exportFileName(state.uploadedName, "tsv"), "text/tab-separated-values;charset=utf-8");
    auditExport("tsv", rows.length);
    markExported();
    showToast(`${exportFileName(state.uploadedName, "tsv")} 파일을 저장했습니다`);
  }

  function exportJsonl() {
    if (state.batchRows.length === 0) return;
    const lines = state.batchRows.map((row, idx) => {
      const eff = effectiveRow(row, idx);
      const bldg = state.buildingInfo.get(idx);
      const deliv = state.deliveryInfo.get(idx);
      const isCheck = state.deliveryCheckIndices.has(idx);
      const isManual = eff.category === "manual";
      return JSON.stringify({
        src_row: row.src_row ?? null,
        orig: row.orig || [row.input],
        input: row.input,
        status: eff.category === "manual" ? eff.badgeText : row.status,
        code: isManual ? "manual" : row.code,
        approval: approvalLabel(eff),
        encoding_error: Boolean(row.encoding_error),
        normalized: eff.road || null,
        english_address: eff.english || null,
        jibun: eff.jibun || null,
        postal_code: eff.postal || null,
        detail: eff.detail,
        detail_other: eff.detailOther,
        mgmt_no: eff.mgmt_no || null,
        road_code: eff.road_code || null,
        legal_dong_code: eff.legal_dong_code || null,
        pnu: eff.pnu || null,
        building_group: bldg ? bldg.group : null,
        building_count: bldg ? bldg.count : 1,
        delivery_group: deliv ? deliv.group : null,
        delivery_count: deliv ? deliv.count : 1,
        delivery_state: eff.deliveryState,
        delivery_needs_check: isCheck,
        total: row.total,
        reason: row.reason,
        confidence: isManual ? null : row.confidence,
        review_state: eff.category,
      });
    });
    downloadBlob(lines.join("\n") + "\n", exportFileName(state.uploadedName, "jsonl"), "application/x-ndjson;charset=utf-8");
    auditExport("jsonl", lines.length);
    markExported();
    showToast(`${exportFileName(state.uploadedName, "jsonl")} 파일을 저장했습니다`);
  }

  $("exportXlsxBtn").addEventListener("click", exportXlsx);
  $("exportCsvBtn").addEventListener("click", exportCsv);
  $("exportTsvBtn").addEventListener("click", exportTsv);
  $("previewExportBtn").addEventListener("click", exportXlsx);
  $("reviewExportBtn").addEventListener("click", exportXlsx);
  $("exportJsonlBtn").addEventListener("click", exportJsonl);
  $("goReviewBtn").addEventListener("click", () => switchTab("review"));
  $("copyCurlBtn").addEventListener("click", () => copyText($("apiCurlBlock").textContent, "API 예시를 복사했습니다"));

  // Monthly DB Update & Rollback
  let dbPollTimer = null;

  function fmtBytesMb(bytes) {
    return `${(Number(bytes || 0) / (1024 * 1024)).toFixed(1)}MB`;
  }

  function renderDbUpdateStatus(st) {
    const badge = $("dbUpdateNavBadge");
    const progBox = $("dbProgressBox");
    const errBox = $("dbErrorBox");
    const prevBox = $("dbPreviewBox");
    const msgBox = $("dbLastMessageBox");
    const previewBtn = $("dbPreviewBtn");

    if (st.last_message) {
      msgBox.textContent = st.last_message;
      msgBox.style.display = "";
    } else {
      msgBox.style.display = "none";
    }

    if (st.phase === "running") {
      badge.style.display = "";
      badge.textContent = `${st.percent || 0}%`;
      progBox.style.display = "";
      $("dbProgressStep").textContent = st.step || "처리 중…";
      $("dbProgressPct").textContent = `${st.percent || 0}%`;
      $("dbProgressBar").style.width = `${Math.min(100, Math.max(2, st.percent || 0))}%`;
      $("dbBuildCancelBtn").style.display = st.cancellable ? "" : "none";
      errBox.style.display = "none";
      prevBox.style.display = "none";
      previewBtn.disabled = true;
      return;
    }

    badge.style.display = st.phase === "ready" ? "" : "none";
    if (st.phase === "ready") badge.textContent = "대기";
    progBox.style.display = "none";
    if (state.info && state.info.can_update) {
      previewBtn.disabled = false;
    }

    if (st.phase === "error" && st.error) {
      errBox.textContent = st.error;
      errBox.style.display = "";
    } else {
      errBox.style.display = "none";
    }

    if (st.phase === "ready" && st.preview) {
      renderDbPreviewPanel(st.preview);
      prevBox.style.display = "";
    } else {
      prevBox.style.display = "none";
      prevBox.innerHTML = "";
    }
  }

  function renderDbPreviewPanel(p) {
    const box = $("dbPreviewBox");
    const diff = p.diff || { old_total: 0, new_total: 0, added: 0, abolished: 0, changed: 0, unchanged: 0, by_sido: [] };
    const imp = p.dict_impact || { total_entries: 0, active_in_new: 0, abolished_in_new: 0, missing_in_new: 0, newly_broken: 0, broken: [] };
    const warningsHtml = (p.warnings || [])
      .map((w) => `<div class="update-banner warn">${escapeHtml(w)}</div>`)
      .join("");
    const verBadge = p.verification
      ? `<span class="stat-pill" style="background:var(--ok-soft); border-color:var(--ok-border); color:var(--ok-text);">자료건수 ${fmtNum(p.verification.checked_items)}개 항목 모두 일치</span>`
      : `<span class="stat-pill" style="background:var(--warn-soft); border-color:var(--warn-border); color:var(--warn-text);">자료건수 검증 생략 (강제 진행)</span>`;

    const sidoRows = (diff.by_sido || [])
      .map((s) => `
        <tr>
          <td><strong>${escapeHtml(s.sido)}</strong></td>
          <td class="mono-num" style="text-align:right;">${fmtNum(s.old_total)}</td>
          <td class="mono-num" style="text-align:right;">${fmtNum(s.new_total)}</td>
          <td class="mono-num" style="text-align:right; color:var(--ok-text);">+${fmtNum(s.added)}</td>
          <td class="mono-num" style="text-align:right; color:var(--err-text);">-${fmtNum(s.abolished)}</td>
          <td class="mono-num" style="text-align:right; color:var(--warn-text);">${fmtNum(s.changed)}</td>
        </tr>
      `)
      .join("");

    const brokenRows = (imp.broken || [])
      .map((e) => {
        const stLabel = e.new_state === "abolished" ? "폐지" : "미수록";
        const oldLabel = e.old_state === "active" ? "유지 중이었음" : e.old_state;
        return `
          <tr>
            <td><strong>${escapeHtml(e.pattern)}</strong></td>
            <td class="mono-num">${escapeHtml(e.mgmt_no || "—")}</td>
            <td>${escapeHtml(oldLabel)}</td>
            <td style="color:var(--err-text); font-weight:700;">${stLabel}</td>
            <td>${escapeHtml(e.note || e.road_address || "—")}</td>
          </tr>
        `;
      })
      .join("");

    const dictSection = imp.total_entries === 0
      ? `<p style="font-size:13px; color:var(--text-muted); margin-top:10px;">등록된 사용자 사전 항목이 없습니다.</p>`
      : imp.broken.length === 0
        ? `<div class="update-banner ok" style="margin-top:12px;">사용자 사전 ${fmtNum(imp.total_entries)}건 모두 새 자료에서도 그대로 쓸 수 있습니다.</div>`
        : `
          <div style="margin-top:14px;">
            <div style="font-size:13.5px; font-weight:700; margin-bottom:8px; color:var(--err-text);">
              사용자 사전 영향: 전체 ${fmtNum(imp.total_entries)}건 중 ${fmtNum(imp.broken.length)}건 끊김 (폐지 ${fmtNum(imp.abolished_in_new)} · 미수록 ${fmtNum(imp.missing_in_new)} · 이전 유효 ${fmtNum(imp.newly_broken)})
            </div>
            <div class="table-wrap" style="max-height:220px; overflow:auto;">
              <table class="glass-table">
                <thead>
                  <tr>
                    <th>입력 패턴</th>
                    <th>관리번호</th>
                    <th>이전 상태</th>
                    <th>새 자료에서</th>
                    <th>메모 / 저장 주소</th>
                  </tr>
                </thead>
                <tbody>${brokenRows}</tbody>
              </table>
            </div>
          </div>
        `;

    box.innerHTML = `
      <div style="padding-top:14px; border-top:1px solid var(--divider);">
        <div class="card-header" style="margin-bottom:8px;">
          <span class="card-title">갱신 영향 미리 보기</span>
          ${verBadge}
          <span class="stat-pill">새 기준일 ${escapeHtml(p.new_base_date_label || "알 수 없음")}</span>
          <span class="stat-pill">캐시 v${p.cache_version} · ${fmtBytesMb(p.file_size)}</span>
        </div>
        ${warningsHtml}
        <div class="diff-kpi-row">
          <div class="diff-kpi">
            <div class="diff-kpi-label">유효 건물</div>
            <div class="diff-kpi-val">${fmtNum(diff.new_total)}</div>
          </div>
          <div class="diff-kpi">
            <div class="diff-kpi-label">추가</div>
            <div class="diff-kpi-val add">+${fmtNum(diff.added)}</div>
          </div>
          <div class="diff-kpi">
            <div class="diff-kpi-label">폐지</div>
            <div class="diff-kpi-val del">-${fmtNum(diff.abolished)}</div>
          </div>
          <div class="diff-kpi">
            <div class="diff-kpi-label">변경</div>
            <div class="diff-kpi-val chg">${fmtNum(diff.changed)}</div>
          </div>
          <div class="diff-kpi">
            <div class="diff-kpi-label">사전 영향</div>
            <div class="diff-kpi-val ${imp.broken.length ? "del" : ""}">${fmtNum(imp.broken.length)}건</div>
          </div>
        </div>
        ${p.old_addresses ? `
          <div style="font-size:13px; color:var(--text-muted); margin:8px 0 0;">
            도로명주소가 바뀌거나 없어진 건물 ${fmtNum(p.old_addresses)}곳의 옛 주소를 기억해 둡니다. 교체한 뒤에도 옛 도로명주소로 적은 주소를 지금 주소로 찾습니다.
          </div>
        ` : ""}
        ${sidoRows ? `
          <div style="font-size:13px; font-weight:700; margin:10px 0 6px;">시도별 변경 요약</div>
          <div class="table-wrap" style="max-height:240px; overflow:auto;">
            <table class="glass-table">
              <thead>
                <tr>
                  <th>시도</th>
                  <th style="text-align:right;">이전</th>
                  <th style="text-align:right;">새 자료</th>
                  <th style="text-align:right;">추가</th>
                  <th style="text-align:right;">폐지</th>
                  <th style="text-align:right;">변경</th>
                </tr>
              </thead>
              <tbody>${sidoRows}</tbody>
            </table>
          </div>
        ` : ""}
        ${dictSection}
        <div class="update-actions">
          <button type="button" class="btn primary" id="dbApplyBtn">새 자료로 바꾸기</button>
          <button type="button" class="btn" id="dbCancelBtn">취소 (임시 캐시 삭제)</button>
          <span style="font-size:12px; color:var(--text-muted);">교체 전 기존 캐시는 <code>.prev</code> 파일로, 그 전 백업은 <code>.prev2</code> 파일로 자동 보관됩니다.</span>
        </div>
      </div>
    `;

    $("dbApplyBtn").addEventListener("click", applyStagedDb);
    $("dbCancelBtn").addEventListener("click", cancelStagedDb);
  }

  async function pollDbStatusOnce() {
    try {
      const res = await fetch("/api/db/status");
      if (!res.ok) return;
      const st = await res.json();
      renderDbUpdateStatus(st);
      if (st.phase === "running") {
        clearTimeout(dbPollTimer);
        dbPollTimer = setTimeout(pollDbStatusOnce, 400);
      } else {
        clearTimeout(dbPollTimer);
        dbPollTimer = null;
      }
    } catch {
      clearTimeout(dbPollTimer);
      dbPollTimer = null;
    }
  }

  $("dbUpdateForm").addEventListener("submit", async (e) => {
    e.preventDefault();
    const dir = $("dbUpdateDirInput").value.trim();
    const force = $("dbUpdateForceCheck").checked;
    if (!dir) {
      showToast("주소DB 폴더 경로를 입력해 주세요");
      return;
    }
    $("dbErrorBox").style.display = "none";
    try {
      const res = await fetch("/api/db/preview", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ dir, force }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        $("dbErrorBox").textContent = data.error || "검증을 시작하지 못했습니다";
        $("dbErrorBox").style.display = "";
        return;
      }
      showToast("새 주소DB 검증과 미리 보기를 시작했습니다");
      pollDbStatusOnce();
    } catch {
      $("dbErrorBox").textContent = "서버와 통신하지 못했습니다";
      $("dbErrorBox").style.display = "";
    }
  });

  async function applyStagedDb() {
    const btn = $("dbApplyBtn");
    if (btn) btn.disabled = true;
    try {
      const res = await fetch("/api/db/apply", { method: "POST" });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        $("dbErrorBox").textContent = data.error || "DB 교체에 실패했습니다";
        $("dbErrorBox").style.display = "";
        if (btn) btn.disabled = false;
        return;
      }
      showToast(data.message || "새 주소 자료로 바꿨습니다");
      await loadInfo(false);
      await loadUserDict();
      await pollDbStatusOnce();
      const q = $("searchInput").value.trim();
      if (q) runSingleSearch(q, false);
    } catch {
      showToast("DB 교체 요청에 실패했습니다");
      if (btn) btn.disabled = false;
    }
  }

  $("dbBuildCancelBtn").addEventListener("click", async () => {
    $("dbBuildCancelBtn").disabled = true;
    try {
      const res = await fetch("/api/db/cancel", { method: "POST" });
      const data = await res.json().catch(() => ({}));
      showToast(res.ok ? "지금 단계를 마치는 대로 검증·빌드를 멈춥니다" : data.error || "취소 요청에 실패했습니다");
    } catch {
      showToast("취소 요청에 실패했습니다");
    } finally {
      $("dbBuildCancelBtn").disabled = false;
    }
    pollDbStatusOnce();
  });

  async function cancelStagedDb() {
    try {
      await fetch("/api/db/cancel", { method: "POST" });
      showToast("대기 중인 임시 캐시를 취소했습니다");
      pollDbStatusOnce();
    } catch {
      showToast("취소 요청에 실패했습니다");
    }
  }

  $("dbRollbackBtn").addEventListener("click", async () => {
    const label = state.info && state.info.backup_base_date_label ? state.info.backup_base_date_label : "알 수 없음";
    if (!confirm(`이전 백업 DB(기준일 ${label})로 되돌릴까요? 되돌리기 전 백업 파일 무결성을 검증합니다.`)) {
      return;
    }
    const btn = $("dbRollbackBtn");
    btn.disabled = true;
    try {
      const res = await fetch("/api/db/rollback", { method: "POST" });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        $("dbErrorBox").textContent = data.error || "되돌리기에 실패했습니다";
        $("dbErrorBox").style.display = "";
        btn.disabled = false;
        return;
      }
      showToast(data.message || "이전 자료로 되돌렸습니다");
      await loadInfo(false);
      await loadUserDict();
      await pollDbStatusOnce();
      const q = $("searchInput").value.trim();
      if (q) runSingleSearch(q, false);
    } catch {
      showToast("되돌리기 요청에 실패했습니다");
    } finally {
      btn.disabled = false;
    }
  });

  // 일괄 작업 자동 저장: 이 PC 브라우저(IndexedDB)에만 보관하고 7일이 지나면 지운다.
  const BATCH_STORE_DB = "barojuso";
  const BATCH_STORE = "batch";
  const BATCH_KEY = "current";
  const BATCH_KEEP_MS = 7 * 24 * 60 * 60 * 1000;
  let batchSaveTimer = null;
  let batchSaveState = "none"; // none | pending | saved | failed

  function openBatchStore() {
    return new Promise((resolve, reject) => {
      if (!window.indexedDB) {
        reject(new Error("IndexedDB 없음"));
        return;
      }
      const req = indexedDB.open(BATCH_STORE_DB, 1);
      req.onupgradeneeded = () => req.result.createObjectStore(BATCH_STORE);
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
  }

  async function batchStoreOp(mode, fn) {
    const db = await openBatchStore();
    try {
      return await new Promise((resolve, reject) => {
        const tx = db.transaction(BATCH_STORE, mode);
        const req = fn(tx.objectStore(BATCH_STORE));
        tx.oncomplete = () => resolve(req ? req.result : undefined);
        tx.onerror = () => reject(tx.error);
        tx.onabort = () => reject(tx.error);
      });
    } finally {
      db.close();
    }
  }

  function snapshotBatch() {
    const meta = Object.assign({}, state.batchMeta || {});
    delete meta.rows;
    return {
      version: 1,
      savedAt: Date.now(),
      baseDate: state.info?.base_date || null,
      name: state.uploadedName || "",
      meta,
      rows: state.batchRows,
      overrides: [...state.overrides.entries()],
      dictChanges: [...state.dictChanges.entries()],
      threshold: state.threshold,
      keepOrigCols: state.keepOrigCols,
      exportCols: [...state.exportCols],
      reviewDirty: Boolean(state.reviewDirty),
    };
  }

  function scheduleBatchSave() {
    if (state.batchRows.length === 0) return;
    batchSaveState = "pending";
    clearTimeout(batchSaveTimer);
    batchSaveTimer = setTimeout(saveBatchNow, 600);
  }

  async function saveBatchNow() {
    clearTimeout(batchSaveTimer);
    if (state.batchRows.length === 0) return;
    try {
      await batchStoreOp("readwrite", (s) => s.put(snapshotBatch(), BATCH_KEY));
      batchSaveState = "saved";
    } catch {
      batchSaveState = "failed";
    }
    renderBatchSaveNote();
  }

  async function loadSavedBatch() {
    try {
      return await batchStoreOp("readonly", (s) => s.get(BATCH_KEY));
    } catch {
      return null;
    }
  }

  async function clearSavedBatch() {
    try {
      await batchStoreOp("readwrite", (s) => s.delete(BATCH_KEY));
    } catch {
      /* 저장소를 쓸 수 없으면 지울 것도 없다 */
    }
  }

  function renderBatchSaveNote() {
    const note = $("batchSaveNote");
    if (batchSaveState === "saved") {
      note.innerHTML =
        `<span>작업 내용을 이 PC 브라우저에만 자동 저장했습니다. 창을 닫아도 7일 동안 이어서 할 수 있습니다.</span>` +
        `<button type="button" class="btn sm" id="batchForgetBtn">저장본 지우기</button>`;
      note.className = "batch-save-note";
      note.style.display = "";
      $("batchForgetBtn").addEventListener("click", async () => {
        await clearSavedBatch();
        batchSaveState = "none";
        note.style.display = "none";
        showToast("저장해 둔 작업을 지웠습니다. 다시 고치면 새로 저장됩니다");
      });
    } else if (batchSaveState === "failed") {
      note.textContent = "자동 저장에 실패했습니다. 창을 닫기 전에 결과를 내보내 주세요.";
      note.className = "batch-save-note warn";
      note.style.display = "";
    } else {
      note.style.display = "none";
    }
  }

  async function offerBatchRestore() {
    const saved = await loadSavedBatch();
    if (!saved || saved.version !== 1 || !Array.isArray(saved.rows) || saved.rows.length === 0) return;
    if (Date.now() - Number(saved.savedAt || 0) > BATCH_KEEP_MS) {
      await clearSavedBatch();
      return;
    }
    if (state.batchRows.length > 0) return;
    const box = $("batchRestoreBox");
    const when = new Date(saved.savedAt).toLocaleString("ko-KR");
    const manual = (saved.overrides || []).length;
    const dbChanged = saved.baseDate && state.info?.base_date && saved.baseDate !== state.info.base_date;
    box.innerHTML =
      `<div>지난 작업이 이 PC에 남아 있습니다: <strong>${escapeHtml(saved.name || "붙여 넣은 주소")}</strong> · ` +
      `${fmtNum(saved.rows.length)}행 · 직접 고른 행 ${fmtNum(manual)}개 · ${escapeHtml(when)} 저장` +
      `${dbChanged ? " · 그 뒤 주소DB가 바뀌었으니 결과를 다시 확인해 주세요" : ""}</div>` +
      `<div class="restore-actions">` +
      `<button type="button" class="btn sm primary" id="batchRestoreBtn">이어서 하기</button>` +
      `<button type="button" class="btn sm" id="batchDiscardBtn">지우기</button></div>`;
    box.style.display = "";
    $("batchNavBadge").style.display = "inline-flex";
    $("batchRestoreBtn").addEventListener("click", () => {
      box.style.display = "none";
      $("batchNavBadge").style.display = "none";
      restoreBatch(saved);
    });
    $("batchDiscardBtn").addEventListener("click", async () => {
      await clearSavedBatch();
      box.style.display = "none";
      $("batchNavBadge").style.display = "none";
      showToast("저장해 둔 지난 작업을 지웠습니다");
    });
    showToast("지난 작업을 이어서 할 수 있습니다 (여러 주소 정리 탭)");
  }

  function restoreBatch(saved) {
    state.batchMeta = Object.assign({}, saved.meta || {});
    state.batchRows = saved.rows;
    state.overrides = new Map(saved.overrides || []);
    state.dictChanges = new Map(saved.dictChanges || []);
    state.uploadedName = saved.name || null;
    state.uploadedBytes = null;
    if (typeof saved.threshold === "number") {
      state.threshold = saved.threshold;
      $("thresholdPills").querySelectorAll("[data-th]").forEach((b) => {
        b.classList.toggle("active", Number(b.dataset.th) === state.threshold);
      });
    }
    state.keepOrigCols = saved.keepOrigCols !== false;
    $("keepOrigCols").checked = state.keepOrigCols;
    if (Array.isArray(saved.exportCols) && saved.exportCols.length > 0) {
      state.exportCols = new Set(saved.exportCols);
      renderExportColChips();
    }
    state.reviewDirty = Boolean(saved.reviewDirty);
    state.page = 0;
    state.reviewRowIndex = null;
    if (saved.name) $("dropzoneTitle").textContent = `${saved.name} (이어서 하는 작업)`;
    refreshBatchUi();
    switchTab("batch");
    showToast(`${fmtNum(saved.rows.length)}행 작업을 이어서 엽니다`);
  }

  // First run: 주소DB 준비 (인자 없이 실행했는데 아직 주소DB가 없을 때)
  let setupPollTimer = null;

  function enterSetupMode(info) {
    document.body.classList.add("needs-setup");
    document.querySelectorAll(".view").forEach((v) => {
      v.classList.toggle("active", v.id === "view-setup");
    });
    document.querySelectorAll(".nav-btn").forEach((btn) => btn.classList.remove("active"));
    $("dbStatusText").textContent = "주소DB 준비 전";
    $("dbBaseDateBadge").textContent = "처음 설정 필요";
    if (info.cache_path) $("setupCachePath").textContent = info.cache_path;
    loadSetupCandidates();
    pollSetupStatus();
  }

  async function loadSetupCandidates() {
    const box = $("setupFound");
    box.innerHTML = "";
    let data;
    try {
      const res = await fetch("/api/db/candidates");
      if (!res.ok) return;
      data = await res.json();
    } catch {
      return;
    }
    const dirs = data.dirs || [];
    const zips = data.zips || [];
    if (dirs.length > 0) {
      box.innerHTML =
        `<div class="setup-found-title">이 PC에서 찾은 주소DB 폴더 (눌러서 고르기)</div>` +
        dirs.map((d, i) => `<button type="button" class="btn sm" data-setup-dir="${i}">${escapeHtml(d)}</button>`).join("");
      box.querySelectorAll("[data-setup-dir]").forEach((btn) => {
        btn.addEventListener("click", () => {
          $("setupDirInput").value = dirs[Number(btn.dataset.setupDir)];
          $("setupDirInput").focus();
        });
      });
      if (dirs.length === 1 && !$("setupDirInput").value) $("setupDirInput").value = dirs[0];
    } else if (zips.length > 0) {
      box.innerHTML =
        `<div class="update-banner warn">아직 압축을 풀지 않은 주소DB 파일이 있습니다: ${escapeHtml(zips[0])}<br>` +
        `압축을 푼 뒤 이 화면을 새로 고치면 폴더가 자동으로 나타납니다.</div>`;
    }
  }

  function showSetupError(msg) {
    $("setupErrorBox").textContent = msg;
    $("setupErrorBox").style.display = msg ? "" : "none";
    if (msg && msg.includes("자료건수")) $("setupForceLabel").style.display = "";
  }

  async function pollSetupStatus() {
    clearTimeout(setupPollTimer);
    let st;
    try {
      const res = await fetch("/api/db/status");
      if (!res.ok) return;
      st = await res.json();
    } catch {
      return;
    }
    const prog = $("setupProgressBox");
    const btn = $("setupStartBtn");
    if (st.phase === "running") {
      prog.style.display = "";
      $("setupProgressStep").textContent = st.step || "준비 중…";
      $("setupProgressPct").textContent = `${st.percent || 0}%`;
      $("setupProgressBar").style.width = `${Math.min(100, Math.max(2, st.percent || 0))}%`;
      btn.disabled = true;
      showSetupError("");
      setupPollTimer = setTimeout(pollSetupStatus, 500);
      return;
    }
    if (st.phase === "ready") {
      prog.style.display = "";
      $("setupProgressStep").textContent = "검증 완료 — 저장하는 중";
      $("setupProgressPct").textContent = "99%";
      $("setupProgressBar").style.width = "99%";
      btn.disabled = true;
      await applySetupDb();
      return;
    }
    prog.style.display = "none";
    btn.disabled = false;
    showSetupError(st.phase === "error" ? st.error || "주소DB를 준비하지 못했습니다" : "");
  }

  async function applySetupDb() {
    try {
      const res = await fetch("/api/db/apply", { method: "POST" });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        showSetupError(data.error || "주소DB를 저장하지 못했습니다");
        $("setupStartBtn").disabled = false;
        return;
      }
    } catch {
      showSetupError("서버와 통신하지 못했습니다");
      $("setupStartBtn").disabled = false;
      return;
    }
    document.body.classList.remove("needs-setup");
    await loadInfo(true);
    switchTab("single");
    showToast("주소DB 준비가 끝났습니다. 바로 사용할 수 있습니다");
  }

  $("setupForm").addEventListener("submit", async (e) => {
    e.preventDefault();
    const dir = $("setupDirInput").value.trim().replace(/^"(.*)"$/, "$1");
    if (!dir) {
      showSetupError("압축을 푼 주소DB 폴더 경로를 입력해 주세요");
      return;
    }
    showSetupError("");
    $("setupStartBtn").disabled = true;
    try {
      const res = await fetch("/api/db/preview", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ dir, force: $("setupForceCheck").checked }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        showSetupError(data.error || "준비를 시작하지 못했습니다");
        $("setupStartBtn").disabled = false;
        return;
      }
    } catch {
      showSetupError("서버와 통신하지 못했습니다");
      $("setupStartBtn").disabled = false;
      return;
    }
    pollSetupStatus();
  });

  loadInfo()
    .then(() => {
      pollDbStatusOnce();
      if (!state.info?.needs_setup) offerBatchRestore();
    })
    .catch(() => {
      $("dbStatusText").textContent = "서버 연결 실패";
      showToast("로컬 서버와 통신하지 못했습니다");
    });
})();
