#!/usr/bin/env python3
"""把 HexBox 的 matchup / stage 数据转换成 HexLite 的 matchup_model.json。

用法：
    python tools/convert_matchup.py <HexBox 安装目录> <HexLite 项目目录>

例如：
    python tools/convert_matchup.py "C:/Users/Disda/AppData/Local/HexBox" "F:/project/new-chat-3/HexLite"

设计要点：
- HexBox 与 HexLite 使用同一套 Riot champion id 和 augment id，直接按 id 关联。
- stage 数据只有中文名，按 HexLite catalog.json 的名称反查 augment id；查不到的丢弃。
- 保留 method / validation 元数据，便于追溯口径；不修改 delta 数值（HexBox 已做过 n/(n+K) 收缩）。
"""
import json
import sys
from datetime import datetime, timezone
from pathlib import Path


def load_json(path: Path):
    with path.open(encoding="utf-8") as f:
        return json.load(f)


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    hexbox = Path(sys.argv[1])
    project = Path(sys.argv[2])

    matchup_path = hexbox / "data" / "augment_matchup_v1.json"
    stage_path = hexbox / "data" / "augment_stage_value_v1.json"
    catalog_path = project / "src-tauri" / "data" / "catalog.json"
    out_path = project / "src-tauri" / "data" / "matchup_model.json"

    # catalog.json 运行时位于 LocalAppData/HexLite/data；仓库内没有时从安装目录读
    if not catalog_path.is_file():
        catalog_path = Path.home() / "AppData" / "Local" / "HexLite" / "data" / "catalog.json"
    if not catalog_path.is_file():
        print(f"[错误] 找不到 catalog.json: {catalog_path}")
        return 1

    m = load_json(matchup_path)
    s = load_json(stage_path)
    cat = load_json(catalog_path)

    name_to_id = {a["name"].strip(): a["id"] for a in cat["augments"]}

    heroes = {}
    for hero_id, hero in m["heroes"].items():
        augments = {}
        for aug_id, split in hero["augments"].items():
            clean = {}
            for kind in ("physical", "magic"):
                v = split.get(kind)
                if isinstance(v, list) and len(v) == 2:
                    clean[kind] = [float(v[0]), int(v[1])]
            if clean:
                augments[int(aug_id)] = clean
        dmg = m.get("heroDamage", {}).get(hero_id, {})
        heroes[int(hero_id)] = {
            "physical": float(dmg.get("physical", 0.0)),
            "magic": float(dmg.get("magic", 0.0)),
            "augments": augments,
        }

    stages = {}
    unmapped = []
    for row in s["rows"]:
        aid = name_to_id.get(row["name"].strip())
        if aid is None:
            unmapped.append(row["name"])
            continue
        key = f"{aid}:{int(row['stage'])}"
        stages[key] = {
            "shift": float(row["shift"]),
            "variance": float(row["shiftVar"]),
        }

    method = {k: m.get("method", {}).get(k) for k in (
        "delta", "damageClassShare", "minGameDurationSeconds",
        "shrinkGames", "minAbsDelta", "maxAbsDelta", "playerGames", "regions",
    )}
    model = {
        "schemaVersion": 1,
        "source": "HexBox 1.1.4 augment_matchup_v1.json + augment_stage_value_v1.json",
        "convertedAt": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "patch": m.get("patch"),
        "method": method,
        "validation": m.get("validation", {}),
        "shrinkGames": float(m.get("method", {}).get("shrinkGames") or 16000),
        "heroes": heroes,
        "stages": stages,
    }

    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(model, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")

    print(f"已生成: {out_path}")
    print(f"  英雄 {len(heroes)} 个, matchup 条目 {sum(len(h['augments']) for h in heroes.values())} 条")
    print(f"  stage 条目 {len(stages)} 条, 未映射 {len(unmapped)} 条: {unmapped[:10]}")
    print(f"  文件大小 {out_path.stat().st_size} 字节")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
