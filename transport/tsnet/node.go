package main

import (
	"context"
	"os"
	"regexp"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/feature/buildfeatures"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/types/logger"
)

var authKeyPattern = regexp.MustCompile(`^tskey-auth-[A-Za-z0-9_-]{16,512}$`)

// Process-local generations distinguish retired publications and reconnects.
// The Rust caller separately pins the machine identity across process restarts.
var generation atomic.Uint64

const maxServices = 64

type config struct {
	Dir       string `json:"directory"`
	Name      string `json:"name"`
	Names     string `json:"names"`
	Dashboard bool   `json:"dashboard"`
}

type node struct {
	stopErr      error
	ctx          context.Context
	cancel       context.CancelFunc
	server       *tsnet.Server
	client       *local.Client // Always Server.LocalClient. Never the system daemon.
	lock         *os.File
	policy       config
	identity     machineIdentity
	generation   uint64
	accepted     chan offer
	slots        connectionBudget
	certificates chan struct{}
	peers        peerBook
	peerDone     chan struct{}

	change   sync.Mutex // serializes the two LocalClient advertisement operations
	device   *endpoint
	services map[uint64]*endpoint
	stopped  chan struct{}

	// A monitor-initiated withdrawal may complete before Rust asks for it.
	// Keep the last two full sets of results under change. A failure cancels
	// the device, so even shutdown of every sibling cannot evict that error.
	receipts    [2 * maxServices]withdrawal
	nextReceipt int
}

// Enrollment and reconnection are distinct. During enrollment no TCP
// listeners are started. The operator must persist and confirm the observed
// identity before the device may receive its first application connection.
func start(c config, authKey string, expected *machineIdentity) (*node, error) {
	if buildfeatures.HasPeerAPIServer || buildfeatures.HasPortList || buildfeatures.HasLogTail || buildfeatures.HasUseProxy || buildfeatures.HasSSH || buildfeatures.HasClientUpdate ||
		buildfeatures.HasPortMapper || buildfeatures.HasWebClient || buildfeatures.HasTaildrop || buildfeatures.HasOAuthKey {
		return nil, errPolicy
	}
	if os.Geteuid() == 0 || !cleanEnvironment() || !deviceName.MatchString(c.Name) ||
		(c.Names != "domains" && c.Names != "services") ||
		(expected == nil && !authKeyPattern.MatchString(authKey)) || (expected != nil && (authKey != "" || !expected.validFor(c.Name))) {
		return nil, errPolicy
	}
	lock, err := lockDirectory(c.Dir)
	if err != nil {
		return nil, err
	}
	disk, err := openStore(c.Dir, expected)
	if err != nil {
		lock.Close()
		return nil, err
	}
	srv := &tsnet.Server{
		Dir: c.Dir, Store: disk, Hostname: c.Name, ControlURL: ipn.DefaultControlURL,
		AuthKey: authKey, UserLogf: logger.Discard, Logf: logger.Discard,
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	st, err := srv.Up(ctx)
	if err == nil {
		n, err := attach(srv, c, st, expected)
		if err == nil {
			n.lock = lock
			if expected == nil && markEnrollment(lock, n.identity) != nil {
				n.close(false)
				return nil, errState
			}
			return n, nil
		}
		srv.Close()
		lock.Close()
		return nil, err
	}
	srv.Close()
	lock.Close()
	return nil, errIdentity
}

func attach(srv *tsnet.Server, c config, st *ipnstate.Status, expected *machineIdentity) (*node, error) {
	id, err := identify(st, c.Name)
	if err != nil || expected != nil && !id.matches(*expected) {
		return nil, errIdentity
	}
	if expected != nil && c.Dashboard && !eligible(st, id.FQDN) {
		return nil, errCertificate
	}
	lc, err := srv.LocalClient()
	if err != nil {
		return nil, errIdentity
	}
	ctx, cancel := context.WithCancel(context.Background())
	n := &node{ctx: ctx, cancel: cancel, server: srv, client: lc,
		policy: c, identity: id, generation: generation.Add(1), accepted: make(chan offer),
		certificates: make(chan struct{}, 2),
		services:     make(map[uint64]*endpoint), stopped: make(chan struct{})}
	if expected != nil {
		// Recovery holds the exclusive directory lock and clears the saved
		// state before Up. Require matching evidence from this embedded
		// instance before releasing the previous publication reservations.
		verify, done := context.WithTimeout(ctx, time.Second)
		err := n.checkAdvertisements(verify, nil)
		done()
		if err != nil {
			cancel()
			return nil, err
		}
	}
	if expected != nil && n.watchPeers() != nil {
		cancel()
		return nil, errIdentity
	}
	if expected != nil && (c.Dashboard || c.Names == "domains") {
		n.device, err = n.listen(nil)
		if err != nil {
			cancel()
			return nil, err
		}
	}
	go n.watch()
	return n, nil
}

func (n *node) status(ctx context.Context) (*ipnstate.Status, error) {
	if n.ctx.Err() != nil {
		return nil, errClosed
	}
	st, err := n.client.StatusWithoutPeers(ctx)
	if err != nil {
		return nil, errIdentity
	}
	id, err := identify(st, n.policy.Name)
	if err != nil || !n.identity.matches(id) {
		n.cancel()
		return nil, errIdentity
	}
	// A previously cached certificate is not authority to keep serving.
	// The dashboard and optional domain routes share one encrypted listener.
	if n.policy.Dashboard && !eligible(st, id.FQDN) {
		n.cancel()
		return nil, errCertificate
	}
	return st, nil
}

func (n *node) watch() {
	defer close(n.stopped)
	defer func() {
		n.change.Lock()
		defer n.change.Unlock()
		if n.device != nil && !n.device.stop() {
			n.stopErr = errDrain
		}
		for _, e := range n.services {
			if !e.stop() {
				n.stopErr = errDrain
			}
		}
		retired := n.services
		n.services = nil
		if n.policy.Names == "services" && n.advertise(nil) != nil {
			n.stopErr = errPublisher
		}
		for id := range retired {
			n.remember(id, n.stopErr)
		}
	}()
	ticker := time.NewTicker(time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-n.ctx.Done():
			return
		case <-ticker.C:
			n.peers.expire()
			n.change.Lock()
			ctx, cancel := context.WithTimeout(n.ctx, time.Second)
			st, err := n.status(ctx)
			cancel()
			if err != nil {
				n.change.Unlock()
				n.cancel()
				return
			}
			if n.device != nil && n.device.ctx.Err() != nil {
				n.cancel()
			}
			for id, e := range n.services {
				if e.ctx.Err() != nil || e.service.approved(st) != nil {
					if n.withdrawLocked(id) != nil {
						break
					}
				}
			}
			n.change.Unlock()
		}
	}
}

