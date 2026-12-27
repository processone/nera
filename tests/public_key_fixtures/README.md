Fixtures for `tests/public_key_*.erl`.

- `mozilla_cacert.pem`: Mozilla's root certificate bundle, the data certifi ships
  (taken from curl.se/ca/cacert.pem, 113 certificates).
- The other files are throwaway keys, certificates and a request made with
  OpenSSL 4.1.1: `rsa1.pem` (PKCS#1), `rsa8.pem` (PKCS#8), `ec.pem` and `ec384.pem`
  (SEC1 with named curve), `ec8.pem` (PKCS#8), `ed25519.pem` (PKCS#8),
  `rsa_enc8.pem` (PBES2, AES-256-CBC, HMAC-SHA256), `rsa_dek.pem` (DEK-Info
  AES-128-CBC), both with the password `secret`, the three `*_pub.pem` public
  keys, three self-signed certificates and `rsa.csr`.
`rsa_enc_pkcs1.bin` and `rsa_enc_oaep256.bin` are OpenSSL's PKCS#1 v1.5 and
OAEP (SHA-256, MGF1 SHA-256) encryptions of `a short secret` for `rsa_pub.pem`.
`mozilla_cacert.pem` is the Mozilla root bundle from curl.se (113 certificates),
the data certifi ships.
