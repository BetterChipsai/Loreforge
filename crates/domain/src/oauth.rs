//! OAuth 2.1 for `/mcp` (ADR-151), the pure part: what a client may register, how a redirect is
//! matched, how PKCE and the resource indicator are checked, how a client's name is made safe to
//! show, and the views of the consent screen. Nothing here touches storage or the network.

use serde::Serialize;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use url::{Host, Url};

use crate::accounts::Role;
use crate::agents::{AgentScope, AgentScopes};
use crate::visibility::Projected;

/// Redirect URIs one client may register.
pub const MAX_REDIRECT_URIS: usize = 5;
/// The longest redirect URI, in bytes.
pub const MAX_REDIRECT_URI_BYTES: usize = 2048;
/// The longest client name, in characters, after sanitising.
pub const MAX_CLIENT_NAME_CHARS: usize = 60;
/// What an app without a usable name is called.
pub const UNNAMED_APP: &str = "Unnamed app";
/// The longest `state` a client may send, in characters.
pub const MAX_STATE_CHARS: usize = 512;
/// How long a grant lasts without use, in days.
pub const GRANT_DAYS: u32 = 90;

/// Characters that reorder text, or that render as nothing (or as blank space that is not
/// whitespace): bidirectional controls, zero-width and joiner characters, the default-ignorable
/// code points (soft hyphen, combining grapheme joiner, Hangul fillers, variation selectors, tag
/// characters), and the braille blank. They are removed from client names.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// A client's name made safe to display as text: NFC, whitespace collapsed to single spaces,
/// control and bidirectional-control characters removed, at most 60 characters. A name that ends
/// up empty, or without a single letter or digit, becomes [`UNNAMED_APP`].
pub fn sanitize_client_name(raw: &str) -> String {
    let spaced: String = raw
        .nfc()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !is_invisible_format(*c))
        .collect();
    let collapsed = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let clipped: String = collapsed.chars().take(MAX_CLIENT_NAME_CHARS).collect();
    let clipped = clipped.trim();
    if !clipped.chars().any(char::is_alphanumeric) {
        UNNAMED_APP.to_owned()
    } else {
        clipped.to_owned()
    }
}

/// Why a redirect URI cannot be registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an acceptable redirect URI")]
pub struct InvalidRedirectUri;

/// True for `localhost`, `127.0.0.1` and `[::1]`.
pub fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        None => false,
    }
}

/// Parses a redirect URI a client wants to register: absolute, `https` (or `http` on a loopback
/// host), with a host, no credentials and no fragment, at most 2 KiB.
pub fn validate_redirect_uri(raw: &str) -> Result<Url, InvalidRedirectUri> {
    if raw.is_empty()
        || raw.len() > MAX_REDIRECT_URI_BYTES
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.contains('#')
    {
        return Err(InvalidRedirectUri);
    }
    let url = Url::parse(raw).map_err(|_| InvalidRedirectUri)?;
    let scheme_ok = match url.scheme() {
        "https" => true,
        "http" => is_loopback_host(&url),
        _ => false,
    };
    if !scheme_ok
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(InvalidRedirectUri);
    }
    Ok(url)
}

/// Whether a request's `redirect_uri` is the registered one: byte-equal, or (RFC 8252 7.3) for a
/// registered `http` loopback URI, the same URI with another port.
pub fn redirect_matches(registered: &str, requested: &str) -> bool {
    if registered == requested {
        return true;
    }
    let (Ok(registered), Ok(requested)) = (
        validate_redirect_uri(registered),
        validate_redirect_uri(requested),
    ) else {
        return false;
    };
    registered.scheme() == "http"
        && requested.scheme() == "http"
        && is_loopback_host(&registered)
        && is_loopback_host(&requested)
        && registered.host_str().map(str::to_ascii_lowercase)
            == requested.host_str().map(str::to_ascii_lowercase)
        && registered.path() == requested.path()
        && registered.query() == requested.query()
}

/// The host (and a non-default port) a redirect goes to, as shown on the consent screen.
pub fn redirect_host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// `registered` with `params` appended to its query (an existing query is kept, no fragment).
pub fn build_redirect(registered: &str, params: &[(&str, &str)]) -> Option<String> {
    let mut url = Url::parse(registered).ok()?;
    url.set_fragment(None);
    url.query_pairs_mut().extend_pairs(params);
    Some(url.into())
}

