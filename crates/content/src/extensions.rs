use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use rustium_url::Gurl;
use serde::Deserialize;

const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SCRIPT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_EXTENSION_SOURCE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct Extension {
    pub name: String,
    pub version: String,
    pub manifest_version: u8,
    pub id: Option<String>,
    pub web_store_verified: bool,
    content_scripts: Vec<ContentScripts>,
}

#[derive(Deserialize)]
struct Manifest {
    name: String,
    version: String,
    manifest_version: u8,
    #[serde(default)]
    content_scripts: Vec<ScriptDeclaration>,
}

#[derive(Deserialize)]
struct ScriptDeclaration {
    matches: Vec<String>,
    #[serde(default)]
    exclude_matches: Vec<String>,
    #[serde(default)]
    include_globs: Vec<String>,
    #[serde(default)]
    exclude_globs: Vec<String>,
    #[serde(default)]
    css: Vec<String>,
    #[serde(default)]
    js: Vec<String>,
    #[serde(default)]
    world: Option<String>,
    #[serde(default)]
    run_at: Option<String>,
}

struct ContentScripts {
    declaration: ScriptDeclaration,
    css: Vec<String>,
    js: Vec<String>,
}

impl std::fmt::Debug for ContentScripts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentScripts")
            .field("matches", &self.declaration.matches)
            .field("stylesheets", &self.css.len())
            .field("scripts", &self.js.len())
            .finish()
    }
}

impl Extension {
    pub fn load(path: &Path) -> Result<Self, String> {
        if path.is_dir() {
            let root = path.canonicalize().map_err(|error| error.to_string())?;
            return Self::read_sources(None, false, |name, limit| {
                let file = root
                    .join(name)
                    .canonicalize()
                    .map_err(|error| error.to_string())?;
                if !file.starts_with(&root) || !file.is_file() {
                    return Err("resource is not a file inside the extension".into());
                }
                read_limited(File::open(file).map_err(|error| error.to_string())?, limit)
            });
        }
        if !path.is_file() {
            return Err("extension path must be a CRX3 file or unpacked directory".into());
        }
        let mut package = Vec::new();
        File::open(path)
            .map_err(|error| error.to_string())?
            .take(MAX_PACKAGE_BYTES + 1)
            .read_to_end(&mut package)
            .map_err(|error| error.to_string())?;
        if package.len() as u64 > MAX_PACKAGE_BYTES {
            return Err("CRX3 package exceeds the size limit".into());
        }
        Self::from_crx(&package)
    }

    fn from_crx(package: &[u8]) -> Result<Self, String> {
        let publisher = [crx3::WEBSTORE_PUBLISHER_KEY_HASH];
        let (verified, web_store_verified) =
            match crx3::verify(package, &crx3::Policy::new().any_of(&publisher)) {
                Ok(verified) => (verified, true),
                Err(crx3::VerifyError::RequiredProofMissing) => (
                    crx3::verify(package, &crx3::Policy::new())
                        .map_err(|error| error.to_string())?,
                    false,
                ),
                Err(error) => return Err(error.to_string()),
            };
        if verified.diff {
            return Err("a differential CRX update is not an extension package".into());
        }
        let mut archive =
            zip::ZipArchive::new(Cursor::new(&package[verified.archive_offset as usize..]))
                .map_err(|error| error.to_string())?;
        Self::read_sources(Some(verified.id), web_store_verified, |name, limit| {
            let file = archive.by_name(name).map_err(|error| error.to_string())?;
            if !file.is_file() || file.is_symlink() {
                return Err("CRX3 resource must be a regular ZIP entry".into());
            }
            read_limited(file, limit)
        })
    }

    fn read_sources(
        id: Option<String>,
        web_store_verified: bool,
        mut read: impl FnMut(&str, u64) -> Result<String, String>,
    ) -> Result<Self, String> {
        let manifest: Manifest = serde_json::from_str(&read("manifest.json", MAX_SCRIPT_BYTES)?)
            .map_err(|error| format!("invalid extension manifest: {error}"))?;
        if !matches!(manifest.manifest_version, 2 | 3) {
            return Err(format!(
                "unsupported manifest version {}",
                manifest.manifest_version
            ));
        }
        let mut remaining = MAX_EXTENSION_SOURCE_BYTES;
        let mut load_scripts = |paths: &[String]| -> Result<Vec<String>, String> {
            paths
                .iter()
                .map(|path| {
                    if path.contains(['\\', ':'])
                        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
                    {
                        return Err(format!("invalid extension resource path: {path}"));
                    }
                    let source = read(path, remaining.min(MAX_SCRIPT_BYTES))
                        .map_err(|error| format!("{path}: {error}"))?;
                    remaining -= source.len() as u64;
                    Ok(source)
                })
                .collect()
        };

        let mut content_scripts = Vec::new();
        for declaration in manifest.content_scripts {
            let css = load_scripts(&declaration.css)?;
            let js = if matches!(declaration.world.as_deref(), None | Some("ISOLATED"))
                && matches!(
                    declaration.run_at.as_deref(),
                    None | Some("document_end" | "document_idle")
                ) {
                load_scripts(&declaration.js)?
            } else {
                Vec::new()
            };
            content_scripts.push(ContentScripts {
                declaration,
                css,
                js,
            });
        }
        Ok(Self {
            name: manifest.name,
            version: manifest.version,
            manifest_version: manifest.manifest_version,
            id,
            web_store_verified,
            content_scripts,
        })
    }

    pub fn content_for<'a>(
        &'a self,
        url: &'a Gurl,
    ) -> impl Iterator<Item = (&'a [String], &'a [String])> + 'a {
        self.content_scripts
            .iter()
            .filter(move |scripts| scripts.declaration.applies_to(url))
            .map(|scripts| (scripts.css.as_slice(), scripts.js.as_slice()))
    }
}

