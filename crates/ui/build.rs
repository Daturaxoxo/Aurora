use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use toml::{Table, Value};

const LANG_DIR: &str = "../shared/lang";
const LANG: &str = "../shared/lang/en.toml";
const OUTPUT: &str = "../frontend/global/translations.slint";
const META: &str = "meta"; // not the company, don't sue us pls

struct Language {
    code: String,
    name: String,
    path: PathBuf,
}

fn main() {
    println!("cargo:rerun-if-changed={LANG_DIR}");
    let languages = languages();
    for language in &languages {
        println!("cargo:rerun-if-changed={}", language.path.display());
    }
    generate_strings(&languages);
    slint_build::compile("../frontend/main.slint").expect("failed to compile main.slint");
}

fn languages() -> Vec<Language> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(LANG_DIR);
    let mut languages: Vec<Language> = fs::read_dir(&dir)
        .expect("failed to read the lang folder")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .filter_map(|path| {
            let code = path.file_stem()?.to_str()?.to_string();
            let table: Table = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed to read {code}.toml: {e}"))
                .parse()
                .unwrap_or_else(|e| panic!("failed to parse {code}.toml: {e}"));
            let name = table
                .get(META)
                .and_then(|meta| meta.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_else(|| panic!("{code}.toml needs a name under [{META}]"))
                .to_string();
            Some(Language { code, name, path })
        })
        .collect();
    languages.sort_by(|a, b| (a.code != "en", &a.code).cmp(&(b.code != "en", &b.code)));
    languages
}

fn generate_strings(languages: &[Language]) {
    let source = fs::read_to_string(LANG).expect("failed to read en.toml");
    let table: Table = source.parse().expect("failed to parse en.toml");

    let mut out = String::from(
        "export struct Greeting {\n    before: string,\n    after: string,\n    named: bool,\n}\n\nexport global Strings {\n",
    );
    let mut setters = String::new();
    for (index, (section, keys)) in table.iter().filter(|(section, _)| *section != META).enumerate() {
        let Value::Table(keys) = keys else {
            panic!("en.toml: `{section}` must be a [section]");
        };
        if index > 0 {
            out.push('\n');
        }
        for (key, value) in keys {
            let (kind, literal) = slint_value(value)
                .unwrap_or_else(|| panic!("en.toml: unsupported value for {section}.{key}"));
            writeln!(out, "    in-out property <{kind}> {section}-{key}: {literal};").unwrap();

            let lookup = match kind {
                "string" => "text",
                "bool" => "flag",
                _ => "greetings",
            };
            let setter = format!("set_{section}_{key}").replace('-', "_");
            writeln!(setters, "    if let Some(value) = {lookup}(\"{section}-{key}\") {{\n        strings.{setter}(value);\n    }}").unwrap();
        }
    }
    out.push_str("}\n");

    if fs::read_to_string(OUTPUT).ok().as_deref() != Some(out.as_str()) {
        fs::write(OUTPUT, out).expect("failed to write translations.slint");
    }

    let mut rust = String::from("pub const LANGUAGES: &[(&str, &str, &str)] = &[\n");
    for language in languages {
        writeln!(rust, "    ({:?}, {:?}, include_str!({:?})),", language.code, language.name, language.path.display().to_string()).unwrap();
    }
    rust.push_str(
        "];\n\npub fn apply_strings<C>(\n    window: &C,\n    text: impl Fn(&str) -> Option<slint::SharedString>,\n    flag: impl Fn(&str) -> Option<bool>,\n    greetings: impl Fn(&str) -> Option<slint::ModelRc<Greeting>>,\n) where\n    C: slint::ComponentHandle,\n    for<'a> Strings<'a>: slint::Global<'a, C>,\n{\n    let strings = window.global::<Strings>();\n",
    );
    rust.push_str(&setters);
    rust.push_str("}\n");
    let generated = Path::new(&std::env::var("OUT_DIR").unwrap()).join("strings.rs");
    fs::write(generated, rust).expect("failed to write strings.rs");
}

fn slint_value(value: &Value) -> Option<(&'static str, String)> {
    match value {
        Value::String(text) => Some(("string", quote(text))),
        Value::Boolean(flag) => Some(("bool", flag.to_string())),
        Value::Array(items) => {
            let mut literal = String::from("[\n");
            for item in items {
                let item = item.as_table()?;
                let before = item.get("before")?.as_str()?;
                let after = item.get("after")?.as_str()?;
                let named = item.get("named")?.as_bool()?;
                writeln!(
                    literal,
                    "        {{ before: {}, after: {}, named: {named} }},",
                    quote(before),
                    quote(after),
                )
                .unwrap();
            }
            literal.push_str("    ]");
            Some(("[Greeting]", literal))
        }
        _ => None,
    }
}

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}