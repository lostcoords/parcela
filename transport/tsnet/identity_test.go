package main

import (
	"bytes"
	"context"
	_ "embed"
	"encoding/json"
	"net/netip"
	"testing"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/tailcfg/nodecap"
	"tailscale.com/types/key"
	"tailscale.com/types/views"
)

const fixtureName = "parcela-abcdefghijklmnop"

func testStatus() *ipnstate.Status {
	tags := views.SliceOf([]string{"tag:host"})
	return &ipnstate.Status{
		HaveNodeKey: true, BackendState: "Running",
		Self:           &ipnstate.PeerStatus{ID: "device", DNSName: fixtureName + "-1.tail-test.ts.net.", InNetworkMap: true, Online: true, Tags: &tags},
		TailscaleIPs:   []netip.Addr{netip.MustParseAddr("fd7a:115c:a1e0::1"), netip.MustParseAddr("100.65.1.1")},
		CurrentTailnet: &ipnstate.TailnetStatus{StableID: "net", MagicDNSSuffix: "tail-test.ts.net", MagicDNSEnabled: true},
	}
}

func TestPinInstalledIdentity(t *testing.T) {
	s := testStatus()
	expected, err := identify(s, fixtureName)
	check(t, err)
	if !expected.IPs[0].Is4() || expected.FQDN != fixtureName+"-1.tail-test.ts.net" {
		t.Fatal("lost verified address or DNS collision suffix")
	}
	past := time.Now().Add(-time.Minute)
	for _, mutate := range []func(*ipnstate.Status){
		func(st *ipnstate.Status) { st.Self.ID = "other" },
		func(st *ipnstate.Status) { st.TUN = true },
		func(st *ipnstate.Status) { st.Self.Online = false },
		func(st *ipnstate.Status) { st.Self.Expired = true },
		func(st *ipnstate.Status) { st.Self.KeyExpiry = &past },
		func(st *ipnstate.Status) { st.CurrentTailnet.StableID = "other" },
		func(st *ipnstate.Status) { st.Self.DNSName = fixtureName + ".tail-test.ts.net." },
		func(st *ipnstate.Status) { st.TailscaleIPs = st.TailscaleIPs[:1] },
		func(st *ipnstate.Status) { st.ExitNodeStatus = &ipnstate.ExitNodeStatus{} },
	} {
		st := testStatus()
		mutate(st)
		if got, err := identify(st, fixtureName); err == nil && expected.matches(got) {
			t.Fatal("inherited device after identity loss")
		}
	}
	for _, ip := range []string{"127.0.0.1", "100.100.100.100", "::ffff:100.64.1.2", "fd7a:115c:a1e0::53", "0.0.0.0", "2001:db8::1"} {
		s.TailscaleIPs = []netip.Addr{netip.MustParseAddr(ip)}
		if _, err := identify(s, fixtureName); err == nil {
			t.Fatalf("accepted address %s", ip)
		}
	}
}

func TestPeerRequiresExactUserOwnedNode(t *testing.T) {
	src := netip.MustParseAddr("100.64.1.4")
	// WhoIs returns a peer. The control plane omits the local machine's
	// approval flag in a real peer record.
	peer := tailcfg.Node{ID: 13, Key: key.NewNode().Public(), User: 3, StableID: "user-node",
		Hostinfo: (&tailcfg.Hostinfo{}).View(), Addresses: []netip.Prefix{netip.PrefixFrom(src, 32)}}
	who := &apitype.WhoIsResponse{Node: &peer, UserProfile: &tailcfg.UserProfile{ID: 3}}
	if id, err := peerFor(who, src); err != nil || id.User != 3 || id.Node != "user-node" {
		t.Fatal("user identity lost")
	}
	for _, mutate := range []func(*tailcfg.Node){
		func(n *tailcfg.Node) { n.Sharer = 5 },
		func(n *tailcfg.Node) { n.User = 7 },
		func(n *tailcfg.Node) { n.Expired = true },
		func(n *tailcfg.Node) { n.KeyExpiry = time.Now().Add(-time.Second) },
		func(n *tailcfg.Node) { n.Hostinfo = (&tailcfg.Hostinfo{ShareeNode: true}).View() },
		func(n *tailcfg.Node) { n.UnsignedPeerAPIOnly = true },
		func(n *tailcfg.Node) { n.IsWireGuardOnly = true },
		func(n *tailcfg.Node) { n.Hostinfo = tailcfg.HostinfoView{} },
		func(n *tailcfg.Node) { n.ID = 0 },
		func(n *tailcfg.Node) { n.Key = key.NodePublic{} },
		func(n *tailcfg.Node) { n.Tags = []string{"tag:machine"} },
		func(n *tailcfg.Node) { n.StableID = "" },
		func(n *tailcfg.Node) { n.Addresses = []netip.Prefix{netip.PrefixFrom(src, 16)} },
	} {
		changed := peer
		mutate(&changed)
		who.Node = &changed
		if _, err := peerFor(who, src); err != errPeer {
			t.Fatal("unverified identity admitted")
		}
	}
}

