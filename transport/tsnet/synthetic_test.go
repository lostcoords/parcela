//go:build linux && synthetic

package main

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"encoding/pem"
	"errors"
	"io"
	"net"
	"net/http/httptest"
	"net/netip"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"golang.org/x/sys/unix"
	"tailscale.com/derp/derpserver"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/ipn/store"
	"tailscale.com/net/netns"
	"tailscale.com/net/tsaddr"
	"tailscale.com/tailcfg"
	"tailscale.com/tailcfg/nodecap"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/key"
	"tailscale.com/types/logger"
)

// The standard library caches OS roots once per test process. Use the same
// disposable issuer for both isolated networks, in either test order.
var fixtureIssuer testIssuer
var issuerOnce sync.Once

func testRelay(t *testing.T) *tailcfg.DERPMap {
	t.Helper()
	server := derpserver.New(key.NewNode(), logger.Discard)
	relay := httptest.NewUnstartedServer(derpserver.Handler(server))
	relay.Listener.Close()
	var err error
	relay.Listener, err = net.Listen("tcp4", "127.0.0.1:32477")
	check(t, err)
	relay.StartTLS()
	t.Cleanup(func() { server.Close(); relay.Close() })
	ca := filepath.Join(t.TempDir(), "fixture.pem")
	issuerOnce.Do(func() { fixtureIssuer = newIssuer(t) })
	roots := pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: relay.Certificate().Raw})
	roots = append(roots, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: fixtureIssuer.root.Raw})...)
	check(t, os.WriteFile(ca, roots, 0600))
	t.Setenv("SSL_CERT_FILE", ca)
	return &tailcfg.DERPMap{Regions: map[tailcfg.DERPRegionID]*tailcfg.DERPRegion{1: {
		RegionID: 1, RegionCode: "local", Nodes: []*tailcfg.DERPNode{{
			Name: "local1", RegionID: 1, HostName: "127.0.0.1", IPv4: "127.0.0.1", IPv6: "none", DERPPort: 32477, STUNPort: -1,
		}},
	}}}
}

func newTestNetwork(t *testing.T, eligible ...string) *testcontrol.Server {
	t.Helper()
	ifaces, err := net.Interfaces()
	if err != nil || len(ifaces) != 1 || ifaces[0].Name != "lo" || ifaces[0].Flags&net.FlagLoopback == 0 {
		t.Fatal("synthetic tsnet tests require the disposable loopback-only namespace in ./check")
	}
	incumbent, err := net.Listen("tcp4", "127.0.0.1:443")
	check(t, err)
	t.Cleanup(func() { incumbent.Close() })
	netns.SetEnabled(false)
	t.Cleanup(func() { netns.SetEnabled(true) })
	control := &testcontrol.Server{
		DERPMap:   testRelay(t),
		DNSConfig: &tailcfg.DNSConfig{Proxied: true, CertDomains: eligible}, MagicDNSDomain: "tail-test.ts.net",
		Logf: logger.Discard,
	}
	control.HTTPTestServer = httptest.NewUnstartedServer(control)
	control.HTTPTestServer.Listener.Close()
	control.HTTPTestServer.Listener, err = net.Listen("tcp4", "127.0.0.1:32478")
	check(t, err)
	control.HTTPTestServer.Start()
	t.Cleanup(control.HTTPTestServer.Close)
	return control
}

func startTestNode(t *testing.T, ctx context.Context, control *testcontrol.Server, name string, port uint16) (*tsnet.Server, *ipnstate.Status) {
	t.Helper()
	return startWithStore(t, ctx, control, name, port, nil)
}

func startWithStore(t *testing.T, ctx context.Context, control *testcontrol.Server, name string, port uint16, disk ipn.StateStore) (*tsnet.Server, *ipnstate.Status) {
	t.Helper()
	s := &tsnet.Server{Dir: t.TempDir(), Hostname: name, Port: port, ControlURL: control.HTTPTestServer.URL, UserLogf: logger.Discard, Logf: logger.Discard, Store: disk}
	st, err := s.Up(ctx)
	check(t, err)
	t.Cleanup(func() { s.Close() })
	return s, st
}

