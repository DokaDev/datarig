// datarig: this backend takes the caller's rustls `ClientConfig` and server name
// (`Config::tls_client_config`) and checks nothing itself: no crypto provider, root store,
// trust bypass or client certificate of its own. Upstream's certificate handling and its tests
// are removed.
use crate::{client::config::Config, Error};
use futures_util::io::{AsyncRead, AsyncWrite};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio_rustls::TlsConnector;
use tokio_util::compat::{Compat, FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt};
use tracing::{event, Level};

impl From<tokio_rustls::rustls::Error> for Error {
    fn from(e: tokio_rustls::rustls::Error) -> Self {
        crate::Error::Tls(e.to_string())
    }
}

pub(crate) struct TlsStream<S: AsyncRead + AsyncWrite + Unpin + Send>(
    Compat<tokio_rustls::client::TlsStream<Compat<S>>>,
);

impl<S: AsyncRead + AsyncWrite + Unpin + Send> TlsStream<S> {
    pub(super) async fn new(config: &Config, stream: S) -> crate::Result<Self> {
        event!(Level::DEBUG, "Performing a TLS handshake");

        // datarig: without the caller's configuration there is no TLS (fail, never a default).
        let Some(tls) = config.tls.as_ref() else {
            return Err(crate::Error::Tls(
                "no TLS client configuration was given (Config::tls_client_config)".into(),
            ));
        };

        // TDS 8.0 "strict" mode advertises the `tds/8.0` ALPN protocol so the
        // server knows to speak TDS directly over the TLS stream.
        let client_config = if matches!(config.encryption, crate::EncryptionLevel::Strict) {
            let mut strict = (*tls.config).clone();
            strict
                .alpn_protocols
                .push(super::TDS_ALPN_PROTOCOL_NAME.as_bytes().to_vec());
            Arc::new(strict)
        } else {
            tls.config.clone()
        };

        let connector = TlsConnector::from(client_config);

        // datarig: a rustls error that failed the handshake is kept whole
        // (`Error::TlsHandshake`), any other io error is `Error::Io` as upstream.
        let tls_stream = connector
            .connect(tls.name.clone(), stream.compat())
            .await
            .map_err(handshake_error)?;

        Ok(TlsStream(tls_stream.compat()))
    }

    pub(crate) fn get_mut(&mut self) -> &mut S {
        self.0.get_mut().get_mut().0.get_mut()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> AsyncRead for TlsStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let inner = Pin::get_mut(self);
        Pin::new(&mut inner.0).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> AsyncWrite for TlsStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let inner = Pin::get_mut(self);
        Pin::new(&mut inner.0).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let inner = Pin::get_mut(self);
        Pin::new(&mut inner.0).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let inner = Pin::get_mut(self);
        Pin::new(&mut inner.0).poll_close(cx)
    }
}

/// datarig: the rustls error inside a handshake's io error, else the io error.
fn handshake_error(err: io::Error) -> crate::Error {
    match err
        .get_ref()
        .and_then(|e| e.downcast_ref::<tokio_rustls::rustls::Error>())
    {
        Some(tls) => crate::Error::TlsHandshake(crate::error::TlsError(tls.clone())),
        None => crate::Error::from(err),
    }
}
