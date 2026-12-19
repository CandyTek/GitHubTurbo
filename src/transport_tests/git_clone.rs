//! Optional end-to-end test. All Git traffic goes to loopback using a private
//! per-test CA. No system integration and no external repository are needed.
use super::*;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn git(root: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
    let mut cmd = Command::new("git");
    // The ephemeral test root has no Windows revocation service. Git for
    // Windows' OpenSSL backend validates the supplied CA directly.
    #[cfg(windows)]
    cmd.args(["-c", "http.sslBackend=openssl"]);
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(key);
        }
    }
    let mut child = cmd
        .current_dir(root)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("empty.config"))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PROTOCOL", "version=2")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(input)?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(err(&String::from_utf8_lossy(&output.stderr)));
    }
    Ok(output.stdout)
}

fn create_repo(root: &Path) -> Result<()> {
    std::fs::write(root.join("empty.config"), b"")?;
    git(
        root,
        &["init", "--bare", "--initial-branch=main", "repo.git"],
        b"",
    )?;
    // Hundreds of distinct heads make Git gzip the list of wants on a full clone.
    let mut data = b"blob\nmark :1\ndata 5\nhello\n".to_vec();
    for i in 0..240 {
        let branch = if i == 0 {
            "main".into()
        } else {
            format!("branch-{i}")
        };
        writeln!(data,"commit refs/heads/{branch}\ncommitter Local <test@example.invalid> {} +0000\ndata 6\nsample\nM 100644 :1 README\n",1700000000+i)?;
    }
    git(root, &["-C", "repo.git", "fast-import", "--quiet"], &data)?;
    Ok(())
}

async fn respond(
    root: Arc<std::path::PathBuf>,
    packs: Arc<AtomicU64>,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>> {
    let advertise = request.method() == "GET";
    let gzip = request
        .headers()
        .get("content-encoding")
        .is_some_and(|v| v == "gzip");
    let mut data = request.into_body().collect().await?.to_bytes().to_vec();
    if gzip {
        use std::io::Read;
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(data.as_slice()).read_to_end(&mut plain)?;
        data = plain;
    }
    if race::wants_objects(&data) && packs.fetch_add(1, Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(2500)).await;
    }
    let bytes = tokio::task::spawn_blocking(move || {
        let mut args = vec!["upload-pack", "--stateless-rpc"];
        if advertise {
            args.push("--advertise-refs");
        }
        args.push("repo.git");
        git(&root, &args, &data)
    })
    .await??;
    let kind = if advertise { "advertisement" } else { "result" };
    Ok(Response::builder()
        .header(
            "content-type",
            format!("application/x-git-upload-pack-{kind}"),
        )
        .body(Full::new(bytes.into()))?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Git CLI with HTTPS support, loopback only"]
async fn real_git_clone_offline() -> Result<()> {
    for enabled in [false, true] {
        let mut f = rescue_fixture().await?;
        f.state.options.write().unwrap().git_race = enabled;
        let root = Arc::new(f.dir.clone());
        create_repo(&root)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        f.state
            .cache_route_for(
                "github.com",
                Traffic::Bulk,
                Route::Direct(listener.local_addr()?),
            )
            .await;
        let accept = transparent::acceptor(&f.state.config.transparent)?;
        let packs = Arc::new(AtomicU64::new(0));
        let count = packs.clone();
        f.tasks.push(tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (accept, root, count) = (accept.clone(), root.clone(), count.clone());
                tokio::spawn(async move {
                    if let Ok(stream) = accept.accept(socket).await {
                        let svc = service_fn(move |req| respond(root.clone(), count.clone(), req));
                        let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                            .serve_connection(TokioIo::new(stream), svc)
                            .await;
                    }
                });
            }
        }));
        // Only accept the fixture's authority. Feed the very same socket
        // to the normal transparent listener without resolving a public IP.
        let tunnel = TcpListener::bind("127.0.0.1:0").await?;
        let proxy = tunnel.local_addr()?;
        let state = f.state.clone();
        let accept = transparent::acceptor(&state.config.transparent)?;
        f.tasks.push(tokio::spawn(async move {
            while let Ok((mut socket, _)) = tunnel.accept().await {
                let (accept, state) = (accept.clone(), state.clone());
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    while head.len() < 4096 && !head.ends_with(b"\r\n\r\n") {
                        head.push(socket.read_u8().await.unwrap());
                    }
                    assert!(head.starts_with(b"CONNECT github.com:443 HTTP/1.1\r\n"));
                    socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                    let _ = transparent::bridge(socket, state, accept).await;
                });
            }
        }));
        let start = Instant::now();
        git(
            &f.dir,
            &[
                "-c",
                "protocol.version=2",
                "-c",
                "credential.helper=",
                "-c",
                &format!("http.proxy=http://{proxy}"),
                "-c",
                "http.version=HTTP/1.1",
                "-c",
                "http.lowSpeedLimit=1",
                "-c",
                "http.lowSpeedTime=12",
                "-c",
                &format!("http.sslCAInfo={}", f.dir.join("ca.pem").display()),
                "clone",
                "--no-checkout",
                "https://github.com/bench/repo.git",
                "clone",
            ],
            b"",
        )?;
        let elapsed = start.elapsed();
        git(
            &f.dir,
            &["-C", "clone", "fsck", "--strict", "--no-reflogs"],
            b"",
        )?;
        let head = |repo| git(&f.dir, &["-C", repo, "rev-parse", "HEAD"], b"");
        assert_eq!(head("clone")?, head("repo.git")?);
        assert_eq!(packs.load(Ordering::SeqCst), 1 + u64::from(enabled));
        assert_eq!(race_count(&f, "kept_other"), u64::from(enabled));
        println!(
            "full clone enabled={enabled} ms={} packs={} HEAD and fsck OK",
            elapsed.as_millis(),
            packs.load(Ordering::SeqCst)
        );
    }
    Ok(())
}
