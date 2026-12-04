#!/usr/bin/env python3
"""同步官方 ARAM（海克斯大乱斗）海克斯名单。

数据源：CommunityDragon 镜像的 LCU 资源
  plugins/rcp-be-lol-game-data/global/zh_cn/v1/cherry-augments.json
这是游戏客户端自己的本地化表，`augmentNameId` 以 `ARAM_` 开头的就是
海克斯大乱斗池里的条目（另外还有 Cherry/斗魂竞技场的），随客户端版本自动更新。

用途：
  ResG / HexData 这类社区统计站只收录「有样本量」的海克斯，新上线或冷门的
  名字会缺失（实测当前版本缺 40 个），于是 OCR 认出来也对不上名单。
  本脚本把官方名单落成本地文件，作为识别用的兜底名单。

输出：
  src-tauri/data/aram_official.json   {patch, generatedAt, source, count, augments:[...]}

用法：
  python tools/sync_augments.py            # 只更新 data 文件 + 打印差异
  python tools/sync_augments.py --check    # 有差异时返回码 1（给 CI / 启动检查用）
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys
import time
import unicodedata
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "src-tauri" / "data" / "aram_official.json"
CDRAGON = "https://raw.communitydragon.org/latest"
CN_URL = f"{CDRAGON}/plugins/rcp-be-lol-game-data/global/zh_cn/v1/cherry-augments.json"
EN_URL = f"{CDRAGON}/plugins/rcp-be-lol-game-data/global/default/v1/cherry-augments.json"
UA = "HexLite/0.1 (+local data sync)"


def fetch(url: str) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=60) as r:
        return r.read()


def normalize(s: str) -> str:
    s = unicodedata.normalize("NFKC", s or "")
    s = re.sub(r"[\s\-_·:：,，。.。!！?？、'\"“”‘’（）()\[\]【】~～/\\]", "", s)
    return s.lower()


def load_cn() -> list[dict]:
    return json.loads(fetch(CN_URL).decode("utf-8"))


def load_en() -> dict[str, str]:
    """nameId -> 英文名，用于给 OCR 提供第二路匹配。拿不到就返回空。"""
    try:
        rows = json.loads(fetch(EN_URL).decode("utf-8"))
    except Exception as e:  # noqa: BLE001
        print(f"[warn] 英文名表拉取失败，跳过: {e}")
        return {}
    out = {}
    for x in rows:
        nid = x.get("augmentNameId")
        if nid:
            out[nid] = x.get("nameTRA") or x.get("name") or ""
    return out


def build() -> dict:
    rows = load_cn()
    en = load_en()
    augments = []
    for x in rows:
        nid = str(x.get("augmentNameId") or "")
        if not nid.startswith("ARAM_"):
            continue
        name = (x.get("nameTRA") or "").strip()
        if not name:
            continue
        # 官方偶尔留空名字（如 ARAM_MissingPingAugment 显示为 ？？？），仍保留
        augments.append(
            {
                # 官方 augment id 与 ResG / HexData 的 id 是同一套（实测 131 条全对、名字零冲突），
                # 所以客户端可以直接按 id 和统计库对齐，不需要图标指纹去猜。
                "id": x.get("id"),
                "name_id": nid,
                "name": name,
                "name_en": (en.get(nid) or "").strip(),
                "rarity": (x.get("rarity") or "").replace("k", "").lower(),
                "icon": (x.get("augmentLargeIconPath") or "").strip(),
            }
        )
    augments.sort(key=lambda a: a["id"] or 0)
    return {
        "patch": "",
        "generatedAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "source": CN_URL,
        "count": len(augments),
        "augments": augments,
    }


def local_catalog() -> list[dict]:
    base = os.environ.get("LOCALAPPDATA") or str(Path.home() / "AppData" / "Local")
    p = Path(base) / "HexLite" / "data" / "catalog.json"
    if not p.exists():
        print(f"[warn] 本地 catalog 不存在，跳过差异比对: {p}")
        return []
    try:
        return json.loads(p.read_text(encoding="utf-8")).get("augments", [])
    except Exception as e:  # noqa: BLE001
        print(f"[warn] catalog 解析失败: {e}")
        return []


def diff(official: dict, catalog: list[dict]) -> list[dict]:
    have = {normalize(a.get("name", "")) for a in catalog}
    return [a for a in official["augments"] if normalize(a["name"]) not in have]


def id_report(official: dict, catalog: list[dict]) -> dict:
    """按官方 id 对齐统计：这条链路才是补数据的正路（名字只是显示）。"""
    by_id = {a["id"]: a for a in official["augments"] if a.get("id") is not None}
    hit = 0
    conflict = []
    placeholder = []
    for a in catalog:
        o = by_id.get(a.get("id"))
        if not o:
            continue
        hit += 1
        name = (a.get("name") or "").strip()
        if name.startswith("海克斯 #"):
            placeholder.append((a["id"], o["name"], o["name_id"]))
        elif normalize(name) != normalize(o["name"]):
            conflict.append((a["id"], name, o["name"]))
    return {"hit": hit, "conflict": conflict, "placeholder": placeholder}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true", help="有缺口时返回 1")
    args = ap.parse_args()

    data = build()
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(data, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"[ok] 官方 ARAM 海克斯 {data['count']} 条 -> {OUT.relative_to(ROOT)}")

    cat = local_catalog()
    if cat:
        miss = diff(data, cat)
        rep = id_report(data, cat)
        print(f"[id] 官方池 {data['count']} 条 / 按 id 命中本地目录 {rep['hit']} 条")
        if rep["placeholder"]:
            print(f"[id] 本地占位名可被官方补全 {len(rep['placeholder'])} 条：")
            for i, n, nid in rep["placeholder"]:
                print(f"   ~ {i:<6} 海克斯 #{i} -> {n} ({nid})")
        if rep["conflict"]:
            print(f"[id] 同 id 但名字不同（保留本地名）{len(rep['conflict'])} 条：")
            for i, local, off in rep["conflict"][:10]:
                print(f"   ! {i:<6} 本地「{local}」/ 官方「{off}」")
        print(f"[diff] 官方池 {data['count']} / 本地目录 {len(cat)} / 名字缺失 {len(miss)}")
        for a in miss:
            print(f"   - {a['name']:<14} {a['name_id']:<32} {a['rarity']}")
        if miss:
            # 同步一份缺口清单，方便人工核对与日志排查
            (OUT.parent / "aram_missing.json").write_text(
                json.dumps(miss, ensure_ascii=False, indent=1) + "\n", encoding="utf-8"
            )
        if miss and args.check:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
