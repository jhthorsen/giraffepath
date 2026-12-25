use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

/// A file which templates link to with `url`.
struct Asset {
    name: &'static str,
    content_type: &'static str,
    content: Vec<u8>,
    /// Hash of the content, which is part of the URL.
    version: String,
}

impl Asset {
    fn new(name: &'static str, content_type: &'static str, content: Vec<u8>) -> Self {
        let version = Sha256::digest(&content)[..6]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self {
            name,
            content_type,
            content,
            version,
        }
    }
}

static ASSETS: LazyLock<[Asset; 4]> = LazyLock::new(|| {
    let batsignal = [
        include_bytes!("../../static/idiomorph.min.js").as_slice(),
        include_bytes!("../../static/batsignal.js"),
    ];
    [
        Asset::new("batsignal.js", "text/javascript", batsignal.concat()),
        Asset::new(
            "favicon.svg",
            "image/svg+xml",
            include_bytes!("../../static/favicon.svg").to_vec(),
        ),
        // Made by contrib/icon-font.
        Asset::new(
            "nerd-font-symbols.woff2",
            "font/woff2",
            include_bytes!("../../static/nerd-font-symbols.woff2").to_vec(),
        ),
        Asset::new(
            "pico.css",
            "text/css",
            include_bytes!("../../static/pico.min.css").to_vec(),
        ),
    ]
});

/// For URLs which get another version when the content changes.
const CACHE_FOREVER: &str = "public, max-age=31536000, immutable";

pub async fn get(Path(name): Path<String>) -> Response {
    // Keep the vendored dependency allowlist explicit; never read arbitrary paths.
    let editor_asset: Option<&[u8]> = match name.as_str() {
        "codejar@5.0.0.js" => Some(include_bytes!("../../static/codejar@5.0.0.js")),
        "prism-core@1.30.0.js" => Some(include_bytes!("../../static/prism-core@1.30.0.js")),
        "prism-markup@1.30.0.js" => Some(include_bytes!("../../static/prism-markup@1.30.0.js")),
        "prism-css@1.30.0.js" => Some(include_bytes!("../../static/prism-css@1.30.0.js")),
        "prism-clike@1.30.0.js" => Some(include_bytes!("../../static/prism-clike@1.30.0.js")),
        "prism-javascript@1.30.0.js" => {
            Some(include_bytes!("../../static/prism-javascript@1.30.0.js"))
        }
        "prism-rust@1.30.0.js" => Some(include_bytes!("../../static/prism-rust@1.30.0.js")),
        "prism-markdown@1.30.0.js" => Some(include_bytes!("../../static/prism-markdown@1.30.0.js")),
        "prism-json@1.30.0.js" => Some(include_bytes!("../../static/prism-json@1.30.0.js")),
        "prism-yaml@1.30.0.js" => Some(include_bytes!("../../static/prism-yaml@1.30.0.js")),
        "prism-toml@1.30.0.js" => Some(include_bytes!("../../static/prism-toml@1.30.0.js")),
        "prism-bash@1.30.0.js" => Some(include_bytes!("../../static/prism-bash@1.30.0.js")),
        "prism-python@1.30.0.js" => Some(include_bytes!("../../static/prism-python@1.30.0.js")),
        "prism-go@1.30.0.js" => Some(include_bytes!("../../static/prism-go@1.30.0.js")),
        "prism-sql@1.30.0.js" => Some(include_bytes!("../../static/prism-sql@1.30.0.js")),
        "prism-typescript@1.30.0.js" => {
            Some(include_bytes!("../../static/prism-typescript@1.30.0.js"))
        }
        "prism-lua@1.30.0.js" => Some(include_bytes!("../../static/prism-lua@1.30.0.js")),
        "prism-perl@1.30.0.js" => Some(include_bytes!("../../static/prism-perl@1.30.0.js")),
        _ => None,
    };
    if let Some(asset) = editor_asset {
        return (
            [
                (header::CONTENT_TYPE, "text/javascript"),
                (header::CACHE_CONTROL, CACHE_FOREVER),
            ],
            asset,
        )
            .into_response();
    }

    let (name, version) = split_version(&name);
    let Some(asset) = ASSETS.iter().find(|asset| asset.name == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Another version is asked for while the server is being upgraded. It must not be cached,
    // since this is not the content that belongs to it.
    let cache_control = if version.as_deref() == Some(asset.version.as_str()) {
        CACHE_FOREVER
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, asset.content_type),
            (header::CACHE_CONTROL, cache_control),
        ],
        asset.content.as_slice(),
    )
        .into_response()
}

/// The URL of an asset, such as `/static/pico@<version>.css` for `pico.css`.
pub fn url(name: &str) -> String {
    let asset = ASSETS
        .iter()
        .find(|asset| asset.name == name)
        .unwrap_or_else(|| panic!("Unknown static file {name}"));
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    format!("/static/{stem}@{}.{ext}", asset.version)
}

/// Splits `pico@<version>.css` into `pico.css` and the version.
fn split_version(name: &str) -> (String, Option<String>) {
    if let Some((stem, rest)) = name.split_once('@')
        && let Some((version, ext)) = rest.rsplit_once('.')
    {
        return (format!("{stem}.{ext}"), Some(version.to_owned()));
    }
    (name.to_owned(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn cache_control(url: &str) -> String {
        let name = url.strip_prefix("/static/").unwrap().to_owned();
        let response = get(Path(name)).await;
        assert_eq!(response.status(), StatusCode::OK, "{url}");
        let value = &response.headers()[header::CACHE_CONTROL];
        value.to_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn only_the_current_version_is_cached() {
        for asset in ASSETS.iter() {
            assert_eq!(cache_control(&url(asset.name)).await, CACHE_FOREVER);
        }
        assert_eq!(cache_control("/static/pico@old.css").await, "no-cache");
        assert_eq!(cache_control("/static/pico.css").await, "no-cache");
        assert_eq!(
            cache_control("/static/codejar@5.0.0.js").await,
            CACHE_FOREVER
        );
        let missing = get(Path("missing@1.js".into())).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }
}
