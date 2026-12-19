use std::hash::{BuildHasher, Hasher, RandomState};
use std::time::{SystemTime, UNIX_EPOCH};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const METADATA: &str = "../METADATA.toml";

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

fn main() {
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

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        println!("cargo:rustc-link-arg-bins=/EXPORT:NvOptimusEnablement,DATA");
        println!("cargo:rustc-link-arg-bins=/EXPORT:AmdPowerXpressRequestHighPerformance,DATA");
    }
}
