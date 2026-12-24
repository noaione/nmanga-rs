//! What more than one of the tests needs.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

/// The path of an OGSOV pack that says every page that is not exactly gray is in color.
pub fn color_model() -> String {
    let mut data = b"MCLR\x01\0\0\0OGSV\x01\0\0\0".to_vec();
    data.extend(256u32.to_le_bytes());
    for _ in 0..5 {
        data.resize(data.len() + 4 * (32 * 512 + 512 + 512 * 512 + 512 + 512), 0);
        data.extend(10f32.to_le_bytes());
    }
    data.extend(1u32.to_le_bytes());
    data.extend((1u32 << 24).to_le_bytes());
    // Tests run at the same time, and never see half of it.
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let file = tempfile::NamedTempFile::new_in(folder).unwrap();
    fs::write(file.path(), data).unwrap();
    let path = folder.join(format!("color-{}.mclrpack", std::process::id()));
    file.persist(&path).unwrap();
    path.to_str().unwrap().to_owned()
}

pub fn detect_color(from: &str) -> Value {
    json!({"type": "detect_color", "from": from, "params": {"color_model": color_model()}})
}
