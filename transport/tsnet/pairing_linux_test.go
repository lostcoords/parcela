//go:build synthetic && rustedge

package main

import (
	"context"
	"io"
	"net/http"
	"strings"
	"testing"
	"time"
)

// Drive the native visitor forms over tsnet. The owner must see the same
// code and exact peer before approving a request.
func (b browser) navigate(t *testing.T, path string, cookie *http.Cookie, status int) (string, *http.Cookie) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	method := "GET"
	if path != "/" {
		method = "POST"
	}
	origin := "https://" + b.name
	req, err := http.NewRequestWithContext(ctx, method, origin+path, nil)
	check(t, err)
	req.Header.Set("Sec-Fetch-Mode", "navigate")
	req.Header.Set("Sec-Fetch-Dest", "document")
	if method == "POST" {
		req.Header.Set("Origin", origin)
		req.Header.Set("Sec-Fetch-Site", "same-origin")
		req.Header.Set("Sec-Fetch-User", "?1")
		req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	}
	if cookie != nil {
		req.AddCookie(cookie)
	}
	resp, err := b.cc.RoundTrip(req)
	check(t, err)
	defer resp.Body.Close()
	if resp.StatusCode != status {
		t.Fatalf("unexpected visitor response %d for %s, wanted %d", resp.StatusCode, path, status)
	}
	body, err := io.ReadAll(resp.Body)
	check(t, err)
	var issued *http.Cookie
	for _, c := range resp.Cookies() {
		if c.Value != "" {
			if issued != nil || !c.HttpOnly || !c.Secure || c.Domain != "" || c.Path != "/" {
				t.Fatal("invalid private browser cookie")
			}
			issued = c
		}
	}
	return string(body), issued
}

func (f testNetwork) confirmed(t *testing.T, visitor browser) *http.Cookie {
	t.Helper()
	_, offer := visitor.navigate(t, "/", nil, 403)
	if offer == nil || offer.Name != "__Host-parcela-offer" {
		t.Fatal("missing browser challenge")
	}
	body, _ := visitor.navigate(t, "/_parcela/request", offer, 202)
	_, output, _ := strings.Cut(body, "<output>")
	code, _, ok := strings.Cut(output, "</output>")
	if !ok || code == "" {
		t.Fatal("missing comparison code")
	}
	rust(t, "confirm", "name", visitor.name, "peer", f.session(t).identity, "code", code)
	return offer
}

func (f testNetwork) paired(t *testing.T, visitor browser) *http.Cookie {
	t.Helper()
	_, access := visitor.navigate(t, "/_parcela/enter", f.confirmed(t, visitor), 303)
	if access == nil || access.Name != "__Host-parcela-access" {
		t.Fatal("missing browser approval")
	}
	body, _ := visitor.navigate(t, "/", access, 200)
	if !strings.HasPrefix(body, visitor.name+"\n") || strings.Contains(body, access.Value) {
		t.Fatal("wrong app or leaked browser credential")
	}
	return access
}

func TestRustPairingAfterIdlePeerLoss(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	f := domainNetwork(t, ctx)
	app := wildcard(t, "pair.example")
	f.startEdge(t, app)
	rust(t, "pair", "name", app.Name)
	visitor := f.browser(t, ctx, f.n.identity.IPs[0], app.Name, true)
	active := f.paired(t, visitor)
	pending := f.confirmed(t, visitor)
	f.disconnect(t, visitor)
	f.disqualify(t)
	f.restore(t, ctx)
	visitor = f.browser(t, ctx, f.n.identity.IPs[0], app.Name, true)
	if _, issued := visitor.navigate(t, "/_parcela/enter", pending, 403); issued != nil {
		t.Fatal("rejoined peer redeemed a pre-removal approval")
	}
	if _, issued := visitor.navigate(t, "/", active, 403); issued == nil || issued.Name != "__Host-parcela-offer" {
		t.Fatal("rejoined peer did not need a fresh approval")
	}
	f.paired(t, visitor)
}
