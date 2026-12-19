//go:build synthetic && rustedge

package main

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"os/signal"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestMain(m *testing.M) {
	// This test executable hosts Rust as a static library, so Rust's usual
	// startup handling of SIGPIPE never runs. A TLS worker flushing after
	// revocation must receive EPIPE even when it uses writev.
	signal.Ignore(syscall.SIGPIPE)
	m.Run()
}

type edgeRoute struct {
	Name        string       `json:"name"`
	Publication uint64       `json:"publication,omitempty"`
	IPs         []netip.Addr `json:"ips,omitempty"`
	Wildcard    *certificate `json:"wildcard,omitempty"`
}

func rust(t *testing.T, op string, fields ...any) {
	t.Helper()
	request := map[string]any{"op": op}
	for i := 0; i < len(fields); i += 2 {
		request[fields[i].(string)] = fields[i+1]
	}
	data, err := json.Marshal(request)
	check(t, err)
	if !syntheticEdge(data) {
		t.Fatalf("Rust edge %s failed", op)
	}
}

func (f testNetwork) startEdge(t *testing.T, routes ...edgeRoute) {
	t.Helper()
	rust(t, "start", "device", f.n.generation, "naming", f.n.policy.Names, "routes", routes)
	t.Cleanup(func() { rust(t, "stop") })
}

func (f testNetwork) session(t *testing.T) *peerSession {
	t.Helper()
	id := f.control.Node(f.peer.Self.PublicKey).ID
	f.n.peers.Lock()
	defer f.n.peers.Unlock()
	s := f.n.peers.current[id]
	if s == nil || s.identity.Node != f.peer.Self.ID || s.identity.User != f.peer.Self.UserID {
		t.Fatal("missing verified transport peer")
	}
	return s
}

func approve(t *testing.T, name string, peer peerIdentity, grant int) {
	t.Helper()
	rust(t, "approve", "name", name, "peer", peer, "grant", grant)
}

// Even a negative TLS test must first reach Rust through an authenticated
// stream. A failed transport or a missing route to a VIP cannot count.
func (f testNetwork) dial(t *testing.T, ctx context.Context, ip netip.Addr) net.Conn {
	t.Helper()
	c, err := f.client.Dial(ctx, "tcp", netip.AddrPortFrom(ip, 443).String())
	check(t, err)
	t.Cleanup(func() { c.Close() })
	rust(t, "accept")
	return c
}

// Force the original virtual destination independently of SNI. The client
// validates the private test chain and negotiates exactly one protocol.
func (f testNetwork) connect(t *testing.T, ctx context.Context, ip netip.Addr, name string, protocols ...string) *tls.Conn {
	t.Helper()
	raw := f.dial(t, ctx, ip)
	return tls.Client(raw, &tls.Config{ServerName: name, MinVersion: tls.VersionTLS12, NextProtos: protocols})
}

func (f testNetwork) denyTLS(t *testing.T, ctx context.Context, ip netip.Addr, name string) {
	t.Helper()
	err := f.connect(t, ctx, ip, name, "h2").HandshakeContext(ctx)
	var badCert *tls.CertificateVerificationError
	if err == nil || errors.Is(err, context.DeadlineExceeded) || errors.As(err, &badCert) {
		t.Fatalf("expected refusal before certificate selection for %s at %s: %v", name, ip, err)
	}
}

type browser struct {
	cc     *http.ClientConn
	name   string
	h2     bool
	source netip.Addr
}

func (f testNetwork) browser(t *testing.T, ctx context.Context, ip netip.Addr, name string, h2 bool) browser {
	t.Helper()
	alpn := "http/1.1"
	if h2 {
		alpn = "h2"
	}
	client := f.connect(t, ctx, ip, name, alpn)
	check(t, client.HandshakeContext(ctx))
	if got := client.ConnectionState().NegotiatedProtocol; got != alpn {
		t.Fatalf("negotiated protocol %q, expected %q", got, alpn)
	}
	protocols := &http.Protocols{}
	protocols.SetHTTP1(!h2)
	protocols.SetHTTP2(h2)
	tr := &http.Transport{
		Protocols:      protocols,
		DialTLSContext: func(context.Context, string, string) (net.Conn, error) { return client, nil },
	}
	cc, err := tr.NewClientConn(ctx, "https", name+":443")
	check(t, err)
	t.Cleanup(func() { cc.Close() })
	source, err := netip.ParseAddrPort(client.LocalAddr().String())
	check(t, err)
	return browser{cc, name, h2, source.Addr()}
}

