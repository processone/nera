#!/bin/sh
# Regenerates the local test CAs and leaf certificates the ssl client tests use.
# The keys are public test material: nothing here secures anything. Run it from
# this folder only when a fixture has to change; the committed files are what
# the tests read.
set -eu
DAYS=36500
mkca() { # name, subject
  openssl ecparam -name prime256v1 -genkey -noout -out "$1_key.pem"
  openssl req -new -x509 -key "$1_key.pem" -sha256 -days $DAYS -subj "$2" \
    -config /dev/stdin -out "$1.pem" <<CFG
[req]
distinguished_name=dn
x509_extensions=ext
[dn]
[ext]
basicConstraints=critical,CA:TRUE
keyUsage=critical,keyCertSign,cRLSign
subjectKeyIdentifier=hash
CFG
}
mkleaf() { # name, ca, subject, san, eku
  openssl ecparam -name prime256v1 -genkey -noout -out "$1_key.pem"
  openssl req -new -key "$1_key.pem" -subj "$3" -out "$1.csr"
  cat > "$1.ext" <<CFG
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature
extendedKeyUsage=$5
subjectAltName=$4
CFG
  openssl x509 -req -in "$1.csr" -CA "$2.pem" -CAkey "$2_key.pem" -CAcreateserial \
    -sha256 -days $DAYS -extfile "$1.ext" -out "$1.pem"
  rm -f "$1.csr" "$1.ext"
}
mkca ca "/CN=Nera ssl test CA"
mkca other_ca "/CN=Nera ssl other CA"
mkleaf server ca "/CN=localhost" "DNS:localhost,IP:127.0.0.1" serverAuth
mkleaf wrongname ca "/CN=wrong.example" "DNS:wrong.example" serverAuth
mkleaf untrusted other_ca "/CN=localhost" "DNS:localhost,IP:127.0.0.1" serverAuth
mkleaf client ca "/CN=nera test client" "DNS:client.example" clientAuth
rm -f *.srl
