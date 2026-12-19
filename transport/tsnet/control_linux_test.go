//go:build synthetic && rustedge

package main

import (
	"context"
	"net/netip"
	"testing"
	"time"

	"tailscale.com/tailcfg"
)

func (f testNetwork) updatePeer(t *testing.T, ctx context.Context, user tailcfg.UserID, online bool) {
	t.Helper()
	key := f.peer.Self.PublicKey
	p := f.control.Node(key)
	p.User, p.Online = user, &online
	f.control.UpdateNode(p)
	for {
		seen, err := f.n.client.PeerByID(ctx, p.ID)
		check(t, err)
		if seen.Online != nil && *seen.Online == online && seen.User == user {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func TestRustReviewPeerWithoutDashboard(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	f := domainNetwork(t, ctx)
	f.startEdge(t, wildcard(t, "review.example"))
	user := f.peer.Self.UserID
	f.updatePeer(t, ctx, user, true)
	stream := through(t, ctx, f.n, f.client, f.peer, f.n.identity.IPs[0], 0, "")
	stream.echo(t, "initial stream")
	before := f.session(t).identity
	rust(t, "review_peer", "peer", before, "live", true)
	if _, err := dispatch(request{Op: "review_peer", Device: f.n.generation + 1, Peer: before}, -1); err != errClosed {
		t.Fatal("wrong device generation checked a peer")
	}

	// No review check between losing and regaining online status.
	f.updatePeer(t, ctx, user, false)
	f.updatePeer(t, ctx, user, true)
	stream.closed(t)
	rust(t, "review_peer", "peer", before, "live", false)
	stream = through(t, ctx, f.n, f.client, f.peer, f.n.identity.IPs[1], 0, "")
	stream.echo(t, "new stream")
	after := f.session(t).identity
	if after.Incarnation <= before.Incarnation {
		t.Fatal("rejoined reviewer inherited the previous incarnation")
	}
	rust(t, "review_peer", "peer", before, "live", false)
	rust(t, "review_peer", "peer", after, "live", true)
}

func TestRustControlAuthority(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	f, service, _ := serviceNetwork(t, ctx)
	f.startEdge(t, []edgeRoute{}...)
	id := f.control.Node(f.peer.Self.PublicKey).ID
	update := func(user tailcfg.UserID, online bool) { f.updatePeer(t, ctx, user, online) }
	accept := func(ip netip.Addr, same bool) {
		t.Helper()
		c, err := f.client.Dial(ctx, "tcp", netip.AddrPortFrom(ip, 443).String())
		check(t, err)
		defer c.Close()
		rust(t, "control", "same", same)
	}
	awaitLoss := func() {
		t.Helper()
		until := time.Now().Add(2 * time.Second)
		for {
			f.n.peers.Lock()
			pending := f.n.peers.control.pending(id)
			f.n.peers.Unlock()
			if pending {
				return
			}
			if time.Now().After(until) {
				t.Fatal("unobserved peer loss")
			}
			time.Sleep(10 * time.Millisecond)
		}
	}
	user := f.peer.Self.UserID
	update(user, true)
	ip4, ip6 := f.n.identity.IPs[0], f.n.identity.IPs[1]
	accept(ip4, false)
	accept(ip6, true)
	// The same online peer reaching a Service gets no dashboard authority.
	publication, err := f.n.publish(service)
	check(t, err)
	f.denyTLS(t, ctx, service.IPs[0], service.FQDN)
	check(t, f.n.withdraw(publication))
	rust(t, "recheck", "live", true)

	// No TCP traffic. A transport loss ends only this session, including
	// when the node comes back before the operator consumes the event.
	update(user, false)
	update(user, true)
	awaitLoss()
	rust(t, "recheck", "live", false)
	rust(t, "loss", "reason", transportLost)
	rust(t, "recheck", "live", false)
	accept(ip4, false)
	rust(t, "restore_control")
	accept(ip6, false)

	// Time out even the longest app grant. The protected dashboard binding
	// must keep watching a silent, paired device beyond that window.
	p := &f.n.peers
	p.Lock()
	old := time.Now().Add(-24 * time.Hour)
	p.current[id].lastSeen, p.control.peers[id].lastSeen = old, old
	p.Unlock()
	p.expire()
	rust(t, "recheck", "live", true)
	update(user+1, true)
	update(user, true)
	awaitLoss()
	rust(t, "recheck", "live", false)
	rust(t, "loss", "reason", identityLost)
	rust(t, "recheck", "live", false)
	accept(ip4, false)
	update(user+1, true)
	awaitLoss()
	if _, err := dispatch(request{Op: "close", Device: f.n.generation}, -1); err != errAuthorityGap {
		t.Fatalf("unacknowledged loss discarded at shutdown: %v", err)
	}
}
