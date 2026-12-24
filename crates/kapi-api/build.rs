//! Embeds the panel (`panel/`) and the web app (`app/dist`, 7.0.4) as `include_bytes!` tables
//! and generates the shared static asset catalog (`asset_catalog.rs`) from
//! `spec/openapi/asset-catalog.json` — without any external build dependency.
//! A checkout without `panel/` or `app/dist/` yields an empty table: the panel then needs
//! `--panel-dir`.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const CATALOG_REL: &str = "../../spec/openapi/asset-catalog.json";

#[derive(Debug)]
enum Json {
    Bool(bool),
    Str(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next(&mut self) -> Result<u8, String> {
        let b = self
            .peek()
            .ok_or_else(|| format!("unexpected EOF at byte {}", self.pos))?;
        self.pos += 1;
        Ok(b)
    }

    fn expect(&mut self, expected: u8) -> Result<(), String> {
        let got = self.next()?;
        if got == expected {
            Ok(())
        } else {
            Err(format!(
                "expected {:?}, got {:?} at byte {}",
                expected as char,
                got as char,
                self.pos - 1
            ))
        }
    }

    fn parse(mut self) -> Result<Json, String> {
        self.skip_ws();
        let value = self.parse_value()?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(format!("trailing bytes at byte {}", self.pos));
        }
        Ok(value)
    }

    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(Json::Str),
            Some(b't') => self.parse_literal(b"true", true),
            Some(b'f') => self.parse_literal(b"false", false),
            Some(other) => Err(format!(
                "unsupported JSON token {:?} at byte {}",
                other as char, self.pos
            )),
            None => Err(format!("unexpected EOF at byte {}", self.pos)),
        }
    }

    fn parse_literal(&mut self, lit: &[u8], value: bool) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(Json::Bool(value))
        } else {
            Err(format!("invalid literal at byte {}", self.pos))
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let mut out = 0u16;
        for _ in 0..4 {
            let b = self.next()?;
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(format!("invalid hex escape at byte {}", self.pos - 1)),
            };
            out = (out << 4) | digit;
        }
        Ok(out)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut raw = Vec::new();
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'"' {
                if !raw.is_empty() {
                    let s = std::str::from_utf8(&raw)
                        .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                    out.push_str(s);
                }
                return Ok(out);
            }
            if b == b'\\' {
                if !raw.is_empty() {
                    let s = std::str::from_utf8(&raw)
                        .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                    out.push_str(s);
                    raw.clear();
                }
                match self.next()? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let unit = self.parse_hex4()?;
                        let ch = if (0xD800..=0xDBFF).contains(&unit) {
                            self.expect(b'\\')?;
                            self.expect(b'u')?;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid UTF-16 surrogate pair".to_owned());
                            }
                            let code =
                                0x10000 + (((unit as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            char::from_u32(code).ok_or("invalid Unicode scalar")?
                        } else {
                            char::from_u32(unit as u32).ok_or("invalid Unicode scalar")?
                        };
                        out.push(ch);
                    }
                    other => {
                        return Err(format!(
                            "invalid escape \\{} at byte {}",
                            other as char,
                            self.pos - 1
                        ));
                    }
                }
            } else if b < 0x20 {
                return Err(format!("unescaped control byte at {}", self.pos - 1));
            } else {
                raw.push(b);
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_array(&mut self) -> Result<Json, String> {
        self.expect(b'[')?;
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.next()? {
                b',' => continue,
                b']' => return Ok(Json::Array(items)),
                other => {
                    return Err(format!(
                        "expected ',' or ']' in array, got {:?} at byte {}",
                        other as char,
                        self.pos - 1
                    ));
                }
            }
        }
    }

    fn parse_object(&mut self) -> Result<Json, String> {
        self.expect(b'{')?;
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect(b':')?;
            let value = self.parse_value()?;
            if map.insert(key.clone(), value).is_some() {
                return Err(format!("duplicate JSON key: {key}"));
            }
            self.skip_ws();
            match self.next()? {
                b',' => continue,
                b'}' => return Ok(Json::Object(map)),
                other => {
                    return Err(format!(
                        "expected ',' or '}}' in object, got {:?} at byte {}",
                        other as char,
                        self.pos - 1
                    ));
                }
            }
        }
    }
}

struct Target {
    root: String,
    extensions: BTreeSet<String>,
}

struct Catalog {
    ignore_dotfiles: bool,
    ignore_dirs: BTreeSet<String>,
    mime_types: BTreeMap<String, String>,
    panel: Target,
    app: Target,
}

impl Catalog {
    fn is_ignored_dir(&self, name: &str) -> bool {
        (self.ignore_dotfiles && name.starts_with('.')) || self.ignore_dirs.contains(name)
    }