func (b browser) response(t *testing.T, host, path string, grant, status int) *http.Response {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	t.Cleanup(cancel)
	req, err := http.NewRequestWithContext(ctx, "GET", "https://"+host+path, nil)
	check(t, err)
	req.Header.Set("Tailscale-User-Login", "forged")
	req.Header.Set("X-Forwarded-For", "forged")
	req.Header.Set("X-Parcela-Peer", "forged")
	req.AddCookie(&http.Cookie{Name: "app", Value: "allowed"})
	if grant > 0 {
		req.AddCookie(&http.Cookie{Name: "__Host-parcela-access", Value: fmt.Sprintf("%032d", grant)})
	}
	resp, err := b.cc.RoundTrip(req)
	check(t, err)
	t.Cleanup(func() { resp.Body.Close() })
	if resp.TLS == nil || resp.TLS.ServerName != b.name ||
		resp.StatusCode != status || (resp.ProtoMajor == 2) != b.h2 || resp.Header.Get("Cache-Control") != "private, no-store" {
		t.Fatalf("unexpected private response %s %s, expected %d on %s", resp.Proto, resp.Status, status, b.name)
	}
	return resp
}

func (b browser) get(t *testing.T, host string, grant, status int) {
	t.Helper()
	resp := b.response(t, host, "/", grant, status)
	body, err := io.ReadAll(resp.Body)
	check(t, err)
	if status != http.StatusOK {
		if len(body) != 0 {
			t.Fatal("denial leaked app bytes")
		}
		return
	}
	request := strings.ToLower(string(body))
	if !strings.HasPrefix(request, b.name+"\nget / http/1.1\r\n") ||
		!strings.Contains(request, "\r\nhost: "+b.name+"\r\n") ||
		!strings.Contains(request, "\r\nx-forwarded-for: "+b.source.String()+"\r\n") ||
		!strings.Contains(request, "\r\ncookie: app=allowed\r\n") ||
		strings.Contains(request, "forged") || strings.Contains(request, "__host-parcela") {
		t.Fatal("incorrect backend, Host, credentials or forwarding headers")
	}
}

func (b browser) stream(t *testing.T, grant int) *http.Response {
	t.Helper()
	resp := b.response(t, b.name, "/stream", grant, 200)
	body := make([]byte, 4)
	_, err := io.ReadFull(resp.Body, body)
	check(t, err)
	if string(body) != "open" {
		t.Fatal("missing start of upstream stream")
	}
	return resp
}

func revokeWithin(t *testing.T, resp *http.Response, action func()) {
	t.Helper()
	done := make(chan error, 1)
	start := time.Now()
	go func() {
		_, err := io.Copy(io.Discard, resp.Body)
		done <- err
	}()
	action()
	select {
	case err := <-done:
		if err == nil || errors.Is(err, context.DeadlineExceeded) {
			t.Fatalf("retained stream: %v", err)
		}
	case <-time.After(2*time.Second - time.Since(start)):
		t.Fatal("stream retained after revocation")
	}
	if elapsed := time.Since(start); elapsed > 2*time.Second {
		t.Fatalf("revocation acknowledgement and stream cancellation took %s", elapsed)
	} else {
		t.Logf("acknowledgement and stream cancellation in %s", elapsed)
	}
}

func TestRustClosedBridge(t *testing.T) {
	rust(t, "closed_bridge")
}

