- SSH tunnels use a newer version of the SSH library (russh 0.65.4), with fixes for three published
  problems in its client. One of them let a hostile SSH server fill the memory
  ([GHSA-ppq4-8rhp-9xrq](https://github.com/Eugeny/russh/security/advisories/GHSA-ppq4-8rhp-9xrq)).