func testAttach(t *testing.T, srv *tsnet.Server, cfg config, h *ipnstate.Status, id machineIdentity) *node {
	t.Helper()
	n, err := attach(srv, cfg, h, &id)
	check(t, err)
	runtimeNode.Lock()
	if runtimeNode.current != nil {
		runtimeNode.Unlock()
		t.Fatal("existing device lost")
	}
	runtimeNode.current = n
	runtimeNode.Unlock()
	t.Cleanup(func() {
		// An explicitly closed device may have a live successor.
		_, err := dispatch(request{Op: "close", Device: n.generation}, -1)
		if err != errClosed {
			check(t, err)
		}
	})
	return n
}

func serviceCaps(t *testing.T, requests ...serviceRequest) tailcfg.NodeCapMap {
	t.Helper()
	cm := tailcfg.ServiceIPMappings{}
	for _, s := range requests {
		cm[s.name()] = s.IPs
	}
	raw, err := json.Marshal(cm)
	check(t, err)
	return tailcfg.NodeCapMap{nodecap.ServiceHost: {tailcfg.RawMessage(raw)}}
}

// The test network includes an existing unrelated 443 listener. Inspect
// both families independently of the LocalClient's own configuration.
func noHostForwarders(t *testing.T) {
	t.Helper()
	expected := map[uint64]bool{443: true, 32477: true, 32478: true}
	for _, path := range []string{"/proc/net/tcp", "/proc/net/tcp6"} {
		data, err := os.ReadFile(path)
		check(t, err)
		for _, line := range strings.Split(string(data), "\n") {
			fields := strings.Fields(line)
			if len(fields) < 4 || fields[3] != "0A" {
				continue
			}
			ip, raw, _ := strings.Cut(fields[1], ":")
			port, err := strconv.ParseUint(raw, 16, 16)
			check(t, err)
			if ip != "0100007F" || !expected[port] {
				t.Fatalf("unexpected TCP listener on host network %s", fields[1])
			}
			delete(expected, port)
		}
	}
	if len(expected) != 0 {
		t.Fatalf("lost host listeners: %v", expected)
	}
}

func assertAds(t *testing.T, n *node, want ...serviceRequest) {
	noHostForwarders(t)
	n.change.Lock()
	defer n.change.Unlock()
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	p, err := n.client.GetPrefs(ctx)
	check(t, err)
	sc, err := n.client.GetServeConfig(ctx)
	check(t, err)
	if len(p.AdvertiseServices) != len(want) || len(sc.Services) != len(want) || len(sc.AllowFunnel)+len(sc.TCP)+len(sc.Web) > 0 {
		t.Fatalf("unexpected advertisements %v, expected %d", p.AdvertiseServices, len(want))
	}
	for _, s := range want {
		if !slices.Contains(p.AdvertiseServices, string(s.name())) || sc.Services[s.name()] == nil ||
			*sc.Services[s.name()].TCP[443] != (ipn.TCPPortHandler{}) {
			t.Fatal("wrong Service, port or host forwarder")
		}
	}
}

func savedAds(t *testing.T, disk ipn.StateStore, want ...serviceRequest) {
	t.Helper()
	profile, err := disk.ReadState(ipn.CurrentProfileStateKey)
	check(t, err)
	raw, err := disk.ReadState(ipn.StateKey(profile))
	check(t, err)
	var prefs ipn.Prefs
	check(t, ipn.PrefsFromBytes(raw, &prefs))
	if len(prefs.AdvertiseServices) != len(want) {
		t.Fatalf("found %d saved advertisements, wanted %d", len(prefs.AdvertiseServices), len(want))
	}
	id := ipn.ProfileID(strings.TrimPrefix(string(profile), "profile-"))
	raw, err = disk.ReadState(ipn.ServeConfigKey(id))
	if len(want) == 0 && errors.Is(err, ipn.ErrStateNotExist) {
		return
	}
	check(t, err)
	var sc ipn.ServeConfig
	check(t, json.Unmarshal(raw, &sc))
	if len(sc.Services) != len(want) {
		t.Fatal("unexpected persisted services")
	}
	for _, s := range want {
		if !slices.Contains(prefs.AdvertiseServices, string(s.name())) || sc.Services[s.name()] == nil {
			t.Fatal("saved advertisement differs from live state")
		}
	}
}

