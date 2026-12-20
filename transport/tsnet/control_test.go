package main

import (
	"context"
	"net/netip"
	"testing"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn"
	"tailscale.com/tailcfg"
	"tailscale.com/types/key"
)

func TestControlAuthorityLoss(t *testing.T) {
	n := node{ctx: context.Background(), policy: config{Dashboard: true}}
	b := &n.peers
	src := netip.MustParseAddr("100.64.1.4")
	p := tailcfg.Node{ID: 13, Key: key.NewNode().Public(), User: 3, StableID: "user-node",
		Hostinfo: (&tailcfg.Hostinfo{}).View(), Online: new(true),
		Addresses: []netip.Prefix{netip.PrefixFrom(src, 32)}}
	who := &apitype.WhoIsResponse{Node: &p, UserProfile: &tailcfg.UserProfile{ID: p.User}}
	verify := func() *authority {
		t.Helper()
		peer, err := b.verify(who, src)
		check(t, err)
		proof, _ := b.controlFor(peer)
		return proof
	}
	proof := verify()
	b.control.peers[p.ID].watched = true
	for _, bad := range []func(*authority){
		func(a *authority) { a.Binding.User++ },
		func(a *authority) { a.Binding.ID++ },
		func(a *authority) { a.Binding.Node = "wrong" },
		func(a *authority) { a.Epoch++ },
	} {
		a := *proof
		bad(&a)
		if n.recheck(request{Authority: a}) != errPeer {
			t.Fatal("unverified terminal approval")
		}
	}
	src = netip.MustParseAddr("100.64.1.5")
	p.Addresses = []netip.Prefix{netip.PrefixFrom(src, 32)}
	if *verify() != *proof {
		t.Fatal("address change lost dashboard session")
	}
	// A rekey loses the session. A removal while offline then requires
	// durable revocation, even if both precede the next read.
	p.Key = key.NewNode().Public()
	if verify() != nil {
		t.Fatal("rekey reused a session before acknowledgement")
	}
	b.observe(ipn.Notify{PeersRemoved: []tailcfg.NodeID{p.ID}})
	if len(b.control.queue) != 2 || b.control.queue[0].Reason != transportLost ||
		b.control.queue[1].Reason != identityLost {
		t.Fatal("lost revocation while offline")
	}
	if _, err := n.controlEvent(request{Op: "acknowledge", Ticket: b.control.queue[1].Ticket}); err != errInvalid {
		t.Fatal("out-of-order acknowledgement")
	}
	for len(b.control.queue) > 0 {
		if verify() != nil {
			t.Fatal("authority returned with events pending")
		}
		_, err := n.controlEvent(request{Op: "acknowledge", Ticket: b.control.queue[0].Ticket})
		check(t, err)
	}
	fresh := verify()
	if fresh == nil || fresh.Epoch == proof.Epoch {
		t.Fatal("missing fresh dashboard authority")
	}
	b.control.peers[p.ID].watched = true
	restricted := p
	restricted.UnsignedPeerAPIOnly = true
	b.observe(ipn.Notify{PeersChanged: []*tailcfg.Node{&restricted}})
	b.observe(ipn.Notify{PeersChanged: []*tailcfg.Node{&p}})
	if len(b.control.queue) != 1 || b.control.queue[0].Reason != identityLost ||
		b.control.queue[0].Authority != *fresh || verify() != nil {
		t.Fatal("peer API restriction must invalidate the watched dashboard binding")
	}
}

func TestControlGap(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	n := node{ctx: ctx}
	if _, err := n.controlEvent(request{Op: "loss"}); err != errPolicy || n.recheck(request{}) != errPolicy {
		t.Fatal("disabled dashboard allowed control")
	}
	n.policy.Dashboard = true
	c := &n.peers.control
	for id := tailcfg.NodeID(1); id <= maxLosses+1; id++ {
		w := c.add(controlBinding{id, "node", 4})
		w.watched = true
		c.lose(id, identityLost)
	}
	if len(c.queue) != maxLosses || !c.gap {
		t.Fatal("unbounded or silent authority overflow")
	}
	for _, op := range []string{"loss", "acknowledge", "forget_control"} {
		if _, err := n.controlEvent(request{Op: op}); err != errAuthorityGap {
			t.Fatal("continued after losing event history")
		}
	}
	if n.recheck(request{}) != errAuthorityGap {
		t.Fatal("terminal recheck survived event loss")
	}
	cancel()
	n.peers.control = controlBook{}
	if _, err := n.controlEvent(request{Op: "loss"}); err != errAuthorityGap {
		t.Fatal("stopped device reported an empty feed")
	}
}
