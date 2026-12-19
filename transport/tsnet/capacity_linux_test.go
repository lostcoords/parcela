//go:build synthetic && rustedge

package main

import (
	"context"
	"crypto/tls"
	"fmt"
	"io"
	"net"
	"net/netip"
	"testing"
	"time"
)

func TestRustDashboardDuringSaturation(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 60*time.Second)
	defer cancel()
	f, service, _ := serviceNetwork(t, ctx)
	var visitors []testNetwork
	for i := 0; i*ordinaryLimit.node < ordinaryLimit.all; i++ {
		other := f
		other.client, other.peer = startTestNode(t, ctx, f.control, fmt.Sprintf("visitor-%d", i), uint16(32481+i))
		visitors = append(visitors, other)
	}
	owner := f.control.Node(f.peer.Self.PublicKey)
	owner.Online = new(true)
	f.control.UpdateNode(owner)
	for {
		p, err := f.n.client.PeerByID(ctx, owner.ID)
		check(t, err)
		if online(p) {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	ip4, ip6 := f.n.identity.IPs[0], f.n.identity.IPs[1]
	cachedCertificate(t, f.n, 0, f.n.identity.FQDN)
	pub, err := f.n.publish(service)
	check(t, err)
	f.startEdge(t, []edgeRoute{}...)
	dial := func(visitor testNetwork, ip netip.Addr, command string, fields ...any) net.Conn {
		t.Helper()
		c, err := visitor.client.Dial(ctx, "tcp", netip.AddrPortFrom(ip, 443).String())
		check(t, err)
		t.Cleanup(func() { c.Close() })
		rust(t, command, fields...)
		return c
	}
	c := dial(f, ip4, "control", "same", false)
	check(t, c.Close())
	for f.n.slots.used() != 0 {
		check(t, ctx.Err())
		time.Sleep(time.Millisecond)
	}

	// Leave real tsnet connections waiting for ClientHello in Rust, up to
	// each visitor's limit across both address families and then globally.
	for i := range ordinaryLimit.all {
		visitor := visitors[i/ordinaryLimit.node]
		dial(visitor, f.n.identity.IPs[i%2], "device_probe", "owner", false)
		if i+1 == ordinaryLimit.node {
			dial(visitor, ip4, "refused")
		}
	}
	// Even the watched peer cannot use reserved slots on a Service VIP.
	dial(f, service.IPs[0], "refused")
	raw := dial(f, ip6, "device_probe", "owner", true)
	client := tls.Client(raw, &tls.Config{ServerName: f.n.identity.FQDN, NextProtos: []string{"http/1.1"}})
	check(t, client.HandshakeContext(ctx))
	check(t, client.SetReadDeadline(time.Now().Add(2*time.Second)))
	var data [7]byte
	_, err = io.ReadFull(client, data[:])
	check(t, err)
	if string(data[:]) != "control" {
		t.Fatal("owner did not reach the dashboard TLS callback")
	}
	if used := f.n.slots.used(); used < ordinaryLimit.all {
		t.Fatalf("ordinary slots drained during the owner probe: %d", used)
	}
	check(t, f.n.withdraw(pub))
	rust(t, "recheck", "live", true)
}
