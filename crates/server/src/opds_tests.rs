//! OPDS helper unit tests.

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

use crate::opds::{opds_mime_for_format, parse_basic_credentials, xml_escape};

#[test]
fn xml_escape_escapes_all_specials() {
    assert_eq!(
        xml_escape("a&b<c>d\"e'f"),
        "a&amp;b&lt;c&gt;d&quot;e&apos;f"
    );
    assert_eq!(xml_escape("plain"), "plain");
    assert_eq!(xml_escape(""), "");
}

#[test]
fn mime_hint_by_format() {
    assert_eq!(opds_mime_for_format("epub"), "application/epub+zip");
    assert_eq!(
        opds_mime_for_format("mobi"),
        "application/x-mobipocket-ebook"
    );
    assert_eq!(
        opds_mime_for_format("azw3"),
        "application/x-mobipocket-ebook"
    );
}

#[test]
fn basic_credential_roundtrip_and_rejects() {
    use base64::Engine as _;
    let encoded = BASE64_STANDARD.encode("alice:s3cret:with:colons");
    let value = format!("Basic {encoded}");
    assert_eq!(
        parse_basic_credentials(&value),
        Some(("alice".to_string(), "s3cret:with:colons".to_string()))
    );
    assert_eq!(parse_basic_credentials("Bearer xyz"), None);
    assert_eq!(parse_basic_credentials("Basic !!!not-base64!!!"), None);
    assert_eq!(parse_basic_credentials("Basic"), None);
    assert_eq!(
        parse_basic_credentials(&format!("Basic {}", BASE64_STANDARD.encode("nocolon"))),
        None
    );
}
