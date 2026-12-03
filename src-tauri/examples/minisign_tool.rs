//! 发布用的签名小工具（minisign 兼容）。
//!
//! ```text
//! cargo run --example minisign_tool -- keygen --out .keys
//! cargo run --example minisign_tool -- sign dist\HexLite_0.1.1_x64.zip --key .keys\updater.key
//! cargo run --example minisign_tool -- verify dist\HexLite_0.1.1_x64.zip dist\HexLite_0.1.1_x64.zip.minisig --pub src-tauri\keys\updater.pub
//! cargo run --example minisign_tool -- id --pub src-tauri\keys\updater.pub
//! ```

mod common;

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
        return Ok(());
    };
    match cmd {
        "keygen" => keygen(&args[1..]),
        "sign" => sign(&args[1..]),
        "verify" => verify(&args[1..]),
        "id" => show_id(&args[1..]),
        "-h" | "--help" | "help" => {
            usage();
            Ok(())
        }
        other => bail!("不认识的子命令: {}", other),
    }
}

fn usage() {
    println!(
        "用法:\n  \
         minisign_tool keygen --out <目录>\n  \
         minisign_tool sign <文件> --key <私钥路径> [--out <签名路径>]\n  \
         minisign_tool verify <文件> <签名> --pub <公钥路径>\n  \
         minisign_tool id --pub <公钥路径>"
    );
}

fn opt<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).map(String::as_str)
}

fn keygen(args: &[String]) -> Result<()> {
    let out = PathBuf::from(opt(args, "--out").unwrap_or("."));
    std::fs::create_dir_all(&out).with_context(|| format!("建目录失败: {}", out.display()))?;
    let pair = common::keygen()?;

    let sec = out.join("updater.key");
    let pubf = out.join("updater.pub");
    std::fs::write(&sec, &pair.sec_text)?;
    std::fs::write(&pubf, &pair.pub_text)?;

    // 私钥尽量只给自己读（Windows 上用 ACL 太啰嗦，这里只提示）
    println!("密钥 ID : {}", pair.keyid_hex());
    println!("私钥    : {}  ← 别提交，别外发，丢了就只能换新钥（老版本收不到更新）", sec.display());
    println!("公钥    : {}  ← 这个要提交，并复制到 src-tauri/keys/updater.pub", pubf.display());
    println!("\n公钥内容：\n{}", pair.pub_text);
    Ok(())
}

fn sign(args: &[String]) -> Result<()> {
    let file = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .context("缺少要签的文件")?;
    let key_path = PathBuf::from(opt(args, "--key").context("缺少 --key <私钥>")?);
    let text = std::fs::read_to_string(&key_path)
        .with_context(|| format!("读私钥失败: {}", key_path.display()))?;
    let (signing, key_id) = common::parse_secret(&text)?;

    let path = Path::new(file);
    let data = std::fs::read(path).with_context(|| format!("读文件失败: {}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("文件名不是合法 UTF-8")?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let pair = common::KeyPair {
        signing,
        key_id,
        pub_text: String::new(),
        sec_text: String::new(),
    };
    let sig_text = common::sign_text(&pair, &data, name, stamp);

    let out = match opt(args, "--out") {
        Some(p) => PathBuf::from(p),
        None => {
            let mut p = path.to_path_buf();
            let n = format!("{}.minisig", name);
            p.set_file_name(n);
            p
        }
    };
    std::fs::write(&out, &sig_text)?;

    // 签完立刻用刚才的输出验一遍，防止手滑签错文件
    let pk_text = std::fs::read_to_string("../src-tauri/keys/updater.pub")
        .or_else(|_| std::fs::read_to_string("keys/updater.pub"))
        .unwrap_or_default();
    if !pk_text.trim().is_empty() {
        match hexlite_lib::minisign::verify_text(&pk_text, &sig_text, &data, Some(name)) {
            Ok(()) => println!("自检: 与项目公钥匹配"),
            Err(e) => println!("自检: 与项目公钥不匹配（{}）—— 如果你刚换了密钥，请更新 keys/updater.pub", e),
        }
    }
    println!("已签名: {}  ({} 字节, blake2b-512 预哈希)", out.display(), data.len());
    Ok(())
}

fn verify(args: &[String]) -> Result<()> {
    let pos: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let file = pos.first().context("缺少文件")?;
    let sig_path = pos.get(1).context("缺少签名文件")?;
    let pub_path = opt(args, "--pub").context("缺少 --pub <公钥>")?;
    let pk_text = std::fs::read_to_string(pub_path)
        .with_context(|| format!("读公钥失败: {}", pub_path))?;
    let sig_text = std::fs::read_to_string(sig_path.as_str())
        .with_context(|| format!("读签名失败: {}", sig_path))?;
    let data = std::fs::read(file.as_str()).with_context(|| format!("读文件失败: {}", file))?;
    let name = Path::new(file.as_str()).file_name().and_then(|s| s.to_str());
    hexlite_lib::minisign::verify_text(&pk_text, &sig_text, &data, name)?;
    let pk = hexlite_lib::minisign::PublicKey::parse(&pk_text)?;
    println!("通过: {} (key id {})", file, pk.fingerprint());
    Ok(())
}

fn show_id(args: &[String]) -> Result<()> {
    let pub_path = opt(args, "--pub").context("缺少 --pub <公钥>")?;
    let text = std::fs::read_to_string(pub_path)?;
    let pk = hexlite_lib::minisign::PublicKey::parse(&text)?;
    println!("key id = {}", pk.fingerprint());
    Ok(())
}
