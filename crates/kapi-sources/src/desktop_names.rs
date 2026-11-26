//! Resolve desktop window classes to display names lazily, without launching commands or
//! reading windows (Python `sources/desktop_names.py`).
use kapi_model::normalize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct DesktopNames {
    dirs: Option<Vec<PathBuf>>,
    lang: Option<String>,
    names: Mutex<Option<HashMap<String, String>>>,
}

impl Default for DesktopNames {
    fn default() -> Self {
        Self::new(None, None)
    }
}

/// `shlex.split` (POSIX): whitespace separation, single/double quotes, backslash escapes.
fn shlex_split(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => current.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => current.push(c),
                            c => {
                                current.push('\\');
                                current.push(c);
                            }
                        },
                        c => current.push(c),
                    }
                }
            }
            '\\' => {
                in_word = true;
                current.push(chars.next()?);
            }
            c => {
                in_word = true;
                current.push(c);
            }
        }
    }
    if in_word {
        words.push(current);
    }
    Some(words)
}

/// `[Desktop Entry]` keys; later duplicates win (`ConfigParser(strict=False)`).
fn parse_entry(text: &str) -> Option<HashMap<String, String>> {
    let mut entry = HashMap::new();
    let mut inside = false;
    let mut found = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = section == "Desktop Entry";
            found |= inside;
            continue;
        }
        if inside {
            if let Some((key, value)) = line.split_once('=').or_else(|| line.split_once(':')) {
                entry.insert(key.trim().to_owned(), value.trim().to_owned());
            }
        }
    }
    found.then_some(entry)
}

fn desktop_files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(root) else {
        return;
    };
    let mut children: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();
    for path in children {
        if path.is_dir() {
            desktop_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "desktop") {
            out.push(path);
        }
    }
}

impl DesktopNames {
    pub fn new(search_dirs: Option<Vec<PathBuf>>, lang: Option<&str>) -> Self {
        Self {
            dirs: search_dirs,
            lang: lang.map(str::to_owned),
            names: Mutex::new(None),
        }
    }

    fn load(&self) -> HashMap<String, String> {
        let dirs = self.dirs.clone().unwrap_or_else(|| {
            let data_home = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
                .unwrap_or_default();
            let mut dirs = vec![data_home.join("applications")];
            let system = std::env::var("XDG_DATA_DIRS")
                .unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
            dirs.extend(
                system
                    .split(':')
                    .filter(|p| !p.is_empty())
                    .map(|p| Path::new(p).join("applications")),
            );
            dirs
        });
        let turkish = self
            .lang
            .clone()
            .unwrap_or_else(|| std::env::var("LANG").unwrap_or_default())
            .starts_with("tr");
        let mut names: HashMap<String, String> = HashMap::new();
        for root in dirs {
            let mut files = Vec::new();
            desktop_files(&root, &mut files);
            for path in files {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Some(entry) = parse_entry(&text) else {
                    continue;
                };
                let name = if turkish {
                    entry.get("Name[tr]").cloned().filter(|n| !n.is_empty())
                } else {
                    None
                }
                .or_else(|| entry.get("Name").cloned());
                let Some(name) = name.filter(|n| !n.is_empty() && n.chars().count() <= 255) else {
                    continue;
                };
                if entry.get("Type").map_or("Application", String::as_str) != "Application" {
                    continue;
                }
                let relative = path.strip_prefix(&root).unwrap_or(&path);
                let file_id = relative.to_string_lossy().replace('/', "-");
                let file_id = file_id
                    .strip_suffix(".desktop")
                    .unwrap_or(&file_id)
                    .to_owned();
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut keys = vec![
                    file_id,
                    stem,
                    entry.get("StartupWMClass").cloned().unwrap_or_default(),
                ];
                let command = shlex_split(entry.get("Exec").map_or("", String::as_str));
                if let Some(first) = command.and_then(|c| c.into_iter().next()) {
                    if let Some(base) = Path::new(&first).file_name() {
                        keys.push(base.to_string_lossy().into_owned());
                    }
                }
                for key in keys.into_iter().filter(|k| !k.is_empty()) {
                    names.entry(normalize(&key)).or_insert_with(|| name.clone());
                }
            }
        }
        names
    }

    /// Display name of `app` (or `app` itself when unknown).
    pub fn resolve(&self, app: &str) -> String {
        let mut guard = self.names.lock().unwrap_or_else(|e| e.into_inner());
        let names = guard.get_or_insert_with(|| self.load());
        names
            .get(&normalize(app))
            .cloned()
            .unwrap_or_else(|| app.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shlex_basics() {
        assert_eq!(
            shlex_split(r#"/usr/bin/firefox --new-window "a b" %u"#).unwrap(),
            ["/usr/bin/firefox", "--new-window", "a b", "%u"]
        );
        assert!(shlex_split("'open").is_none());
    }

    #[test]
    fn resolves_by_file_id_wm_class_and_exec() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(
            dir.path().join("sub/org.example.Editor.desktop"),
            "[Desktop Entry]\nType=Application\nName=Example Editor\nName[tr]=Örnek Düzenleyici\n\
             StartupWMClass=ExampleEd\nExec=/opt/bin/exed --flag\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("link.desktop"),
            "[Desktop Entry]\nType=Link\nName=Not an app\n",
        )
        .unwrap();
        let english = DesktopNames::new(Some(vec![dir.path().to_owned()]), Some("en_US"));
        for key in [
            "sub-org.example.Editor",
            "org.example.Editor",
            "exampleed",
            "EXED",
        ] {
            assert_eq!(english.resolve(key), "Example Editor", "{key}");
        }
        assert_eq!(english.resolve("link"), "link");
        let turkish = DesktopNames::new(Some(vec![dir.path().to_owned()]), Some("tr_TR.UTF-8"));
        assert_eq!(turkish.resolve("exed"), "Örnek Düzenleyici");
        assert_eq!(turkish.resolve("unknown-app"), "unknown-app");
    }
}
