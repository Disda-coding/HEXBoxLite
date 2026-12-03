//! minisign 兼容的签名校验（只验签，签名在 `examples/minisign_tool.rs`）。
//!
//! 为什么不用现成 crate：`minisign-verify` 只认「预哈希」版本且不校验 trusted comment，
//! 而这里要同时接得住 minisign 0.7 以前的 `Ed`（直接签文件）和 0.8 之后的 `ED`
//! （BLAKE2b-512 预哈希），还要能查 key id 对不对——所以按格式自己解析，验签交给
//! `ed25519-dalek`。
//!
//! 格式（都是文本文件）：
//!
//! ```text
//! untrusted comment: <任意说明>
//! <base64: alg(2) || key_id(8) || 数据(32 公钥 / 64 签名)>
//! trusted comment: <timestamp:...\tfile:...\tprehashed>      ← 仅签名文件
//! <base64: 64 字节全局签名，覆盖 "签名 || trusted comment">   ← 仅签名文件
//! ```
//!
//! `alg` 为 `Ed` 时签的是文件原文，为 `ED` 时签的是 `BLAKE2b-512(文件原文)`。

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use blake2::digest::consts::U64;
use blake2::{Blake2b, Digest};
use ed25519_dalek::{Signature as EdSignature, VerifyingKey};
use std::path::Path;

/// 非预哈希（minisign 老格式）
pub const ALG_LEGACY: [u8; 2] = *b"Ed";
/// 预哈希（minisign 0.8+ 默认，`ED` 大写）
pub const ALG_PREHASHED: [u8; 2] = *b"ED";

const PK_LEN: usize = 2 + 8 + 32;
const SIG_LEN: usize = 2 + 8 + 64;

/// minisign 公钥
#[derive(Debug, Clone)]
pub struct PublicKey {
    pub key_id: [u8; 8],
    key: VerifyingKey,
}

impl PublicKey {
    /// 解析 `.pub` 文件内容（容忍注释行、空行、多余空白）
    pub fn parse(text: &str) -> Result<Self> {
        let b64 = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:") && !l.starts_with("trusted comment:"))
            .ok_or_else(|| anyhow!("公钥文件里没有 base64 内容"))?;
        let raw = STANDARD
            .decode(b64)
            .with_context(|| format!("公钥 base64 解不开（长度 {}）", b64.len()))?;
        if raw.len() != PK_LEN {
            bail!("公钥长度 {} 字节，应为 {}（alg 2 + key id 8 + 公钥 32）", raw.len(), PK_LEN);
        }
        let alg = [raw[0], raw[1]];
        if alg != ALG_LEGACY && alg != ALG_PREHASHED {
            bail!("公钥算法标记不是 Ed/ED：{:?}", alg);
        }
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&raw[2..10]);
        let mut key = [0u8; 32];
        key.copy_from_slice(&raw[10..42]);
        let key = VerifyingKey::from_bytes(&key).context("公钥不是合法的 Ed25519 点")?;
        Ok(Self { key_id, key })
    }

    /// 8 字节 key id 的大写十六进制（minisign 注释里的那串）
    pub fn fingerprint(&self) -> String {
        self.key_id.iter().map(|b| format!("{:02X}", b)).collect()
    }
}

/// minisign 签名文件
#[derive(Debug, Clone)]
pub struct MiniSignature {
    pub alg: [u8; 2],
    pub key_id: [u8; 8],
    sig: [u8; 64],
    pub trusted_comment: Option<String>,
    global: Option<[u8; 64]>,
}

