//! Loopback-only measurements. The first request is the slow one. The
//! response sizes and delays here are synthetic, never public speed claims.
use super::*;
const GIT: &str = "/bench/repo.git/git-upload-pack";
const ZIP: &str = "/bench/repo/zip/main";
const STEADY: &str = "/bench/repo/zip/steady";
const WEAKER: &str = "/bench/repo/zip/weaker";
const TREE: &str = "/bench/repo/tree-commit-info/main";
const ASSETS: &str = "/bench/repo/releases/expanded_assets/v1";
const LIMITED: &str = "/bench/repo/latest-commit/limited";
const RELEASE_LINK: &str = "/bench/repo/releases/download/v1/sample.zip";
const LATE: &str = "/bench/repo/zip/stall";
const CHANGED: &str = "/bench/repo/zip/changed";
const DROP: &str = "/bench/interrupted.git/git-upload-pack";
const CUT: usize = 1536 * 1024 + 137;
const WANT: &[u8] = b"0032want 7fd1a60b01f91b314f59955a4e4d4e80d8edf11d\n00000009done\n";
const PACK_LEN: usize = 2 * 1024 * 1024;
const OFFSET: usize = 333333;

fn full(data: Bytes) -> TestBody {
    Full::new(data)
        .map_err(|never| match never {})
        .boxed_unsync()
}

pub(super) async fn reply(
    request: &mut Request<Incoming>,
    ordinal: u64,
    data: &Bytes,
) -> Option<Response<TestBody>> {
    let path = request.uri().path();
    let first = ordinal == 0;
    let mut builder = Response::builder();
    let body = match path {
        "/bench/repo/zip/unsafe" => {
            builder = builder
                .status(302)
                .header("location", "https://owner.github.io/f.zip");
            full(Bytes::new())
        }
        "/bench/repo/zip/login" => {
            builder = builder.header("content-type", "Text/HTML; charset=utf-8");
            full(Bytes::from_static(b"sign in"))
        }
        "/bench/repo/zip/encoded" => {
            builder = builder.header("content-encoding", "gzip");
            full(Bytes::from_static(b"encoded response"))
        }
        "/bench/repo/zip/partial" => {
            builder = builder.header("content-range", "bytes 0-1/20");
            full(Bytes::from_static(b"ab"))
        }
        LATE | CHANGED | DROP => {
            let (died, changed) = (path == DROP, path == CHANGED);
            if died {
                assert_eq!(request.body_mut().collect().await.unwrap().to_bytes(), WANT);
            }
            builder = builder.header("content-length", data.len()).header(
                "content-type",
                if died {
                    "application/x-git-upload-pack-result"
                } else {
                    "application/zip"
                },
            );
            if first {
                use futures_util::StreamExt;
                let frames = [data.slice(..CUT), data.slice(CUT..)];
                let stream = futures_util::stream::iter(frames).enumerate().then(
                    move |(i, part)| async move {
                        if i == 1 {
                            if died {
                                tokio::time::sleep(Duration::from_millis(250)).await;
                                return Err(err("pack interrupted"));
                            }
                            tokio::time::sleep(Duration::from_millis(3800)).await;
                        }
                        Ok(hyper::body::Frame::data(part))
                    },
                );
                http_body_util::StreamBody::new(stream).boxed_unsync()
            } else if changed {
                let mut other = data.to_vec();
                // The first MiB is identical, only the very last delivered
                // byte and the suffix differ. Sampling cannot establish safety.
                other[CUT - 1] ^= 0xff;
                other[CUT..].fill(0);
                full(other.into())
            } else {
                full(data.clone())
            }
        }
        STEADY | WEAKER => {
            let tick = if path == STEADY {
                96
            } else if first {
                32
            } else {
                12
            };
            builder = builder.header("content-type", "application/zip");
            paced(
                data.slice(..1024 * 1024),
                Duration::from_secs(60),
                tick * 1024,
            )
        }
        GIT | ZIP => {
            let git = path == GIT;
            if git {
                assert_eq!(request.method(), "POST");
                assert_eq!(request.body_mut().collect().await.unwrap().to_bytes(), WANT);
            }
            builder = builder.header(
                "content-type",
                if git {
                    "application/x-git-upload-pack-result"
                } else {
                    "application/zip"
                },
            );
            let bytes = data.slice(..PACK_LEN);
            if first {
                // Slower than the sustained 512 KiB head-start exemption.
                paced(bytes, Duration::from_secs(60), 48 * 1024)
            } else {
                full(bytes)
            }
        }
        TREE | ASSETS => {
            if first {
                tokio::time::sleep(Duration::from_millis(1800)).await;
            }
            full(data.slice(..32768))
        }
        LIMITED => {
            builder = builder.status(429).header("retry-after", "60");
            full(Bytes::from_static(b"slow down"))
        }
        RELEASE_LINK => {
            builder = builder.status(503);
            full(Bytes::from_static(b"temporarily unavailable"))
        }
        "/repos/bench/repo/releases/tags/v1" => {
            builder = builder.header("x-ratelimit-remaining", "0");
            full(Bytes::from_static(
                br#"{"assets":[{"name":"sample.zip","id":123}]}"#,
            ))
        }
        "/capped" | "/one-fast" => {
            let bytes = if let Some(value) = request.headers().get("range") {
                let (a, b) = value
                    .to_str()
                    .unwrap()
                    .strip_prefix("bytes=")
                    .unwrap()
                    .split_once('-')
                    .unwrap();
                let start: usize = a.parse().unwrap();
                let end: usize = b.parse().unwrap();
                builder = entity(end + 1 - start).status(206).header(
                    "content-range",
                    format!("bytes {start}-{end}/{}", data.len()),
                );
                data.slice(start..=end)
            } else {
                builder = entity(data.len());
                data.clone()
            };
            if path == "/one-fast" && ordinal == 1 {
                full(bytes)
            } else {
                paced(bytes, Duration::from_secs(60), 32 * 1024)
            }
        }
        "/resume" => {
            let range = request.headers()["range"].to_str().unwrap();
            let (a, b) = range
                .strip_prefix("bytes=")
                .unwrap()
                .split_once('-')
                .unwrap();
            let start: usize = a.parse().unwrap();
            let end: usize = if b.is_empty() {
                data.len() - 1
            } else {
                b.parse().unwrap()
            };
            assert!(start >= OFFSET);
            assert_eq!(request.headers()["if-range"], "\"entity1\"");
            builder = entity(end + 1 - start).status(206).header(
                "content-range",
                format!("bytes {start}-{end}/{}", data.len()),
            );
            let bytes = data.slice(start..=end);
            if b.is_empty() {
                paced(bytes, Duration::from_secs(60), 128 * 1024)
            } else {
                full(bytes)
            }
        }
        _ => return None,
    };
    Some(builder.body(body).unwrap())
}

