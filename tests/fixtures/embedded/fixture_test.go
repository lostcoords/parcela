package main

import (
	"crypto/sha256"
	"fmt"
	"io"
	"net"
	"os"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestOfflineGuards(t *testing.T) {
	const dev = "headings\nheadings\n lo: 0"
	const routes = "Iface Destination\n"
	const v6 = "00000000000000000000000000000001 80 0 00 0 0 0 0 80200001 lo\n00000000000000000000000000000000 00 0 00 0 0 0 0 00200200 lo\n"
	if !isolated(dev, routes, v6) || isolated(dev+"\n eth0: 0", routes, v6) ||
		isolated(dev, routes+"lo 00000000\n", v6) ||
		isolated(dev, routes, strings.ReplaceAll(v6, "00200200", "00000001")) ||
		isolated("", "", "") {
		t.Fatal("bad network guard")
	}
	key := "tskey-auth-VMONLY" + strings.Repeat("a", 32)
	digest := func(key string) []byte { return fmt.Appendf(nil, "%x\n", sha256.Sum256([]byte(key))) }
	other := strings.Replace(key, "VMONLY", "OTHER", 1)
	if !authorized(key, digest(key)) || authorized(other, digest(other)) ||
		authorized(key, digest(other)) || authorized(key+"\n", digest(key+"\n")) {
		t.Fatal("bad enrollment filter")
	}
	if call([]byte(`{"op":"enroll","config":{"directory":"/no/state","name":"invalid","names":"services","dashboard":true},"key":"redacted"}`), -1)["error"] != "policy_denied" ||
		call([]byte(`{"op":"open","unsafe":true}`), -1)["error"] != "invalid_request" {
		t.Fatal("bad ABI refusal")
	}
}

func TestPeerLoss(t *testing.T) {
	d := device{config: config{Dashboard: true}}
	for i := range d.peers {
		d.peers[i] = newPeer(i + 1)
	}
	p := d.peers[0]
	proof, epoch := p.proof, p.epoch
	recheck := request{Op: "recheck", Authority: proof}
	if len(d.control(recheck)) != 0 {
		t.Fatal("initial check")
	}
	d.observe(p, signals{offline: true})
	d.observe(p, signals{offline: true, identity: true})
	d.observe(p, signals{})
	if p.available() || p.epoch == epoch || len(d.queue) != 2 || d.control(recheck)["error"] == nil {
		t.Fatal("loss gap")
	}
	if d.control(request{Op: "acknowledge", Ticket: d.queue[1].Ticket})["error"] == nil {
		t.Fatal("skipped event")
	}
	for _, reason := range []string{"transport_lost", "identity_lost"} {
		next := d.control(request{Op: "loss"})["loss"].(loss)
		if next.Reason != reason || next.Authority != proof || len(d.control(request{Op: "acknowledge", Ticket: next.Ticket})) != 0 {
			t.Fatal(reason)
		}
	}
	if p.watched || !p.available() || d.control(recheck)["error"] == nil {
		t.Fatal("old proof survived")
	}
	if len(d.control(request{Op: "restore_control", Binding: proof.Binding})) != 0 {
		t.Fatal("restore")
	}
	d.observe(p, signals{rekey: true})
	if len(d.queue) != 1 || d.queue[0].Reason != "transport_lost" {
		t.Fatal("rekey")
	}
	d.control(request{Op: "acknowledge", Ticket: d.queue[0].Ticket})
	d.observe(p, signals{rekey: true})
	if !p.watched || !p.available() || len(d.queue) != 0 {
		t.Fatal("repeated loss")
	}
	if len(d.control(request{Op: "forget_control", Binding: proof.Binding})) != 0 || p.watched {
		t.Fatal("forget")
	}
}

func TestDestinations(t *testing.T) {
	p := newPeer(3)
	device := offer{endpoint: &endpoint{ip: "100.64.77.1"}, peer: p}
	m := device.metadata(true, 3210)
	if m["control"] != p.proof || m["source"] != "100.64.77.13:3210" || m["destination"] != "100.64.77.1:443" ||
		device.metadata(false, 3210)["control"] != nil {
		t.Fatal("device metadata")
	}
	s := service{"app-aaaaaaaaaa.tail-test.ts.net", []string{"100.64.78.2"}, "vm-device"}
	vip := offer{endpoint: &endpoint{id: 42, ip: s.IPs[0], service: s}, peer: p}
	m = vip.metadata(true, 3210)
	if slot(s) != 2 || m["control"] != nil || m["fqdn"] != s.FQDN ||
		m["service"] != uint64(42) || m["destination"] != "100.64.78.2:443" {
		t.Fatal("service metadata")
	}
	s.SoleHost = "other"
	if slot(s) != 0 {
		t.Fatal("unbound service")
	}
}

// Use an anonymous socket pair so this check never binds a host listener.
func TestBridge(t *testing.T) {
	pair, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM|syscall.SOCK_CLOEXEC, 0)
	if err != nil {
		t.Fatal(err)
	}
	rust := socket(pair[0])
	edge := os.NewFile(uintptr(pair[1]), "edge")
	defer edge.Close()
	syscall.Close(pair[0])
	if rust == nil {
		t.Fatal("socket duplication")
	}
	browser, client := net.Pipe()
	defer browser.Close()
	browser.SetDeadline(time.Now().Add(2 * time.Second))
	rust.SetDeadline(time.Now().Add(2 * time.Second))
	p := newPeer(1)
	b := &bridge{offer{peer: p, client: client}, rust}
	d := device{live: map[*bridge]bool{b: true}}
	go d.copy(b, rust, client)
	go d.copy(b, client, rust)
	frame := []byte{0x16, 0x03, 0x01, 0, 1, 42}
	send := func(src io.Writer, dst io.Reader) {
		t.Helper()
		if _, err := src.Write(frame); err != nil {
			t.Fatal(err)
		}
		got := make([]byte, len(frame))
		if _, err := io.ReadFull(dst, got); err != nil || string(got) != string(frame) {
			t.Fatal("bad frame")
		}
	}
	send(browser, edge)
	send(edge, browser)
	mu.Lock()
	d.observe(p, signals{offline: true})
	mu.Unlock()
	if _, err := edge.Read(frame); err != io.EOF {
		t.Fatal("live after loss", err)
	}
}

