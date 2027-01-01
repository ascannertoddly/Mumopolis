//! HST-1: the baseline against Cloudflare's speed test servers: delay and
//! jitter when idle, upload speed, and delay while uploading. Only test bytes
//! are sent (SEC-27), and no results are posted back.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, ensure, Context};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout, Instant};

use crate::extip::tls;

/// HST-1: it uploads for at most this long, and this much.
const UPLOAD_TIME: Duration = Duration::from_secs(10);
const UPLOAD_BYTES: usize = 25_000_000;
const PINGS: usize = 8;
const REQUEST_TIME: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured {
    pub upload_kbit: u32,
    pub idle_ms: u32,
    pub jitter_ms: u32,
    pub loaded_ms: u32,
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

struct Http {
    stream: BufReader<Box<dyn Stream>>,
    host: String,
}

impl Http {
    async fn connect(service: &str) -> anyhow::Result<Self> {
        let (secure, host) = match service.split_once("://") {
            Some(("https", rest)) => (true, rest),
            Some(("http", rest)) => (false, rest),
            _ => bail!("not a service"),
        };
        let host = host.trim_end_matches('/');
        let (name, port) = match host.rsplit_once(':') {
            Some((name, port)) => (name, port.parse()?),
            None => (host, if secure { 443 } else { 80 }),
        };
        let tcp = TcpStream::connect((name, port)).await?;
        tcp.set_nodelay(true)?;
        let stream: Box<dyn Stream> = if secure {
            let connector = tokio_rustls::TlsConnector::from(Arc::new(tls()?));
            Box::new(
                connector
                    .connect(ServerName::try_from(name.to_owned())?, tcp)
                    .await?,
            )
        } else {
            Box::new(tcp)
        };
        Ok(Self {
            stream: BufReader::new(stream),
            host: host.to_owned(),
        })
    }

    /// Send a request with `upload` bytes of nothing, and wait for the answer.
    async fn request(&mut self, path: &str, upload: Option<usize>) -> anyhow::Result<()> {
        let head = match upload {
            Some(length) => format!(
                "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: text/plain\r\n\
                 Content-Length: {length}\r\n\r\n",
                self.host
            ),
            None => format!("GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n", self.host),
        };
        self.stream.write_all(head.as_bytes()).await?;
        let nothing = [b'0'; 16 * 1024];
        let mut left = upload.unwrap_or(0);
        while left > 0 {
            let now = left.min(nothing.len());
            self.stream.write_all(&nothing[..now]).await?;
            left -= now;
        }
        self.stream.flush().await?;
        self.answer().await
    }

    /// Read one answer to its end.
    async fn answer(&mut self) -> anyhow::Result<()> {
        let mut line = String::new();
        self.line(&mut line).await?;
        ensure!(
            line.split_whitespace().nth(1) == Some("200"),
            "the speed test server refused"
        );
        let mut length = None;
        let mut chunked = false;
        for _ in 0..100 {
            self.line(&mut line).await?;
            if line.trim().is_empty() {
                break;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(value) = lower.strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().ok();
            }
            chunked |= lower.starts_with("transfer-encoding:") && lower.contains("chunked");
        }
        if chunked {
            loop {
                self.line(&mut line).await?;
                let size = usize::from_str_radix(line.trim(), 16).context("a bad answer")?;
                self.skip(size + 2).await?;
                if size == 0 {
                    return Ok(());
                }
            }
        }
        self.skip(length.context("an answer of unknown length")?)
            .await
    }

    async fn line(&mut self, line: &mut String) -> anyhow::Result<()> {
        line.clear();
        let mut limited = (&mut self.stream).take(8 * 1024);
        ensure!(limited.read_line(line).await? > 0, "the answer ended early");
        Ok(())
    }

    async fn skip(&mut self, length: usize) -> anyhow::Result<()> {
        ensure!(length <= 64 * 1024, "the answer is too long");
        let mut body = vec![0; length];
        self.stream.read_exact(&mut body).await?;
        Ok(())
    }

    async fn ping(&mut self) -> anyhow::Result<u32> {
        let start = Instant::now();
        timeout(REQUEST_TIME, self.request("/__down?bytes=0", None)).await??;
        Ok(millis(start.elapsed()))
    }
}

fn millis(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}

fn median(mut values: Vec<u32>) -> Option<u32> {
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

/// Send blocks, growing, until the time or the amount is used up. The speed is
/// that of the large blocks, which are past the slow start, where there are
/// any.
async fn upload(mut http: Http) -> anyhow::Result<u32> {
    let end = Instant::now() + UPLOAD_TIME;
    let mut sent = 0;
    let mut small = (0, Duration::ZERO);
    let mut large = (0, Duration::ZERO);
    for size in [100_000, 1_000_000]
        .into_iter()
        .chain(std::iter::repeat(4_000_000))
    {
        if sent + size > UPLOAD_BYTES || Instant::now() >= end {
            break;
        }
        let start = Instant::now();
        match tokio::time::timeout_at(end, http.request("/__up", Some(size))).await {
            Ok(done) => done?,
            Err(_) => break,
        }
        sent += size;
        let total = if size < 1_000_000 {
            &mut small
        } else {
            &mut large
        };
        total.0 += size;
        total.1 += start.elapsed();
    }
    let (bytes, time) = if large.0 > 0 { large } else { small };
    ensure!(bytes > 0, "nothing could be uploaded in time");
    let bits = bytes as f64 * 8.0;
    Ok((bits / time.as_secs_f64().max(0.001) / 1000.0) as u32)
}

pub async fn measure(service: &str) -> anyhow::Result<Measured> {
    let mut pinger = timeout(REQUEST_TIME, Http::connect(service)).await??;
    let mut idle = Vec::new();
    for _ in 0..PINGS {
        idle.push(pinger.ping().await?);
    }
    let jumps: u32 = idle.windows(2).map(|w| w[0].abs_diff(w[1])).sum();
    let idle_ms = median(idle).context("no delay measured")?;

    let sender = timeout(REQUEST_TIME, Http::connect(service)).await??;
    let uploading = upload(sender);
    tokio::pin!(uploading);
    let mut loaded = Vec::new();
    let upload_kbit = loop {
        let ping = async {
            sleep(Duration::from_millis(500)).await;
            pinger.ping().await
        };
        tokio::select! {
            done = &mut uploading => break done?,
            ping = ping => loaded.extend(ping.ok()),
        }
    };
    Ok(Measured {
        upload_kbit,
        idle_ms,
        jitter_ms: jumps / (PINGS as u32 - 1),
        loaded_ms: median(loaded).unwrap_or(idle_ms),
    })
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    /// Answers every request, and counts what was uploaded.
    async fn serve(listener: TcpListener, uploaded: Arc<std::sync::atomic::AtomicUsize>) {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let uploaded = uploaded.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                loop {
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if let Some(value) = line.strip_prefix("Content-Length: ") {
                            length = value.trim().parse().unwrap();
                        }
                        if line == "\r\n" {
                            break;
                        }
                    }
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).await.unwrap();
                    assert!(body.iter().all(|b| *b == b'0'), "only test bytes are sent");
                    uploaded.fetch_add(length, std::sync::atomic::Ordering::Relaxed);
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                        .await
                        .unwrap();
                }
            });
        }
    }

    #[tokio::test]
    async fn hst1_sec27_the_baseline_stays_within_its_limits() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let uploaded = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        tokio::spawn(serve(listener, uploaded.clone()));
        let measured = measure(&format!("http://{address}")).await.unwrap();
        assert!(measured.upload_kbit > 1000, "{measured:?}");
        let total = uploaded.load(std::sync::atomic::Ordering::Relaxed);
        assert!((1_000_000..=UPLOAD_BYTES).contains(&total), "{total}");
    }

    /// Needs the internet.
    #[tokio::test]
    #[ignore = "contacts speed.cloudflare.com"]
    async fn hst1_cloudflare_answers() {
        let measured = measure("https://speed.cloudflare.com").await.unwrap();
        println!("{measured:?}");
        assert!(measured.upload_kbit > 0 && measured.idle_ms > 0);
    }
}
