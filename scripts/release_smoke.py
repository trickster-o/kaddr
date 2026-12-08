#!/usr/bin/env python3
"""배포 압축 파일을 실제 사용자 환경처럼 풀어 기본 흐름을 확인한다.

    python scripts/release_smoke.py <압축 파일(.zip/.tar.gz)> <주소DB 폴더>

- 한글과 공백이 들어간 경로에 압축을 푼다.
- 설치 폴더는 읽기 전용으로 두고, 실행 뒤에도 설치 폴더에 파일이 생기지 않았는지 본다.
- 조회 → 캐시 만들기 → GUI 서버에서 내 사전 저장 → 서버 재시작 뒤 사전 유지 → 엑셀 내보내기·다시 읽기.
- 사용자 데이터 폴더(LOCALAPPDATA·HOME 등)도 한글·공백 경로로 바꿔 기본 경로 처리를 함께 확인한다.

표준 라이브러리만 쓴다.
"""

import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import threading
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

ADDRESS = "가상구 가나다로 12"
ALIAS = "우리 창고 정문"


def fail(msg):
    print(f"실패: {msg}", file=sys.stderr)
    sys.exit(1)


def extract(archive, dest):
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as z:
            z.extractall(dest)
    else:
        with tarfile.open(archive) as t:
            kwargs = {"filter": "data"} if hasattr(tarfile, "data_filter") else {}
            t.extractall(dest, **kwargs)
    exe_name = "baro.exe" if os.name == "nt" else "baro"
    found = list(dest.rglob(exe_name))
    if len(found) != 1:
        fail(f"압축 안에서 {exe_name}을 하나만 찾아야 하는데 {len(found)}개입니다")
    exe = found[0]
    if os.name != "nt":
        exe.chmod(exe.stat().st_mode | stat.S_IXUSR)
    return exe


def snapshot(folder):
    return sorted(str(p.relative_to(folder)) for p in folder.rglob("*"))


def make_read_only(folder):
    for p in folder.rglob("*"):
        mode = p.stat().st_mode
        p.chmod(mode & ~(stat.S_IWUSR | stat.S_IWGRP | stat.S_IWOTH))
    folder.chmod(folder.stat().st_mode & ~(stat.S_IWUSR | stat.S_IWGRP | stat.S_IWOTH))


def make_writable(folder):
    folder.chmod(folder.stat().st_mode | stat.S_IWUSR)
    for p in folder.rglob("*"):
        p.chmod(p.stat().st_mode | stat.S_IWUSR)


def run(env, *args):
    res = subprocess.run(args, env=env, capture_output=True, timeout=300)
    out = res.stdout.decode("utf-8", "replace")
    err = res.stderr.decode("utf-8", "replace")
    if res.returncode != 0:
        fail(f"{args[1:]} 종료 코드 {res.returncode}\n{out}\n{err}")
    return out + err


