package main

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"slices"
	"time"

	"tailscale.com/ipn/ipnstate"
)

type certificate struct {
	Chain string `json:"chain"`
	Key   string `json:"key"`
}

// Only the enrolled dashboard and an explicitly advertised Service may
// request Tailscale certificates. SNI never controls which name is issued.
func (n *node) certificate(id uint64) (certificate, error) {
	n.change.Lock()
	e := n.services[id]
	if id == 0 && n.policy.Dashboard {
		e = n.device
	}
	n.change.Unlock()
	if e == nil {
		return certificate{}, errPolicy
	}
	select {
	case n.certificates <- struct{}{}:
		defer func() { <-n.certificates }()
	default:
		return certificate{}, errBusy
	}
	ctx, cancel := context.WithTimeout(e.ctx, time.Minute)
	defer cancel()
	name := n.identity.FQDN
	if e.service != nil {
		name = e.service.FQDN
	}
	st, err := n.status(ctx)
	if err != nil || !e.issueAllowed(st, name) {
		return certificate{}, errCertificate
	}
	chain, key, err := n.client.CertPairWithValidity(ctx, name, 24*time.Hour)
	if err != nil || !validChain(chain, key, name, nil) {
		return certificate{}, errCertificate
	}
	st, err = n.status(ctx)
	if err != nil || !e.issueAllowed(st, name) {
		return certificate{}, errCertificate
	}
	return certificate{string(chain), string(key)}, nil
}

func eligible(st *ipnstate.Status, name string) bool {
	return st != nil && st.CurrentTailnet != nil && st.CurrentTailnet.MagicDNSEnabled &&
		slices.Contains(st.CertDomains, name)
}

func (e *endpoint) issueAllowed(st *ipnstate.Status, name string) bool {
	return e.ctx.Err() == nil && eligible(st, name) && (e.service == nil || e.service.approved(st) == nil)
}

func validChain(chain, key []byte, name string, roots *x509.CertPool) bool {
	pair, err := tls.X509KeyPair(chain, key)
	if err != nil || len(pair.Certificate) == 0 || len(pair.Certificate) > 8 {
		return false
	}
	leaf, err := x509.ParseCertificate(pair.Certificate[0])
	if err != nil || leaf.IsCA || !slices.Equal(leaf.DNSNames, []string{name}) ||
		len(leaf.IPAddresses)+len(leaf.EmailAddresses)+len(leaf.URIs) != 0 {
		return false
	}
	intermediates := x509.NewCertPool()
	for _, der := range pair.Certificate[1:] {
		c, err := x509.ParseCertificate(der)
		if err != nil || !c.IsCA {
			return false
		}
		intermediates.AddCert(c)
	}
	_, err = leaf.Verify(x509.VerifyOptions{DNSName: name, Intermediates: intermediates, Roots: roots})
	return err == nil
}