// Rebuild only our dedicated *embedded* instance's ephemeral advertisements.
// An empty port handler advertises TCP 443 without forwarding it. This lets
// tsnet.Listen bind the exact VIP and preserve the original addresses. The
// SDK's ListenService instead creates a second host-loopback TCP listener.
func (n *node) advertise(extra *serviceRequest) error {
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	sc := &ipn.ServeConfig{}
	names := make([]string, 0, len(n.services)+1)
	add := func(s *serviceRequest) {
		if sc.Services == nil {
			sc.Services = make(map[tailcfg.ServiceName]*ipn.ServiceConfig)
		}
		name := s.name()
		sc.Services[name] = &ipn.ServiceConfig{TCP: map[uint16]*ipn.TCPPortHandler{443: {}}}
		names = append(names, string(name))
	}
	for _, e := range n.services {
		add(e.service)
	}
	if extra != nil {
		add(extra)
	}
	slices.Sort(names)
	if n.client.SetServeConfig(ctx, sc) != nil {
		return errPublisher
	}
	_, err := n.client.EditPrefs(ctx, &ipn.MaskedPrefs{AdvertiseServicesSet: true, Prefs: ipn.Prefs{AdvertiseServices: names}})
	if err != nil {
		return errPublisher
	}
	return n.checkAdvertisements(ctx, names)
}

func (n *node) checkAdvertisements(ctx context.Context, names []string) error {
	p, err := n.client.GetPrefs(ctx)
	if err != nil || p == nil || !slices.Equal(p.AdvertiseServices, names) {
		return errPublisher
	}
	actual, err := n.client.GetServeConfig(ctx)
	if err != nil || actual == nil || len(actual.Services) != len(names) || len(actual.TCP)+len(actual.Web)+len(actual.Foreground)+len(actual.AllowFunnel) != 0 {
		return errPublisher
	}
	for _, name := range names {
		svc := actual.Services[tailcfg.ServiceName(name)]
		if svc == nil || svc.Tun || len(svc.Web) != 0 || len(svc.TCP) != 1 || svc.TCP[443] == nil || *svc.TCP[443] != (ipn.TCPPortHandler{}) {
			return errPublisher
		}
	}
	return nil
}