type tunnel struct{ client, edge net.Conn }

func through(t *testing.T, ctx context.Context, n *node, client *tsnet.Server, c *ipnstate.Status, ip netip.Addr, publication uint64, fqdn string) tunnel {
	t.Helper()
	dst := netip.AddrPortFrom(ip, 443)
	peer, err := client.Dial(ctx, "tcp", dst.String())
	check(t, err)
	t.Cleanup(func() { peer.Close() })
	fds, err := unix.Socketpair(unix.AF_UNIX, unix.SOCK_STREAM|unix.SOCK_CLOEXEC, 0)
	check(t, err)
	edge, err := socketPairEnd(fds[0])
	check(t, err)
	unix.Close(fds[0])
	t.Cleanup(func() { edge.Close() })
	// The production Rust ABI passes its end of a socket pair and uses
	// this request. Close that descriptor as soon as the ABI returns.
	req, err := json.Marshal(request{Op: "accept", Device: n.generation})
	check(t, err)
	var r result
	for {
		r = call(req, fds[1])
		if r.Error != errIdle.Error() {
			break
		}
		check(t, ctx.Err())
	}
	unix.Close(fds[1])
	if r.Error != "" {
		t.Fatal(r.Error)
	}
	m := r.Stream
	if m == nil || m.Service != publication || m.FQDN != fqdn || m.Destination != dst ||
		m.Peer.Node != c.Self.ID || m.Peer.User != c.Self.UserID || !slices.Contains(c.TailscaleIPs, m.Source.Addr()) {
		t.Fatalf("wrong transport metadata %#v", m)
	}
	return tunnel{peer, edge}
}

// Seed the private SDK cache to exercise CertPairWithValidity offline. No
// external issuer or system trust change is used in the test namespace.
func cachedCertificate(t *testing.T, n *node, publication uint64, fqdn string) tls.Certificate {
	t.Helper()
	pair, _, chain, key := fixtureIssuer.issue(t, fqdn)
	dir := filepath.Join(n.server.Dir, "certs")
	check(t, os.MkdirAll(dir, 0700))
	check(t, os.WriteFile(filepath.Join(dir, fqdn+".crt"), chain, 0600))
	check(t, os.WriteFile(filepath.Join(dir, fqdn+".key"), key, 0600))
	reply, err := dispatch(request{Op: "certificate", Device: n.generation, Publication: publication}, -1)
	check(t, err)
	if got := reply.Certificate; got == nil || got.Chain != string(chain) || got.Key != string(key) {
		t.Fatal("SDK did not return the currently cached key pair")
	}
	return pair
}

func (f tunnel) tls(t *testing.T, ctx context.Context, fqdn string) tunnel {
	t.Helper()
	cert, _, _, _ := fixtureIssuer.issue(t, fqdn)
	return f.tlsWith(t, ctx, fqdn, cert)
}

func (f tunnel) tlsWith(t *testing.T, ctx context.Context, fqdn string, cert tls.Certificate) tunnel {
	t.Helper()
	server := tls.Server(f.edge, &tls.Config{Certificates: []tls.Certificate{cert}, NextProtos: []string{"h2", "http/1.1"}, MinVersion: tls.VersionTLS12})
	browser := tls.Client(f.client, &tls.Config{ServerName: fqdn, NextProtos: []string{"h2"}, MinVersion: tls.VersionTLS12})
	done := make(chan error, 1)
	go func() { done <- server.HandshakeContext(ctx) }()
	check(t, browser.HandshakeContext(ctx))
	check(t, <-done)
	if server.ConnectionState().ServerName != fqdn || server.ConnectionState().NegotiatedProtocol != "h2" {
		t.Fatal("TLS was altered in transit")
	}
	return tunnel{browser, server}
}

