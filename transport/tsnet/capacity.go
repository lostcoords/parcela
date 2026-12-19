package main

import (
	"net/netip"
	"sync"
)

const (
	maxOffers       = 48
	offersPerSource = 8
)

// Offers and verified transfers have separate budgets. A stalled lookup or
// a queue of offers cannot borrow the slots reserved for dashboard traffic.
type connectionBudget struct {
	sync.Mutex
	open map[*connectionSlot]struct{}
}

type connectionSlot struct {
	source      netip.Addr
	peer        peerIdentity // empty until the embedded SDK authenticates it
	controlOnly bool
}

// Check the original address before allocating a worker. The sets are small
// and bounded, so no counters or identity keys outlive their connections.
func (b *connectionBudget) offer(source netip.Addr) *connectionSlot {
	b.Lock()
	defer b.Unlock()
	pending, same := 0, 0
	for s := range b.open {
		if s.peer.Node == "" {
			pending++
			if s.source == source {
				same++
			}
		}
	}
	if pending >= maxOffers || same >= offersPerSource {
		return nil
	}
	if b.open == nil {
		b.open = make(map[*connectionSlot]struct{})
	}
	s := &connectionSlot{source: source}
	b.open[s] = struct{}{}
	return s
}

type counts struct{ all, node, user int }

var (
	ordinaryLimit = counts{112, 24, 32}
	reservedLimit = counts{16, 4, 6}
)

func (c counts) full(limit counts) bool {
	return c.all >= limit.all || c.node >= limit.node || c.user >= limit.user
}

// Count the stable node and user independently across Services, address
// families, reconnects and changes of incarnation. Only a monitored peer on
// the verified device listener can use overflow, exclusively for control SNI.
func (b *connectionBudget) verify(s *connectionSlot, peer peerIdentity, monitored bool) bool {
	b.Lock()
	defer b.Unlock()
	if _, ok := b.open[s]; !ok || s.peer.Node != "" {
		return false
	}
	var ordinary, reserved counts
	for active := range b.open {
		if active.peer.Node == "" {
			continue
		}
		c := &ordinary
		if active.controlOnly {
			c = &reserved
		}
		c.all++
		if active.peer.Node == peer.Node {
			c.node++
		}
		if active.peer.User == peer.User {
			c.user++
		}
	}
	if ordinary.full(ordinaryLimit) {
		if !monitored || reserved.full(reservedLimit) {
			return false
		}
		s.controlOnly = true
	}
	s.peer = peer
	return true
}

func (b *connectionBudget) release(s *connectionSlot) {
	b.Lock()
	defer b.Unlock()
	delete(b.open, s)
}
