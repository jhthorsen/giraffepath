pub const MAX_BYTES: usize = 2 * 1024 * 1024;
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{EUC_JP, Encoding, ISO_2022_JP, SHIFT_JIS, WINDOWS_1252};

/// The editing surface uses LF; encoding information stays with the remote source.
pub struct Document {
    pub source: String,
    pub line_endings: LineEndings,
    pub encoding: TextEncoding,
    bom: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextEncoding {
    Utf8,
    Windows1252,
    ShiftJis,
    EucJp,
    Iso2022Jp,
}

impl TextEncoding {
    pub const ALL: [Self; 5] = [
        Self::Utf8,
        Self::Windows1252,
        Self::ShiftJis,
        Self::Iso2022Jp,
        Self::EucJp,
    ];

    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|encoding| encoding.label() == label)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Windows1252 => "windows-1252",
            Self::ShiftJis => "shift_jis",
            Self::EucJp => "euc-jp",
            Self::Iso2022Jp => "iso-2022-jp",
        }
    }

    /// The name shown to users.
    pub fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Windows1252 => "Windows-1252",
            Self::ShiftJis => "Shift_JIS (CP932)",
            Self::EucJp => "EUC-JP",
            Self::Iso2022Jp => "ISO-2022-JP",
        }
    }

    fn codec(self) -> Option<&'static Encoding> {
        match self {
            Self::Utf8 => None,
            Self::Windows1252 => Some(WINDOWS_1252),
            Self::ShiftJis => Some(SHIFT_JIS),
            Self::EucJp => Some(EUC_JP),
            Self::Iso2022Jp => Some(ISO_2022_JP),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineEndings {
    Cr,
    CrLf,
    Lf,
    Mixed,
}

impl LineEndings {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cr => "CR",
            Self::CrLf => "CRLF",
            Self::Lf => "LF",
            Self::Mixed => "Mixed (saved as LF when edited)",
        }
    }
}

/// Decodes with the requested encoding, or with the first detected encoding that fits.
pub fn decode(bytes: &[u8], requested: Option<TextEncoding>) -> Result<Document, String> {
    if bytes.len() > MAX_BYTES {
        return Err("Text editing is limited to 2 MiB".into());
    }
    if bytes.starts_with(b"\xff\xfe")
        || bytes.starts_with(b"\xfe\xff")
        || bytes.starts_with(b"\x00\x00\xfe\xff")
        || bytes.starts_with(b"\xff\xfe\x00\x00")
    {
        return Err("UTF-16 and UTF-32 text files are not supported".into());
    }
    match requested {
        Some(encoding) => decode_as(bytes, encoding),
        None => decode_as(bytes, TextEncoding::Utf8)
            .or_else(|_| decode_as(bytes, guess_legacy_encoding(bytes)))
            .or_else(|_| decode_as(bytes, TextEncoding::Windows1252)),
    }
}

/// Decodes with the requested encoding, falling back to detection when the text does not fit it.
/// Returns the document, if any encoding fits, and the reason the requested encoding was rejected.
pub fn decode_or_detect(
    bytes: &[u8],
    requested: Option<TextEncoding>,
) -> (Option<Document>, Option<String>) {
    match decode(bytes, requested) {
        Ok(document) => (Some(document), None),
        Err(_) if requested.is_none() => (None, None),
        Err(reason) => match decode(bytes, None) {
            Ok(document) => {
                let warning = format!(
                    "{reason}; showing it as {} instead",
                    document.encoding.label()
                );
                (Some(document), Some(warning))
            }
            Err(_) => (None, None),
        },
    }
}

pub fn encode(source: &str, original: &[u8], encoding: TextEncoding) -> Result<Vec<u8>, String> {
    let document = decode(original, Some(encoding))?;
    // A BOM typed or pasted into the document is content, not encoding metadata.
    let source = source.replace("\r\n", "\n").replace('\r', "\n");
    if source == document.source {
        return Ok(original.to_vec());
    }
    let mut text = if document.bom {
        "\u{feff}".to_owned()
    } else {
        String::new()
    };
    text.push_str(&match document.line_endings {
        LineEndings::CrLf => source.replace('\n', "\r\n"),
        LineEndings::Cr => source.replace('\n', "\r"),
        LineEndings::Lf | LineEndings::Mixed => source,
    });
    let encoded = encode_exact(&text, encoding)?;
    if encoded.len() > MAX_BYTES {
        return Err("Text exceeds the 2 MiB editing limit".into());
    }
    Ok(encoded)
}