class Server:
    """`baro ui`를 빈 포트로 띄우고 주소를 읽는다."""

    def __init__(self, env, exe, db, *extra):
        self.proc = subprocess.Popen(
            [str(exe), "ui", str(db), "--port", "0", "--no-open", *extra],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        self.url = None
        self.log = []
        ready = threading.Event()

        def pump():
            for raw in self.proc.stderr:
                line = raw.decode("utf-8", "replace").rstrip()
                self.log.append(line)
                m = re.search(r"(http://[0-9.:\[\]a-z]+)/?", line)
                if m and self.url is None:
                    self.url = m.group(1)
                    ready.set()
            ready.set()

        threading.Thread(target=pump, daemon=True).start()
        if not ready.wait(120) or self.url is None:
            self.stop()
            fail("GUI 서버 주소를 읽지 못했습니다\n" + "\n".join(self.log))

    def request(self, method, path, body=None, expect=200):
        req = urllib.request.Request(self.url + path, data=body, method=method)
        if method != "GET":
            req.add_header("Origin", self.url)
        try:
            with urllib.request.urlopen(req, timeout=60) as res:
                status, data = res.status, res.read()
        except urllib.error.HTTPError as e:
            status, data = e.code, e.read()
        if status != expect:
            fail(f"{method} {path} → {status}: {data[:300]!r}")
        return data

    def json(self, method, path, body=None):
        return json.loads(self.request(method, path, body).decode("utf-8"))

    def stop(self):
        self.proc.kill()
        self.proc.wait(30)


def main():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace")
    if len(sys.argv) != 3:
        fail("사용법: release_smoke.py <압축 파일> <주소DB 폴더>")
    archive = Path(sys.argv[1]).resolve()
    data = Path(sys.argv[2]).resolve()

    root = Path(tempfile.mkdtemp(prefix="barojuso smoke ")) / "배포 확인 폴더"
    install = root / "설치 위치 (읽기 전용)"
    user_home = root / "사용자 홈 폴더"
    work = root / "작업 폴더"
    for d in (install, user_home, work):
        d.mkdir(parents=True)

    exe = extract(archive, install)
    before = snapshot(install)
    make_read_only(install)

    env = dict(os.environ)
    for key in ("LOCALAPPDATA", "APPDATA", "HOME", "XDG_DATA_HOME"):
        env.pop(key, None)
    if os.name == "nt":
        env["LOCALAPPDATA"] = str(user_home)
    else:
        env["HOME"] = str(user_home)

    try:
        print(run(env, str(exe), "--version").strip())

        # 1. 폴더에서 바로 조회
        out = run(env, str(exe), "search", str(data), ADDRESS)
        if "가나다로 12" not in out:
            fail(f"조회 결과에 주소가 없습니다\n{out}")

        # 2. 캐시를 만들고 캐시로 조회
        cache = work / "캐시 파일" / "barojuso.idx"
        cache.parent.mkdir()
        run(env, str(exe), "build", str(data), str(cache), "--force")
        out = run(env, str(exe), "search", str(cache), ADDRESS)
        if "가나다로 12" not in out:
            fail(f"캐시 조회 결과에 주소가 없습니다\n{out}")

        # 3. GUI 서버: 기본 사용자 데이터 폴더에 사전을 저장한다.
        server = Server(env, exe, cache)
        try:
            found = server.json("GET", "/api/search?q=" + urllib.parse.quote(ADDRESS))
            if found.get("status_key") != "confirmed":
                fail(f"GUI 조회가 확정이 아닙니다: {found}")
            mgmt_no = found["mgmt_no"]
            entry = json.dumps({"pattern": ALIAS, "mgmt_no": mgmt_no}, ensure_ascii=False)
            server.request("POST", "/api/dict", entry.encode("utf-8"))

            # 4. 엑셀 내보내기 → 다시 읽기
            table = {
                "headers": ["주문번호", "주소", "메모"],
                "rows": [["A-1", ADDRESS, " 앞뒤 공백 "], ["A-2", ALIAS, "첫째 줄\n둘째 줄"]],
            }
            xlsx = server.request(
                "POST",
                "/api/export/xlsx?sheet=" + urllib.parse.quote("정제 결과"),
                json.dumps(table, ensure_ascii=False).encode("utf-8"),
            )
            decoded = server.json(
                "POST", "/api/decode?sheet=" + urllib.parse.quote("정제 결과"), xlsx
            )
            preview = decoded.get("preview") or decoded.get("rows")
            want = [table["headers"], *table["rows"]]
            if preview[: len(want)] != want:
                fail(f"엑셀 왕복 결과가 다릅니다: {preview}")
        finally:
            server.stop()

        dict_files = list(user_home.rglob("barojuso-dict.tsv"))
        if len(dict_files) != 1:
            fail(f"사용자 데이터 폴더에 사전 파일이 없습니다: {snapshot(user_home)}")

        # 5. 재시작 뒤에도 사전이 남아 있고, 별칭으로 확정된다.
        server = Server(env, exe, cache)
        try:
            listed = server.request("GET", "/api/dict").decode("utf-8")
            if ALIAS not in listed:
                fail(f"재시작 뒤 사전 항목이 없습니다: {listed[:300]}")
            hit = server.json("GET", "/api/search?q=" + urllib.parse.quote(ALIAS))
            if hit.get("status_key") != "confirmed" or hit.get("mgmt_no") != mgmt_no:
                fail(f"사전 별칭 조회가 확정되지 않았습니다: {hit}")
        finally:
            server.stop()

        # 6. 설치 폴더에는 아무것도 쓰지 않았다.
        after = snapshot(install)
        if after != before:
            fail(f"설치 폴더가 바뀌었습니다: {sorted(set(after) ^ set(before))}")
    finally:
        make_writable(install)
        shutil.rmtree(root.parent, ignore_errors=True)

    print("배포 파일 확인 통과")


if __name__ == "__main__":
    main()
