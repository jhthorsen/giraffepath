use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

const IDIOMORPH_JS: &[u8] = include_bytes!("../../static/idiomorph.min.js");
const PICO_CSS: &[u8] = include_bytes!("../../static/pico.min.css");
const NERD_FONT_SYMBOLS: &[u8] = include_bytes!("../../static/SymbolsNerdFontMono-Regular.ttf");
const BATSIGNAL_JS: &[u8] = include_bytes!("../../static/batsignal.js");
const FAVICON_SVG: &[u8] = include_bytes!("../../static/favicon.svg");

pub async fn get(Path(name): Path<String>) -> Response {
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
