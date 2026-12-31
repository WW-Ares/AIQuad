const ORDER: [&str; 4] = ["Ctrl", "Alt", "Shift", "Super"];

fn modifier_alias(raw: &str) -> Option<&'static str> {
    match raw.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "ctl" | "commandorcontrol" | "cmdorctrl" => Some("Ctrl"),
        "alt" | "option" => Some("Alt"),
        "shift" => Some("Shift"),
        "super" | "meta" | "win" | "cmd" | "command" => Some("Super"),
        _ => None,
    }
}

fn named_key(raw: &str) -> Option<&'static str> {
    Some(match raw.to_ascii_lowercase().as_str() {
        "space" => "Space",
        "tab" => "Tab",
        "capslock" => "Capslock",
        "numlock" => "Numlock",
        "scrolllock" => "Scrolllock",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "insert" => "Insert",
        "return" | "enter" => "Return",
        "up" => "Up",
        "down" => "Down",
        "left" => "Left",
        "right" => "Right",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "escape" | "esc" => "Escape",
        "plus" => "Plus",
        "printscreen" => "PrintScreen",
        "pause" => "Pause",
        "volumeup" => "VolumeUp",
        "volumedown" => "VolumeDown",
        "volumemute" => "VolumeMute",
        "medianexttrack" => "MediaNextTrack",
        "mediaprevioustrack" => "MediaPreviousTrack",
        "mediastop" => "MediaStop",
        "mediaplaypause" => "MediaPlayPause",
        "numadd" => "numadd",
        "numsub" => "numsub",
        "nummult" => "nummult",
        "numdiv" => "numdiv",
        "numdec" => "numdec",
        _ => return None,
    })
}

fn canonical_key(raw: &str) -> Option<String> {
    if let Some(k) = named_key(raw) {
        return Some(k.to_string());
    }
    let lower = raw.to_ascii_lowercase();
    if lower.len() == 1 {
        let c = lower.chars().next()?;
        if c.is_ascii_lowercase() {
            return Some(c.to_ascii_uppercase().to_string());
        }
        if c.is_ascii_digit() {
            return Some(c.to_string());
        }
    }
    if lower.starts_with('f') && lower.len() >= 2 {
        if let Ok(n) = lower[1..].parse::<u8>() {
            if (1..=24).contains(&n) {
                return Some(format!("F{n}"));
            }
        }
    }
    if lower.starts_with("num") && lower.len() == 4 && lower.as_bytes()[3].is_ascii_digit() {
        return Some(lower);
    }
    if raw.len() == 1 && "`-=[]\\;',./".contains(raw) {
        return Some(raw.to_string());
    }
    None
}

fn modifier_free(key: &str) -> bool {
    if let Some(rest) = key.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u8>() {
            return (1..=24).contains(&n);
        }
    }
    matches!(
        key,
        "PrintScreen"
            | "Pause"
            | "VolumeUp"
            | "VolumeDown"
            | "VolumeMute"
            | "MediaPlayPause"
            | "MediaStop"
            | "MediaNextTrack"
            | "MediaPreviousTrack"
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAccelerator {
    /// 规范化后的组合键，例如 `Ctrl+Alt+K`
    pub accelerator: String,
    /// 规范化后的修饰键，顺序固定为 Ctrl / Alt / Shift / Super
    pub modifiers: Vec<String>,
    /// 规范化后的主键，例如 `K` / `Space` / `F8`
    pub key: String,
}

/// 解析并规范化 Electron 风格的加速键。
///
/// 返回 None 表示语法非法；调用方应保留用户原始值，让设置页能显示问题。
pub fn parse_accelerator(input: &str) -> Option<ParsedAccelerator> {
    let raw = input.trim();
    if raw.is_empty() {
        return None;
    }

    let parts: Vec<&str> = raw
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }

    let key = canonical_key(parts[parts.len() - 1])?;
    let mut modifiers: Vec<&'static str> = Vec::new();
    for part in &parts[..parts.len() - 1] {
        let m = modifier_alias(part)?;
        if !modifiers.contains(&m) {
            modifiers.push(m);
        }
    }

    let strong = modifiers
        .iter()
        .any(|m| matches!(*m, "Ctrl" | "Alt" | "Super"));
    if !strong && !modifier_free(&key) {
        return None;
    }

    modifiers.sort_by_key(|m| ORDER.iter().position(|x| x == m).unwrap_or(usize::MAX));
    let mut accelerator = modifiers.join("+");
    if !accelerator.is_empty() {
        accelerator.push('+');
    }
    accelerator.push_str(&key);

    Some(ParsedAccelerator {
        accelerator,
        modifiers: modifiers.into_iter().map(str::to_string).collect(),
        key,
    })
}

/// Electron accelerator 规范化的 Rust 版本。
pub fn normalize_accelerator(input: &str) -> Option<String> {
    parse_accelerator(input).map(|parsed| parsed.accelerator)
}

#[cfg(test)]
mod tests {
    use super::{normalize_accelerator, parse_accelerator};

    #[test]
    fn normalizes_order_and_case() {
        assert_eq!(
            normalize_accelerator("alt+ctrl+k").as_deref(),
            Some("Ctrl+Alt+K")
        );
        assert_eq!(
            normalize_accelerator("CommandOrControl+Shift+space").as_deref(),
            Some("Ctrl+Shift+Space")
        );
        assert_eq!(normalize_accelerator("F8").as_deref(), Some("F8"));
    }

    #[test]
    fn parses_modifiers_and_key_separately() {
        let parsed = parse_accelerator("Alt+Ctrl+Space").unwrap();
        assert_eq!(parsed.accelerator, "Ctrl+Alt+Space");
        assert_eq!(parsed.modifiers, vec!["Ctrl", "Alt"]);
        assert_eq!(parsed.key, "Space");
    }

    #[test]
    fn rejects_shift_letter_without_strong_modifier() {
        assert_eq!(normalize_accelerator("Shift+A"), None);
        assert_eq!(normalize_accelerator("A"), None);
    }
}