#[tokio::test]
async fn app_rejects_bad_downloads_without_following_a_foreign_redirect() -> Result<()> {
    let f = rescue_fixture().await?;
    let host = "codeload.github.com";
    let route = f.state.routes.lock().await["raw.githubusercontent.com"]
        .route
        .clone();
    f.state
        .cache_route_for(host, Traffic::classify(host, ZIP), route)
        .await;
    for name in ["unsafe", "login", "encoded", "partial"] {
        let (url, _) = mobile::source(&format!("https://{host}/bench/repo/zip/{name}"))?;
        let rejection = mobile::fetch(&f.state, url)
            .await
            .expect_err("invalid download escaped");
        assert_eq!(
            rejection.to_string(),
            if name == "unsafe" {
                "invalid URL"
            } else {
                "representation"
            }
        );
    }
    assert_eq!(f.requests.load(Ordering::Relaxed), 4);
    Ok(())
}

#[tokio::test]
async fn android_download_uses_the_same_verified_archive_pipeline() -> Result<()> {
    let f = rescue_fixture().await?;
    let host = "codeload.github.com";
    let route = f.state.routes.lock().await["raw.githubusercontent.com"]
        .route
        .clone();
    f.state
        .cache_route_for(host, Traffic::classify(host, ZIP), route)
        .await;
    f.state.options.write().unwrap().archive_race = true;
    let (url, name) = mobile::source(&format!("https://{host}{ZIP}"))?;
    assert_eq!(name, "repo-main.zip");
    let response = mobile::fetch(&f.state, url).await?;
    assert_eq!(response.headers()["x-github-turbo-race"], "backup");
    assert_eq!(
        response.into_body().collect().await?.to_bytes(),
        f.data.slice(..PACK_LEN)
    );
    assert_eq!(f.requests.load(Ordering::Relaxed), 2);
    Ok(())
}

