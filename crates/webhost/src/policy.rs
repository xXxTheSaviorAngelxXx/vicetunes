//! Which addresses a top-level navigation may go to, and which permission requests are refused.
//! Pure functions, unit-tested; the engine only calls them.

/// Where a navigation happens. The hidden engine only ever shows Spotify's player; the visible
/// login window (and the pop-ups it opens) may also visit Spotify's login pages and the sign-in
/// pages of the providers Spotify offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Player,
    Login,
}

const SPOTIFY_PLAYER: &[&str] = &["open.spotify.com"];
const SPOTIFY_LOGIN: &[&str] = &["spotify.com"];
const PROVIDERS: &[&str] = &[
    // Google
    "accounts.google.com",
    "accounts.youtube.com",
    // Apple
    "appleid.apple.com",
    "idmsa.apple.com",
    // Facebook
    "www.facebook.com",
    "m.facebook.com",
    "web.facebook.com",
    "facebook.com",
];

/// Host name of an `http(s)` URL in lower case, without credentials, port or trailing dot.
/// `None` for anything that is not a plain https/http URL with a host.
pub fn host_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let auth = rest.split(['/', '?', '#']).next()?;
    // A user-info part ("https://open.spotify.com@evil.example/") must not be trusted.
    if auth.contains('@') || auth.contains('\\') {
        return None;
    }
    let host = auth.rsplit_once(':').map_or(auth, |(h, p)| {
        if p.chars().all(|c| c.is_ascii_digit()) {
            h
        } else {
            auth
        }
    });
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host.contains(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
    {
        return None;
    }
    Some(host)
}

/// Is a top-level navigation to `url` allowed in `scope`? Only https; `about:blank` is allowed for
/// the empty start page of a new window.
pub fn navigation_allowed(url: &str, scope: Scope) -> bool {
    navigation_allowed_with(url, scope, &[])
}

/// Like [`navigation_allowed`], plus extra host names (local test pages).
pub fn navigation_allowed_with(url: &str, scope: Scope, extra: &[String]) -> bool {
    if url.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    // Plain http is never needed: Spotify and the providers redirect to https themselves, and
    // the webview upgrades nothing for us.
    if !url
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        return false;
    }
    let Some(host) = host_of(url) else {
        return false;
    };
    if extra.contains(&host) {
        return true;
    }
    let hit = |list: &[&str]| list.contains(&host.as_str());
    match scope {
        Scope::Player => hit(SPOTIFY_PLAYER) || host == "accounts.spotify.com",
        Scope::Login => {
            hit(SPOTIFY_PLAYER) || hit(SPOTIFY_LOGIN) || hit(PROVIDERS) || is_login_subdomain(&host)
        }
    }
}

/// Spotify's sign-in moves between its own subdomains (accounts, the security check on `challenge`,
/// password pages on `www`): all of `spotify.com` is Spotify's, so all of it is fine in the login
/// window. Of the providers accept only subdomains of the sign-in hosts themselves, never of the whole
/// provider domain, and Google's own sign-in host in its country forms (`accounts.google.de`,
/// `accounts.google.com.tr`, `accounts.google.co.uk`), which its sign-in passes through.
fn is_login_subdomain(host: &str) -> bool {
    let country = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_lowercase());
    if let Some(rest) = host.strip_prefix("accounts.google.") {
        let cc = rest
            .strip_prefix("com.")
            .or_else(|| rest.strip_prefix("co."))
            .unwrap_or(rest);
        return country(cc);
    }
    ["spotify.com", "appleid.apple.com", "idmsa.apple.com"]
        .iter()
        .any(|base| host.strip_suffix(base).is_some_and(|p| p.ends_with('.')))
}

/// Path of an http(s) URL without query and fragment (`/` when empty).
pub fn path_of(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return String::new();
    };
    let p = rest.find('/').map_or("/", |i| &rest[i..]);
    p.split(['?', '#']).next().unwrap_or("/").to_string()
}