func (f tunnel) echo(t *testing.T, b string) {
	t.Helper()
	for _, c := range []net.Conn{f.client, f.edge} {
		check(t, c.SetDeadline(time.Now().Add(3*time.Second)))
	}
	_, err := f.client.Write([]byte(b))
	check(t, err)
	buf := make([]byte, len(b))
	_, err = io.ReadFull(f.edge, buf)
	check(t, err)
	if string(buf) != b {
		t.Fatal("changed inbound bytes")
	}
	_, err = f.edge.Write(buf)
	check(t, err)
	_, err = io.ReadFull(f.client, buf)
	check(t, err)
	if string(buf) != b {
		t.Fatal("changed outbound bytes")
	}
	for _, c := range []net.Conn{f.client, f.edge} {
		check(t, c.SetDeadline(time.Time{}))
	}
}

func (f tunnel) closed(t *testing.T) {
	t.Helper()
	for _, c := range []net.Conn{f.edge, f.client} {
		c.SetReadDeadline(time.Now().Add(2 * time.Second))
		_, err := c.Read(make([]byte, 1))
		if err == nil || os.IsTimeout(err) {
			t.Fatalf("stream retained after withdrawal: %v", err)
		}
	}
}

type testNetwork struct {
	control *testcontrol.Server
	hostKey key.NodePublic
	n       *node
	client  *tsnet.Server
	peer    *ipnstate.Status
}

func serviceNetwork(t *testing.T, ctx context.Context) (testNetwork, serviceRequest, serviceRequest) {
	t.Helper()
	return serviceNetworkWithStore(t, ctx, nil)
}

