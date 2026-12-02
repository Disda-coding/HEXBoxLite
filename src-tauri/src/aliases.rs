//! HexBox 的符文别名表（augment_aliases.json）兼容层。
//!
//! 该表把「规范名 → 一堆变体」展开，变体里包含大量 OCR 常见误识形式
//! （o→0、m→rn、漏字、全角标点等），例如：
//!   无限循环往复 ← infinite-recursion / infiniterecursi0n
//!   喂呜喂呜     ← 喂鸣喂鸣 / 喂呜喂鸣 / 喂鸣喂呜
//! 先在这张白名单里精确命中，再退回模糊匹配，可以救回纯编辑距离够不着的错字。
//!
//! 只在本地已安装 HexBox 时读取其数据目录，不随 HexLite 分发。

use crate::catalog::normalize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

pub fn candidates() -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(p) = std::env::var("HEXLITE_ALIAS_FILE") {
        out.push(PathBuf::from(p));
    }
    if let Some(dir) = dirs::data_local_dir() {
        // %LOCALAPPDATA%\HexBox\data
        out.push(dir.join("HexBox").join("data").join("augment_aliases.json"));
        out.push(dir.join("HexLite").join("data").join("hexbox_aliases.json"));
    }
    if let Some(dir) = crate::config::data_dir_opt() {
        out.push(dir.join("hexbox_aliases.json"));
    }
    out
}

fn load_table() -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    for p in candidates() {
        if !p.exists() {
            continue;
        }
        let Ok(txt) = std::fs::read_to_string(&p) else { continue };
        // 文件可能带 UTF-8 BOM，serde_json 不接受
        let txt = txt.trim_start_matches('\u{feff}');
        let Ok(v) = serde_json::from_str::<serde_json::Value>(txt) else { continue };
        let Some(obj) = v.as_object() else { continue };
        // HexBox 的文件是扁平字典：变体 → [规范名, ...]（781 条，含中文别名、英文 slug、o→0 误识变体）
        for (variant, canonical) in obj {
            let canonical = match canonical {
                serde_json::Value::String(s) => s.as_str(),
                serde_json::Value::Array(arr) => match arr.first().and_then(|v| v.as_str()) {
                    Some(s) => s,
                    None => continue,
                },
                _ => continue,
            };
            for form in variant_forms(variant) {
                map.entry(form).or_insert_with(|| canonical.to_string());
            }
        }
        log::info!("已加载 HexBox 别名表: {} ({} 条)", p.display(), map.len());
        break;
    }
    map
}

/// 变体的几种归一化写法：原样、o↔0 互换（OCR 最典型的混淆）
fn variant_forms(s: &str) -> Vec<String> {
    let base = normalize(s);
    let mut out = vec![base.clone()];
    let mut swapped = String::with_capacity(base.len());
    for ch in base.chars() {
        swapped.push(match ch {
            'o' => '0',
            '0' => 'o',
            _ => ch,
        });
    }
    if swapped != base {
        out.push(swapped);
    }
    out
}

static TABLE: OnceLock<HashMap<String, String>> = OnceLock::new();

fn table() -> &'static HashMap<String, String> {
    TABLE.get_or_init(load_table)
}

/// 用一个 OCR 文本查别名表，返回规范名
pub fn lookup_canonical(raw: &str) -> Option<&'static str> {
    let t = table();
    if t.is_empty() {
        return None;
    }
    let q = normalize(raw);
    if q.is_empty() {
        return None;
    }
    if let Some(c) = t.get(&q) {
        return Some(c.as_str());
    }
    let swapped: String = q
        .chars()
        .map(|ch| match ch {
            'o' => '0',
            '0' => 'o',
            _ => ch,
        })
        .collect();
    t.get(&swapped).map(|c| c.as_str())
}

/// 别名表是否已生效（用于日志与自检）
pub fn loaded() -> bool {
    !table().is_empty()
}
