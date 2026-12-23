use super::*;

/// A cancel that failed is seen only by the request it was asked during: one asked before
/// the session moved on to its next request is never taken for the new request's.
#[tokio::test]
async fn a_failed_cancel_belongs_to_the_request_it_was_asked_during() {
    let unsent = Unsent::default();
    let asked = unsent.request();
    unsent.next_request();
    unsent.note(asked, DbError::Closed);
    let late = tokio::time::timeout(Duration::from_millis(100), unsent.current()).await;
    assert!(late.is_err(), "an earlier request's failure was taken for the current one's");
    unsent.note(unsent.request(), DbError::Closed);
    let now = tokio::time::timeout(Duration::from_secs(1), unsent.current()).await;
    assert_eq!(now.ok(), Some(DbError::Closed));
}

/// A stream to the server whose bytes from it are held back, once a cancel request's 16 bytes
/// may have been written (a TLS negotiation's 8 before them still gets its answer), until
/// `open`: the server's close after a cancel request does not get through before.
struct Gated {
    inner: tokio::net::TcpStream,
    /// Bytes written to the server so far.
    wrote: Arc<AtomicU64>,
    open: Arc<AtomicBool>,
    waker: Arc<std::sync::Mutex<Option<std::task::Waker>>>,
}

impl tokio::io::AsyncRead for Gated {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if !self.open.load(Ordering::SeqCst) && self.wrote.load(Ordering::SeqCst) >= 16 {
            *self.waker.lock().unwrap() = Some(cx.waker().clone());
            if !self.open.load(Ordering::SeqCst) {
                return std::task::Poll::Pending;
            }
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Gated {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let wrote = std::pin::Pin::new(&mut self.inner).poll_write(cx, buf);
        if let std::task::Poll::Ready(Ok(n)) = &wrote {
            self.wrote.fetch_add(*n as u64, Ordering::SeqCst);
        }
        wrote
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Dials [`Gated`] streams that share one gate.
#[derive(Clone, Default)]
pub(crate) struct GatedDialer {
    pub(crate) wrote: Arc<AtomicU64>,
    open: Arc<AtomicBool>,
    waker: Arc<std::sync::Mutex<Option<std::task::Waker>>>,
}

impl GatedDialer {
    pub(crate) fn open(&self) {
        self.open.store(true, Ordering::SeqCst);
        if let Some(w) = self.waker.lock().unwrap().take() {
            w.wake();
        }
    }
}

impl datarig_core::transport::Dialer for GatedDialer {
    fn dial(&self, host: &str, port: u16) -> futures::future::BoxFuture<'static, Result<BoxedStream, DialError>> {
        let (host, gate) = (host.to_string(), self.clone());
        Box::pin(async move {
            let inner = tokio::net::TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|e| DialError::Failed(Fault::other(e.to_string())))?;
            let stream = Gated { inner, wrote: gate.wrote, open: gate.open, waker: gate.waker };
            Ok(Box::new(stream) as BoxedStream)
        })
    }
}

/// A user's cancel counts as on its way until the server has closed its connection, not only
/// until it is written: [`Hold::hold`] waits for that, so a cancel the server has not passed
/// on yet cannot land on what the session sends next. The server's close is held back here
/// (the cancel's stream gives nothing from the server until let through).
#[tokio::test]
async fn the_hold_waits_until_the_server_took_a_cancel_in() {
    let url = match std::env::var("DATARIG_TEST_PG_URL") {
        Ok(u) if !u.is_empty() => u,
        _ => {
            if std::env::var("DATARIG_REQUIRE_PG").is_ok_and(|v| v == "1") {
                panic!("DATARIG_TEST_PG_URL must be set when DATARIG_REQUIRE_PG=1");
            }
            eprintln!("SKIPPED the_hold_waits_until_the_server_took_a_cancel_in: set DATARIG_TEST_PG_URL");
            return;
        }
    };
    let mut cfg: Config = url.parse().expect("a test database URL");
    cfg.ssl_mode(tokio_postgres::config::SslMode::Disable);
    let (client, conn) = cfg.connect(tokio_postgres::NoTls).await.expect("connect");
    let conn = tokio::spawn(conn);
    let dialer = GatedDialer::default();
    let route = route(&cfg, DialerRef(Arc::new(dialer.clone()))).expect("a route");
    let tls = PgTls::new(datarig_core::tls::TlsSettings::plain());
    let cancel = Cancel::new(client.cancel_token(), Some(route), tls);
    let asking = cancel.clone();
    let asked = tokio::spawn(async move { asking.ask(asking.unsent.request(), || true).await });
    // A cancel request is 16 bytes.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while dialer.wrote.load(Ordering::SeqCst) < 16 {
        assert!(std::time::Instant::now() < deadline, "the cancel was never written");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let early = tokio::time::timeout(Duration::from_millis(300), cancel.hold.hold()).await;
    assert!(early.is_err(), "the hold came while the cancel was still on its way");
    dialer.open();
    tokio::time::timeout(Duration::from_secs(5), cancel.hold.hold()).await.expect("held once the server took it");
    cancel.hold.release();
    asked.await.expect("asked");
    assert!(tokio::time::timeout(Duration::from_millis(100), cancel.unsent.current()).await.is_err(), "it was sent");
    drop(client);
    let _ = conn.await;
}

/// A server that nothing reaches: how often it was dialled, and since when.
struct Nowhere(std::sync::Mutex<Vec<Duration>>, Instant);

impl datarig_core::transport::Dialer for Nowhere {
    fn dial(&self, _: &str, _: u16) -> futures::future::BoxFuture<'static, Result<BoxedStream, DialError>> {
        self.0.lock().unwrap().push(self.1.elapsed());
        Box::pin(std::future::pending())
    }
}

