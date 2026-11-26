//! CJ equivalence against a reference JSON encoder (the system `python3`) on a deterministic random corpus.
//!
//! Like the other crates' reference tests, this only runs inside
//! `scripts/agent-safe-run.py --rust` (HOME is the private tmpfs there). It uses the
//! system `python3` with the standard library only: no kapi code, no data, no network.
use kapi_sync::canonical::{cj, parse_strict};
use serde_json::{json, Map, Number, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const PY: &str = r#"
import json, sys
values = json.loads(sys.stdin.buffer.read().decode("utf-8"))
out = [json.dumps(v, ensure_ascii=False, allow_nan=False, sort_keys=True, separators=(",", ":")) for v in values]
sys.stdout.buffer.write(json.dumps(out, ensure_ascii=True).encode("ascii"))
"#;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn text(r: &mut Rng) -> String {
    const SPECIAL: [char; 14] = [
        '"',
        '\\',
        '\n',
        '\u{0}',
        '\u{1f}',
        '\u{7f}',
        '\u{2028}',
        '\u{ffff}',
        '\u{10000}',
        '\u{10ffff}',
        'é',
        'ş',
        '\u{1F3B5}',
        '/',
    ];
    let len = r.below(8);
    (0..len)
        .map(|_| match r.below(4) {
            0 => SPECIAL[r.below(SPECIAL.len() as u64) as usize],
            1 => char::from_u32(0x20 + r.below(0x5f) as u32).unwrap(),
            2 => char::from_u32(0xa0 + r.below(0xd700 - 0xa0) as u32).unwrap(),
            _ => char::from_u32(0x10000 + r.below(0x100000) as u32).unwrap(),
        })
        .collect()
}

fn float(r: &mut Rng) -> f64 {
    match r.below(6) {
        0 => f64::from_bits(r.next()),
        1 => (r.below(2_000_000) as f64 - 1_000_000.0) / 1000.0,
        2 => 10f64.powi(r.below(60) as i32 - 30) * (1 + r.below(9)) as f64,
        3 => [
            0.0,
            -0.0,
            1e16,
            1e15,
            1.5e-5,
            0.0001,
            1e-7,
            5e-324,
            1.7976931348623157e308,
        ][r.below(9) as usize],
        4 => (r.below(1 << 53) as f64) * 1e3,
        _ => r.below(1 << 20) as f64 + 0.1,
    }
}

fn value(r: &mut Rng, depth: u32) -> Value {
    let pick = if depth >= 4 { r.below(6) } else { r.below(8) };
    match pick {
        0 => Value::Null,
        1 => Value::Bool(r.below(2) == 1),
        2 => json!(r.next() as i64),
        3 => json!(r.below(10_000)),
        4 => {
            let f = float(r);
            if f.is_finite() {
                Value::Number(Number::from_f64(f).unwrap())
            } else {
                json!(0.5)
            }
        }
        5 => Value::String(text(r)),
        6 => Value::Array((0..r.below(5)).map(|_| value(r, depth + 1)).collect()),
        _ => {
            let mut m = Map::new();
            for _ in 0..r.below(5) {
                m.insert(text(r), value(r, depth + 1));
            }
            Value::Object(m)
        }
    }
}

#[test]
fn cj_equals_reference_json_dumps() {
    // Only inside the isolated runner (or GitHub Actions, whose HOME differs).
    assert!(
        std::env::var("HOME").as_deref() == Ok("/tmp/kapi-agent/home")
            || std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true"),
        "Run through: /usr/bin/python3 -I -S scripts/agent-safe-run.py --rust ..."
    );
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let corpus: Vec<Value> = (0..3000).map(|_| value(&mut rng, 0)).collect();
    let mut child = Command::new("/usr/bin/python3")
        .args(["-I", "-S", "-c", PY])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the interpreter starts");
    let input = serde_json::to_vec(&Value::Array(corpus.clone())).unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<String> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(expected.len(), corpus.len());
    for (value, want) in corpus.iter().zip(&expected) {
        let got = cj(value).unwrap();
        assert_eq!(got, want.as_bytes(), "value {value}");
        // the strict parser accepts its own output and returns the same value
        assert_eq!(&parse_strict(&got, 1 << 20).unwrap(), value);
    }
}
