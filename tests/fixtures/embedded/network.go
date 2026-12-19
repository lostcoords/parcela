package main

import (
	"fmt"
	"io"
	"net"
	"os"
	"regexp"
	"slices"
	"strconv"
	"syscall"
	"time"
)

type device struct {
	id        uint64
	config    config
	identity  identity
	dir       *os.File
	peers     [3]*peer
	queue     []loss
	endpoints map[uint64]*endpoint
	// Slot zero belongs to the device. Only Service IDs can be retired.
	withdrawn [5]uint64
	draining  [5]uint64
	live      map[*bridge]bool
	incoming  chan offer
	done      chan struct{}
}

type endpoint struct {
	id        uint64
	service   service
	label, ip string
	tcp       []*net.TCPListener
	done      chan struct{}
}

type offer struct {
	*endpoint
	peer   *peer
	client net.Conn
}

type bridge struct {
	offer
	rust net.Conn
}

func openDevice(c config, id identity, dir *os.File) result {
	d := &device{id: nonce(), config: c, identity: id, dir: dir,
		endpoints: make(map[uint64]*endpoint), live: make(map[*bridge]bool),
		incoming: make(chan offer), done: make(chan struct{})}
	for i := range d.peers {
		d.peers[i] = newPeer(i + 1)
	}
	current = d
	if !d.refresh() {
		return fail("policy_denied")
	}
	if c.Dashboard || c.Names == "domains" {
		if !d.listen(&endpoint{ip: id.IPs[0]}, 36440) {
			d.close(false)
			return fail("publisher_failed")
		}
	}
	go d.monitor()
	return result{"device": d.id}
}

// Sample even with no open browser connections and no Rust polling.
func (d *device) monitor() {
	tick := time.NewTicker(100 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case <-d.done:
			return
		case <-tick.C:
			mu.Lock()
			healthy := current == d && d.refresh()
			mu.Unlock()
			if !healthy {
				return
			}
		}
	}
}

func (d *device) refresh() bool {
	if off, ok := marker("offline-device"); !guest() || !ok || off {
		d.close(false)
		return false
	}
	for i, p := range d.peers {
		suffix := "-" + strconv.Itoa(i+1)
		off, a := marker("offline" + suffix)
		lost, b := marker("identity" + suffix)
		rekey, c := marker("rekey" + suffix)
		if !a || !b || !c {
			d.close(false)
			return false
		}
		d.observe(p, signals{off, lost, rekey})
	}
	for id, e := range d.endpoints {
		if id == 0 {
			continue
		}
		lost, ok := fault("unapproved", slot(e.service))
		if !ok {
			d.close(false)
			return false
		}
		if lost {
			// One withdrawal per pass. An injected delay can release mu.
			d.withdraw(id)
			return current == d
		}
	}
	return true
}

func (d *device) close(logout bool) result {
	current = nil
	close(d.done)
	for id := range d.endpoints {
		d.remove(id)
	}
	defer d.dir.Close()
	if len(d.queue) > 0 {
		return fail("authority_gap")
	}
	if logout {
		pause("pause-logout")
		if failed, ok := marker("fail-logout"); !ok || failed || d.config.Dashboard || d.config.Names != "services" {
			return fail("publisher_failed")
		}
		// Production retains the enrollment marker after SDK logout.
		if os.WriteFile(loggedOut, []byte("signed out"), 0600) != nil || d.dir.Sync() != nil {
			return fail("state_unavailable")
		}
		if lost, ok := marker("lose-logout-reply"); !ok || lost {
			return fail("device_closed")
		}
	}
	return result{}
}

var serviceName = regexp.MustCompile(`^app-[a-z2-7]{10}\.tail-test\.ts\.net$`)

func slot(s service) int {
	if !serviceName.MatchString(s.FQDN) || s.SoleHost != "vm-device" || len(s.IPs) != 1 {
		return 0
	}
	for i := 1; i <= 4; i++ {
		if s.IPs[0] == "100.64.78."+strconv.Itoa(i) {
			return i
		}
	}
	return 0
}

func fault(name string, i int) (bool, bool) {
	return marker(name + "-" + strconv.Itoa(i))
}

// These methods run with mu held. Simulate latency without serializing other
// callers or letting a delayed operation affect a successor device.
func (d *device) delay() bool {
	mu.Unlock()
	select {
	case <-time.After(2600 * time.Millisecond):
	case <-d.done:
	}
	mu.Lock()
	return current == d && d.refresh()
}