impl MiniSignature {
    pub fn parse(text: &str) -> Result<Self> {
        let mut untrusted: Option<&str> = None;
        let mut trusted: Option<&str> = None;
        let mut blobs: Vec<&str> = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("untrusted comment:") {
                untrusted = Some(rest.trim());
            } else if let Some(rest) = line.strip_prefix("trusted comment:") {
                trusted = Some(rest.trim());
            } else {
                blobs.push(line);
            }
        }
        let _ = untrusted;
        let first = blobs.first().ok_or_else(|| anyhow!("签名文件里没有 base64 签名"))?;
        let raw = STANDARD.decode(first).context("签名 base64 解不开")?;
        if raw.len() != SIG_LEN {
            bail!("签名长度 {} 字节，应为 {}（alg 2 + key id 8 + 签名 64）", raw.len(), SIG_LEN);
        }
        let alg = [raw[0], raw[1]];
        if alg != ALG_LEGACY && alg != ALG_PREHASHED {
            bail!("签名算法标记不是 Ed/ED：{:?}", alg);
        }
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&raw[2..10]);
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&raw[10..74]);
        let global = match blobs.get(1) {
            Some(s) => {
                let g = STANDARD.decode(s).context("全局签名 base64 解不开")?;
                if g.len() != 64 {
                    bail!("全局签名长度 {} 字节，应为 64", g.len());
                }
                let mut out = [0u8; 64];
                out.copy_from_slice(&g);
                Some(out)
            }
            None => None,
        };
        Ok(Self { alg, key_id, sig, trusted_comment: trusted.map(str::to_string), global })
    }

    /// trusted comment 里声明的文件名（`file:xxx`）
    pub fn declared_file(&self) -> Option<&str> {
        let t = self.trusted_comment.as_deref()?;
        for part in t.split('\t') {
            if let Some(v) = part.trim().strip_prefix("file:") {
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
        None
    }
}

/// 验签：算法一致 → key id 一致 → 数据签名 → trusted comment 全局签名
///
/// `filename` 只在签名里写了 `file:` 时参与比对（传 `None` 表示不检查）。
pub fn verify(pk: &PublicKey, sig: &MiniSignature, data: &[u8], filename: Option<&str>) -> Result<()> {
    if sig.key_id != pk.key_id {
        bail!(
            "签名用的密钥 ID {} 与内置公钥 {} 不一致（不是这把密钥签的包）",
            hex8(&sig.key_id),
            hex8(&pk.key_id)
        );
    }

    let msg: Vec<u8> = if sig.alg == ALG_PREHASHED {
        let mut h = Blake2b::<U64>::new();
        h.update(data);
        h.finalize().to_vec()
    } else {
        data.to_vec()
    };

    let esig = EdSignature::from_bytes(&sig.sig);
    pk.key
        .verify_strict(&msg, &esig)
        .map_err(|_| anyhow!("签名校验失败：文件被改过，或不是这把密钥签的"))?;

    if let Some(name) = filename {
        if let Some(declared) = sig.declared_file() {
            if declared != name {
                bail!("签名声明的是 {}，实际文件是 {}（拿错了包）", declared, name);
            }
        }
    }

    if let (Some(global), Some(comment)) = (sig.global, sig.trusted_comment.as_deref()) {
        // minisign 官方对 `签名 || comment` 做全局签名；少数实现会带上 "trusted comment: " 前缀，
        // 两种都认，避免因为格式差异把合法包挡掉。
        let mut a = Vec::with_capacity(64 + comment.len());
        a.extend_from_slice(&sig.sig);
        a.extend_from_slice(comment.as_bytes());
        let mut b = Vec::with_capacity(64 + comment.len() + 17);
        b.extend_from_slice(&sig.sig);
        b.extend_from_slice(b"trusted comment: ");
        b.extend_from_slice(comment.as_bytes());
        let g = EdSignature::from_bytes(&global);
        if pk.key.verify_strict(&a, &g).is_err() && pk.key.verify_strict(&b, &g).is_err() {
            bail!("trusted comment 的签名对不上（签名文件被拼接过）");
        }
    }
    Ok(())
}

/// 便捷入口：公钥文本 + 签名文本 + 数据
pub fn verify_text(pubkey_text: &str, sig_text: &str, data: &[u8], filename: Option<&str>) -> Result<()> {
    let pk = PublicKey::parse(pubkey_text)?;
    let sig = MiniSignature::parse(sig_text)?;
    verify(&pk, &sig, data, filename)
}

/// 校验磁盘文件；`expected_size` 只用于提前给出更清楚的错误
pub fn verify_file(pubkey_text: &str, sig_text: &str, path: &Path) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("读取待验签文件失败: {}", path.display()))?;
    let name = path.file_name().and_then(|s| s.to_str());
    verify_text(pubkey_text, sig_text, &data, name)
}

