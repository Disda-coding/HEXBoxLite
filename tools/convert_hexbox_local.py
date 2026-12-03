#!/usr/bin/env python3
"""把 HexBox 随附的本地数据转成 HexLite 内嵌资源 hexbox_local.json。

用法：python tools/convert_hexbox_local.py <HexBox 安装目录> <HexLite 项目目录>

产出：src-tauri/data/hexbox_local.json
  {
    item_names: {id: name},
    formulas:   [ {heroId, heroName, starter[], core[]} ],
    champions:  [ {name, full_name, win_rate, pick_rate, games, wins} ]
  }

这样 HexLite 不依赖竞品是否安装；运行时仍优先读竞品安装目录（若有更新）。

注意：champions 来自竞品随附的 champions.json，保留胜率 / 出场率 / 场次
三个字段，用于名册页与 ResG 逐英雄对照（竞品名册页展示口径）。
"""
import json
import sys
from pathlib import Path


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    hexbox = Path(sys.argv[1])
    project = Path(sys.argv[2])
    src = hexbox / "data"
    out = project / "src-tauri" / "data" / "hexbox_local.json"

    names = json.loads((src / "item_names.json").read_text(encoding="utf-8"))
    raw = json.loads((src / "hero_formula_items.json").read_text(encoding="utf-8"))
    formulas = []
    for it in raw.get("items", []):
        formulas.append({
            "heroId": it.get("heroId"),
            "heroName": it.get("heroName"),
            "starterItems": it.get("starterItems", []),
            "coreItems": it.get("coreItems", []),
        })

    # 竞品名册口径：胜率 + 出场率 + 场次（champions.json）
    champions = []
    champ_path = src / "champions.json"
    if champ_path.is_file():
        for it in json.loads(champ_path.read_text(encoding="utf-8")):
            champions.append({
                "name": it.get("hero") or it.get("full_name"),
                "full_name": it.get("full_name"),
                "win_rate": it.get("win_rate"),
                "pick_rate": it.get("pick_rate"),
                "games": it.get("games"),
                "wins": it.get("wins"),
            })

    payload = {
        "source": "HexBox 1.1.4 shipped data "
                  "(hero_formula_items.json + item_names.json + champions.json)",
        "item_names": names,
        "formulas": formulas,
        "champions": champions,
    }
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(payload, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")
    print(f"已生成 {out}")
    print(f"  装备名 {len(names)} 条，公式出装 {len(formulas)} 英雄，"
          f"名册胜率 {len(champions)} 英雄，{out.stat().st_size} 字节")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