async fn measure(path: &str, enabled: bool) -> Result<Duration> {
    let f = rescue_fixture().await?;
    let (host, len) = match path {
        ZIP => ("codeload.github.com", PACK_LEN),
        GIT => ("github.com", PACK_LEN),
        TREE | ASSETS => ("github.com", 32768),
        "/moderate" => (RELEASE, f.data.len()),
        _ => unreachable!(),
    };
    let route = f.state.routes.lock().await["raw.githubusercontent.com"]
        .route
        .clone();
    f.state
        .cache_route_for(host, Traffic::classify(host, path), route)
        .await;
    {
        let mut opt = f.state.options.write().unwrap();
        match path {
            ZIP => opt.archive_race = enabled,
            GIT => opt.git_race = enabled,
            TREE | ASSETS => opt.repo_boost = enabled,
            _ => opt.download_boost = enabled,
        }
    }
    let mut client = f.client_for(host).await?;
    let request = if path == GIT {
        Request::builder()
            .method("POST")
            .uri(format!("https://{host}{path}"))
            .header("content-type", "application/x-git-upload-pack-request")
            .header("content-length", WANT.len())
            .body(Full::new(Bytes::from_static(WANT)))?
    } else {
        Fixture::request_on(host, path)
    };
    let began = Instant::now();
    let response = client.send_request(request).await?;
    assert_eq!(response.status(), 200);
    if enabled && host != RELEASE {
        assert_eq!(
            response
                .headers()
                .get("x-github-turbo-race")
                .and_then(|v| v.to_str().ok()),
            Some("backup"),
            "{path}"
        );
        assert_eq!(
            response.headers()["x-github-turbo-upstream"],
            if matches!(path, GIT | ZIP) {
                "http/1.1"
            } else {
                "h2"
            }
        );
    }
    let bytes = response.into_body().collect().await?.to_bytes();
    let elapsed = began.elapsed();
    assert_eq!(bytes, f.data.slice(..len));
    let count = f.requests.load(Ordering::Relaxed);
    if enabled && host == RELEASE {
        assert_eq!(rescue_count(&f, "early"), 1);
        assert_eq!(rescue_count(&f, "completed"), 1);
    } else {
        assert_eq!(count, 1 + u64::from(enabled));
    }
    println!(
        "{path} enabled={enabled} ms={} requests={count} bytes={len}",
        elapsed.as_millis()
    );
    Ok(elapsed)
}

#[tokio::test]
async fn api_fallback_respects_opt_out_and_stops_on_the_last_quota_unit() -> Result<()> {
    for enabled in [false, true] {
        let f = rescue_fixture().await?;
        f.state.options.write().unwrap().release_api_fallback = enabled;
        let route = f.state.routes.lock().await["raw.githubusercontent.com"]
            .route
            .clone();
        for host in ["github.com", "api.github.com"] {
            f.state
                .cache_route_for(host, Traffic::Latency, route.clone())
                .await;
        }
        let mut client = f.client_for("github.com").await?;
        let response = client
            .send_request(Fixture::request_on("github.com", RELEASE_LINK))
            .await?;
        assert_eq!(response.status(), 503);
        assert_eq!(f.requests.load(Ordering::Relaxed), 1 + u64::from(enabled));
        assert_eq!(f.state.health.throttled("api.github.com"), enabled);
        assert!(!f.state.health.throttled("github.com"));
    }
    Ok(())
}

#[tokio::test]
async fn selected_requests_reach_the_winning_origin_via_the_transparent_frontend() -> Result<()> {
    for path in [GIT, ZIP, TREE, ASSETS] {
        timeout(Duration::from_secs(10), measure(path, true)).await??;
    }
    Ok(())
}