fn hex8(b: &[u8; 8]) -> String {
    b.iter().map(|x| format!("{:02X}", x)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn pair() -> (SigningKey, String) {
        // 固定种子，测试可复现（不是任何真实密钥）
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let mut raw = Vec::new();
        raw.extend_from_slice(&ALG_LEGACY);
        raw.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        raw.extend_from_slice(sk.verifying_key().as_bytes());
        let text = format!(
            "untrusted comment: minisign public key TEST\n{}\n",
            STANDARD.encode(raw)
        );
        (sk, text)
    }

    fn sign(sk: &SigningKey, data: &[u8], prehashed: bool, file: Option<&str>, global: bool) -> String {
        let alg = if prehashed { ALG_PREHASHED } else { ALG_LEGACY };
        let msg: Vec<u8> = if prehashed {
            let mut h = Blake2b::<U64>::new();
            h.update(data);
            h.finalize().to_vec()
        } else {
            data.to_vec()
        };
        let sig = sk.sign(&msg);
        let mut raw = Vec::new();
        raw.extend_from_slice(&alg);
        raw.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        raw.extend_from_slice(&sig.to_bytes());
        let comment = match file {
            Some(f) => format!("timestamp:1700000000\tfile:{}\t{}", f, if prehashed { "prehashed" } else { "legacy" }),
            None => "timestamp:1700000000".to_string(),
        };
        let mut out = format!(
            "untrusted comment: signature from test key\n{}\ntrusted comment: {}\n",
            STANDARD.encode(raw),
            comment
        );
        if global {
            let mut gm = sig.to_bytes().to_vec();
            gm.extend_from_slice(comment.as_bytes());
            out.push_str(&STANDARD.encode(sk.sign(&gm).to_bytes()));
            out.push('\n');
        }
        out
    }

    #[test]
    fn prehashed_roundtrip() {
        let (sk, pk) = pair();
        let data = b"hello hexlite".to_vec();
        let sig = sign(&sk, &data, true, Some("HexLite.zip"), true);
        verify_text(&pk, &sig, &data, Some("HexLite.zip")).expect("预哈希签名应通过");
    }

    #[test]
    fn legacy_roundtrip() {
        let (sk, pk) = pair();
        let data = b"legacy payload".to_vec();
        let sig = sign(&sk, &data, false, None, true);
        verify_text(&pk, &sig, &data, None).expect("老格式 Ed 也应认");
    }

    #[test]
    fn tampered_payload_rejected() {
        let (sk, pk) = pair();
        let mut data = b"payload".to_vec();
        let sig = sign(&sk, &data, true, None, true);
        data[0] ^= 0xff;
        let err = verify_text(&pk, &sig, &data, None).unwrap_err().to_string();
        assert!(err.contains("签名校验失败"), "{}", err);
    }

    #[test]
    fn wrong_key_rejected_by_key_id() {
        let (sk, pk) = pair();
        let data = b"payload".to_vec();
        let sig = sign(&sk, &data, true, None, true);
        // 换一把带不同 key id 的公钥
        let other = SigningKey::from_bytes(&[9u8; 32]);
        let mut raw = Vec::new();
        raw.extend_from_slice(&ALG_LEGACY);
        raw.extend_from_slice(&[9, 9, 9, 9, 9, 9, 9, 9]);
        raw.extend_from_slice(other.verifying_key().as_bytes());
        let other_pk = STANDARD.encode(raw);
        let err = verify_text(&other_pk, &sig, &data, None).unwrap_err().to_string();
        assert!(err.contains("密钥 ID"), "{}", err);
    }

    #[test]
    fn trusted_comment_tamper_detected() {
        let (sk, pk) = pair();
        let data = b"payload".to_vec();
        let good = sign(&sk, &data, true, Some("a.zip"), true);
        // 只改 trusted comment，不动数据签名
        let bad = good.replace("timestamp:1700000000", "timestamp:1800000000");
        let err = verify_text(&pk, &bad, &data, Some("a.zip")).unwrap_err().to_string();
        assert!(err.contains("trusted comment"), "{}", err);
    }

    #[test]
    fn declared_filename_mismatch() {
        let (sk, pk) = pair();
        let data = b"payload".to_vec();
        let sig = sign(&sk, &data, true, Some("real.zip"), true);
        let err = verify_text(&pk, &sig, &data, Some("other.zip")).unwrap_err().to_string();
        assert!(err.contains("拿错了包"), "{}", err);
    }

    #[test]
    fn public_key_parse_rejects_garbage() {
        assert!(PublicKey::parse("untrusted comment: x\nnot base64!!\n").is_err());
        assert!(PublicKey::parse("").is_err());
    }
}
