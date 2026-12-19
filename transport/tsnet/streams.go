package main

import (
	"context"
	"io"
	"net"
	"net/netip"
	"sync"
	"time"
)

type endpoint struct {
	ctx     context.Context
	cancel  context.CancelFunc
	n       *node
	id      uint64
	service *serviceRequest // nil for the device addresses
	jobs    sync.WaitGroup
}

type metadata struct {
	Peer        peerIdentity   `json:"peer"`
	Control     *authority     `json:"control,omitempty"`
	ControlOnly bool           `json:"control_only,omitempty"`
	Source      netip.AddrPort `json:"source"`
	Destination netip.AddrPort `json:"destination"`
	// Zero only for streams received on the node itself. An explicit Service
	// publication gets a new ID and an exclusive SNI on every activation.
	Service uint64 `json:"service"`
	FQDN    string `json:"fqdn"`
}

type offer struct {
	endpoint *endpoint
	ctx      context.Context
	meta     metadata
	writer   chan delivery
	slot     *connectionSlot
}

type delivery struct {
	conn net.Conn
	peer *peerSession
}

func (n *node) listen(s *serviceRequest) (*endpoint, error) {
	ctx, cancel := context.WithCancel(n.ctx)
	e := &endpoint{ctx: ctx, cancel: cancel, n: n, service: s}
	ips := n.identity.IPs
	if s != nil {
		ips = s.IPs
		e.id = generation.Add(1)
	}
	var listeners []net.Listener
	for _, ip := range ips {
		ln, err := n.server.Listen("tcp", netip.AddrPortFrom(ip, 443).String())
		if err != nil {
			for _, l := range listeners {
				l.Close()
			}
			cancel()
			return nil, errPublisher
		}
		listeners = append(listeners, ln)
	}
	for i, ln := range listeners {
		context.AfterFunc(ctx, func() { ln.Close() })
		e.jobs.Go(func() { e.serve(ln, netip.AddrPortFrom(ips[i], 443)) })
	}
	return e, nil
}

func (e *endpoint) stop() bool {
	e.cancel()
	done := make(chan struct{})
	go func() { e.jobs.Wait(); close(done) }()
	select {
	case <-done:
		return true
	case <-time.After(2 * time.Second):
		return false
	}
}

func (e *endpoint) serve(ln net.Listener, dst netip.AddrPort) {
	defer e.cancel()
	for {
		c, err := ln.Accept()
		if err != nil {
			return
		}
		if c.LocalAddr() == nil || c.RemoteAddr() == nil || c.LocalAddr().String() != dst.String() {
			c.Close()
			continue
		}
		src, err := netip.ParseAddrPort(c.RemoteAddr().String())
		if err != nil || src.Port() == 0 || !validIP(src.Addr()) {
			c.Close()
			continue
		}
		slot := e.n.slots.offer(src.Addr())
		if slot == nil {
			c.Close()
			continue
		}
		e.jobs.Go(func() {
			defer e.n.slots.release(slot)
			defer c.Close()
			e.receive(c, src, dst, slot)
		})
	}
}

func (e *endpoint) peer(src, dst netip.AddrPort) (*peerSession, error) {
	ctx, cancel := context.WithTimeout(e.ctx, time.Second)
	defer cancel()
	who, err := e.n.client.WhoIsForIP(ctx, src.String(), dst.Addr())
	if err != nil && e.ctx.Err() != nil {
		return nil, errClosed
	}
	return e.n.peers.verify(who, src.Addr())
}

func (e *endpoint) receive(c net.Conn, src, dst netip.AddrPort, slot *connectionSlot) {
	meta := metadata{Source: src, Destination: dst, Service: e.id}
	if e.service != nil {
		meta.FQDN = e.service.FQDN
	}
	ctx, cancel := context.WithTimeout(e.ctx, 2*time.Second)
	defer cancel()
	o := offer{e, ctx, meta, make(chan delivery), slot}
	select {
	case e.n.accepted <- o:
	case <-ctx.Done():
		return
	}
	select {
	case rust, ok := <-o.writer:
		if !ok {
			return
		}
		cancel()
		defer rust.conn.Close()
		if e.ctx.Err() != nil {
			return
		}
		e.transfer(c, rust.conn, meta, rust.peer)
	case <-ctx.Done():
		return
	}
}

// Both copies are interrupted even when the peer or Rust has stopped reading.
// Neither a disconnect nor a cancelled stream waits for another body poll.
func (e *endpoint) transfer(c, rust net.Conn, m metadata, peer *peerSession) {
	done := make(chan struct{}, 2)
	copyTo := func(dst, src net.Conn) {
		_, _ = io.Copy(dst, src)
		done <- struct{}{}
	}
	go copyTo(rust, c)
	go copyTo(c, rust)
	ticker := time.NewTicker(time.Second)
	defer ticker.Stop()
	completed := 0
loop:
	for {
		select {
		case <-done:
			completed++
			break loop
		case <-e.ctx.Done():
			break loop
		case <-peer.lost:
			break loop
		case <-ticker.C:
			if got, err := e.peer(m.Source, m.Destination); err != nil || got != peer {
				break loop
			}
		}
	}
	c.Close()
	rust.Close()
	for completed < 2 {
		<-done
		completed++
	}
}

// The caller gives us one end of a private socket pair. Only encrypted TLS
// bytes cross it. The Rust edge receives metadata through the separate ABI.
func (n *node) take(ctx context.Context, rust net.Conn) (metadata, error) {
	select {
	case <-ctx.Done():
		if n.ctx.Err() != nil {
			return metadata{}, errClosed
		}
		return metadata{}, errIdle
	case <-n.ctx.Done():
		return metadata{}, errClosed
	case o := <-n.accepted:
		defer close(o.writer) // release refused offers without waiting for their deadline
		st, err := n.status(ctx)
		if err != nil {
			return metadata{}, err
		}
		if s := o.endpoint.service; s != nil && s.approved(st) != nil {
			o.endpoint.cancel()
			return metadata{}, errIdle
		}
		peer, err := o.endpoint.peer(o.meta.Source, o.meta.Destination)
		if err != nil || o.ctx.Err() != nil {
			return metadata{}, errIdle
		}
		o.meta.Peer = peer.identity
		monitored := false
		if n.policy.Dashboard && o.endpoint.service == nil {
			o.meta.Control, monitored = n.peers.controlFor(peer)
		}
		if !n.slots.verify(o.slot, peer.identity, monitored) {
			return metadata{}, errIdle
		}
		o.meta.ControlOnly = o.slot.controlOnly
		select {
		case o.writer <- delivery{rust, peer}:
			return o.meta, nil
		case <-peer.lost:
			return metadata{}, errIdle
		case <-o.ctx.Done():
			return metadata{}, errIdle
		case <-ctx.Done():
			return metadata{}, errIdle
		}
	}
}
