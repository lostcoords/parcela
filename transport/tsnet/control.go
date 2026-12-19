package main

import (
	"context"
	"crypto/rand"
	"encoding/binary"
	"errors"
	"time"

	"tailscale.com/tailcfg"
	"tailscale.com/types/key"
)

// The operator scopes this protected record to the pinned device and tailnet.
// The local SDK needs the numeric ID for PeerByID after a cold restart.
type controlBinding struct {
	ID   tailcfg.NodeID       `json:"id"`
	Node tailcfg.StableNodeID `json:"node"`
	User tailcfg.UserID       `json:"user"`
}

type authority struct {
	Binding controlBinding `json:"binding"`
	Epoch   uint64         `json:"incarnation"`
}

// An old event or terminal proof must not collide with the first counter
// value after a process restart. These IDs are independent of agent sessions.
func controlID() uint64 {
	var buf [8]byte
	for {
		rand.Read(buf[:])
		if id := binary.NativeEndian.Uint64(buf[:]); id != 0 {
			return id
		}
	}
}

type lossReason string

const (
	transportLost lossReason = "transport_lost"
	identityLost  lossReason = "identity_lost"
	maxLosses                = 256
)

var errAuthorityGap = errors.New("authority_gap")

type controlLoss struct {
	Ticket    uint64     `json:"ticket"`
	Authority authority  `json:"authority"`
	Reason    lossReason `json:"reason"`
}

type controlWatch struct {
	proof    authority
	key      key.NodePublic
	expires  time.Time
	lastSeen time.Time
	watched  bool
	loss     lossReason
}

// Guarded by peerBook's mutex so a peer update cannot slip between app
// verification and dashboard registration. Neither an HTTP disconnect nor
// a new source address changes the authority of a still verified node.
type controlBook struct {
	peers map[tailcfg.NodeID]*controlWatch
	queue []controlLoss
	gap   bool
}

func (b *controlBook) add(binding controlBinding) *controlWatch {
	if b.gap || len(b.peers) >= maxPeers {
		return nil
	}
	if b.peers == nil {
		b.peers = make(map[tailcfg.NodeID]*controlWatch)
	}
	w := &controlWatch{proof: authority{binding, controlID()}, lastSeen: time.Now()}
	b.peers[binding.ID] = w
	return w
}

// Keep watching an offline peer. A later identity change must still retire
// the durable binding, even after a previously reported transport loss.
func (b *controlBook) lose(id tailcfg.NodeID, reason lossReason) {
	w := b.peers[id]
	if w == nil || w.loss == identityLost || w.loss == reason {
		return
	}
	if !w.watched {
		delete(b.peers, id)
		return
	}
	w.loss = reason
	if len(b.queue) == maxLosses {
		b.gap = true
		return
	}
	b.queue = append(b.queue, controlLoss{controlID(), w.proof, reason})
}

func (b controlBinding) matches(p *tailcfg.Node) bool {
	return eligiblePeer(p) && b.ID == p.ID && b.Node == p.StableID && b.User == p.User
}

func online(p *tailcfg.Node) bool {
	return p.Online != nil && *p.Online && !p.Key.IsZero()
}

func (w *controlWatch) expired() bool {
	return !w.expires.IsZero() && !time.Now().Before(w.expires)
}

func (b *controlBook) observe(p *tailcfg.Node) {
	w := b.peers[p.ID]
	if w == nil {
		return
	}
	if !w.proof.Binding.matches(p) || w.expired() {
		b.lose(p.ID, identityLost)
		return
	}
	if !online(p) || !w.key.IsZero() && w.key != p.Key {
		b.lose(p.ID, transportLost)
	}
	w.expires = p.KeyExpiry
}

func (b *controlBook) expire() {
	for id, w := range b.peers {
		if w.expired() {
			b.lose(id, identityLost)
		} else if !w.watched && time.Since(w.lastSeen) > 12*time.Hour {
			delete(b.peers, id)
		}
	}
}

func (b *controlBook) pending(id tailcfg.NodeID) bool {
	for _, loss := range b.queue {
		if loss.Authority.Binding.ID == id {
			return true
		}
	}
	return false
}

// A shutdown with unconsumed events or an unexpected interruption while
// monitoring a binding cannot be recorded as a clean coordinator stop.
func (p *peerBook) reconciled(orderly bool) bool {
	p.Lock()
	defer p.Unlock()
	if p.control.gap || len(p.control.queue) != 0 {
		return false
	}
	if !orderly {
		for _, w := range p.control.peers {
			if w.watched {
				return false
			}
		}
	}
	return true
}