    fn is_ignored_file(&self, name: &str) -> bool {
        self.ignore_dotfiles && name.starts_with('.')
    }
}

fn require_exact_keys(map: &BTreeMap<String, Json>, expected: &[&str], what: &str) {
    let actual: BTreeSet<&str> = map.keys().map(String::as_str).collect();
    let want: BTreeSet<&str> = expected.iter().copied().collect();
    assert!(
        actual == want,
        "{what}: expected keys {want:?}, got {actual:?}"
    );
}

fn require_non_empty_str<'a>(value: &'a Json, what: &str) -> &'a str {
    match value {
        Json::Str(s) if !s.is_empty() && !s.bytes().any(|b| b < 0x20) => s.as_str(),
        _ => panic!("{what}: expected non-empty string without control characters"),
    }
}

fn parse_target(name: &str, value: &Json, mime_types: &BTreeMap<String, String>) -> Target {
    let Json::Object(map) = value else {
        panic!("targets.{name}: expected object");
    };
    require_exact_keys(
        map,
        &["extensions", "manifest", "root", "url_prefix"],
        &format!("targets.{name}"),
    );
    let root = require_non_empty_str(&map["root"], &format!("targets.{name}.root")).to_owned();
    let _ = require_non_empty_str(&map["url_prefix"], &format!("targets.{name}.url_prefix"));
    let _ = require_non_empty_str(&map["manifest"], &format!("targets.{name}.manifest"));
    let Json::Array(items) = &map["extensions"] else {
        panic!("targets.{name}.extensions: expected array");
    };
    assert!(
        !items.is_empty(),
        "targets.{name}.extensions: must not be empty"
    );
    let mut extensions = BTreeSet::new();
    for item in items {
        let ext = require_non_empty_str(item, &format!("targets.{name}.extensions item"));
        assert!(
            mime_types.contains_key(ext),
            "targets.{name}.extensions: unknown MIME extension {ext:?}"
        );
        assert!(
            extensions.insert(ext.to_owned()),
            "targets.{name}.extensions: duplicate extension {ext:?}"
        );
    }
    Target { root, extensions }
}

fn load_catalog(path: &Path) -> Catalog {
    println!("cargo:rerun-if-changed={}", path.display());
    let text = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let root = Parser::new(&text)
        .parse()
        .unwrap_or_else(|err| panic!("invalid {}: {err}", path.display()));
    let Json::Object(map) = root else {
        panic!("asset-catalog.json root must be an object");
    };
    require_exact_keys(
        &map,
        &["ignore_dirs", "ignore_dotfiles", "mime_types", "targets"],
        "asset-catalog.json",
    );
    let Json::Bool(ignore_dotfiles) = map["ignore_dotfiles"] else {
        panic!("ignore_dotfiles must be a boolean");
    };
    let Json::Array(raw_dirs) = &map["ignore_dirs"] else {
        panic!("ignore_dirs must be an array");
    };
    let mut ignore_dirs = BTreeSet::new();
    for item in raw_dirs {
        let dir = require_non_empty_str(item, "ignore_dirs item");
        assert!(
            !dir.contains('/') && !dir.contains('\\') && dir != "." && dir != "..",
            "invalid ignore_dirs entry: {dir:?}"
        );
        assert!(
            ignore_dirs.insert(dir.to_owned()),
            "duplicate ignore_dirs entry: {dir:?}"
        );
    }
    let Json::Object(raw_mimes) = &map["mime_types"] else {
        panic!("mime_types must be an object");
    };
    assert!(!raw_mimes.is_empty(), "mime_types must not be empty");
    let mut mime_types = BTreeMap::new();
    for (ext, val) in raw_mimes {
        assert!(
            !ext.is_empty()
                && ext
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
            "invalid extension key in mime_types: {ext:?}"
        );
        let mime = require_non_empty_str(val, &format!("mime_types.{ext}"));
        mime_types.insert(ext.clone(), mime.to_owned());
    }
    let Json::Object(raw_targets) = &map["targets"] else {
        panic!("targets must be an object");
    };
    require_exact_keys(raw_targets, &["app", "panel"], "targets");
    let panel = parse_target("panel", &raw_targets["panel"], &mime_types);
    let app = parse_target("app", &raw_targets["app"], &mime_types);
    Catalog {
        ignore_dotfiles,
        ignore_dirs,
        mime_types,
        panel,
        app,
    }
}