fn decode_as(bytes: &[u8], encoding: TextEncoding) -> Result<Document, String> {
    let source = decode_exact(bytes, encoding)?;
    if source
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
    {
        return Err("Binary files cannot be edited as text".into());
    }
    let bom = encoding == TextEncoding::Utf8 && source.starts_with('\u{feff}');
    let source = if bom {
        source.strip_prefix('\u{feff}').unwrap()
    } else {
        &source
    };
    let crlf = source.matches("\r\n").count();
    let cr = source.matches('\r').count() - crlf;
    let lf = source.matches('\n').count() - crlf;
    let line_endings = match (crlf > 0, cr > 0, lf > 0) {
        (true, false, false) => LineEndings::CrLf,
        (false, true, false) => LineEndings::Cr,
        (false, false, _) => LineEndings::Lf,
        _ => LineEndings::Mixed,
    };
    Ok(Document {
        source: source.replace("\r\n", "\n").replace('\r', "\n"),
        line_endings,
        encoding,
        bom,
    })
}

fn decode_exact(bytes: &[u8], encoding: TextEncoding) -> Result<String, String> {
    let text = match encoding.codec() {
        None => std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| "This text is not UTF-8".to_string())?,
        Some(codec) => {
            let (text, had_errors) = codec.decode_without_bom_handling(bytes);
            if had_errors {
                return Err(format!(
                    "This text cannot be decoded as {}",
                    encoding.label()
                ));
            }
            text.into_owned()
        }
    };
    if encode_exact(&text, encoding)? != bytes {
        return Err(format!(
            "This text cannot be round-tripped as {}",
            encoding.label()
        ));
    }
    Ok(text)
}

fn encode_exact(text: &str, encoding: TextEncoding) -> Result<Vec<u8>, String> {
    match encoding.codec() {
        None => Ok(text.as_bytes().to_vec()),
        Some(codec) => {
            let (bytes, _, had_errors) = codec.encode(text);
            if had_errors {
                return Err(format!(
                    "Some characters cannot be saved as {}",
                    encoding.label()
                ));
            }
            Ok(bytes.into_owned())
        }
    }
}

