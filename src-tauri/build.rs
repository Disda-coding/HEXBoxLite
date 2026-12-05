fn main() {
    tauri_build::build();
    // 前端是编译期嵌进二进制的：不显式声明依赖，改完 ui/ 下的文件 cargo 不会重新展开宏，
    // 打出来的 exe 里还是旧界面（曾因此误以为「刷新没反应」）。
    println!("cargo:rerun-if-changed=../ui/index.html");
    println!("cargo:rerun-if-changed=../ui/index.js");
    println!("cargo:rerun-if-changed=../ui/overlay.html");
    println!("cargo:rerun-if-changed=../ui/overlay.js");
    println!("cargo:rerun-if-changed=../ui/gear.html");
    println!("cargo:rerun-if-changed=../ui/gear.js");
    println!("cargo:rerun-if-changed=../ui/picker.html");
    println!("cargo:rerun-if-changed=../ui/picker.js");
    // 英雄头像随前端一起嵌进 exe；新增/替换头像后必须重新展开资源。
    println!("cargo:rerun-if-changed=../ui/icons");
    // exe 的 Windows 资源图标由 tauri-build 在编译期嵌入（默认取 icons/icon.ico）。
    // 这行不加的话，只换图标、不碰其它文件时 build script 不会重跑，
    // 打出来的 exe 还是旧图标 —— 表现为「文件图标和界面里的不一样」。
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon.png");
}
