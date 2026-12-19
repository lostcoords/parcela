package main

import (
	"net/netip"
	"slices"
	"sync"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn"
	"tailscale.com/tailcfg"
	"tailscale.com/types/key"
)

// A browser may outlive all of its TCP connections. Keep watching every
// admitted peer until even a maximum-duration idle grant would have expired.
// Returning with the same stable IDs never restores an old incarnation.
type peerBook struct {
	sync.Mutex
	current map[tailcfg.NodeID]*peerSession
}

type peerSession struct {
	identity peerIdentity
	key      key.NodePublic
	addrs    []netip.Prefix
	expires  time.Time
	lastSeen time.Time
	lost     chan struct{}
}

func (s *peerSession) expired() bool {
	return !s.expires.IsZero() && !time.Now().Before(s.expires) || time.Since(s.lastSeen) > 12*time.Hour
}

func (s *peerSession) matches(p *tailcfg.Node) bool {
	return !s.expired() && eligiblePeer(p) && s.identity.Node == p.StableID &&
		s.identity.User == p.User && s.key == p.Key && slices.Equal(s.addrs, p.Addresses)
}

func (b *peerBook) remove(id tailcfg.NodeID) {
	if old := b.current[id]; old != nil {
		delete(b.current, id)
		close(old.lost)
	}
}

func (b *peerBook) verify(who *apitype.WhoIsResponse, src netip.Addr) (*peerSession, error) {
	b.Lock()
	defer b.Unlock()
	source := netip.PrefixFrom(src, src.BitLen())
	proof, err := peerFor(who, src)
	if err != nil || who.Node.ID == 0 || who.Node.Key.IsZero() {
		// A failed live lookup also invalidates the peer's idle approvals.
		for id, old := range b.current {
			if slices.Contains(old.addrs, source) {
				b.remove(id)
			}
		}
		return nil, errPeer
	}
	p := who.Node
	if s := b.current[p.ID]; s != nil && s.matches(p) {
		s.lastSeen, s.expires = time.Now(), p.KeyExpiry
		return s, nil
	}
	// A replacement that inherits a peer address must not leave the old
	// identity reusable, even if we see WhoIs before the removal event.
	for id, old := range b.current {
		if id == p.ID || old.identity.Node == p.StableID || slices.Contains(old.addrs, source) {
			b.remove(id)
		}
	}
	if len(b.current) >= 4096 {
		return nil, errBusy
	}
	if b.current == nil {
		b.current = make(map[tailcfg.NodeID]*peerSession)
	}
	proof.Incarnation = generation.Add(1)
	s := &peerSession{identity: proof, key: p.Key, addrs: slices.Clone(p.Addresses),
		expires: p.KeyExpiry, lastSeen: time.Now(), lost: make(chan struct{})}
	b.current[p.ID] = s
	return s, nil
}

func (b *peerBook) observe(update ipn.Notify) {
	b.Lock()
	defer b.Unlock()
	for _, id := range update.PeersRemoved {
		b.remove(id)
	}
	for _, p := range update.PeersChanged {
		if s := b.current[p.ID]; s != nil {
			if !s.matches(p) {
				b.remove(p.ID)
			} else {
				s.expires = p.KeyExpiry
			}
		}
	}
}

func (b *peerBook) expire() {
	b.Lock()
	defer b.Unlock()
	for id, s := range b.current {
		if s.expired() {
			b.remove(id)
		}
	}
}

// Subscribe before accepting the first stream. The SDK delivers removals
// and full peer updates, including changes between two polling intervals.
// It disconnects a lagging subscriber. A gap invalidates the whole device.
func (n *node) watchPeers() error {
	timer := time.AfterFunc(time.Second, n.cancel)
	defer timer.Stop()
	watcher, err := n.client.WatchIPNBus(n.ctx, ipn.NotifyInitialState|ipn.NotifyPeerChanges)
	if err != nil {
		return errIdentity
	}
	go func() {
		defer watcher.Close()
		defer n.cancel()
		for {
			update, err := watcher.Next()
			if err != nil || update.Suspended {
				return
			}
			n.peers.observe(update)
		}
	}()
	return nil
}
