package main

import (
	"crypto/rand"
	"encoding/binary"
	"fmt"
)

type binding struct {
	ID   uint64 `json:"id"`
	Node string `json:"node"`
	User uint64 `json:"user"`
}

type authority struct {
	Binding     binding `json:"binding"`
	Incarnation uint64  `json:"incarnation"`
}

type loss struct {
	Ticket    uint64    `json:"ticket"`
	Authority authority `json:"authority"`
	Reason    string    `json:"reason"`
}

type reviewIdentity struct {
	Node        string
	User        uint64
	Incarnation uint64
}

// This is independent of dashboard pairing, like the SDK peer book.
func (d *device) reviewPeer(id reviewIdentity) result {
	for _, p := range d.peers {
		b := p.proof.Binding
		if (reviewIdentity{b.Node, b.User, p.epoch}) == id && p.available() {
			return result{}
		}
	}
	return fail("policy_denied")
}

type signals struct {
	offline, identity, rekey bool
}

type peer struct {
	proof   authority
	epoch   uint64
	watched bool
	pending string
	flags   signals
}

// New process, peer incarnation and publication handles must never be zero.
func nonce() uint64 {
	var b [8]byte
	rand.Read(b[:])
	return binary.LittleEndian.Uint64(b[:]) | 1
}

func newPeer(i int) *peer {
	b := binding{uint64(100 + i), fmt.Sprintf("vm-peer-%d", i), uint64(200 + i)}
	return &peer{proof: authority{b, nonce()}, epoch: 1}
}

func (p *peer) available() bool {
	return !p.flags.offline && !p.flags.identity && p.pending == ""
}

// A held rekey flag models a single change of node key. Identity loss
// supersedes transport loss even while its first ticket awaits consumption.
func (d *device) observe(p *peer, flags signals) {
	old := p.flags
	p.flags = flags
	reason := "transport_lost"
	if flags.identity && !old.identity {
		reason = "identity_lost"
	} else if !(flags.offline && !old.offline || flags.rekey && !old.rekey) {
		return
	}
	if p.pending == "identity_lost" || p.pending == reason {
		return
	}
	for b := range d.live {
		if b.peer == p {
			b.close()
		}
	}
	p.epoch++
	if !p.watched {
		p.proof.Incarnation = nonce()
		return
	}
	// Three fixed peers, at most two events per peer before acknowledgement.
	d.queue = append(d.queue, loss{nonce(), p.proof, reason})
	p.pending = reason
}

func (d *device) control(req request) result {
	if !d.config.Dashboard {
		return fail("policy_denied")
	}
	target := req.Binding
	switch req.Op {
	case "loss":
		if len(d.queue) == 0 {
			return result{}
		}
		return result{"loss": d.queue[0]}
	case "acknowledge":
		if len(d.queue) == 0 || d.queue[0].Ticket != req.Ticket {
			return fail("invalid_request")
		}
		evt := d.queue[0]
		d.queue = d.queue[1:]
		p := d.peers[evt.Authority.Binding.ID-101]
		if p.pending == evt.Reason {
			p.pending = ""
			p.watched = evt.Reason == "transport_lost"
			p.proof.Incarnation = nonce()
		}
		return result{}
	case "recheck":
		target = req.Authority.Binding
	}
	for _, p := range d.peers {
		if p.proof.Binding != target {
			continue
		}
		switch req.Op {
		case "forget_control":
			if p.pending != "" || !p.watched {
				return fail("binding_changed")
			}
			p.watched = false
			p.proof.Incarnation = nonce()
			return result{}
		case "restore_control":
			if p.watched {
				return fail("binding_changed")
			}
			p.watched = true
			flags := p.flags
			p.flags = signals{rekey: flags.rekey}
			d.observe(p, flags)
		case "recheck":
			if p.proof != req.Authority {
				return fail("peer_denied")
			}
		}
		if !p.available() {
			return fail("peer_denied")
		}
		p.watched = true
		return result{}
	}
	return fail("binding_changed")
}