fn write_catalog_rs(catalog: &Catalog, out_dir: &Path) {
    let mut out = String::from(
        "// Generated from `spec/openapi/asset-catalog.json` by `build.rs`. Do not edit.\n",
    );
    let _ = writeln!(
        out,
        "pub const IGNORE_DOTFILES: bool = {};",
        catalog.ignore_dotfiles
    );
    out.push_str("pub const IGNORE_DIRS: &[&str] = &[\n");
    for dir in &catalog.ignore_dirs {
        let _ = writeln!(out, "    {dir:?},");
    }
    out.push_str("];\n\n");
    out.push_str(
        "pub fn is_ignored_dir(name: &str) -> bool {\n\
         \x20   (IGNORE_DOTFILES && name.starts_with('.')) || IGNORE_DIRS.contains(&name)\n\
         }\n\n\
         pub fn is_ignored_file(name: &str) -> bool {\n\
         \x20   IGNORE_DOTFILES && name.starts_with('.')\n\
         }\n\n\
         /// True when any directory segment or the final file name matches catalog ignore rules.\n\
         pub fn is_ignored_rel(rel: &str) -> bool {\n\
         \x20   let mut parts = rel.split('/').filter(|p| !p.is_empty()).peekable();\n\
         \x20   while let Some(part) = parts.next() {\n\
         \x20       if parts.peek().is_some() {\n\
         \x20           if is_ignored_dir(part) {\n\
         \x20               return true;\n\
         \x20           }\n\
         \x20       } else if is_ignored_file(part) {\n\
         \x20           return true;\n\
         \x20       }\n\
         \x20   }\n\
         \x20   false\n\
         }\n\n\
         pub fn mime_for_ext(ext: &str) -> Option<&'static str> {\n\
         \x20   match ext {\n",
    );
    for (ext, mime) in &catalog.mime_types {
        let _ = writeln!(out, "        {ext:?} => Some({mime:?}),");
    }
    out.push_str("        _ => None,\n    }\n}\n\n");
    write_target_content_type(&mut out, "panel_content_type", &catalog.panel.extensions);
    out.push('\n');
    write_target_content_type(&mut out, "app_content_type", &catalog.app.extensions);
    fs::write(out_dir.join("asset_catalog.rs"), out).expect("write asset_catalog.rs");
}

fn write_target_content_type(out: &mut String, fn_name: &str, extensions: &BTreeSet<String>) {
    let _ = writeln!(
        out,
        "pub fn {fn_name}(path: &std::path::Path) -> Option<&'static str> {{\n\
         \x20   let ext = path.extension()?.to_str()?;\n\
         \x20   match ext {{"
    );
    let arms: Vec<String> = extensions.iter().map(|ext| format!("{ext:?}")).collect();
    let _ = writeln!(out, "        {} => mime_for_ext(ext),", arms.join(" | "));
    out.push_str("        _ => None,\n    }\n}\n");
}

fn walk(
    dir: &Path,
    prefix: &str,
    catalog: &Catalog,
    target_name: &str,
    target: &Target,
    out: &mut Vec<(String, PathBuf)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(kind) = fs::symlink_metadata(&path).map(|m| m.file_type()) else {
            continue;
        };
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if kind.is_dir() {
            if catalog.is_ignored_dir(&name) {
                continue;
            }
            println!("cargo:rerun-if-changed={}", path.display());
            walk(&path, &key, catalog, target_name, target, out);
        } else if kind.is_file() {
            if catalog.is_ignored_file(&name) {
                continue;
            }
            let ext = Path::new(&name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            assert!(
                target.extensions.contains(ext),
                "unexpected asset extension for target {target_name:?}: {key}"
            );
            println!("cargo:rerun-if-changed={}", path.display());
            out.push((key, path));
        }
    }
}

/// Writes `<out_name>`: a sorted `(relative name, include_bytes!)` table of `dir`.
fn embed(
    dir: &Path,
    out_name: &str,
    out_dir: &Path,
    catalog: &Catalog,
    target_name: &str,
    target: &Target,
) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files = Vec::new();
    walk(dir, "", catalog, target_name, target, &mut files);
    files.sort();
    let mut table = String::from("pub static EMBEDDED: &[(&str, &[u8])] = &[\n");
    for (key, path) in &files {
        let absolute = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        let _ = writeln!(
            table,
            "    ({key:?}, include_bytes!({:?})),",
            absolute.display().to_string()
        );
    }
    table.push_str("];\n");
    fs::write(out_dir.join(out_name), table).expect("write embedded table");
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    println!("cargo:rerun-if-changed=build.rs");
    let catalog = load_catalog(&manifest.join(CATALOG_REL));
    write_catalog_rs(&catalog, &out_dir);
    embed(
        &manifest.join("../..").join(&catalog.panel.root),
        "panel_assets.rs",
        &out_dir,
        &catalog,
        "panel",
        &catalog.panel,
    );
    // 7.0.4: the built web app (`app/dist`); a missing directory yields an empty table.
    embed(
        &manifest.join("../..").join(&catalog.app.root),
        "app_assets.rs",
        &out_dir,
        &catalog,
        "app",
        &catalog.app,
    );
}
