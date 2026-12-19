package main

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/pem"
	"math/big"
	"testing"
	"time"
)

func check(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

type testIssuer struct {
	root *x509.Certificate
	key  ed25519.PrivateKey
}

func newIssuer(t *testing.T) testIssuer {
	t.Helper()
	caPub, caPriv, err := ed25519.GenerateKey(rand.Reader)
	check(t, err)
	ca := &x509.Certificate{SerialNumber: big.NewInt(1), IsCA: true, BasicConstraintsValid: true, KeyUsage: x509.KeyUsageCertSign, NotBefore: time.Now().Add(-time.Minute), NotAfter: time.Now().Add(48 * time.Hour)}
	rootDer, err := x509.CreateCertificate(rand.Reader, ca, ca, caPub, caPriv)
	check(t, err)
	root, err := x509.ParseCertificate(rootDer)
	check(t, err)
	return testIssuer{root, caPriv}
}

func testCertificate(t *testing.T, name string) (tls.Certificate, *x509.CertPool, []byte, []byte) {
	t.Helper()
	return newIssuer(t).issue(t, name)
}

func (issuer testIssuer) issue(t *testing.T, name string) (tls.Certificate, *x509.CertPool, []byte, []byte) {
	t.Helper()
	ca := issuer.root
	pool := x509.NewCertPool()
	pool.AddCert(ca)
	pub, priv, err := ed25519.GenerateKey(rand.Reader)
	check(t, err)
	leaf := &x509.Certificate{SerialNumber: big.NewInt(2), DNSNames: []string{name}, KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth}, NotBefore: ca.NotBefore, NotAfter: ca.NotAfter}
	leafDER, err := x509.CreateCertificate(rand.Reader, leaf, ca, pub, issuer.key)
	check(t, err)
	privDER, err := x509.MarshalPKCS8PrivateKey(priv)
	check(t, err)
	chain := pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: leafDER})
	key := pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: privDER})
	pair, err := tls.X509KeyPair(chain, key)
	check(t, err)
	return pair, pool, chain, key
}

func TestCertificateBinding(t *testing.T) {
	const fqdn = "app-abcdef2345.tail-test.ts.net"
	_, roots, chain, key := testCertificate(t, fqdn)
	if !validChain(chain, key, fqdn, roots) {
		t.Fatal("valid leaf refused")
	}
	_, other, _, otherKey := testCertificate(t, fqdn)
	if validChain(chain, otherKey, fqdn, roots) || validChain(chain, key, fqdn, other) || validChain(chain, key, "unrelated.tail-test.ts.net", roots) {
		t.Fatal("accepted wrong issuer, key or name")
	}
	_, roots, chain, key = testCertificate(t, "*.tail-test.ts.net")
	if validChain(chain, key, fqdn, roots) {
		t.Fatal("accepted a wildcard identity")
	}
}
