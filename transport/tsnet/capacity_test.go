package main

import (
	"fmt"
	"net/netip"
	"testing"

	"tailscale.com/tailcfg"
)

func (b *connectionBudget) used() int {
	b.Lock()
	defer b.Unlock()
	return len(b.open)
}

func TestPendingOffersBoundedBeforeVerification(t *testing.T) {
	var b connectionBudget
	addr := netip.MustParseAddr("100.66.0.1")
	var offers []*connectionSlot
	for i := range maxOffers {
		if i == offersPerSource && b.offer(addr) != nil {
			t.Fatal("single source exhausted other peers' pending offers")
		}
		if i >= offersPerSource {
			addr = addr.Next()
		}
		s := b.offer(addr)
		if s == nil {
			t.Fatal("independent offer refused")
		}
		offers = append(offers, s)
	}
	if b.offer(addr.Next()) != nil {
		t.Fatal("pending work exceeded process budget")
	}
	for _, s := range offers {
		b.release(s)
	}
	if b.used() != 0 || b.verify(offers[0], peerIdentity{"stale", 1, 1}, true) {
		t.Fatal("released offer retained capacity")
	}
}

func TestVerifiedTransferBudgets(t *testing.T) {
	var b connectionBudget
	verified := func(node, user int, monitored, expected bool) {
		t.Helper()
		s := b.offer(netip.MustParseAddr("100.65.0.5"))
		if s == nil {
			t.Fatal("unavailable verification budget")
		}
		peer := peerIdentity{
			Node: tailcfg.StableNodeID(fmt.Sprintf("peer-%d", node)),
			User: tailcfg.UserID(user), Incarnation: generation.Add(1),
		}
		if b.verify(s, peer, monitored) != expected || s.controlOnly != (monitored && expected) {
			t.Fatal("wrong verified or dashboard budget")
		}
		if expected {
			t.Cleanup(func() { b.release(s) })
		} else {
			b.release(s)
		}
	}
	for range ordinaryLimit.node {
		verified(1, 1, false, true)
	}
	verified(1, 2, false, false)
	for range ordinaryLimit.user - ordinaryLimit.node {
		verified(2, 1, false, true)
	}
	verified(3, 1, false, false)
	for i := range ordinaryLimit.all - ordinaryLimit.user {
		verified(i+10, i+10, false, true)
	}
	verified(500, 500, false, false)
	for range reservedLimit.node {
		verified(501, 501, true, true)
	}
	verified(501, 502, true, false)
	for i := range reservedLimit.all - reservedLimit.node {
		verified(i+600, i+600, true, true)
	}
	verified(800, 800, true, false)
}