func TestRustServiceAdmission(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	f, first, second := serviceNetwork(t, ctx)
	publish := func(s serviceRequest) edgeRoute {
		id, err := f.n.publish(s)
		check(t, err)
		cachedCertificate(t, f.n, id, s.FQDN)
		return edgeRoute{Name: s.FQDN, Publication: id, IPs: s.IPs}
	}
	a, b := publish(first), publish(second)
	f.startEdge(t, a, b)
	assertAds(t, f.n, first, second)
	f.denyTLS(t, ctx, a.IPs[0], b.Name)
	f.denyTLS(t, ctx, b.IPs[1], a.Name)
	f.denyTLS(t, ctx, f.n.identity.IPs[0], a.Name)
	f.denyTLS(t, ctx, a.IPs[0], "shop.localhost")
	f.denyTLS(t, ctx, a.IPs[0], f.n.identity.FQDN)
	for _, protocols := range [][]string{nil, {"h3"}} {
		badALPN := f.connect(t, ctx, a.IPs[0], a.Name, protocols...)
		if err := badALPN.HandshakeContext(ctx); err == nil || errors.Is(err, context.DeadlineExceeded) {
			t.Fatalf("unexpected ALPN result: %v", err)
		}
	}
	one := f.browser(t, ctx, a.IPs[0], a.Name, true)
	two := f.browser(t, ctx, b.IPs[1], b.Name, false)
	one.get(t, a.Name, 0, 403)
	one.get(t, a.Name, 1, 403)
	approve(t, a.Name, f.session(t).identity, 1)
	approve(t, a.Name, f.session(t).identity, 2)
	approve(t, b.Name, f.session(t).identity, 3)
	wrongUser := f.session(t).identity
	wrongUser.User++
	approve(t, a.Name, wrongUser, 4)
	wrongNode := f.session(t).identity
	wrongNode.Node += "-changed"
	approve(t, a.Name, wrongNode, 5)
	one.get(t, a.Name, 4, 403)
	one.get(t, a.Name, 5, 403)
	one.get(t, b.Name, 3, 421)
	two.get(t, a.Name, 1, 421)
	two.get(t, b.Name, 1, 403)
	one.get(t, a.Name+":443", 1, 200)
	// A peer changing address family keeps the same stable node and user.
	f.browser(t, ctx, b.IPs[0], b.Name, true).get(t, b.Name, 3, 200)

	// A saturated account cannot starve the other. Cancelling one grant
	// releases its slot and keeps the same HTTP/2 connection usable.
	held := one.stream(t, 1)
	one.get(t, a.Name, 2, 429)
	two.get(t, b.Name, 3, 200)
	revokeWithin(t, held, func() { rust(t, "revoke", "grant", 1) })
	one.get(t, a.Name, 1, 403)
	one.get(t, a.Name, 2, 200)

	// Even a stale edge that still knows the old approval cannot accept
	// the same VIP and SNI under a new Service publication.
	held = one.stream(t, 2)
	revokeWithin(t, held, func() { check(t, f.n.withdraw(a.Publication)) })
	assertAds(t, f.n, second)
	two.get(t, b.Name, 3, 200)
	replacement := publish(first)
	f.denyTLS(t, ctx, replacement.IPs[0], replacement.Name)
	// A fresh activation updates just this reservation on the running edge.
	rust(t, "withdraw", "name", a.Name)
	rust(t, "reactivate", "route", replacement)
	again := f.browser(t, ctx, a.IPs[0], a.Name, true)
	again.get(t, a.Name, 2, 403)
	approve(t, a.Name, f.session(t).identity, 7)
	again.get(t, a.Name, 7, 200)
	two.get(t, b.Name, 3, 200)
	held = again.stream(t, 7)
	revokeWithin(t, held, func() {
		rust(t, "withdraw", "name", a.Name)
		check(t, f.n.withdraw(replacement.Publication))
	})
	assertAds(t, f.n, second)
	replacement = publish(first)
	rust(t, "reactivate", "route", replacement)
	again = f.browser(t, ctx, a.IPs[0], a.Name, true)
	again.get(t, a.Name, 7, 403)
	two.get(t, b.Name, 3, 200)
	rust(t, "stop")
	// An edge starting empty must refuse even a lingering advertisement.
	f.startEdge(t, []edgeRoute{}...)
	f.denyTLS(t, ctx, b.IPs[0], b.Name)
	assertAds(t, f.n, first, second)
	rust(t, "stop")
	f.startEdge(t, replacement, b)
	fresh := f.browser(t, ctx, a.IPs[0], a.Name, true)
	fresh.get(t, a.Name, 2, 403)
	approve(t, a.Name, f.session(t).identity, 6)
	fresh.get(t, a.Name, 6, 200)
	held = fresh.stream(t, 6)
	revokeWithin(t, held, func() { f.control.SetNodeCapMap(f.hostKey, serviceCaps(t, second)) })
	assertAds(t, f.n, second)
	check(t, f.n.withdraw(b.Publication))
	assertAds(t, f.n)
}

