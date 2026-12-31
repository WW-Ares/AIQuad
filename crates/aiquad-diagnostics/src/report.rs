use serde_json::{json, Value};

pub fn build_diagnostics_value(
    version: &str,
    user_data: &str,
    profiles: &str,
    browser: Value,
    browsers: Value,
    config_summary: Value,
    instances: Value,
    warnings: &[String],
) -> Value {
    let report = json!({
        "shell": "tauri-2-poc",
        "version": version,
        "rust": env!("CARGO_PKG_VERSION"),
        "userData": user_data,
        "profiles": profiles,
        "browser": browser,
        "browsers": browsers,
        "config": config_summary,
        "instances": instances,
        "warnings": warnings,
    });
    let text = serde_json::to_string_pretty(&report).unwrap_or_else(|_| report.to_string());
    let mut out = report;
    if let Some(obj) = out.as_object_mut() {
        obj.insert("text".into(), Value::String(text));
    }
    out
}
