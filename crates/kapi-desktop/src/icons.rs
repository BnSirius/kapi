//! Tray icons, embedded (Python `kapi/tray/icons/*.svg`).
pub const NAMES: [&str; 4] = ["normal", "grey", "paused", "error"];

/// SVG source of a named icon; `None` for an unknown name (Python `ValueError`).
pub fn svg(name: &str) -> Option<&'static str> {
    match name {
        "normal" => Some(include_str!("../icons/normal.svg")),
        "grey" => Some(include_str!("../icons/grey.svg")),
        "paused" => Some(include_str!("../icons/paused.svg")),
        "error" => Some(include_str!("../icons/error.svg")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_an_svg_and_unknown_names_are_refused() {
        for name in NAMES {
            assert!(svg(name).unwrap().starts_with("<svg"));
        }
        assert!(svg("../normal").is_none());
    }

    #[test]
    fn embedded_icons_equal_the_python_originals() {
        for name in NAMES {
            let python = std::fs::read_to_string(format!(
                "{}/../icons/{name}.svg",
                env!("CARGO_MANIFEST_DIR")
            ));
            if let Ok(python) = python {
                assert_eq!(python, svg(name).unwrap());
            }
        }
    }
}
