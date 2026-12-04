#!/usr/bin/env python3
"""生成数据热更新包：data-release/catalog.json + data-release/manifest.json。

流程：
  1. 从本机 %LOCALAPPDATA%\\HexLite\\data\\catalog.json 取最新目录
     （它由 HexLite 的 `--fetch` 抓取 ResG / HexData 生成）
  2. 压缩成紧凑 JSON，写进 data-release/catalog.json
  3. 算 sha256，写 manifest.json（version 默认今天 YYYYMMDD）

发布：把 data-release/ 两个文件 push 到 main 即可，客户端读的是
  https://raw.githubusercontent.com/Disda-coding/HEXBoxLite/main/data-release/manifest.json

用法：
  python tools/pack_data.py                 # 用本机 catalog，版本=今天
  python tools/pack_data.py --version 16.23.4
  python tools/pack_data.py --catalog path/to/catalog.json
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "data-release"
MANIFEST_URL = (
    "https://raw.githubusercontent.com/Disda-coding/HEXBoxLite/main/data-release/manifest.json"
)
DATA_URL = (
    "https://raw.githubusercontent.com/Disda-coding/HEXBoxLite/main/data-release/catalog.json"
)


def default_catalog() -> Path:
    base = os.environ.get("LOCALAPPDATA") or str(Path.home() / "AppData" / "Local")
    return Path(base) / "HexLite" / "data" / "catalog.json"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--catalog", type=Path, default=default_catalog())
    ap.add_argument("--version", default="", help="数据版本，默认今天 YYYYMMDD")
    ap.add_argument("--notes", default="")
    args = ap.parse_args()

    if not args.catalog.exists():
        print(f"[error] catalog 不存在: {args.catalog}", file=sys.stderr)
        return 1

    cat = json.loads(args.catalog.read_text(encoding="utf-8-sig"))
    meta = cat.get("meta", {})
    # 本机 catalog 可能已被旧版 exe 写入 official_only 补丁条目（900xxx 占位 id）。
    # 数据包里剔掉它们：客户端加载时会用自己的官方名单按真实 id 重新 merge，
    # 这样将来统计库补上同一个 id 的数据才能自动接上（L3 的目的）。
    augs = [a for a in cat.get("augments", []) if not a.get("official_only")]
    stripped = len(cat.get("augments", [])) - len(augs)
    cat["augments"] = augs
    n_aug = len(augs)
    n_champ = len(cat.get("champions", []))
    if n_aug < 100 or n_champ < 100:
        print(f"[error] catalog 数据不完整: {n_aug} 符文 / {n_champ} 英雄", file=sys.stderr)
        return 1
    if stripped:
        print(f"[i] 剔除旧版 900xxx 占位条目 {stripped} 条，客户端按官方 id 重建")

    version = args.version.strip() or time.strftime("%Y%m%d")
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    payload = json.dumps(cat, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    data_path = OUT_DIR / "catalog.json"
    data_path.write_bytes(payload)
    sha = hashlib.sha256(payload).hexdigest()

    manifest = {
        "version": version,
        "patch": meta.get("patch", ""),
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "notes": args.notes or f"patch {meta.get('patch', '')} / {n_aug} 符文 / {n_champ} 英雄",
        "files": [
            {
                "name": "catalog.json",
                "url": DATA_URL,
                "sha256": sha,
                "bytes": len(payload),
            }
        ],
    }
    (OUT_DIR / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"[ok] 数据版本 {version}: {n_aug} 符文 / {n_champ} 英雄 / patch {manifest['patch']}")
    print(f"[ok] {data_path.relative_to(ROOT)}  {len(payload):,} B  sha256={sha}")
    print(f"[ok] {(OUT_DIR / 'manifest.json').relative_to(ROOT)}")
    print(f"[i] 客户端清单: {MANIFEST_URL}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