func serviceNetworkWithStore(t *testing.T, ctx context.Context, disk ipn.StateStore) (testNetwork, serviceRequest, serviceRequest) {
	t.Helper()
	const firstName = "app-abcdef2345.tail-test.ts.net"
	const secondName = "app-uvwxyz4567.tail-test.ts.net"
	control := newTestNetwork(t, firstName, secondName)
	host, h := startWithStore(t, ctx, control, fixtureName, 32479, disk)
	client, c := startTestNode(t, ctx, control, "fixture-client", 32480)
	first := serviceRequest{firstName, []netip.Addr{netip.MustParseAddr("100.93.14.13")}, h.Self.ID}
	second := serviceRequest{secondName, []netip.Addr{netip.MustParseAddr("100.93.14.14")}, h.Self.ID}
	second.IPs = append(second.IPs, tsaddr.Tailscale4To6(second.IPs[0]))
	hostKey := h.Self.PublicKey
	control.SetNodeCapMap(hostKey, serviceCaps(t, first, second))
	control.SetSubnetRoutes(hostKey, []netip.Prefix{netip.PrefixFrom(first.IPs[0], 32), netip.PrefixFrom(second.IPs[0], 32), netip.PrefixFrom(second.IPs[1], 128)})
	self := control.Node(hostKey)
	self.Tags = []string{"tag:parcela"}
	self.StableTailnetID = "test-tailnet"
	control.UpdateNode(self)
	lc, err := host.LocalClient()
	check(t, err)
	lcc, err := client.LocalClient()
	check(t, err)
	_, err = lcc.EditPrefs(ctx, &ipn.MaskedPrefs{RouteAllSet: true, Prefs: ipn.Prefs{RouteAll: true}})
	check(t, err)
	for _, req := range []serviceRequest{first, second} {
		for _, addr := range req.IPs {
			control.AddDNSRecords(tailcfg.DNSRecord{Name: req.FQDN, Value: addr.String()})
		}
	}
	for {
		h, err = lc.StatusWithoutPeers(ctx)
		check(t, err)
		cs, err := lcc.Status(ctx)
		check(t, err)
		if first.approved(h) == nil && second.approved(h) == nil && len(cs.ExtraRecords) == 3 && h.CurrentTailnet.StableID != "" {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	id, err := identify(h, host.Hostname)
	check(t, err)
	conf := config{Name: host.Hostname, Names: "services", Dashboard: true}
	n := testAttach(t, host, conf, h, id)
	return testNetwork{control, hostKey, n, client, c}, first, second
}

func TestApprovalAfterAdvertisement(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	net, first, second := serviceNetwork(t, ctx)
	net.control.SetNodeCapMap(net.hostKey, serviceCaps(t, second))
	for {
		st, err := net.n.status(ctx)
		check(t, err)
		if first.approved(st) == errApproval {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	caps := serviceCaps(t, first, second)
	timer := time.AfterFunc(150*time.Millisecond, func() {
		net.control.SetNodeCapMap(net.hostKey, caps)
	})
	defer timer.Stop()
	id, err := net.n.publish(first)
	check(t, err)
	assertAds(t, net.n, first)
	check(t, net.n.withdraw(id))
}

func TestOriginalDestination(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 35*time.Second)
	defer cancel()
	net, first, second := serviceNetwork(t, ctx)
	control, hostKey, n, client, c := net.control, net.hostKey, net.n, net.client, net.peer
	host, conf, id := n.server, n.policy, n.identity
	assertAds(t, n)
	dashboardPair := cachedCertificate(t, n, 0, id.FQDN)
	dashboard := through(t, ctx, n, client, c, id.IPs[0], 0, "").tlsWith(t, ctx, id.FQDN, dashboardPair)
	dashboard.echo(t, "dashboard")
	a, err := n.publish(first)
	check(t, err)
	b, err := n.publish(second)
	check(t, err)
	assertAds(t, n, first, second)
	cachedCertificate(t, n, a, first.FQDN)
	rotated := cachedCertificate(t, n, a, first.FQDN)
	secondPair := cachedCertificate(t, n, b, second.FQDN)
	one := through(t, ctx, n, client, c, first.IPs[0], a, first.FQDN).tlsWith(t, ctx, first.FQDN, rotated)
	two := through(t, ctx, n, client, c, second.IPs[1], b, second.FQDN).tlsWith(t, ctx, second.FQDN, secondPair)
	one.echo(t, "first\r\n\x00link")
	two.echo(t, "second")
	duplicate, err := n.publish(first)
	check(t, err)
	if duplicate != a {
		t.Fatal("replayed activation changed publication")
	}
	rejected := first
	rejected.IPs = second.IPs
	if _, err = n.publish(rejected); err != errBinding {
		t.Fatalf("overlap: %v", err)
	}
	missing := serviceRequest{"app-xxxxxxxxxx." + control.MagicDNSDomain, []netip.Addr{netip.MustParseAddr("100.93.14.16")}, id.Node}
	if _, err = n.publish(missing); err != errApproval {
		t.Fatalf("missing approval: %v", err)
	}
	assertAds(t, n, first, second)
	// Block an application copy without consuming the other end. An active
	// writer should observe cancellation independently of the peer.
	stalled := through(t, ctx, n, client, c, first.IPs[0], a, first.FQDN)
	writeDone := make(chan error, 1)
	go func() {
		payload := make([]byte, 32768)
		for {
			if _, err := stalled.edge.Write(payload); err != nil {
				writeDone <- err
				return
			}
		}
	}()
	time.Sleep(50 * time.Millisecond)
	check(t, n.withdraw(a))
	select {
	case <-writeDone:
	case <-time.After(2 * time.Second):
		t.Fatal("stalled write retained after withdrawal")
	}
	one.closed(t)
	if _, err := n.certificate(a); err != errPolicy {
		t.Fatal("certificate retained after withdrawal")
	}
	assertAds(t, n, second)
	two.echo(t, "second after first withdrawal")
	dashboard.echo(t, "dashboard after first withdrawal")
	replacement, err := n.publish(first)
	check(t, err)
	if replacement == a {
		t.Fatal("publication id reused")
	}
	check(t, n.withdraw(a))
	next := through(t, ctx, n, client, c, first.IPs[0], replacement, first.FQDN)
	next.echo(t, "new generation")
	// Verify recovery from a copy of the private store while both Services
	// are still active, without starting another node or touching its keys.
	data, err := os.ReadFile(filepath.Join(host.Dir, "tailscaled.state"))
	check(t, err)
	snapshot := filepath.Join(t.TempDir(), "tailscaled.state")
	check(t, os.WriteFile(snapshot, data, 0600))
	disk, err := store.NewFileStore(logger.Discard, snapshot)
	check(t, err)
	wrong := id
	wrong.Node = "wrong"
	if recoverStore(disk, wrong, control.HTTPTestServer.URL) == nil {
		t.Fatal("accepted another node's state")
	}
	savedAds(t, disk, first, second)
	check(t, recoverStore(disk, id, control.HTTPTestServer.URL))
	savedAds(t, disk)
	control.SetNodeCapMap(hostKey, serviceCaps(t, second))
	next.closed(t)
	check(t, n.withdraw(replacement))
	assertAds(t, n, second)
	two.echo(t, "second after loss of first approval")
	// Losing the peer's user identity cancels active streams, even without
	// HTTP traffic. Local DNS aliases and forwarded headers have no role.
	other := control.Node(c.Self.PublicKey)
	other.Tags = []string{"tag:changed"}
	control.UpdateNode(other)
	two.closed(t)
	dashboard.closed(t)
	// Removal of the installation's identity closes all listener generations.
	self := control.Node(hostKey)
	self.StableTailnetID = "different"
	control.UpdateNode(self)
	select {
	case <-n.stopped:
	case <-time.After(3 * time.Second):
		t.Fatal("device retained after identity change")
	}
	assertAds(t, n)
	check(t, n.withdraw(b))
	_, err = dispatch(request{Op: "close", Device: n.generation}, -1)
	check(t, err)

	// Reopen the recovered snapshot (taken with two active Services)
	// against the same control plane, after the original device is gone.
	self = control.Node(hostKey)
	self.StableTailnetID = id.Tailnet
	control.UpdateNode(self)
	other = control.Node(c.Self.PublicKey)
	other.Tags = nil
	control.UpdateNode(other)
	reopened := &tsnet.Server{Dir: filepath.Dir(snapshot), Store: disk, Hostname: host.Hostname,
		Port: host.Port, ControlURL: control.HTTPTestServer.URL, UserLogf: logger.Discard, Logf: logger.Discard}
	again, err := reopened.Up(ctx)
	check(t, err)
	t.Cleanup(func() { reopened.Close() })
	if again.Self.PublicKey != hostKey {
		t.Fatal("reconnecting enrolled a replacement node")
	}
	// Simulate an SDK that reopened a stale forwarding rule even though
	// recovery cleaned the disk. Fail attachment before any listener starts.
	lc, err := reopened.LocalClient()
	check(t, err)
	check(t, lc.SetServeConfig(ctx, &ipn.ServeConfig{
		Services: map[tailcfg.ServiceName]*ipn.ServiceConfig{
			second.name(): {TCP: map[uint16]*ipn.TCPPortHandler{443: {}}},
		},
	}))
	if other, err := attach(reopened, conf, again, &id); err != errPublisher {
		if other != nil {
			other.close(false)
		}
		t.Fatalf("live Service settings survived device recovery: %v", err)
	}
	check(t, lc.SetServeConfig(ctx, &ipn.ServeConfig{}))
	successor := testAttach(t, reopened, conf, again, id)
	assertAds(t, successor)
	fresh, err := successor.publish(second)
	check(t, err)
	if fresh == b || n.generation == successor.generation {
		t.Fatal("reused a stale handle")
	}
	if _, err = dispatch(request{Op: "close", Device: n.generation}, -1); err != errClosed {
		t.Fatal("retired device closed its successor")
	}
	if err := successor.withdraw(b); err != errBinding {
		t.Fatalf("another generation acknowledged an old publication: %v", err)
	}
	assertAds(t, successor, second)
	resumed := through(t, ctx, successor, client, c, second.IPs[0], fresh, second.FQDN).tls(t, ctx, second.FQDN)
	resumed.echo(t, "new invitation after recovery")
	management := through(t, ctx, successor, client, c, id.IPs[0], 0, "").tls(t, ctx, id.FQDN)
	control.SetDNSConfig(&tailcfg.DNSConfig{Proxied: true, CertDomains: []string{first.FQDN}})
	resumed.closed(t)
	assertAds(t, successor)
	if _, err = successor.publish(second); err != errCertificate {
		t.Fatalf("allowed publication after HTTPS eligibility loss: %v", err)
	}
	management.echo(t, "unrelated dashboard remains reachable")
	control.SetDNSConfig(&tailcfg.DNSConfig{})
	management.closed(t)
	select {
	case <-successor.stopped:
	case <-time.After(3 * time.Second):
		t.Fatal("dashboard retained after loss of MagicDNS")
	}
}

func domainNetwork(t *testing.T, ctx context.Context) testNetwork {
	t.Helper()
	control := newTestNetwork(t)
	host, h := startTestNode(t, ctx, control, fixtureName, 32479)
	client, c := startTestNode(t, ctx, control, "fixture-client", 32480)
	self := control.Node(h.Self.PublicKey)
	self.StableTailnetID = "test-tailnet"
	control.UpdateNode(self)
	lc, err := host.LocalClient()
	check(t, err)
	for {
		h, err = lc.StatusWithoutPeers(ctx)
		check(t, err)
		if h.CurrentTailnet.StableID != "" {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	id, err := identify(h, host.Hostname)
	check(t, err)
	n := testAttach(t, host, config{Name: host.Hostname, Names: "domains"}, h, id)
	return testNetwork{control, h.Self.PublicKey, n, client, c}
}

func TestDomainStreamsWithoutServices(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 25*time.Second)
	defer cancel()
	net := domainNetwork(t, ctx)
	n, client, c, id := net.n, net.client, net.peer, net.n.identity
	assertAds(t, n)
	if _, err := n.certificate(0); err != errPolicy {
		t.Fatal("disabled dashboard requested a certificate")
	}
	a := through(t, ctx, n, client, c, id.IPs[0], 0, "").tls(t, ctx, "shop-abcdefghij.dev-a.example")
	b := through(t, ctx, n, client, c, id.IPs[1], 0, "").tls(t, ctx, "shop-abcdefghij.dev-b.example")
	a.echo(t, "owner A")
	b.echo(t, "owner B")
	assertAds(t, n)
}

// Reopen an already enrolled profile without any private listener. The
// postcondition is checked from disk after the SDK closes, not by asking
// the test control server whether it believes the device is still online.
func TestUninstallSignsOutOnlyThePinnedProfile(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	file := filepath.Join(t.TempDir(), "tailscaled.state")
	disk, err := store.NewFileStore(logger.Discard, file)
	check(t, err)
	f, _, _ := serviceNetworkWithStore(t, ctx, disk)
	n := f.n
	_, err = dispatch(request{Op: "close", Device: n.generation}, -1)
	check(t, err)

	disk, err = store.NewFileStore(logger.Discard, file)
	check(t, err)
	check(t, recoverStore(disk, n.identity, f.control.HTTPTestServer.URL))
	host, st := startWithStore(t, ctx, f.control, fixtureName, 32479, disk)
	if st.Self.PublicKey != f.hostKey {
		t.Fatal("device changed before sign-out")
	}
	logout := testAttach(t, host, config{Name: fixtureName, Names: "services"}, st, n.identity)
	if logout.device != nil || len(logout.services) != 0 {
		t.Fatal("logout helper acquired a private listener")
	}
	if _, err := dispatch(request{Op: "logout", Device: n.generation}, -1); err != errClosed {
		t.Fatal("retired generation signed out a successor")
	}
	assertAds(t, logout)
	_, err = dispatch(request{Op: "logout", Device: logout.generation}, -1)
	check(t, err)
	disk, err = store.NewFileStore(logger.Discard, file)
	check(t, err)
	if recoverStore(disk, n.identity, f.control.HTTPTestServer.URL) != errState {
		t.Fatal("signed out device reopened without a new enrollment")
	}
	peer, err := f.client.LocalClient()
	check(t, err)
	other, err := peer.StatusWithoutPeers(ctx)
	check(t, err)
	if other.BackendState != "Running" || other.Self.PublicKey != f.peer.Self.PublicKey {
		t.Fatal("another client was signed out or replaced")
	}
	noHostForwarders(t)
}