/// A cancel is sent again every five seconds for a minute, one try at a time, and not once the
/// profile is gone.
#[tokio::test(start_paused = true)]
async fn a_cancel_is_sent_again_for_a_minute_or_until_the_profile_is_gone() {
    let mut cfg = Config::new();
    cfg.host("db.test").user("u").ssl_mode(tokio_postgres::config::SslMode::Disable);
    // A session of a server that is not there: it only says which session a cancel is for.
    let (ours, mut theirs) = tokio::io::duplex(1024);
    let server = async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _ = theirs.read(&mut [0; 1024]).await.unwrap();
        // AuthenticationOk, BackendKeyData, ReadyForQuery.
        let words = b"R\0\0\0\x08\0\0\0\0K\0\0\0\x0c\0\0\0\x01\0\0\0\x02Z\0\0\0\x05I";
        theirs.write_all(words).await.unwrap();
    };
    let (session, ()) = tokio::join!(cfg.connect_raw(ours, tokio_postgres::NoTls), server);
    let (client, _conn) = session.expect("a session");
    let tls = PgTls::new(datarig_core::tls::TlsSettings::plain());
    for deleted in [false, true] {
        let nowhere = Arc::new(Nowhere(Default::default(), Instant::now()));
        let route = route(&cfg, DialerRef(nowhere.clone())).expect("a route");
        let mut cancel = Cancel::new(client.cancel_token(), Some(route), tls.clone());
        let keep = datarig_core::driver::Keep::default();
        cancel.kept = keep.kept();
        let again = tokio::spawn(cancel.send_again());
        if deleted {
            tokio::time::sleep(Duration::from_secs(12)).await;
            drop(keep);
        }
        again.await.unwrap();
        let tries: Vec<u64> = nowhere.0.lock().unwrap().iter().map(Duration::as_secs).collect();
        let all: Vec<u64> = (1..=12).map(|n| n * 5).collect();
        let (most, end) = if deleted { (2, 12) } else { (12, 65) };
        assert!(tries.len() <= most && tries == all[..tries.len()] && tries.len() + 1 >= most, "{tries:?}");
        assert!(nowhere.1.elapsed() <= Duration::from_secs(end), "{:?}", nowhere.1.elapsed());
    }
}

/// A cancel the server was not seen to take in ends the wait for the statement's answer only once
/// its whole time is over, and says nothing to a statement that answered before, or to a later one.
#[tokio::test(start_paused = true)]
async fn a_statement_has_the_whole_time_to_answer_a_cancel() {
    let (unsent, most) = (Unsent::default(), Duration::from_secs(10));
    let hand_over = |unsent: &Unsent| {
        let unsent = unsent.clone();
        tokio::spawn(async move { unsent.hand_over(unsent.request(), Instant::now() + most, most).await })
    };
    assert!(!hand_over(&unsent).await.unwrap(), "nothing waits");

    let (began, waiting) = (Instant::now(), unsent.wait());
    let told = hand_over(&unsent);
    assert_eq!(waiting.not_answered().await, most);
    assert_eq!(began.elapsed().as_secs(), 10);
    drop(waiting);
    assert!(told.await.unwrap());

    let waiting = unsent.wait();
    let told = hand_over(&unsent);
    assert!(tokio::time::timeout(Duration::from_secs(9), waiting.not_answered()).await.is_err());
    drop(waiting);
    let next = unsent.wait();
    assert!(!told.await.unwrap(), "it answered");
    assert!(tokio::time::timeout(Duration::from_secs(60), next.not_answered()).await.is_err());
}