/// Host names from which cover images may be shown (the CDNs the web player itself uses).
pub fn cover_host_allowed(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    ["scdn.co", "spotifycdn.com"]
        .iter()
        .any(|d| h == *d || h.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
}

/// Cover address check: https, a named host on a Spotify image CDN, no credentials.
pub fn cover_url_allowed(url: &str) -> bool {
    url.len() <= 512
        && url
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        && host_of(url).is_some_and(|h| cover_host_allowed(&h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_scope_is_spotify_only() {
        let ok = |u| navigation_allowed(u, Scope::Player);
        assert!(ok("https://open.spotify.com/"));
        assert!(ok(
            "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=x#y"
        ));
        assert!(ok("https://OPEN.Spotify.com:443/collection/tracks"));
        assert!(ok("https://accounts.spotify.com/en/login"));
        // Other Spotify hosts are for the login window only.
        assert!(!ok("https://notopen.spotify.com/"));
        assert!(!ok("https://challenge.spotify.com/"));
        assert!(ok("about:blank"));
        assert!(!ok("https://www.spotify.com/premium/"));
        assert!(!ok("https://accounts.google.com/signin"));
        assert!(!ok("https://example.com/"));
        assert!(!ok("http://open.spotify.com/"));
        assert!(!ok("javascript:alert(1)"));
        assert!(!ok("file:///C:/Windows/win.ini"));
        assert!(!ok("data:text/html,hi"));
        assert!(!ok("ftp://open.spotify.com/"));
        assert!(!ok(""));
    }

    #[test]
    fn tricks_are_refused() {
        for scope in [Scope::Player, Scope::Login] {
            let ok = |u| navigation_allowed(u, scope);
            assert!(!ok("https://open.spotify.com@evil.example/"));
            assert!(!ok("https://open.spotify.com.evil.example/"));
            assert!(!ok("https://evilopen.spotify.com.example/"));
            assert!(!ok("https://notspotify.com/"));
            assert!(!ok("https://open.spotify.com\\@evil.example/"));
            assert!(!ok("https://evil.example/?u=https://open.spotify.com/"));
            assert!(!ok("https://evil.example/#open.spotify.com"));
            assert!(!ok("https://open.spotify.com%2eevil.example/"));
            assert!(!ok("https://[::1]/"));
            assert!(!ok("https://127.0.0.1/"));
        }
    }

    #[test]
    fn login_scope_adds_login_pages_and_providers() {
        let ok = |u| navigation_allowed(u, Scope::Login);
        assert!(ok("https://accounts.spotify.com/authorize?x=1"));
        assert!(ok("https://www.spotify.com/account/overview/"));
        assert!(ok("https://accounts.google.com/o/oauth2/auth"));
        assert!(ok("https://appleid.apple.com/auth/authorize"));
        assert!(ok("https://idmsa.apple.com/appleauth/auth/signin"));
        assert!(ok("https://www.facebook.com/v12.0/dialog/oauth"));
        assert!(ok("https://m.facebook.com/login.php"));
        assert!(ok("https://eu.accounts.spotify.com/login"));
        assert!(ok(
            "https://challenge.spotify.com/c/abc/recaptcha?flow_ctx=x"
        ));
        assert!(ok("https://www.spotify.com/us/password-reset/"));
        assert!(ok("https://accounts.google.com.tr/accounts/SetSID"));
        assert!(ok("https://accounts.google.co.uk/accounts/SetSID"));
        assert!(ok("https://accounts.google.de/accounts/SetSID"));
        assert!(!ok("https://accounts.google.evil/"));
        assert!(!ok("https://accounts.google.com.evil.example/"));
        assert!(!ok("https://accounts.google.co.evil/"));
        assert!(!ok("https://challenge.spotify.com.evil.example/"));
        assert!(!ok("https://challengespotify.com/"));
        assert!(!ok("http://challenge.spotify.com/"));
        assert!(!ok("https://google.com/"));
        assert!(!ok("https://apple.com/"));
        assert!(!ok("https://evil.example/"));
        assert!(!ok("https://evilaccounts.spotify.com.example/"));
        assert!(!ok("https://xspotify.com/"));
    }

    #[test]
    fn host_parsing() {
        assert_eq!(host_of("https://A.b.com:8443/x"), Some("a.b.com".into()));
        assert_eq!(host_of("https://a.b.com./x"), Some("a.b.com".into()));
        assert_eq!(host_of("https://a.b.com"), Some("a.b.com".into()));
        assert_eq!(host_of("https://u:p@a.b.com/"), None);
        assert_eq!(host_of("mailto:a@b.com"), None);
        assert_eq!(host_of("https:///x"), None);
    }

    #[test]
    fn cover_urls() {
        assert!(cover_url_allowed(
            "https://i.scdn.co/image/ab67616d00001e02abc"
        ));
        assert!(cover_url_allowed("https://mosaic.scdn.co/300/abc"));
        assert!(cover_url_allowed(
            "https://image-cdn-ak.spotifycdn.com/image/abc"
        ));
        assert!(!cover_url_allowed("http://i.scdn.co/image/a"));
        assert!(!cover_url_allowed("https://scdn.co.evil.example/a"));
        assert!(!cover_url_allowed("https://evilscdn.co/a"));
        assert!(!cover_url_allowed("https://i.scdn.co@evil.example/a"));
        assert!(!cover_url_allowed("data:image/png;base64,AAAA"));
        assert!(!cover_url_allowed("https://127.0.0.1/a.png"));
        assert!(!cover_url_allowed(&format!(
            "https://i.scdn.co/{}",
            "a".repeat(600)
        )));
    }
}
