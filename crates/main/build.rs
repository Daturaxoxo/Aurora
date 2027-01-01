use std::hash::{BuildHasher, Hasher, RandomState};
use std::time::{SystemTime, UNIX_EPOCH};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const METADATA: &str = "../METADATA.toml";
const CHARACTERS: &str = "../frontend/assets/characters";
#[cfg(windows)]
const ICON: &str = "../frontend/assets/icons/logo.ico";

fn build_id() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    hasher.write_u32(std::process::id());
    let mut bits = hasher.finish();
    (0..10)
        .map(|_| {
            let c = ALPHABET[(bits & 31) as usize] as char;
            bits >>= 5;
            c
        })
        .collect()
}

fn characters() {
    println!("cargo:rerun-if-changed={CHARACTERS}");
    let mut games: Vec<_> = std::fs::read_dir(CHARACTERS).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    games.sort();
    let mut out = String::from("static CHARACTERS: &[(&str, &str, &[u8])] = &[\n");
    for game in games {
        let id = game.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_string();
        let mut files: Vec<_> = std::fs::read_dir(&game).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|ext| ext == "png")).collect();
        files.sort();
        for file in files {
            let slug = file.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default().to_string();
            let path = file.canonicalize().expect("failed to resolve a character icon");
            out.push_str(&format!("    ({id:?}, {slug:?}, include_bytes!({path:?})),\n"));
        }
    }
    out.push_str("];\n");
    let target = std::path::Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR not set")).join("characters.rs");
    std::fs::write(target, out).expect("failed to write characters.rs");
}

fn main() {
    characters();
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed={METADATA}");
    println!("cargo:rerun-if-env-changed=AURORA_CHANNEL");
    println!("cargo:rustc-env=AURORA_BUILD_ID={}", build_id());

    let metadata: toml::Table = std::fs::read_to_string(METADATA)
        .expect("failed to read METADATA.toml")
        .parse()
        .expect("failed to parse METADATA.toml");
    let app = |key: &str| {
        metadata
            .get("app")
            .and_then(|app| app.get(key))
            .and_then(toml::Value::as_str)
            .map(str::to_string)
    };
    let version = app("version").expect("METADATA.toml needs [app] version");
    println!("cargo:rustc-env=AURORA_VERSION={version}");
    let channel = std::env::var("AURORA_CHANNEL")
        .ok()
        .or_else(|| app("build"))
        .unwrap_or_else(|| "nightly".into());
    println!(
        "cargo:rustc-env=AURORA_NIGHTLY={}",
        !channel.eq_ignore_ascii_case("stable")
    );

    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed={ICON}");
        winresource::WindowsResource::new()
            .set_icon(ICON)
            .compile()
            .expect("failed to embed the app icon");
    }

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        println!("cargo:rustc-link-arg-bins=/EXPORT:NvOptimusEnablement,DATA");
        println!("cargo:rustc-link-arg-bins=/EXPORT:AmdPowerXpressRequestHighPerformance,DATA");
    }
}