func wildcard(t *testing.T, zone string) edgeRoute {
	t.Helper()
	_, _, chain, key := fixtureIssuer.issue(t, "*."+zone)
	return edgeRoute{Name: "shop-abcdefghij." + zone, Wildcard: &certificate{string(chain), string(key)}}
}

func TestRustDomainAdmission(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	f := domainNetwork(t, ctx)
	other := f
	other.client, other.peer = startTestNode(t, ctx, f.control, "other-client", 32481)
	a, b := wildcard(t, "dev-a.example"), wildcard(t, "dev-b.example")
	f.startEdge(t, a, b)
	ip4, ip6 := f.n.identity.IPs[0], f.n.identity.IPs[1]
	for _, name := range []string{"other.dev-a.example", "shop.localhost", f.n.identity.FQDN, "app-abcdefghij.tail-test.ts.net"} {
		f.denyTLS(t, ctx, ip4, name)
	}
	one := f.browser(t, ctx, ip4, a.Name, true)
	two := f.browser(t, ctx, ip6, b.Name, true)
	approve(t, a.Name, f.session(t).identity, 1)
	approve(t, b.Name, f.session(t).identity, 2)
	two.get(t, b.Name, 1, 403)
	one.get(t, b.Name, 2, 421)
	one.get(t, a.Name, 1, 200)
	two.get(t, b.Name, 2, 200)
	visitor := other.browser(t, ctx, ip4, a.Name, true)
	visitor.get(t, a.Name, 1, 403)
	approve(t, a.Name, other.session(t).identity, 3)
	visitor.get(t, a.Name, 3, 200)
	held := visitor.stream(t, 3)
	revokeWithin(t, held, func() { rust(t, "withdraw", "name", a.Name) })
	check(t, visitor.cc.Close())
	one.get(t, a.Name, 1, 503)
	f.denyTLS(t, ctx, ip4, a.Name)
	two.get(t, b.Name, 2, 200)
	held = two.stream(t, 2)
	revokeWithin(t, held, func() { f.disqualify(t) })
	f.restore(t, ctx)
	rejoined := f.browser(t, ctx, ip4, b.Name, true)
	rejoined.get(t, b.Name, 2, 403)
	approve(t, b.Name, f.session(t).identity, 5)
	rejoined.get(t, b.Name, 5, 200)
	f.disconnect(t, rejoined)
	// No stream remains to run the per-connection identity poll.
	f.disqualify(t)
	f.restore(t, ctx)
	rejoined = f.browser(t, ctx, ip6, b.Name, true)
	rejoined.get(t, b.Name, 5, 403)
	approve(t, b.Name, f.session(t).identity, 6)
	rejoined.get(t, b.Name, 6, 200)
	survivor := other.browser(t, ctx, ip4, b.Name, true)
	survivor.get(t, b.Name, 2, 403)
	approve(t, b.Name, other.session(t).identity, 4)
	survivor.get(t, b.Name, 4, 200)
	held = survivor.stream(t, 4)
	host := f.control.Node(f.hostKey)
	host.StableTailnetID = "changed"
	revokeWithin(t, held, func() {
		f.control.UpdateNode(host)
		select {
		case <-f.n.stopped:
		case <-time.After(2 * time.Second):
			t.Fatal("device retained after losing the enrolled tailnet")
		}
	})
	assertAds(t, f.n)
}

func (f testNetwork) disconnect(t *testing.T, b browser) {
	t.Helper()
	check(t, b.cc.Close())
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	for f.n.slots.used() != 0 {
		check(t, ctx.Err())
		time.Sleep(10 * time.Millisecond)
	}
}

func (f testNetwork) disqualify(t *testing.T) {
	t.Helper()
	session := f.session(t)
	changed := f.control.Node(f.peer.Self.PublicKey)
	changed.Tags = []string{"tag:changed"}
	f.control.UpdateNode(changed)
	select {
	case <-session.lost:
	case <-time.After(2 * time.Second):
		t.Fatal("disqualified peer kept its approvals")
	}
}

func (f testNetwork) restore(t *testing.T, ctx context.Context) {
	t.Helper()
	changed := f.control.Node(f.peer.Self.PublicKey)
	changed.Tags = nil
	f.control.UpdateNode(changed)
	for {
		p, err := f.n.client.PeerByID(ctx, changed.ID)
		check(t, err)
		if eligiblePeer(p) {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
}
