use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

const IDIOMORPH_JS: &[u8] = include_bytes!("../../static/idiomorph.min.js");
const PICO_CSS: &[u8] = include_bytes!("../../static/pico.min.css");
const NERD_FONT_SYMBOLS: &[u8] = include_bytes!("../../static/SymbolsNerdFontMono-Regular.ttf");
const BATSIGNAL_JS: &[u8] = include_bytes!("../../static/batsignal.js");
const FAVICON_SVG: &[u8] = include_bytes!("../../static/favicon.svg");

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
        let content_type = if name.ends_with(".css") {
            "text/css"
        } else {
            "text/javascript"
        };
        return ([(header::CONTENT_TYPE, content_type)], asset).into_response();
    }
    let Some((name, ext)) = name.rsplit_once(".") else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let ct = match ext {
        "css" => (header::CONTENT_TYPE, "text/css"),
        "js" => (header::CONTENT_TYPE, "text/javascript"),
        "ttf" => (header::CONTENT_TYPE, "font/ttf"),
        "svg" => (header::CONTENT_TYPE, "image/svg+xml"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };

    let name = match name.split_once("@") {
        Some((b, _)) => b,
        None => name,
    };

    match name {
        "pico" => ([ct], PICO_CSS).into_response(),
        "nerd-font-symbols" => ([ct], NERD_FONT_SYMBOLS).into_response(),
        "batsignal" => ([ct], [IDIOMORPH_JS, BATSIGNAL_JS].concat()).into_response(),
        "favicon" => ([ct], FAVICON_SVG).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}
