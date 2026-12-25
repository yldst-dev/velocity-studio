use vel_gpu::{LINEAR_WORKING_FORMAT, preferred_ort_providers, preferred_wgpu_backends};
use vel_media::preferred_decode_backends;
use vel_schema::CURRENT_SCHEMA_VERSION;

fn main() {
    let info = serde_json::json!({
        "name": "vel-cli",
        "schema_version": CURRENT_SCHEMA_VERSION,
        "working_format": format!("{LINEAR_WORKING_FORMAT:?}"),
        "wgpu_backends": format!("{:?}", preferred_wgpu_backends()),
        "ort_providers": format!("{:?}", preferred_ort_providers()),
        "decode_backends": format!("{:?}", preferred_decode_backends()),
    });
    println!("{info}");
}
