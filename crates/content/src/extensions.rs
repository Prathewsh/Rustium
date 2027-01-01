use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionManifest {
    pub name: String,
    pub version: String,
    pub description: String,
    pub manifest_version: u8,
    pub root: PathBuf,
    pub content_css: Vec<String>,
    pub content_js: Vec<String>,
}

pub fn load_unpacked_extensions(dir: &Path) -> Vec<ExtensionManifest> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(manifest) = parse_manifest_file(&path) {
            out.push(manifest);
        }
    }
    out
}

pub fn parse_manifest_file(ext_dir: &Path) -> Option<ExtensionManifest> {
    let raw = fs::read_to_string(ext_dir.join("manifest.json")).ok()?;
    let name = extract_json_string(&raw, "name").unwrap_or_else(|| "Unnamed".to_string());
    let version = extract_json_string(&raw, "version").unwrap_or_else(|| "0.1".to_string());
    let description = extract_json_string(&raw, "description").unwrap_or_default();
    let manifest_version = if raw.contains("\"manifest_version\"") && raw.contains("3") {
        3
    } else {
        2
    };
    let content_css = extract_json_string_array(&raw, "css");
    let content_js = extract_json_string_array(&raw, "js");

    Some(ExtensionManifest {
        name,
        version,
        description,
        manifest_version,
        root: ext_dir.to_path_buf(),
        content_css,
        content_js,
    })
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)? + needle.len();
    let after_colon = json[start..].split_once(':')?.1.trim_start();
    let rest = after_colon.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn extract_json_string_array(json: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{key}\"");
    let Some(start) = json.find(&needle).map(|i| i + needle.len()) else {
        return Vec::new();
    };
    let Some((_, after_colon)) = json[start..].split_once(':') else {
        return Vec::new();
    };
    let Some(open) = after_colon.find('[') else {
        return Vec::new();
    };
    let Some(close) = after_colon[open + 1..].find(']') else {
        return Vec::new();
    };
    let body = &after_colon[open + 1..open + 1 + close];
    body.split(',')
        .filter_map(|item| {
            let t = item.trim();
            t.strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .map(ToString::to_string)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_manifest_fields_and_arrays() {
        let json = r#"{
            "manifest_version": 3,
            "name": "Dark Helper",
            "version": "1.2",
            "description": "Styles pages",
            "content_scripts": [{ "css": ["style.css"], "js": ["content.js"] }]
        }"#;
        assert_eq!(extract_json_string(json, "name").as_deref(), Some("Dark Helper"));
        assert_eq!(extract_json_string(json, "version").as_deref(), Some("1.2"));
        assert_eq!(extract_json_string_array(json, "css"), vec!["style.css"]);
        assert_eq!(extract_json_string_array(json, "js"), vec!["content.js"]);
    }
}
