//! Protocol boundaries shared by the Android library and host-side tests.
use super::*;
use bytes::Bytes;
use hickory_proto::{
    op::{Message, MessageType, OpCode},
    rr::{
        rdata::{A, AAAA},
        DNSClass, RData, Record, RecordType,
    },
};
use hyper::{header, Request, StatusCode};
use reqwest::Url;

/// Only anonymous HTTPS downloads on the engine's allowlist. Never carry
/// cookies, authorization or a referrer across a Release redirect.
pub(super) fn validate(url: &Url) -> Result<&str> {
    let host = url.host_str().ok_or_else(|| err("host"))?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        // The proxy supports more sites (including user-controlled Pages).
        // Do not follow a file redirect to those sites or to the REST API.
        || !matches!(host, "github.com" | "codeload.github.com"
            | "raw.githubusercontent.com" | "release-assets.githubusercontent.com"
            | "objects.githubusercontent.com" | "github-production-release-asset-2e65be.s3.amazonaws.com"
            | "github-production-user-asset-6210df.s3.amazonaws.com")
        || target(&format!("{host}:443")).is_err()
    {
        return Err(err("invalid URL"));
    }
    Ok(host)
}

pub(super) fn source(input: &str) -> Result<(Url, String)> {
    if input.len() > 8192 || input.chars().any(char::is_control) {
        return Err(err("invalid input"));
    }
    let mut url = Url::parse(input.trim())?;
    url.set_fragment(None);
    let host = validate(&url)?;
    let path = url.path().trim_matches('/');
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(err("empty path component"));
    }
    if host == "github.com"
        && parts.len() == 2
        && routing::repo_path(&format!("/{path}/")).is_some()
    {
        let name = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
        if name.is_empty() || name.len() > 170 || matches!(name, "." | "..") {
            return Err(err("repository name"));
        }
        return Ok((
            Url::parse(&format!(
                "https://codeload.github.com/{}/{name}/zip/HEAD",
                parts[0]
            ))?,
            format!("{name}-HEAD.zip"),
        ));
    }
    let file = match (host, parts.as_slice()) {
        ("codeload.github.com", [_, repo, kind, .., last]) => {
            let suffix = match *kind {
                "zip" | "legacy.zip" => ".zip",
                "tar.gz" | "legacy.tar.gz" => ".tar.gz",
                _ => return Err(err("invalid archive")),
            };
            format!("{repo}-{last}{suffix}")
        }
        ("github.com", [_, _, "archive", .., file])
        | ("github.com", [_, _, "releases", "download", _, file])
        | ("github.com", [_, _, "releases", "latest", "download", file]) => (*file).to_string(),
        ("github.com", _) => return Err(err("not a public download")),
        (
            "raw.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "objects.githubusercontent.com",
            [.., file],
        ) if !file.is_empty() => (*file).to_string(),
        _ => return Err(err("unsupported download")),
    };
    let decoded = percent_encoding::percent_decode_str(&file).decode_utf8_lossy();
    let name: String = decoded
        .chars()
        .map(|c| {
            if c.is_control()
                || "/\\:*?\"<>|".contains(c)
                || ('\u{202a}'..='\u{202e}').contains(&c)
                || ('\u{2066}'..='\u{2069}').contains(&c)
            {
                '_'
            } else {
                c
            }
        })
        .scan(0, |bytes, c| {
            *bytes += c.len_utf8();
            (*bytes <= 180).then_some(c)
        })
        .collect();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() {
        return Err(err("empty filename"));
    }
    Ok((url, name.to_owned()))
}

pub(super) async fn fetch(
    state: &Arc<State>,
    mut url: Url,
) -> Result<hyper::Response<forward::HttpBody>> {
    for _ in 0..=5 {
        let host = validate(&url)?;
        let request = Request::builder()
            .extension(rescue::AppDownload)
            .uri(url.as_str())
            .header(header::HOST, host)
            .header(
                header::USER_AGENT,
                concat!("GitHubTurbo-Android/", env!("CARGO_PKG_VERSION")),
            )
            .header(header::ACCEPT_ENCODING, "identity")
            .body(http_body_util::Empty::<Bytes>::new())?;
        let response = forward::forward(request, state, host).await?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get(header::LOCATION)
                .ok_or_else(|| err("redirect"))?;
            let mut next = url.join(location.to_str()?)?;
            next.set_fragment(None);
            validate(&next)?;
            url = next;
            continue;
        }
        if response.status() != StatusCode::OK {
            return Err(err(&format!("HTTP {}", response.status().as_u16())));
        }
        if response.headers().contains_key(header::CONTENT_RANGE)
            || response
                .headers()
                .get_all(header::CONTENT_ENCODING)
                .iter()
                .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
            || response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|h| h.to_str().ok())
                .is_some_and(|t| {
                    let mime = t.split(';').next().unwrap_or_default().trim();
                    mime.eq_ignore_ascii_case("text/html")
                        || mime.eq_ignore_ascii_case("application/xhtml+xml")
                })
        {
            return Err(err("representation"));
        }
        return Ok(response);
    }
    Err(err("too many redirects"))
}