func TestWithdrawalReceipt(t *testing.T) {
	d := device{endpoints: map[uint64]*endpoint{0: {}}}
	d.withdrawn[2] = 17
	d.draining[3] = 24
	for _, id := range []uint64{0, 1, 24} {
		if d.withdraw(id)["error"] != "binding_changed" {
			t.Fatalf("unexpected receipt for ID %d", id)
		}
	}
	if d.endpoints[0] == nil || len(d.withdraw(17)) != 0 || len(d.withdraw(17)) != 0 {
		t.Fatal("device or completed receipt changed")
	}
}

func TestDelayLeavesOtherCallsAvailableAndChecksDevice(t *testing.T) {
	d := device{done: make(chan struct{})}
	started, ready := make(chan struct{}), make(chan bool, 1)
	go func() {
		mu.Lock()
		defer mu.Unlock()
		close(started)
		ready <- d.delay()
	}()
	<-started
	go func() {
		mu.Lock()
		defer mu.Unlock()
		close(d.done)
	}()
	select {
	case live := <-ready:
		if live {
			t.Fatal("accepted delayed work for a different device")
		}
	case <-time.After(time.Second):
		t.Fatal("SDK delay retained the mutex")
	}
}

func TestMonitoredReviewWithoutDashboard(t *testing.T) {
	var d device
	for i := range d.peers {
		d.peers[i] = newPeer(i + 1)
	}
	p := d.peers[0]
	id := reviewIdentity{"vm-peer-1", 201, p.epoch}
	if len(d.reviewPeer(id)) != 0 || p.watched || d.control(request{Op: "recheck", Authority: p.proof})["error"] == nil {
		t.Fatal("review presence depended on or granted dashboard access")
	}
	for _, other := range []reviewIdentity{{id.Node, 202, id.Incarnation}, {"vm-peer-2", 201, id.Incarnation}, {id.Node, 201, 0}} {
		if d.reviewPeer(other)["error"] == nil {
			t.Fatal("mixed review identity")
		}
	}
	d.observe(p, signals{offline: true})
	if d.reviewPeer(id)["error"] == nil {
		t.Fatal("offline")
	}
	d.observe(p, signals{})
	if d.reviewPeer(id)["error"] == nil || p.epoch <= id.Incarnation {
		t.Fatal("incarnation restored")
	}
	id.Incarnation = p.epoch
	if len(d.reviewPeer(id)) != 0 {
		t.Fatal("new session unavailable")
	}
}
