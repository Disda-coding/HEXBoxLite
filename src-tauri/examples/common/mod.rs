//! examples 共用：minisign 风格的密钥生成 / 签名。
//!
//! 只在 `cargo run --example ...` 里编译，不进主程序（主程序只验签）。
//! 私钥格式是本项目自定的（未加密，**不能**拿真 minisign 的密码保护私钥来套），
//! 但公钥、签名文件与 minisign 完全互通。

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use blake2::digest::consts::U64;
use blake2::{Blake2b, Digest};
use ed25519_dalek::{Signer, SigningKey};

pub const ALG_LEGACY: [u8; 2] = *b"Ed";
pub const ALG_PREHASHED: [u8; 2] = *b"ED";

pub struct KeyPair {
    pub signing: SigningKey,
    pub key_id: [u8; 8],
    /// 可直接内嵌进 `src-tauri/keys/updater.pub`
    pub pub_text: String,
    /// 私钥文件内容（未加密）
    pub sec_text: String,
}

impl KeyPair {
    pub fn keyid_hex(&self) -> String {
        self.key_id.iter().map(|b| format!("{:02X}", b)).collect()
    }
}

/// 生成新密钥对；`key_id` 取 8 字节随机数，与 minisign 一样用于区分不同密钥
pub fn keygen() -> Result<KeyPair> {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).context("取不到系统随机数")?;
    let mut key_id = [0u8; 8];
    getrandom::getrandom(&mut key_id).context("取不到系统随机数")?;

    let signing = SigningKey::from_bytes(&seed);
    let keyid_hex = key_id.iter().map(|b| format!("{:02X}", b)).collect::<String>();

    let mut pk_raw = Vec::with_capacity(42);
    pk_raw.extend_from_slice(&ALG_LEGACY);
    pk_raw.extend_from_slice(&key_id);
    pk_raw.extend_from_slice(signing.verifying_key().as_bytes());
    let pub_text = format!(
        "untrusted comment: minisign public key {}\n{}\n",
        keyid_hex,
        STANDARD.encode(&pk_raw)
    );

    let mut sk_raw = Vec::with_capacity(42);
    sk_raw.extend_from_slice(&ALG_LEGACY);
    sk_raw.extend_from_slice(&key_id);
    sk_raw.extend_from_slice(&seed);
    let sec_text = format!(
        "untrusted comment: HexLite signing key {} (UNENCRYPTED, keep private)\n{}\n",
        keyid_hex,
        STANDARD.encode(&sk_raw)
    );

    Ok(KeyPair { signing, key_id, pub_text, sec_text })
}

/// 从私钥文件内容还原签名密钥
pub fn parse_secret(text: &str) -> Result<(SigningKey, [u8; 8])> {
    let b64 = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
        .ok_or_else(|| anyhow!("私钥文件里没有 base64 内容"))?;
    let raw = STANDARD.decode(b64).context("私钥 base64 解不开")?;
    if raw.len() != 42 {
        bail!("私钥长度 {} 字节，应为 42", raw.len());
    }
    let mut key_id = [0u8; 8];
    key_id.copy_from_slice(&raw[2..10]);
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&raw[10..42]);
    Ok((SigningKey::from_bytes(&seed), key_id))
}

/// 生成签名文件内容（预哈希 + trusted comment + 全局签名），与 minisign 0.8+ 一致
pub fn sign_text(pair: &KeyPair, data: &[u8], filename: &str, timestamp: u64) -> String {
    let mut h = Blake2b::<U64>::new();
    h.update(data);
    let digest = h.finalize();

    let sig = pair.signing.sign(&digest);
    let mut raw = Vec::with_capacity(74);
    raw.extend_from_slice(&ALG_PREHASHED);
    raw.extend_from_slice(&pair.key_id);
    raw.extend_from_slice(&sig.to_bytes());

    let comment = format!("timestamp:{}\tfile:{}\tprehashed", timestamp, filename);
    let mut global_msg = sig.to_bytes().to_vec();
    global_msg.extend_from_slice(comment.as_bytes());
    let global = pair.signing.sign(&global_msg);

    format!(
        "untrusted comment: signature from HexLite release key\n{}\ntrusted comment: {}\n{}\n",
        STANDARD.encode(&raw),
        comment,
        STANDARD.encode(global.to_bytes())
    )
}