fn read_limited(input: impl Read, limit: u64) -> Result<String, String> {
    let mut text = String::new();
    input
        .take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|error| error.to_string())?;
    if text.len() as u64 > limit {
        return Err("extension source exceeds the size limit".into());
    }
    Ok(text)
}

impl ScriptDeclaration {
    fn applies_to(&self, url: &Gurl) -> bool {
        self.matches
            .iter()
            .any(|pattern| matches_pattern(pattern, url))
            && !self
                .exclude_matches
                .iter()
                .any(|pattern| matches_pattern(pattern, url))
            && (self.include_globs.is_empty()
                || self
                    .include_globs
                    .iter()
                    .any(|glob| wildcard_match(glob, url.spec(), true)))
            && !self
                .exclude_globs
                .iter()
                .any(|glob| wildcard_match(glob, url.spec(), true))
    }
}

fn matches_pattern(pattern: &str, url: &Gurl) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    if pattern == "<all_urls>" {
        return true;
    }
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return false;
    };
    let Some((authority, path)) = rest.split_once('/') else {
        return false;
    };
    if scheme != "*" && scheme != url.scheme() {
        return false;
    }
    let (host, port) = if authority.starts_with('[') {
        let Some(end) = authority.find(']') else {
            return false;
        };
        let tail = &authority[end + 1..];
        let Some(port) = tail
            .strip_prefix(':')
            .or_else(|| tail.is_empty().then_some("*"))
        else {
            return false;
        };
        (&authority[..=end], port)
    } else {
        authority.rsplit_once(':').unwrap_or((authority, "*"))
    };
    let effective_port = url
        .port()
        .unwrap_or(if url.scheme() == "https" { 443 } else { 80 });
    if port != "*" && port.parse::<u16>() != Ok(effective_port) {
        return false;
    }
    let host = host.to_ascii_lowercase();
    let same_host = if let Some(suffix) = host.strip_prefix("*.") {
        !suffix.is_empty()
            && (url.host() == suffix
                || url
                    .host()
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.ends_with('.')))
    } else {
        host == "*" || host == url.host()
    };
    if !same_host {
        return false;
    }
    let target = url.query().map_or_else(
        || url.path().to_owned(),
        |query| format!("{}?{query}", url.path()),
    );
    wildcard_match(&format!("/{path}"), &target, false)
}

fn wildcard_match(pattern: &str, text: &str, question_mark: bool) -> bool {
    let pattern = pattern.as_bytes();
    let text = text.as_bytes();
    let (mut p, mut t) = (0, 0);
    let mut star = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(byte) if *byte == text[t] || (question_mark && *byte == b'?') => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((previous, consumed)) = star else {
                    return false;
                };
                t = consumed + 1;
                p = previous + 1;
                star = Some((previous, t));
            }
        }
    }
    pattern[p..].iter().all(|&byte| byte == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn loads_signed_crx_and_scopes_content_to_matching_pages() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let resources = [
            (
                "manifest.json",
                r#"{
                    "manifest_version": 3,
                    "name": "Fixture",
                    "version": "1.0",
                    "content_scripts": [{
                        "matches": ["*://*.example.test/articles/*"],
                        "exclude_matches": ["*://private.example.test/*"],
                        "include_globs": ["*?mode=*"],
                        "exclude_globs": ["*mode=print*"],
                        "css": ["style.css"],
                        "js": ["content.js"]
                    }]
                }"#,
            ),
            ("style.css", "#title { color: red; }"),
            (
                "content.js",
                "document.getElementById('title').textContent = 'Updated';",
            ),
        ];
        for (name, source) in resources {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(source.as_bytes()).unwrap();
        }
        let archive = zip.finish().unwrap().into_inner();
        let signer = crx3::aws_lc::EcdsaSigner::generate().unwrap();
        let mut package = crx3::Builder::new()
            .signer(&signer)
            .build(&archive)
            .unwrap();
        let extension = Extension::from_crx(&package).unwrap();
        assert_eq!(extension.name, "Fixture");
        assert!(extension.id.is_some());
        assert!(!extension.web_store_verified);

        let url = Gurl::parse("https://news.example.test/articles/1?mode=full");
        let (css, scripts) = extension.content_for(&url).next().unwrap();
        assert_eq!(css, &["#title { color: red; }"]);
        let mut dom = rustium_blink::html::parse("<h1 id='title'>Original</h1>");
        let errors =
            crate::renderer::run_content_scripts(&mut dom, scripts.iter().map(String::as_str));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(dom.find_by_id("title").unwrap().text_content(), "Updated");

        for excluded in [
            "https://news.example.test/articles/1",
            "https://news.example.test/articles/1?mode=print",
            "https://private.example.test/articles/1?mode=full",
            "https://notexample.test/articles/1?mode=full",
            "https://example.test.evil.test/articles/1?mode=full",
            "file:///articles/1?mode=full",
        ] {
            assert_eq!(
                extension.content_for(&Gurl::parse(excluded)).count(),
                0,
                "{excluded}"
            );
        }
        *package.last_mut().unwrap() ^= 1;
        assert!(Extension::from_crx(&package).is_err());
    }

    #[test]
    fn rejects_extension_paths_outside_the_package() {
        let result = Extension::read_sources(None, false, |name, _| {
            assert_eq!(name, "manifest.json");
            Ok(r#"{
                "manifest_version": 3, "name": "Fixture", "version": "1",
                "content_scripts": [{"matches": ["<all_urls>"], "css": ["../outside.css"]}]
            }"#
            .into())
        });
        assert!(result
            .unwrap_err()
            .contains("invalid extension resource path"));
    }
}