// Only the verified device listener can mint an epoch. No HTTP input, saved
// record or terminal request can reconstitute one.
func (b *peerBook) controlFor(s *peerSession) (*authority, bool) {
	b.Lock()
	defer b.Unlock()
	id := s.id
	c := &b.control
	if c.gap || b.current[id] != s || !s.online || s.expired() || c.pending(id) {
		return nil, false
	}
	binding := controlBinding{id, s.identity.Node, s.identity.User}
	w := c.peers[id]
	if w == nil {
		w = c.add(binding)
		if w == nil {
			return nil, false
		}
	}
	if w.proof.Binding != binding || w.loss == identityLost {
		return nil, false
	}
	if w.loss == transportLost {
		w.proof.Epoch = controlID()
		w.loss = ""
	}
	w.lastSeen, w.key, w.expires = time.Now(), s.key, s.expires
	proof := w.proof
	return &proof, w.watched
}

// Acknowledgement follows the coordinator's durable commit. Reading alone
// never removes an event. Only the exact oldest ticket can advance the queue.
func (n *node) controlEvent(req request) (result, error) {
	n.peers.Lock()
	defer n.peers.Unlock()
	c := &n.peers.control
	if !n.policy.Dashboard {
		return result{}, errPolicy
	}
	if n.ctx.Err() != nil || c.gap {
		return result{}, errAuthorityGap
	}
	switch req.Op {
	case "loss":
		if len(c.queue) == 0 {
			return result{}, nil
		}
		loss := c.queue[0]
		return result{Loss: &loss}, nil
	case "acknowledge":
		if len(c.queue) == 0 || req.Ticket != c.queue[0].Ticket {
			return result{}, errInvalid
		}
		if loss := c.queue[0]; loss.Reason == identityLost {
			delete(c.peers, loss.Authority.Binding.ID)
		}
		c.queue = c.queue[1:]
	case "forget_control":
		b := req.Binding
		if w := c.peers[b.ID]; w == nil || w.proof.Binding != b || c.pending(b.ID) {
			return result{}, errBinding
		}
		delete(c.peers, b.ID)
	}
	return result{}, nil
}

func (p *peerBook) arm(req request) (authority, error) {
	c := &p.control
	p.Lock()
	defer p.Unlock()
	if c.gap {
		return authority{}, errAuthorityGap
	}
	a := req.Authority
	if req.Op == "restore_control" {
		b := req.Binding
		if b.ID <= 0 || b.Node == "" || b.User <= 0 {
			return authority{}, errBinding
		}
		w := c.peers[b.ID]
		if w == nil {
			w = c.add(b)
			if w == nil {
				return authority{}, errBusy
			}
		} else if w.watched || w.proof.Binding != b {
			return authority{}, errBinding
		}
		a = w.proof
	}
	w := c.peers[a.Binding.ID]
	if w == nil || w.proof != a || w.loss != "" {
		return authority{}, errPeer
	}
	w.watched = true
	return a, nil
}

// Independent lookups verify the current numeric node and the owner of its
// WireGuard key. A changed owner in either reply invalidates the binding.
func (n *node) lookupControl(b controlBinding) (*tailcfg.Node, lossReason) {
	ctx, cancel := context.WithTimeout(n.ctx, time.Second)
	defer cancel()
	if _, err := n.status(ctx); err != nil {
		return nil, transportLost
	}
	p, err := n.client.PeerByID(ctx, b.ID)
	if err != nil || p == nil {
		return nil, transportLost
	}
	if !b.matches(p) {
		return nil, identityLost
	}
	if !online(p) {
		return nil, transportLost
	}
	who, err := n.client.WhoIsNodeKey(ctx, p.Key)
	if err != nil || who == nil || who.Node == nil {
		return nil, transportLost
	}
	if !b.matches(who.Node) || who.UserProfile == nil || who.UserProfile.ID != b.User {
		return nil, identityLost
	}
	if who.Node.Key != p.Key || ctx.Err() != nil {
		return nil, transportLost
	}
	return who.Node, ""
}

// No event lock is held over I/O. The watcher can invalidate this exact
// incarnation before, during or after either of the SDK lookups.
func (n *node) recheck(req request) error {
	if !n.policy.Dashboard {
		return errPolicy
	}
	if n.ctx.Err() != nil {
		return errAuthorityGap
	}
	p := &n.peers
	a, err := p.arm(req)
	if err != nil {
		return err
	}
	peer, reason := n.lookupControl(a.Binding)
	p.Lock()
	defer p.Unlock()
	c := &p.control
	if n.ctx.Err() != nil || c.gap {
		return errAuthorityGap
	}
	id := a.Binding.ID
	w := c.peers[id]
	if w == nil || w.proof != a {
		return errPeer
	}
	if reason != "" {
		c.lose(id, reason)
		return errPeer
	}
	c.observe(peer)
	if w.loss != "" {
		return errPeer
	}
	w.key = peer.Key
	return nil
}