/// Guesses between the supported encodings other than UTF-8; Windows-1252 unless it looks Japanese.
fn guess_legacy_encoding(bytes: &[u8]) -> TextEncoding {
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    let guess = detector.guess(None, Utf8Detection::Deny);
    TextEncoding::ALL
        .into_iter()
        .find(|encoding| encoding.codec() == Some(guess))
        .unwrap_or(TextEncoding::Windows1252)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_detects_line_ending_variants() {
        for (source, expected) in [
            ("", LineEndings::Lf),
            ("no newline", LineEndings::Lf),
            ("one\ntwo\n", LineEndings::Lf),
            ("one\r\ntwo\r\n", LineEndings::CrLf),
            ("one\rtwo\r", LineEndings::Cr),
            ("one\r\ntwo\n", LineEndings::Mixed),
            ("one\r\ntwo\r", LineEndings::Mixed),
            ("one\ntwo\r", LineEndings::Mixed),
            ("\u{feff}one\r\ntwo", LineEndings::CrLf),
        ] {
            assert_eq!(
                decode(source.as_bytes(), None).unwrap().line_endings,
                expected
            );
        }
    }

    #[test]
    fn decoding_falls_back_to_detection_when_requested_encoding_does_not_fit() {
        let utf8 = "日本語\n".as_bytes();
        let (document, warning) = decode_or_detect(utf8, Some(TextEncoding::EucJp));
        let document = document.unwrap();
        assert_eq!(document.encoding, TextEncoding::Utf8);
        assert_eq!(document.source, "日本語\n");
        assert!(warning.unwrap().contains("utf-8"));

        let (document, warning) = decode_or_detect(utf8, Some(TextEncoding::Utf8));
        assert_eq!(document.unwrap().encoding, TextEncoding::Utf8);
        assert!(warning.is_none());

        for requested in [None, Some(TextEncoding::ShiftJis)] {
            let (document, warning) = decode_or_detect(b"text\0binary", requested);
            assert!(document.is_none());
            assert!(warning.is_none());
        }
    }

    #[test]
    fn detects_japanese_encodings_without_misreading_western_text() {
        let japanese = "日付,金額,摘要\r\n2025/10/01,1200,東京電力　カード\r\n";
        for encoding in [
            TextEncoding::Utf8,
            TextEncoding::ShiftJis,
            TextEncoding::EucJp,
            TextEncoding::Iso2022Jp,
        ] {
            let bytes = encode_exact(japanese, encoding).unwrap();
            let document = decode(&bytes, None).unwrap();
            assert_eq!(document.encoding, encoding);
            assert_eq!(document.source, japanese.replace("\r\n", "\n"));
        }
        for western in [
            "café",
            "Blåbærsyltetøy på brødskive, æ ø å\n",
            "Größe;Straße;Übung\r\n",
            "“Señor” — 100 €\n",
        ] {
            let bytes = encode_exact(western, TextEncoding::Windows1252).unwrap();
            let document = decode(&bytes, None).unwrap();
            assert_eq!(document.encoding, TextEncoding::Windows1252, "{western}");
        }
    }

    #[test]
    fn encoding_preserves_bom_line_endings_and_final_newlines() {
        for original in [
            "one\ntwo\n",
            "one\r\ntwo\r\n",
            "one\rtwo\r",
            "\u{feff}one\r\ntwo",
        ] {
            let document = decode(original.as_bytes(), None).unwrap();
            assert_eq!(
                encode(&document.source, original.as_bytes(), document.encoding).unwrap(),
                original.as_bytes()
            );
            let edited = document.source.replace("two", "three");
            assert_eq!(
                encode(&edited, original.as_bytes(), document.encoding).unwrap(),
                original.replace("two", "three").as_bytes()
            );
        }
    }

    #[test]
    fn mixed_endings_are_explicit_and_unchanged_saves_are_lossless() {
        let original = b"one\r\ntwo\nthree\r";
        let document = decode(original, None).unwrap();
        assert_eq!(document.line_endings, LineEndings::Mixed);
        assert_eq!(
            encode(&document.source, original, document.encoding).unwrap(),
            original
        );
        assert_eq!(
            encode("new\n", original, document.encoding).unwrap(),
            b"new\n"
        );
    }

    #[test]
    fn rejects_binary_and_oversized_content() {
        for bytes in [b"text\0binary".as_slice(), b"\x1b[31m", b"\xff\xfe"] {
            assert!(decode(bytes, None).is_err());
        }
        assert!(decode(&vec![b'a'; MAX_BYTES + 1], None).is_err());
        assert!(encode(&"\n".repeat(MAX_BYTES), b"\r\n", TextEncoding::Utf8).is_err());
        assert!(decode(b"", None).unwrap().source.is_empty());
        assert_eq!(
            decode("日本語\t😀\n".as_bytes(), None).unwrap().source,
            "日本語\t😀\n"
        );
    }

    #[test]
    fn text_encoding_options_require_lossless_round_trips() {
        assert_eq!(
            TextEncoding::from_label("windows-1252"),
            Some(TextEncoding::Windows1252)
        );
        assert!(decode(b"\x81", Some(TextEncoding::Windows1252)).is_err());
        assert!(encode("😀", b"old", TextEncoding::Windows1252).is_err());
    }

    #[test]
    fn windows_1252_is_the_invalid_utf8_fallback_and_round_trips() {
        let original = b"<p>\xa0\x93hello\x94</p>\r\n";
        let document = decode(original, None).unwrap();
        assert_eq!(document.encoding, TextEncoding::Windows1252);
        assert_eq!(document.source, "<p>\u{a0}\u{201c}hello\u{201d}</p>\n");
        assert_eq!(
            encode(&document.source, original, document.encoding).unwrap(),
            original
        );
        let edited = document.source.replace("hello", "world");
        assert_eq!(
            encode(&edited, original, document.encoding).unwrap(),
            b"<p>\xa0\x93world\x94</p>\r\n"
        );
    }
}