func TestPeerIncarnationNeverSurvivesEvidenceLoss(t *testing.T) {
	v4 := netip.MustParseAddr("100.64.1.4")
	v6 := netip.MustParseAddr("fd7a:115c:a1e0::44")
	p := tailcfg.Node{ID: 13, Key: key.NewNode().Public(), User: 3, StableID: "user-node",
		MachineAuthorized: true, Hostinfo: (&tailcfg.Hostinfo{}).View(), Online: new(true),
		Addresses: []netip.Prefix{netip.PrefixFrom(v4, 32), netip.PrefixFrom(v6, 128)}}
	who := &apitype.WhoIsResponse{Node: &p, UserProfile: &tailcfg.UserProfile{ID: p.User}}
	n := node{ctx: t.Context(), peerDone: make(chan struct{})}
	peers := &n.peers
	changed := func(mutate func(*tailcfg.Node)) func() {
		return func() {
			other := p
			mutate(&other)
			peers.observe(ipn.Notify{PeersChanged: []*tailcfg.Node{&other}})
			peers.observe(ipn.Notify{PeersChanged: []*tailcfg.Node{&p}})
		}
	}
	for _, loss := range []func(){
		func() { peers.observe(ipn.Notify{PeersRemoved: []tailcfg.NodeID{p.ID}}) },
		changed(func(p *tailcfg.Node) { p.Tags = []string{"tag:changed"} }),
		changed(func(p *tailcfg.Node) { p.UnsignedPeerAPIOnly = true }),
		changed(func(p *tailcfg.Node) { p.User++ }),
		changed(func(p *tailcfg.Node) { p.Key = key.NewNode().Public() }),
		changed(func(p *tailcfg.Node) { p.Addresses = p.Addresses[:1] }),
		changed(func(p *tailcfg.Node) { p.Online = nil }),
		changed(func(p *tailcfg.Node) { p.Online = new(false) }),
		func() {
			offline := p
			offline.Online = new(false)
			s, err := peers.verify(&apitype.WhoIsResponse{Node: &offline, UserProfile: who.UserProfile}, v4)
			check(t, err)
			if n.reviewPeer(s.identity) != errPeer {
				t.Fatal("offline lookup qualified for review")
			}
		},
		func() {
			replacement := p
			replacement.ID++
			replacement.StableID = "replacement"
			_, err := peers.verify(&apitype.WhoIsResponse{Node: &replacement, UserProfile: who.UserProfile}, v4)
			check(t, err)
		},
		func() {
			if _, err := peers.verify(nil, v6); err != errPeer {
				t.Fatal("unavailable peer lookup succeeded")
			}
		},
	} {
		before, err := peers.verify(who, v4)
		check(t, err)
		peers.observe(ipn.Notify{PeersChanged: []*tailcfg.Node{&p}})
		dual, err := peers.verify(who, v6)
		check(t, err)
		if before != dual || before.identity.Incarnation == 0 {
			t.Fatal("valid dual-stack peer changed identity")
		}
		check(t, n.reviewPeer(before.identity))
		loss()
		select {
		case <-before.lost:
		default:
			t.Fatal("lost identity retained")
		}
		after, err := peers.verify(who, v4)
		check(t, err)
		if after.identity.Incarnation <= before.identity.Incarnation || n.reviewPeer(before.identity) != errPeer {
			t.Fatal("rejoined peer inherited its prior incarnation")
		}
		check(t, n.reviewPeer(after.identity))
	}
}

