- PostgreSQL and MySQL connections with TLS mode `prefer` or `require` now connect to a server
  whose certificate is an X.509 version 1 certificate (an older self-signed kind); they failed
  during the TLS handshake. The certificate is still not checked in these modes, and the
  server must still sign the handshake with its key; the modes that check the certificate do
  not accept such a certificate.