// The control plane sends the approved VIP mapping asynchronously after
// advertisement. Keep the original publication deadline and fail immediately
// on identity changes, conflicting mappings or withdrawal.
func (n *node) awaitApproval(ctx context.Context, s serviceRequest) error {
	tick := time.NewTicker(50 * time.Millisecond)
	defer tick.Stop()
	for {
		st, err := n.status(ctx)
		if err != nil {
			return err
		}
		if err := s.checkDefinition(st); err != nil {
			return err
		}
		if err := s.approved(st); err != errApproval {
			return err
		}
		select {
		case <-ctx.Done():
			return errApproval
		case <-tick.C:
		}
	}
}

func (n *node) publish(s serviceRequest) (uint64, error) {
	n.change.Lock()
	defer n.change.Unlock()
	if n.policy.Names != "services" || !s.permitted(n.identity) {
		return 0, errPolicy
	}
	ctx, cancel := context.WithTimeout(n.ctx, time.Second)
	defer cancel()
	st, err := n.status(ctx)
	if err != nil {
		return 0, err
	}
	if st.Self.Tags == nil || st.Self.Tags.Len() == 0 || !st.CurrentTailnet.MagicDNSEnabled {
		return 0, errApproval
	}
	if err := s.checkDefinition(st); err != nil {
		return 0, err
	}
	for id, e := range n.services {
		if e.service.FQDN == s.FQDN && slices.Equal(e.service.IPs, s.IPs) && e.ctx.Err() == nil {
			if err := s.approved(st); err != nil {
				return 0, err
			}
			return id, nil
		}
		for _, ip := range s.IPs {
			if e.service.FQDN == s.FQDN || slices.Contains(e.service.IPs, ip) {
				return 0, errBinding
			}
		}
	}
	if len(n.services) >= maxServices {
		return 0, errBusy
	}
	// If the approved mapping has not arrived, advertise without a listener.
	// Never open a socket based on the requested name or an admin claim alone.
	if err = n.advertise(&s); err == nil {
		err = n.awaitApproval(ctx, s)
		if err == nil {
			var e *endpoint
			e, err = n.listen(&s)
			if err == nil {
				n.services[e.id] = e
				return e.id, nil
			}
		}
	}
	if n.advertise(nil) != nil {
		// No publication ID was released. Preserve this rollback failure
		// even if the shutdown sweep later succeeds.
		n.stopErr = errPublisher
		n.cancel()
		return 0, errPublisher
	}
	return 0, err
}

func (n *node) withdraw(id uint64) error {
	n.change.Lock()
	defer n.change.Unlock()
	return n.withdrawLocked(id)
}

type withdrawal struct {
	id  uint64
	err error
}

func (n *node) remember(id uint64, err error) {
	n.receipts[n.nextReceipt] = withdrawal{id, err}
	n.nextReceipt = (n.nextReceipt + 1) % len(n.receipts)
}

func (n *node) withdrawLocked(id uint64) error {
	e := n.services[id]
	if e == nil {
		// Only positive evidence from this device can acknowledge a retry.
		// An unknown or evicted ID must never affect a successor.
		for _, receipt := range n.receipts {
			if id != 0 && receipt.id == id {
				return receipt.err
			}
		}
		return errBinding
	}
	delete(n.services, id)
	drained := e.stop()
	var err error
	if n.advertise(nil) != nil {
		err = errPublisher
	} else if !drained {
		err = errDrain
	}
	n.remember(id, err)
	if err != nil {
		n.stopErr = err
		n.cancel()
	}
	return err
}

func (n *node) close(logout bool) error {
	orderly := n.ctx.Err() == nil
	n.cancel()
	<-n.stopped
	err := n.stopErr
	if logout {
		ctx, done := context.WithTimeout(context.Background(), 5*time.Second)
		defer done()
		if n.client.Logout(ctx) != nil {
			err = errIdentity
		}
	}
	if n.server.Close() != nil {
		err = errPublisher
	}
	if n.peerDone != nil {
		select {
		case <-n.peerDone:
		case <-time.After(time.Second):
			err = errDrain
		}
	}
	if err == nil && n.policy.Dashboard && !n.peers.reconciled(orderly) {
		err = errAuthorityGap
	}
	if n.lock != nil {
		n.lock.Close()
	}
	return err
}
