#!/usr/bin/env python3
"""生成离线预览页（不需要启动 Tauri）：把 ui/ 复制到 _probe/preview/ 并注入 mock。

用法：python tools/make_preview.py <HexLite 项目目录>

mock 数据来源：
  - ResG：运行时 catalog.json（第 4 区拉下来的缓存）
  - HexBox：src-tauri/data/hexbox_local.json（内嵌名册胜率）+ 缓存 destiny
目的只是肉眼校对名册/账本的排版与双信源标注，不代表真实运行结果。
"""
import json
import os
import shutil
import sys
from pathlib import Path

K = 16000.0
SCALE = 500.0
MAX_ADJ = 15.0


def clamp(v, lo, hi):
    return max(lo, min(hi, v))


def build_hexbox(proj, cat, local):
    """按 Rust hero_view 的字段口径拼 HexBox 面板数据（destiny + 公式出装）"""
    cache = Path(os.environ.get("LOCALAPPDATA", "")) / "HexLite" / "data" / "hexbox_destiny.json"
    if not cache.is_file():
        return {}
    dest = json.loads(cache.read_text(encoding="utf-8"))
    names = local.get("item_names", {})
    formulas = {str(f["heroId"]): f for f in local.get("formulas", [])}
    out = {}
    for h in dest.get("heroes", []):
        hid = str(h["heroId"])

        def nm(i):
            return names.get(str(i), f"#{i}")

        items = [{
            "id": it["itemId"], "name": nm(it["itemId"]),
            "games": it["games"], "wins": it["wins"],
            "wr": it["wins"] / it["games"] if it["games"] else 0.0,
        } for it in h.get("items", [])]
        items.sort(key=lambda x: -x["games"])
        destiny = {
            "augment_id": dest.get("augmentId"), "patch": dest.get("patch"),
            "generated_at": dest.get("generatedAt"),
            "hero_games": h.get("heroGames", 0), "games": h.get("games", 0),
            "wins": h.get("wins", 0),
            "wr": h["wins"] / h["games"] if h.get("games") else 0.0,
            "without_games": max(0, h.get("heroGames", 0) - h.get("games", 0)),
            "recommended_item": ({"id": h["recommendedItemId"], "name": nm(h["recommendedItemId"])}
                                 if h.get("recommendedItemId") else None),
            "stages": [{
                "stage": s["stage"], "games": s["games"], "wins": s["wins"],
                "wr": s["wins"] / s["games"] if s["games"] else 0.0,
            } for s in h.get("stages", [])],
            "items": items,
        }
        f = formulas.get(hid)
        formula = None
        if f:
            formula = {
                "hero_name": f.get("heroName"),
                "starter": [{"id": i.get("id"), "name": i.get("name")} for i in f.get("starterItems", [])],
                "core": [{"id": i.get("id"), "name": i.get("name")} for i in f.get("coreItems", [])],
            }
        out[hid] = {"destiny": destiny, "formula": formula}
    return out


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__)
        return 2
    proj = Path(sys.argv[1])
    ui = proj / "ui"
    out = proj / "_probe" / "preview"
    out.mkdir(parents=True, exist_ok=True)

    cat_path = Path(os.environ.get("LOCALAPPDATA", "")) / "HexLite" / "data" / "catalog.json"
    if not cat_path.is_file():
        print(f"找不到 {cat_path}，先在应用里拉一次数据")
        return 1
    cat = json.loads(cat_path.read_text(encoding="utf-8"))
    local = json.loads((proj / "src-tauri" / "data" / "hexbox_local.json").read_text(encoding="utf-8"))
    model = json.loads((proj / "src-tauri" / "data" / "matchup_model.json").read_text(encoding="utf-8"))

    hb = {c["full_name"]: c for c in local.get("champions", [])}
    aug = {a["id"]: a for a in cat["augments"]}
    item_names = cat.get("item_names", {})

    heroes = []
    for ch in cat["champions"]:
        r = hb.get(ch["name"])
        heroes.append({
            "id": ch["id"], "name": ch["name"], "title": ch["title"], "alias": ch["alias"],
            "wr": ch["wr"], "tier": ch["tier"],
            "hex_wr": r["win_rate"] if r else None,
            "hex_pr": r["pick_rate"] if r else None,
            "hex_games": r["games"] if r else None,
            "hex_delta": (r["win_rate"] - ch["wr"]) if r else None,
        })

    details = {}
    for ch in cat["champions"]:
        hid = str(ch["id"])
        rows = []
        total = 0
        mh = (model.get("heroes") or {}).get(hid)
        for st in cat["hero_augments"].get(hid, []):
            a = aug.get(st["augment_id"])
            if not a:
                continue
            total += st["games"]
            rows.append({
                "augment_id": a["id"], "name": a["name"], "quality": a["quality"],
                "hex_score": a.get("hex_score"), "hex_wr": a.get("hex_wr"),
                "global_wr": a["wr"], "global_games": a["games"],
                "hero_wr": st["wr"], "hero_games": st["games"],
                "delta": st.get("delta"), "label": st.get("label"),
            })
        rows.sort(key=lambda r: -r["hero_games"])

        def adj_of(r):
            md, conf, src = None, None, "resg-shrunk"
            split = None
            if mh:
                split = (mh.get("augments") or {}).get(str(r["augment_id"]))
            if split:
                p, m = split.get("physical"), split.get("magic")
                if p and m:
                    tot = (mh["physical"] or 0) + (mh["magic"] or 0)
                    if tot > 0:
                        md = (p[0] * mh["physical"] + m[0] * mh["magic"]) / tot
                    else:
                        md = p[0] if p[1] >= m[1] else m[0]
                    n = p[1] + m[1]
                elif p:
                    md, n = p[0], p[1]
                elif m:
                    md, n = m[0], m[1]
                if md is not None:
                    conf = n / (n + 16000.0)
                    src = "hexbox-matchup"
            if md is not None:
                return clamp(md * SCALE, -MAX_ADJ, MAX_ADJ), conf, src
            d = r["delta"] if r["delta"] is not None else r["hero_wr"] - r["global_wr"]
            if r["hero_games"] < 300:
                return 0.0, 0.0, src
            d = d * (r["hero_games"] / (r["hero_games"] + K))
            return clamp(d * SCALE, -MAX_ADJ, MAX_ADJ), r["hero_games"] / (r["hero_games"] + K), src

        recs = []
        for r in rows:
            base = r["hex_score"] if r["hex_score"] is not None else 50 + (r["global_wr"] - 0.5) * 400
            adj, conf, src = adj_of(r)
            score = clamp(base + adj, 0, 100)
            note = ""
            if src == "resg-shrunk" and conf < 0.5:
                note = "低置信"
            elif src == "hexbox-matchup" and conf < 0.5:
                note = "低置信"
            recs.append({
                "slot": 0, "augment_id": r["augment_id"], "name": r["name"], "quality": r["quality"],
                "score": score, "rank": 0,
                "label": "推荐" if score >= 70 else ("可用" if score >= 55 else "别选"),
                "color": "", "wr": r["global_wr"], "games": r["global_games"],
                "hex_score": r["hex_score"], "hero_wr": r["hero_wr"], "hero_games": r["hero_games"],
                "hero_delta": r["delta"], "delta_source": src,
                "confidence": conf, "delta_note": note,
                "matched": True, "raw_text": "", "match_score": 100.0,
            })
        recs.sort(key=lambda x: -x["score"])

        items = cat.get("items", {}).get(hid, {})
        resg = [{
            "id": i["id"], "name": item_names.get(str(i["id"]), f"#{i['id']}"), "wr": i["wr"],
            "games": i["games"], "pr": i.get("pr"), "score": i.get("score"), "delta": i.get("delta"),
        } for i in items.get("resg", [])]

        # 与 Rust hero_detail 同口径：第5件装备组合带 ids（控制台要画图标）
        def pack_order(o):
            return {
                "ids": o["items"], "names": [item_names.get(str(i), f"#{i}") for i in o["items"]],
                "wr": o["wr"], "games": o["games"], "pr": o.get("pr") or 0.0,
            }
        orders = [pack_order(o) for o in items.get("orders", [])]
        combos = [dict(o, delta=o["wr"] - ch["wr"]) for o in orders]
        best = max([o for o in orders if o["games"] >= 50], key=lambda o: o["wr"], default=None)
        details[hid] = {
            "hero": {"id": ch["id"], "name": ch["name"], "title": ch["title"],
                     "alias": ch["alias"], "wr": ch["wr"], "tier": ch["tier"]},
            "total_games": total, "augment_count": len(rows),
            "hex_count": sum(1 for r in rows if r["hex_score"] is not None),
            "rows": rows, "recs": recs[:40],
            "items": {"resg": resg, "hex": [], "combos": combos, "order": best},
        }

    mock = {
        "heroes": heroes,
        "details": details,
        "hexbox": build_hexbox(proj, cat, local),
        "state": {
            "version": "0.1.0-preview",
            "settings": {"manual_hero_id": 157, "lcu_enabled": True, "use_detector": True,
                         "monitor_index": 0, "poll_interval_ms": 300,
                         "game_width": 2560, "game_height": 1440,
                         "overlay_offset_y": 24, "overlay_scale": 1.0,
                         "match_cutoff": 78,
                         "confirm_min_confidence": 0.62, "confirm_min_frames": 2,
                         "capture_backend": "auto",
                         "update_url": "https://github.com/Disda-coding/HEXBoxLite/releases/latest/download/latest.json",
                         "update_auto_check": True},
            "catalog": {"patch": cat["meta"]["patch"], "generated_at": cat["meta"].get("generated_at"),
                        "augments": len(cat["augments"]), "champions": len(cat["champions"]),
                        "hex_scored": sum(1 for a in cat["augments"] if a.get("hex_score") is not None)},
            "rects": [],
            "capture": {"mode": "auto", "last": "GDI", "wgc_available": True, "wgc_active": False,
                        "gdi_ok": 128, "gdi_blank": 0, "wgc_ok": 0, "wgc_fail": 0,
                        "wgc_error": None, "wgc_ms": 0.0},
            "update": {
                "current": "0.1.0", "phase": "available", "version": "0.1.1",
                "notes": "· 修：独显笔记本上 GDI 偶发纯黑帧\n· 新：更新前自动备份 exe，失败能回滚\n· 调：确认门槛默认 62%",
                "published": "2026-12-03T10:00:00Z", "size": 18_234_567, "got": 0, "pct": 0.0,
                "url": "https://github.com/Disda-coding/HEXBoxLite/releases/latest/download/latest.json",
                "package": "https://github.com/Disda-coding/HEXBoxLite/releases/download/v0.1.1/HexLite_0.1.1_x64.zip",
                "error": "", "checked_at": "12-03 22:41", "pubkey_id": "562F06C6929488E5",
                "install_dir": "F:\\HexLite", "staged": False,
            },
        },
    }

    (out / "mock.js").write_text(
        "window.__MOCK__ = " + json.dumps(mock, ensure_ascii=False) + ";\n"
        + MOCK_JS, encoding="utf-8")

    html = (ui / "index.html").read_text(encoding="utf-8")
    html = html.replace('<script src="index.js"></script>',
                        '<script src="mock.js"></script>\n<script src="index.js"></script>')
    (out / "index.html").write_text(html, encoding="utf-8")
    shutil.copy2(ui / "index.js", out / "index.js")

    print(f"预览已生成 {out / 'index.html'}")
    print(f"  英雄 {len(heroes)}，明细 {len(details)}，mock {round((out / 'mock.js').stat().st_size / 1024)} KB")
    return 0