/// A `code_challenge`: exactly 43 base64url characters (a SHA-256 digest).
pub fn is_valid_code_challenge(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A `code_verifier` (RFC 7636 4.1): 43 to 128 unreserved characters.
pub fn is_valid_code_verifier(value: &str) -> bool {
    (43..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18_u32, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> shift) & 63) as usize]));
            }
        }
    }
    out
}

/// `BASE64URL(SHA256(verifier))`.
pub fn s256_challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// Whether `verifier` belongs to `challenge`. Compares without stopping at the first difference.
pub fn pkce_matches(challenge: &str, verifier: &str) -> bool {
    if !is_valid_code_verifier(verifier) {
        return false;
    }
    let computed = s256_challenge(verifier);
    let (a, b) = (computed.as_bytes(), challenge.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// RFC 8707: whether a supplied `resource` names this instance's `/mcp` (`canonical`), with or
/// without one trailing slash and with no query or fragment.
pub fn resource_matches(supplied: &str, canonical: &str) -> bool {
    if supplied.chars().any(|c| c.is_control() || c.is_whitespace()) || supplied.contains('#') {
        return false;
    }
    let Ok(url) = Url::parse(supplied) else {
        return false;
    };
    if url.query().is_some() || url.fragment().is_some() {
        return false;
    }
    let text = url.as_str();
    text == canonical || text.strip_suffix('/') == Some(canonical)
}

/// A `scope` parameter named something that is not `read`, `write` or `publish`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unknown scope")]
pub struct UnknownScope;

/// Parses a space-separated scope list. An empty list is fine; an unknown name is not.
pub fn parse_scope_param(value: &str) -> Result<Vec<AgentScope>, UnknownScope> {
    value
        .split(' ')
        .filter(|token| !token.is_empty())
        .map(|token| AgentScope::parse(token).ok_or(UnknownScope))
        .collect()
}

/// `read write publish` as sent in a token response and in metadata.
pub fn scope_string(scopes: &AgentScopes) -> String {
    scopes
        .iter()
        .map(AgentScope::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a person with `role` may grant: players read, DMs everything.
pub fn allowed_scopes(role: Role) -> Vec<AgentScope> {
    match role {
        Role::Dm => vec![AgentScope::Read, AgentScope::Write, AgentScope::Publish],
        _ => vec![AgentScope::Read],
    }
}

/// A `state` value the server will echo: bounded and free of control characters.
pub fn is_acceptable_state(value: &str) -> bool {
    value.chars().count() <= MAX_STATE_CHARS && !value.chars().any(char::is_control)
}

/// Who is connecting an app.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct OAuthSignedInAs {
    pub username: String,
    pub display_name: String,
    pub role: Role,
}

/// A valid authorization request, ready for the person to decide.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct OAuthConsentReady {
    /// The name the app gave itself. Untrusted text.
    pub client_name: String,
    /// Where the person is sent afterwards (display only).
    pub redirect_uri: String,
    pub redirect_host: String,
    pub redirect_is_loopback: bool,
    pub resource: String,
    pub signed_in_as: OAuthSignedInAs,
    /// What the app asked for, limited to known scopes. Only a hint.
    pub requested_scopes: Vec<AgentScope>,
    /// What this person may grant.
    pub allowed_scopes: Vec<AgentScope>,
    /// What is ticked to begin with.
    pub default_scopes: Vec<AgentScope>,
    pub grant_days: u32,
}

/// A request whose client and redirect URI are valid but whose other parameters are not. The
/// person is told and may go back to the app, which is sent the error.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct OAuthConsentRejected {
    /// `invalid_request`, `unsupported_response_type`, `invalid_scope` or `invalid_target`.
    pub error: String,
    pub client_name: String,
    pub redirect_host: String,
    /// The registered redirect carrying the error, `state` and `iss`.
    pub redirect_url: String,
}

/// The outcome of checking an authorization request.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum OAuthConsentPreview {
    Ready(OAuthConsentReady),
    Rejected(OAuthConsentRejected),
}

