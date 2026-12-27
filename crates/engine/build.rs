const METADATA: &str = "../METADATA.toml";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={METADATA}");
    println!("cargo:rerun-if-env-changed=AURORA_CHANNEL");

    let metadata: toml::Table = std::fs::read_to_string(METADATA)
        .expect("failed to read METADATA.toml")
        .parse()
        .expect("failed to parse METADATA.toml");
    let build = metadata
        .get("app")
        .and_then(|app| app.get("build"))
        .and_then(toml::Value::as_str)
        .map(str::to_string);
    let channel = std::env::var("AURORA_CHANNEL")
        .ok()
        .or(build)
        .unwrap_or_else(|| "nightly".into());
    println!(
        "cargo:rustc-env=AURORA_NIGHTLY={}",
        !channel.eq_ignore_ascii_case("stable")
    );
}