MOCK_JS = """
(function () {
  const M = window.__MOCK__;
  const st = M.state;
  const wait = (v) => Promise.resolve(v);
  window.__TAURI__ = {
    core: {
      invoke: async (cmd, args) => {
        if (cmd === 'get_state') {
          return Object.assign({}, st, {
            heroes: M.heroes,
            engine: {
              enabled: true, overlay_visible: false, detected_hero: st.settings.manual_hero_id,
              detected_hero_name: (M.heroes.find((h) => h.id === st.settings.manual_hero_id) || {}).name,
              hero_source: 'MANUAL', phase: '', last_ocr: ['不动如山', '大地苏醒', '重量级选手'],
              last_conf: [0.98, 0.87, 0.58], payload_conf: 0.87, confirmed_slots: 2,
              last_ocr_ms: 24, round: 1, status: 'preview',
            },
            logs: ['[preview] 离线预览：数据来自本机 catalog.json，不代表实时结果'],
            building: false,
          });
        }
        if (cmd === 'hero_detail') {
          const d = M.details[String(args.heroId)];
          return wait(d || null);
        }
        if (cmd === 'hexbox_hero') return wait(M.hexbox[String(args.heroId)] || null);
        if (cmd === 'hexbox_status') return wait({
          cache: { source: 'snapshot', patch: '16.23', heroes: 172 },
          snapshot: true,
          install_dir: 'C:/Users/…/HexBox',
        });
        if (cmd === 'hexbox_refresh') throw new Error('预览模式不联网');
        if (cmd === 'update_check') { st.update.checked_at = '刚才'; return wait(st.update); }
        if (cmd === 'update_install') throw new Error('预览模式不安装（会换掉正在跑的文件）');
        if (cmd === 'set_hero') { st.settings.manual_hero_id = args.id; return wait(null); }
        return wait(null);
      },
    },
    event: { listen: async () => () => {} },
  };
})();
"""

if __name__ == "__main__":
    raise SystemExit(main())
