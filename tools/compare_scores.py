#!/usr/bin/env python3
"""用真实数据对比算法升级前后的打分，验证精修模型命中率与收缩效果。

用法：python tools/compare_scores.py [catalog.json] [matchup_model.json]
默认读取 LocalAppData/HexLite/data/catalog.json 与仓库内嵌模型。
"""
import json
import sys
from pathlib import Path

K = 16000.0
MAX_ADJ = 15.0
SCALE = 500.0


def clamp(x, lo, hi):
    return max(lo, min(hi, x))


def base_score(a):
    if a.get("hex_score") is not None:
        return float(a["hex_score"])
    return 50.0 + (float(a["wr"]) - 0.5) * 400.0


def old_adj(st):
    if st is None or st.get("games", 0) < 300:
        return 0.0
    raw = st.get("delta")
    if raw is None:
        raw = st["wr"] - st.get("_global_wr", 0.5)
    return clamp(raw * SCALE, -MAX_ADJ, MAX_ADJ)


def matchup_delta(model, hero, aug, stage=1):
    mh = model.get("heroes", {}).get(str(hero))
    if mh is None:
        return None
    split = mh.get("augments", {}).get(str(aug))
    if not split:
        return None
    p = split.get("physical")
    m = split.get("magic")
    if p and m:
        total = mh.get("physical", 0.0) + mh.get("magic", 0.0)
        if total > 0:
            return (p[0] * mh["physical"] + m[0] * mh["magic"]) / total
        return p[0] if p[1] >= m[1] else m[0]
    if p:
        return p[0]
    if m:
        return m[0]
    return None


def main():
    cat_path = Path(sys.argv[1]) if len(sys.argv) > 1 else (
        Path.home() / "AppData" / "Local" / "HexLite" / "data" / "catalog.json"
    )
    model_path = Path(sys.argv[2]) if len(sys.argv) > 2 else (
        Path(__file__).resolve().parent.parent / "src-tauri" / "data" / "matchup_model.json"
    )
    cat = json.loads(cat_path.read_text(encoding="utf-8"))
    model = json.loads(model_path.read_text(encoding="utf-8"))

    aug_by_id = {a["id"]: a for a in cat["augments"]}
    hero_stats = {}
    for hero, rows in cat["hero_augments"].items():
        hero_stats[int(hero)] = {r["augment_id"]: r for r in rows}

    old_scores = []
    new_scores = []
    source_hits = {"hexbox-matchup": 0, "resg-shrunk": 0, "base-only": 0}
    adj_changes = []
    stage_notes = 0

    for a in cat["augments"]:
        a["_global_wr"] = a["wr"]

    for hero, rows in cat["hero_augments"].items():
        for st in rows:
            a = aug_by_id.get(st["augment_id"])
            if a is None:
                continue
            base = base_score(a)
            old = clamp(base + old_adj(st), 0.0, 100.0)

            md = matchup_delta(model, int(hero), st["augment_id"])
            if md is not None:
                # 竞品 delta 已收缩，不重复收缩
                adj = clamp(md * SCALE, -MAX_ADJ, MAX_ADJ)
                src = "hexbox-matchup"
            elif st.get("games", 0) > 0:
                n = float(st["games"])
                d = (st.get("delta") if st.get("delta") is not None
                     else st["wr"] - a["wr"]) * (n / (n + K))
                adj = clamp(d * SCALE, -MAX_ADJ, MAX_ADJ)
                if st["games"] < 300:
                    adj = 0.0
                src = "resg-shrunk"
            else:
                adj = 0.0
                src = "base-only"
            new = clamp(base + adj, 0.0, 100.0)

            old_scores.append(old)
            new_scores.append(new)
            source_hits[src] += 1
            adj_changes.append(abs(new - old))
            if src == "hexbox-matchup":
                split = model["heroes"][str(hero)]["augments"][str(st["augment_id"])]
                # 阶段标注仅统计显著项（|shift| > 2σ）
                for stage in range(1, 5):
                    ss = model.get("stages", {}).get(f"{st['augment_id']}:{stage}")
                    if ss and ss["variance"] > 0 and abs(ss["shift"]) > 2 * ss["variance"] ** 0.5:
                        stage_notes += 1
                        break

    n = len(old_scores)
    diff = [b - a for a, b in zip(old_scores, new_scores)]
    print(f"样本数: {n}")
    print(f"证据来源命中: {source_hits}")
    print(f"分数变化: 平均 {sum(diff)/n:+.3f}, 最大 {max(diff):+.2f}, 最小 {min(diff):+.2f}")
    print(f"变化>1分: {sum(1 for d in diff if abs(d) > 1)} ({sum(1 for d in diff if abs(d) > 1)/n:.1%})")
    print(f"排序变化（相邻对倒置估算）: {sum(1 for d in adj_changes if d > 0.5)} 条受影响")
    print(f"阶段显著标注（命中条目）: {stage_notes} 条")

    # 英雄 × 符文 top5 排序变化
    changed = 0
    total_groups = 0
    for hero, rows in cat["hero_augments"].items():
        if len(rows) < 6:
            continue
        total_groups += 1
        old_rank = sorted(rows, key=lambda r: -(clamp(base_score(aug_by_id[r["augment_id"]]) + old_adj(r), 0, 100)))[:5]
        new_rank = []
        for r in rows:
            a = aug_by_id[r["augment_id"]]
            md = matchup_delta(model, int(hero), r["augment_id"])
            if md is not None:
                adj = clamp(md * SCALE, -MAX_ADJ, MAX_ADJ)
            else:
                sn = float(r["games"])
                d = (r.get("delta") if r.get("delta") is not None else r["wr"] - a["wr"]) * (sn / (sn + K))
                adj = clamp(d * SCALE, -MAX_ADJ, MAX_ADJ)
                if r["games"] < 300:
                    adj = 0.0
            new_rank.append((base_score(a) + adj, r))
        new_rank = [r for _, r in sorted(new_rank, key=lambda x: -x[0])][:5]
        if [r["augment_id"] for r in old_rank] != [r["augment_id"] for r in new_rank]:
            changed += 1
    print(f"英雄 Top5 推荐变化: {changed}/{total_groups} ({changed/total_groups:.1%})" if total_groups else "")


if __name__ == "__main__":
    main()