/// Return None for other names/types. Android forwards those to the system
/// resolver on the original network rather than a third-party DNS service.
pub(super) fn dns_question(packet: &[u8]) -> Option<(Message, String, RecordType)> {
    let parsed = checked_question(packet)?;
    matches!(parsed.2, RecordType::A | RecordType::AAAA).then_some(parsed)
}

pub(super) fn checked_question(packet: &[u8]) -> Option<(Message, String, RecordType)> {
    let msg = Message::from_vec(packet).ok()?;
    if msg.message_type() != MessageType::Query
        || msg.op_code() != OpCode::Query
        || msg.queries().len() != 1
        || msg.truncated()
        || msg.extensions().as_ref().is_some_and(|e| e.dnssec_ok())
    {
        return None;
    }
    let q = &msg.queries()[0];
    let kind = q.query_type();
    if q.query_class() != DNSClass::IN {
        return None;
    }
    let host = q
        .name()
        .to_ascii()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    target(&format!("{host}:443")).ok()?;
    Some((msg, host, kind))
}

pub(super) fn dns_answer(query: &Message, address: IpAddr) -> Option<Vec<u8>> {
    let q = query.queries().first()?;
    if !public_ip(address) {
        return None;
    }
    let data = match (q.query_type(), address) {
        (RecordType::A, IpAddr::V4(ip)) => RData::A(A(ip)),
        (RecordType::AAAA, IpAddr::V6(ip)) => RData::AAAA(AAAA(ip)),
        _ => return None,
    };
    let mut reply = Message::new();
    reply
        .set_id(query.id())
        .set_message_type(MessageType::Response)
        .set_recursion_desired(query.recursion_desired())
        .set_recursion_available(true)
        .add_query(q.clone())
        .add_answer(Record::from_rdata(q.name().clone(), 30, data));
    reply.to_vec().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::{op::Query, rr::Name};

    #[test]
    fn mobile_download_names_and_redirects_stay_on_public_github() {
        let (url, name) = source("https://github.com/owner/project.git/").unwrap();
        assert_eq!(name, "project-HEAD.zip");
        assert_eq!(
            url.as_str(),
            "https://codeload.github.com/owner/project/zip/HEAD"
        );
        for (link, label) in [
            (
                "https://github.com/o/r/releases/download/1/hello%20world.apk",
                "hello world.apk",
            ),
            (
                "https://github.com/o/r/archive/refs/heads/master.zip",
                "master.zip",
            ),
            ("https://codeload.github.com/o/r/tar.gz/v2", "r-v2.tar.gz"),
            (
                "https://github.com/o/r/releases/latest/download/a%2Fb.zip",
                "a_b.zip",
            ),
        ] {
            assert_eq!(source(link).unwrap().1, label);
        }
        assert!(source("https://github.com/o/r/releases/download//f").is_err());
        assert!(source(&format!("https://github.com/o/{}", "a".repeat(200))).is_err());
        assert_eq!(
            source("https://github.com/o/r.git.git").unwrap().1,
            "r.git-HEAD.zip"
        );
        for link in [
            "http://github.com/o/r",
            "https://api.github.com/a",
            "https://owner.github.io/site",
            "https://pages.github.com/owner/repo",
            "https://github.com:444/o/r",
            "https://token@github.com/o/r",
            "https://localhost/a",
            "https://github.com.evil.test/github.com",
            "https://127.0.0.1/a",
        ] {
            assert!(validate(&Url::parse(link).unwrap()).is_err(), "{link}");
            assert!(source(link).is_err());
        }
    }
    #[test]
    fn mobile_dns_preserves_id_and_never_maps_unrelated_domains() {
        let request = |host: &str, t| {
            let mut m = Message::new();
            m.set_id(733)
                .set_recursion_desired(true)
                .add_query(Query::query(Name::from_ascii(host).unwrap(), t));
            m.to_vec().unwrap()
        };
        assert!(dns_question(&request("notgithub.com", RecordType::A)).is_none());
        assert!(dns_question(&request("github.com", RecordType::TXT)).is_none());
        assert!(dns_question(&[0; 5]).is_none());
        let (q, host, _) = dns_question(&request("GiThub.Com.", RecordType::A)).unwrap();
        assert_eq!(host, "github.com");
        for ip in ["127.0.0.1", "192.168.0.1", "198.18.0.1", "::1"] {
            assert!(dns_answer(&q, ip.parse().unwrap()).is_none());
        }
        let r =
            Message::from_vec(&dns_answer(&q, "140.82.112.3".parse().unwrap()).unwrap()).unwrap();
        assert_eq!(r.id(), 733);
        assert_eq!(r.answers()[0].ttl(), 30);
        assert_eq!(r.queries(), q.queries());
    }
}
