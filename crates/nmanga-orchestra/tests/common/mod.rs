//! What more than one of the tests needs.

use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use serde_json::{Value, json};

/// The path of an OGSOV pack that says every page that is not exactly gray is in color. It is written
/// once, as Windows does not replace a file that another test reads.
static COLOR_MODEL: LazyLock<String> = LazyLock::new(|| {
    let mut data = b"MCLR\x01\0\0\0OGSV\x01\0\0\0".to_vec();
    data.extend(256u32.to_le_bytes());
    for _ in 0..5 {
        data.resize(data.len() + 4 * (32 * 512 + 512 + 512 * 512 + 512 + 512), 0);
        data.extend(10f32.to_le_bytes());
    }
    data.extend(1u32.to_le_bytes());
    data.extend((1u32 << 24).to_le_bytes());
    let name = format!("color-{}.mclrpack", std::process::id());
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::write(&path, data).unwrap();
    path.to_str().unwrap().to_owned()
});

pub fn detect_color(from: &str) -> Value {
    json!({"type": "detect_color", "from": from, "params": {"color_model": *COLOR_MODEL}})
}