func TestReviewPeerRequiresCurrentOnlineEvidence(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	n := node{ctx: ctx, peerDone: make(chan struct{})}
	src := netip.MustParseAddr("100.64.1.4")
	p := tailcfg.Node{ID: 13, Key: key.NewNode().Public(), User: 3, StableID: "user-node",
		MachineAuthorized: true, Hostinfo: (&tailcfg.Hostinfo{}).View(),
		Addresses: []netip.Prefix{netip.PrefixFrom(src, 32)}}
	who := &apitype.WhoIsResponse{Node: &p, UserProfile: &tailcfg.UserProfile{ID: p.User}}
	for _, status := range []*bool{nil, new(false)} {
		p.Online = status
		s, err := n.peers.verify(who, src)
		check(t, err)
		if n.reviewPeer(s.identity) != errPeer {
			t.Fatal("unconfirmed online status qualified for review")
		}
	}
	p.Online = new(true)
	s, err := n.peers.verify(who, src)
	check(t, err)
	for _, wrong := range []peerIdentity{
		{"other", p.User, s.identity.Incarnation},
		{p.StableID, p.User + 1, s.identity.Incarnation},
		{p.StableID, p.User, s.identity.Incarnation + 1},
	} {
		if n.reviewPeer(wrong) != errPeer {
			t.Fatal("mismatched review peer accepted")
		}
	}
	seen := time.Now().Add(-time.Hour)
	s.lastSeen = seen
	check(t, n.reviewPeer(s.identity))
	if s.lastSeen != seen || len(n.peers.control.peers) != 0 {
		t.Fatal("review check extended activity or armed dashboard monitoring")
	}
	s.lastSeen = time.Now().Add(-13 * time.Hour)
	if n.reviewPeer(s.identity) != errPeer {
		t.Fatal("expired idle peer still qualified for review")
	}
	s, err = n.peers.verify(who, src)
	check(t, err)
	s.expires = time.Now().Add(-time.Minute)
	if n.reviewPeer(s.identity) != errPeer {
		t.Fatal("expired key still qualified for review")
	}
	s, err = n.peers.verify(who, src)
	check(t, err)
	cancel()
	if n.reviewPeer(s.identity) != errClosed {
		t.Fatal("lost provider still qualified for review")
	}
}

func TestServiceProof(t *testing.T) {
	st := testStatus()
	id, err := identify(st, fixtureName)
	check(t, err)
	s := serviceRequest{"app-abcdef2345.tail-test.ts.net", []netip.Addr{netip.MustParseAddr("100.93.0.11")}, id.Node}
	if !s.permitted(id) || s.approved(st) != errApproval {
		t.Fatal("operator confirmation cannot stand in for control approval")
	}
	m := tailcfg.ServiceIPMappings{s.name(): s.IPs}
	caps := func() {
		serialized, err := json.Marshal(m)
		check(t, err)
		st.Self.CapMap = tailcfg.NodeCapMap{nodecap.ServiceHost: {tailcfg.RawMessage(serialized)}}
	}
	caps()
	if s.approved(st) != errCertificate {
		t.Fatal("approved Service without HTTPS eligibility")
	}
	st.CertDomains = []string{s.FQDN}
	check(t, s.approved(st))
	for _, name := range []string{id.FQDN, "app-abcdefghij.another.ts.net", "app-abcdefghij.tail-test.ts.net.", "app-shop.tail-test.ts.net"} {
		other := s
		other.FQDN = name
		if other.permitted(id) {
			t.Fatalf("accepted unexpected name %s", name)
		}
	}
	other := s
	other.SoleHost = ""
	if other.permitted(id) {
		t.Fatal("missing operator confirmation")
	}
	other = s
	other.IPs = id.IPs
	if other.permitted(id) {
		t.Fatal("device address reused for a Service")
	}
	m["svc:other"] = s.IPs
	caps()
	if s.approved(st) != errBinding {
		t.Fatal("VIP shared by two services")
	}
	delete(m, "svc:other")
	caps()
	def := tailcfg.ServiceDetails{Name: s.name(), Addrs: s.IPs, Ports: []tailcfg.ProtoPortRange{{Proto: 6, Ports: tailcfg.PortRange{First: 443, Last: 443}}}}
	setDef := func() {
		serialized, err := json.Marshal(def)
		check(t, err)
		st.Self.CapMap[nodecap.Cap(nodecap.ServicesPrefix+"visible")] = []tailcfg.RawMessage{tailcfg.RawMessage(serialized)}
	}
	setDef()
	check(t, s.approved(st))
	def.Ports[0].Ports.Last = 444
	setDef()
	if s.approved(st) != errBinding {
		t.Fatal("port mismatch")
	}
	n := node{ctx: context.Background(), policy: config{Names: "domains"}, identity: id}
	if _, err = n.publish(s); err != errPolicy {
		t.Fatal("changed naming policy")
	}
}

//go:embed testdata/stream.json
var streamFixture []byte

func TestStreamABI(t *testing.T) {
	message := result{Stream: &metadata{
		Peer:        peerIdentity{Node: "client", User: 27, Incarnation: 14},
		Source:      netip.MustParseAddrPort("[fd7a:115c:a1e0::2]:44513"),
		Destination: netip.MustParseAddrPort("[fd7a:115c:a1e0::88]:443"),
		Service:     7, FQDN: "app-abcdef2345.tail-test.ts.net",
	}}
	got, err := json.Marshal(message)
	check(t, err)
	if !bytes.Equal(got, bytes.TrimSpace(streamFixture)) {
		t.Error("stream metadata no longer matches the Rust fixture")
	}
}