#[tokio::test]
async fn stable_archive_skips_the_duplicate_and_a_weaker_backup_is_cut_short() -> Result<()> {
    for (path, extra) in [(STEADY, 0), (WEAKER, 1)] {
        let f = rescue_fixture().await?;
        f.state.options.write().unwrap().archive_race = true;
        let host = "codeload.github.com";
        let route = f.state.routes.lock().await["raw.githubusercontent.com"]
            .route
            .clone();
        f.state.cache_route_for(host, Traffic::Bulk, route).await;
        let mut client = f.client_for(host).await?;
        let response = client.send_request(Fixture::request_on(host, path)).await?;
        let bytes = response.into_body().collect().await?.to_bytes();
        assert_eq!(bytes, f.data.slice(..1024 * 1024));
        let stats = f.state.archive_race.snapshot();
        println!("{path} stats={stats}");
        assert_eq!(stats["extra_requests"], extra);
        assert_eq!(stats["steady_skips"], u64::from(path == STEADY));
        assert_eq!(stats["kept_first"], extra);
        assert_eq!(f.requests.load(Ordering::Relaxed), 1 + extra);
        if path == WEAKER {
            assert!(
                stats["discarded_prefix_bytes"].as_u64().unwrap() < 240 * 1024,
                "{stats}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn equally_capped_range_workers_keep_transferring_instead_of_reconnecting() -> Result<()> {
    let f = rescue_fixture().await?;
    f.state.options.write().unwrap().download_boost = true;
    let mut client = f.client_for(RELEASE).await?;
    let start = Instant::now();
    let response = client
        .send_request(Fixture::request_on(RELEASE, "/capped"))
        .await?;
    let body = timeout(Duration::from_secs(16), response.into_body().collect()).await??;
    assert_eq!(body.to_bytes(), f.data);
    let stats = f.state.rescue.snapshot();
    println!(
        "Uniform 320 KiB/s cap ms={} stats={stats}",
        start.elapsed().as_millis()
    );
    assert_eq!(stats["completed"], 1);
    assert_eq!(stats["dropped"], 0);
    assert_eq!(stats["range_requests"], 4);
    assert_eq!(stats["flows"], 4);
    Ok(())
}

#[tokio::test]
async fn one_fast_piece_does_not_cause_repeated_reconnections_on_remaining_workers() -> Result<()> {
    let f = rescue_fixture().await?;
    f.state.options.write().unwrap().download_boost = true;
    let mut client = f.client_for(RELEASE).await?;
    let start = Instant::now();
    let response = client
        .send_request(Fixture::request_on(RELEASE, "/one-fast"))
        .await?;
    let body = timeout(Duration::from_secs(20), response.into_body().collect()).await??;
    assert_eq!(body.to_bytes(), f.data);
    let stats = f.state.rescue.snapshot();
    println!(
        "One fast piece ms={} stats={stats}",
        start.elapsed().as_millis()
    );
    assert_eq!(stats["completed"], 1);
    assert_eq!(stats["dropped"], 0);
    assert_eq!(stats["flows"], 4);
    Ok(())
}

#[tokio::test]
async fn open_ended_resume_preserves_offset_status_entity_and_length() -> Result<()> {
    let f = rescue_fixture().await?;
    f.state.options.write().unwrap().download_boost = true;
    let mut client = f.client_for(RELEASE).await?;
    let mut request = Fixture::request_on(RELEASE, "/resume");
    request
        .headers_mut()
        .insert("range", format!("bytes={OFFSET}-").parse()?);
    request
        .headers_mut()
        .insert("if-range", "\"entity1\"".parse()?);
    let response = client.send_request(request).await?;
    assert_eq!(response.status(), 206);
    assert_eq!(
        response.headers()["content-range"],
        format!("bytes {OFFSET}-5242879/5242880")
    );
    assert_eq!(
        response.headers()["content-length"],
        (f.data.len() - OFFSET).to_string()
    );
    assert_eq!(
        response.into_body().collect().await?.to_bytes(),
        f.data.slice(OFFSET..)
    );
    assert_eq!(rescue_count(&f, "early"), 1);
    assert_eq!(rescue_count(&f, "completed"), 1);
    Ok(())
}

#[tokio::test]
async fn late_archive_stall_recovers_only_after_matching_every_delivered_byte() -> Result<()> {
    for (path, cookie, attempts, wins) in [
        (LATE, false, 1, 1),
        (CHANGED, false, 1, 0),
        (LATE, true, 0, 0),
    ] {
        let f = rescue_fixture().await?;
        f.state.options.write().unwrap().archive_race = true;
        let host = "codeload.github.com";
        let route = f.state.routes.lock().await["raw.githubusercontent.com"]
            .route
            .clone();
        f.state.cache_route_for(host, Traffic::Bulk, route).await;
        let mut client = f.client_for(host).await?;
        let mut request = Fixture::request_on(host, path);
        if cookie {
            request.headers_mut().insert("cookie", "test=1".parse()?);
        }
        let response = client.send_request(request).await?;
        let bytes = timeout(Duration::from_secs(10), response.into_body().collect()).await??;
        assert_eq!(bytes.to_bytes(), f.data);
        let stats = f.state.archive_race.snapshot();
        assert_eq!(stats["late_attempts"], attempts, "{stats}");
        assert_eq!(stats["late_wins"], wins, "{stats}");
        assert_eq!(stats["mismatches"], u64::from(path == CHANGED));
        assert_eq!(f.requests.load(Ordering::Relaxed), 1 + attempts);
    }
    Ok(())
}

#[tokio::test]
async fn broken_pack_is_recovered_without_duplicating_the_unaligned_prefix() -> Result<()> {
    let f = rescue_fixture().await?;
    f.state.options.write().unwrap().git_race = true;
    let host = "github.com";
    let route = f.state.routes.lock().await["raw.githubusercontent.com"]
        .route
        .clone();
    f.state.cache_route_for(host, Traffic::Bulk, route).await;
    let mut client = f.client_for(host).await?;
    let request = Request::builder()
        .method("POST")
        .uri(format!("https://{host}{DROP}"))
        .header("content-type", "application/x-git-upload-pack-request")
        .header("content-length", WANT.len())
        .body(Full::new(Bytes::from_static(WANT)))?;
    let response = client.send_request(request).await?;
    let bytes = timeout(Duration::from_secs(8), response.into_body().collect()).await??;
    assert_eq!(bytes.to_bytes(), f.data);
    assert_eq!(race_count(&f, "late_attempts"), 1);
    assert_eq!(race_count(&f, "late_wins"), 1);
    assert_eq!(race_count(&f, "discarded_prefix_bytes"), CUT as u64);
    Ok(())
}

#[tokio::test]
async fn rate_limit_is_returned_once_and_stops_sibling_attempts() -> Result<()> {
    let f = rescue_fixture().await?;
    let host = "github.com";
    f.state.options.write().unwrap().repo_boost = true;
    let route = f.state.routes.lock().await["raw.githubusercontent.com"]
        .route
        .clone();
    f.state.cache_route(host, route).await;
    let mut client = f.client_for(host).await?;
    let response = client
        .send_request(Fixture::request_on(host, LIMITED))
        .await?;
    assert_eq!(response.status(), 429);
    assert_eq!(response.headers()["retry-after"], "60");
    assert_eq!(
        response.into_body().collect().await?.to_bytes(),
        "slow down"
    );
    assert!(f.state.health.throttled(host));
    assert!(!f.state.health.throttled("codeload.github.com"));
    assert_eq!(f.requests.load(Ordering::Relaxed), 1);
    assert_eq!(f.state.repo_boost.snapshot()["extra_requests"], 0);
    Ok(())
}

#[tokio::test]
#[ignore = "synthetic performance comparison, loopback only"]
async fn compare_slow_paths_offline() -> Result<()> {
    for path in [GIT, "/moderate", ZIP, TREE, ASSETS] {
        let off = measure(path, false).await?;
        let on = measure(path, true).await?;
        println!("{path} off={}ms on={}ms", off.as_millis(), on.as_millis());
    }
    Ok(())
}