func (d *device) publish(s service) result {
	i := slot(s)
	if d.config.Names != "services" || i == 0 {
		return fail("policy_denied")
	}
	if slow, ok := fault("slow-publish", i); !ok {
		return fail("policy_denied")
	} else if slow && !d.delay() {
		return fail("device_closed")
	}
	if disabled, ok := fault("unapproved", i); !ok || disabled {
		return fail("service_approval_required")
	}
	if d.draining[i] != 0 {
		return fail("drain_pending")
	}
	for _, e := range d.endpoints {
		if e.ip == s.IPs[0] || e.service.FQDN == s.FQDN {
			return fail("binding_changed")
		}
	}
	e := &endpoint{id: nonce(), service: s, ip: s.IPs[0], label: "service-" + strconv.Itoa(i)}
	if !d.listen(e, 36500+10*i) {
		return fail("publisher_failed")
	}
	return result{"publication": e.id}
}

func (d *device) retired(id uint64) bool {
	return id != 0 && slices.Contains(d.withdrawn[:], id)
}

func (d *device) withdraw(id uint64) result {
	if d.retired(id) {
		return result{}
	}
	if id == 0 || d.endpoints[id] == nil {
		return fail("binding_changed")
	}
	i := slot(d.endpoints[id].service)
	d.remove(id)
	d.draining[i] = id
	if slow, ok := fault("slow-withdraw", i); !ok {
		d.close(false)
		return fail("publisher_failed")
	} else if slow && !d.delay() {
		return fail("device_closed")
	}
	if failed, ok := fault("fail-withdraw", i); !ok || failed {
		d.close(false)
		return fail("publisher_failed")
	}
	d.draining[i] = 0
	d.withdrawn[i] = id
	return result{}
}

func (d *device) remove(id uint64) {
	if e := d.endpoints[id]; e != nil {
		delete(d.endpoints, id)
		close(e.done)
		for _, l := range e.tcp {
			l.Close()
		}
		for b := range d.live {
			if b.endpoint == e {
				b.close()
			}
		}
	}
}

func (d *device) listen(e *endpoint, base int) bool {
	e.done = make(chan struct{})
	d.endpoints[e.id] = e
	for i := range d.peers {
		l, err := net.ListenTCP("tcp4", &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1), Port: base + i + 1})
		if err != nil {
			d.remove(e.id)
			return false
		}
		e.tcp = append(e.tcp, l)
		go d.serve(l, e, d.peers[i])
	}
	return true
}

func (d *device) serve(l *net.TCPListener, e *endpoint, p *peer) {
	for {
		c, err := l.AcceptTCP()
		if err != nil {
			mu.Lock()
			if current == d && d.endpoints[e.id] == e {
				d.close(false)
			}
			mu.Unlock()
			return
		}
		select {
		case d.incoming <- offer{e, p, c}:
		case <-e.done:
			c.Close()
			return
		case <-time.After(time.Second):
			c.Close()
		}
	}
}

func (d *device) accept(fd int) result {
	mu.Unlock()
	var o offer
	select {
	case o = <-d.incoming:
	case <-d.done:
	case <-time.After(time.Second):
	}
	mu.Lock()
	if o.client == nil {
		return fail("idle")
	}
	if current != d || !d.refresh() || d.endpoints[o.id] != o.endpoint ||
		!o.peer.available() || len(d.live) >= 128 {
		o.client.Close()
		return fail("idle")
	}
	rust := socket(fd)
	if rust == nil {
		o.client.Close()
		return fail("invalid_request")
	}
	b := &bridge{o, rust}
	d.live[b] = true
	go d.copy(b, rust, o.client)
	go d.copy(b, o.client, rust)
	port := o.client.RemoteAddr().(*net.TCPAddr).Port
	return result{"stream": o.metadata(d.config.Dashboard, port)}
}

func (o offer) metadata(dashboard bool, port int) result {
	p := o.peer
	b := p.proof.Binding
	stream := result{
		"source":      fmt.Sprintf("100.64.77.%d:%d", b.ID-90, port),
		"destination": o.ip + ":443",
		"service":     o.id,
		"fqdn":        o.service.FQDN,
		"peer":        result{"node": b.Node, "user": b.User, "incarnation": p.epoch},
	}
	if dashboard && o.id == 0 {
		stream["control"] = p.proof
	}
	return stream
}

func socket(fd int) net.Conn {
	dup, _, errno := syscall.Syscall(syscall.SYS_FCNTL, uintptr(fd), syscall.F_DUPFD_CLOEXEC, 3)
	if errno != 0 {
		return nil
	}
	f := os.NewFile(dup, "fixture")
	defer f.Close()
	c, err := net.FileConn(f)
	if err != nil {
		return nil
	}
	if _, ok := c.(*net.UnixConn); !ok {
		c.Close()
		return nil
	}
	return c
}

func (b *bridge) close() {
	b.rust.Close()
	b.client.Close()
}

func (d *device) copy(b *bridge, dst, src net.Conn) {
	io.Copy(dst, src)
	b.close()
	mu.Lock()
	delete(d.live, b)
	mu.Unlock()
}