/// Where to send the person after they decided.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct OAuthConsentDecisionView {
    pub redirect_url: String,
}

/// The consent preview. It describes the person's own account and the app, never world content.
pub fn project_consent_preview(preview: OAuthConsentPreview) -> Projected<OAuthConsentPreview> {
    Projected::new(preview)
}

/// The redirect after a decision.
pub fn project_consent_decision(redirect_url: String) -> Projected<OAuthConsentDecisionView> {
    Projected::new(OAuthConsentDecisionView { redirect_url })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn redirect_uris_follow_the_rules() {
        for ok in [
            "https://claude.ai/api/mcp/auth_callback",
            "https://example.com/cb?x=1",
            "http://localhost:1/cb",
            "http://127.0.0.1:1/cb",
            "http://[::1]:1/cb",
        ] {
            assert!(validate_redirect_uri(ok).is_ok(), "{ok}");
        }
        let long = format!("https://example.com/{}", "a".repeat(2049));
        for bad in [
            "http://evil.example/cb",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "myapp://cb",
            "https://example.com/cb#frag",
            "https://user:pw@example.com/cb",
            "https://user@example.com/cb",
            "/relative",
            "",
            "https://exa mple.com/",
            "https://example.com/\n",
            "http://127.0.0.2/cb",
            long.as_str(),
        ] {
            assert!(validate_redirect_uri(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn loopback_redirects_may_change_their_port_only() {
        let registered = "http://127.0.0.1:5000/callback";
        assert!(redirect_matches(registered, registered));
        assert!(redirect_matches(registered, "http://127.0.0.1:61234/callback"));
        assert!(!redirect_matches(registered, "http://127.0.0.1:61234/other"));
        assert!(!redirect_matches(registered, "http://localhost:5000/callback"));
        assert!(!redirect_matches(registered, "https://127.0.0.1:5000/callback"));
        assert!(!redirect_matches(
            registered,
            "http://127.0.0.1:5000/callback?x=1"
        ));
        assert!(!redirect_matches(
            registered,
            "http://user@127.0.0.1:5000/callback"
        ));
        let hosted = "https://claude.ai/api/mcp/auth_callback";
        assert!(redirect_matches(hosted, hosted));
        assert!(!redirect_matches(
            hosted,
            "https://claude.ai/api/mcp/auth_callback/"
        ));
        assert!(!redirect_matches(
            hosted,
            "https://claude.ai:444/api/mcp/auth_callback"
        ));
        assert!(!redirect_matches(
            hosted,
            "https://CLAUDE.AI/api/mcp/auth_callback/x"
        ));
    }

    #[test]
    fn hosts_show_a_non_default_port() {
        assert_eq!(
            redirect_host(&Url::parse("https://claude.ai/cb").unwrap()),
            "claude.ai"
        );
        assert_eq!(
            redirect_host(&Url::parse("https://claude.ai:443/cb").unwrap()),
            "claude.ai"
        );
        assert_eq!(
            redirect_host(&Url::parse("http://127.0.0.1:5000/cb").unwrap()),
            "127.0.0.1:5000"
        );
    }

    #[test]
    fn s256_matches_the_rfc_7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(s256_challenge(verifier), challenge);
        assert!(is_valid_code_challenge(challenge));
        assert!(pkce_matches(challenge, verifier));
        assert!(!pkce_matches(challenge, &"a".repeat(43)));
        assert!(!pkce_matches(challenge, "short"));
        assert!(!pkce_matches(verifier, verifier));
    }

    #[test]
    fn challenge_and_verifier_shapes() {
        assert!(!is_valid_code_challenge(&"a".repeat(42)));
        assert!(!is_valid_code_challenge(&format!("{}=", "a".repeat(42))));
        assert!(is_valid_code_verifier(&"a".repeat(43)));
        assert!(is_valid_code_verifier(&format!("{}.~-_", "a".repeat(60))));
        assert!(!is_valid_code_verifier(&"a".repeat(42)));
        assert!(!is_valid_code_verifier(&"a".repeat(129)));
        assert!(!is_valid_code_verifier(&format!("{} ", "a".repeat(50))));
    }

    #[test]
    fn the_resource_must_be_this_instances_mcp() {
        let canonical = "https://wiki.example.com/mcp";
        assert!(resource_matches(canonical, canonical));
        assert!(resource_matches("https://wiki.example.com/mcp/", canonical));
        assert!(resource_matches("https://WIKI.example.com/mcp", canonical));
        assert!(!resource_matches("https://wiki.example.com/", canonical));
        assert!(!resource_matches("https://wiki.example.com/mcp?x=1", canonical));
        assert!(!resource_matches("https://wiki.example.com/mcp#x", canonical));
        assert!(!resource_matches("https://evil.example/mcp", canonical));
        assert!(!resource_matches("http://wiki.example.com/mcp", canonical));
        assert!(!resource_matches("wiki.example.com/mcp", canonical));
        assert!(!resource_matches("", canonical));
    }

    #[test]
    fn scopes_parse_and_print() {
        assert_eq!(parse_scope_param("").unwrap(), vec![]);
        assert_eq!(
            parse_scope_param("read  write").unwrap(),
            vec![AgentScope::Read, AgentScope::Write]
        );
        assert!(parse_scope_param("read admin").is_err());
        assert!(parse_scope_param("READ").is_err());
        let scopes = AgentScopes::normalize(&[AgentScope::Publish]);
        assert_eq!(scope_string(&scopes), "read write publish");
        assert_eq!(allowed_scopes(Role::Player), vec![AgentScope::Read]);
        assert_eq!(allowed_scopes(Role::Dm).len(), 3);
    }

    #[test]
    fn redirects_keep_an_existing_query_and_encode_parameters() {
        let url = build_redirect(
            "https://example.com/cb?tenant=a%20b",
            &[
                ("code", "lfc_x"),
                ("state", "a&b=c d"),
                ("iss", "https://wiki.example.com"),
            ],
        )
        .unwrap();
        let parsed = Url::parse(&url).unwrap();
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(pairs[0], ("tenant".into(), "a b".into()));
        assert_eq!(pairs[2], ("state".into(), "a&b=c d".into()));
        assert_eq!(pairs[3], ("iss".into(), "https://wiki.example.com".into()));
        assert!(parsed.fragment().is_none());
        assert!(build_redirect("not a url", &[]).is_none());
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(sanitize_client_name("  Claude \n\t AI  "), "Claude AI");
        assert_eq!(sanitize_client_name(""), UNNAMED_APP);
        assert_eq!(sanitize_client_name("\u{202E}\u{200B}"), UNNAMED_APP);
        assert_eq!(sanitize_client_name("a\u{202E}b\u{0007}c"), "abc");
        assert_eq!(sanitize_client_name(&"x".repeat(200)).chars().count(), 60);
        assert_eq!(sanitize_client_name("<img onerror=x>"), "<img onerror=x>");
    }

    #[test]
    fn names_made_of_blank_looking_characters_are_unnamed() {
        for blank in [
            "\u{3164}",
            "\u{FFA0}",
            "\u{115F}\u{1160}",
            "\u{2800}",
            "\u{00AD}\u{034F}",
            "\u{FE0F}",
        ] {
            assert_eq!(sanitize_client_name(&blank.repeat(30)), UNNAMED_APP, "{blank:?}");
        }
        assert_eq!(sanitize_client_name("!!! ..."), UNNAMED_APP);
        let tags: String = (0xE0020..0xE0050).filter_map(char::from_u32).collect();
        assert_eq!(sanitize_client_name(&format!("Claude{tags}")), "Claude");
        assert_eq!(sanitize_client_name("Cl\u{3164}aude\u{2800}"), "Claude");
    }

    proptest! {
        #[test]
        fn a_sanitised_name_is_safe(raw in ".{0,300}") {
            let name = sanitize_client_name(&raw);
            prop_assert!(!name.is_empty());
            prop_assert!(name.chars().count() <= MAX_CLIENT_NAME_CHARS);
            prop_assert!(!name.chars().any(|c| c.is_control() || is_invisible_format(c)));
            prop_assert_eq!(name.trim(), name.as_str());
        }
    }
}
