package main

import (
	"errors"
	"net/netip"
	"regexp"
	"slices"
	"strings"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/net/tsaddr"
	"tailscale.com/tailcfg"
	"tailscale.com/tailcfg/nodecap"
)

var (
	errIdentity    = errors.New("identity_lost")
	errPolicy      = errors.New("policy_denied")
	errPeer        = errors.New("peer_denied")
	errApproval    = errors.New("service_approval_required")
	errBinding     = errors.New("binding_changed")
	errPublisher   = errors.New("publisher_failed")
	errDrain       = errors.New("drain_pending")
	errCertificate = errors.New("certificate_unavailable")
	errState       = errors.New("state_unavailable")
	errBusy        = errors.New("device_busy")
	errClosed      = errors.New("device_closed")
	errIdle        = errors.New("idle")
	errInvalid     = errors.New("invalid_request")

	deviceName   = regexp.MustCompile(`^parcela-[a-z2-7]{16}$`)
	nodeLabel    = regexp.MustCompile(`^parcela-[a-z2-7]{16}(-[0-9]+)?$`)
	tailSuffix   = regexp.MustCompile(`^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.ts\.net$`)
	serviceLabel = regexp.MustCompile(`^app-[a-z2-7]{10}$`)
)

// machineIdentity is pinned by the operator after enrollment. The assigned DNS
// name can have a collision suffix. Its value, like the addresses, must remain
// unchanged across reconnects until the operator verifies a replacement.
type machineIdentity struct {
	Tailnet tailcfg.StableTailnetID `json:"tailnet"`
	Node    tailcfg.StableNodeID    `json:"node"`
	FQDN    string                  `json:"fqdn"`
	IPs     []netip.Addr            `json:"ips"`
}

func validIP(ip netip.Addr) bool {
	return ip.Zone() == "" && !ip.Is4In6() && tsaddr.IsTailscaleIP(ip) &&
		ip != tsaddr.TailscaleServiceIP() && ip != tsaddr.TailscaleServiceIPv6() &&
		!tsaddr.TailscaleViaRange().Contains(ip)
}

func addresses(ips []netip.Addr) ([]netip.Addr, bool) {
	if len(ips) < 1 || len(ips) > 2 {
		return nil, false
	}
	sorted := slices.Clone(ips)
	slices.SortFunc(sorted, netip.Addr.Compare)
	for i, ip := range sorted {
		if !validIP(ip) || (i > 0 && sorted[i-1].Is4() == ip.Is4()) {
			return nil, false
		}
	}
	return sorted, true
}

func (a machineIdentity) validFor(name string) bool {
	label, suffix, ok := strings.Cut(a.FQDN, ".")
	ips, valid := addresses(a.IPs)
	return ok && a.Tailnet != "" && a.Node != "" && valid && slices.Equal(a.IPs, ips) &&
		deviceName.MatchString(name) && len(label) <= 63 && nodeLabel.MatchString(label) &&
		strings.HasPrefix(label, name) && tailSuffix.MatchString(suffix)
}

func identify(st *ipnstate.Status, name string) (machineIdentity, error) {
	if st == nil || st.TUN || !st.HaveNodeKey || st.BackendState != "Running" || st.ExitNodeStatus != nil || st.Self == nil || st.CurrentTailnet == nil {
		return machineIdentity{}, errIdentity
	}
	n, tn := st.Self, st.CurrentTailnet
	if n.ID == "" || !n.Online || !n.InNetworkMap || n.Expired || n.KeyExpiry != nil && !time.Now().Before(*n.KeyExpiry) || tn.StableID == "" {
		return machineIdentity{}, errIdentity
	}
	fqdn := strings.TrimSuffix(strings.ToLower(n.DNSName), ".")
	_, suffix, _ := strings.Cut(fqdn, ".")
	ips, _ := addresses(st.TailscaleIPs)
	id := machineIdentity{tn.StableID, n.ID, fqdn, ips}
	if !id.validFor(name) || suffix != tn.MagicDNSSuffix {
		return machineIdentity{}, errIdentity
	}
	return id, nil
}

func (a machineIdentity) matches(b machineIdentity) bool {
	return a.Node == b.Node && a.Tailnet == b.Tailnet && a.FQDN == b.FQDN && slices.Equal(a.IPs, b.IPs)
}

// Admission of a particular account or browser is still the Rust edge's job.
// Never use an HTTP header, DNS name or login name as proof of identity.
type peerIdentity struct {
	Node        tailcfg.StableNodeID `json:"node"`
	User        tailcfg.UserID       `json:"user"`
	Incarnation uint64               `json:"incarnation"`
}

// MachineAuthorized describes the SDK's own node. The control plane can
// omit it for peers. The tailnet enforces approval before delivering a
// connection. Only accept a live WhoIs identity for that exact source.
func eligiblePeer(n *tailcfg.Node) bool {
	return n != nil && n.ID > 0 && n.StableID != "" && n.User > 0 && n.Sharer == 0 &&
		!n.IsTagged() && !n.IsWireGuardOnly && !n.UnsignedPeerAPIOnly &&
		n.Hostinfo.Valid() && !n.Hostinfo.ShareeNode() && !n.Expired &&
		(n.KeyExpiry.IsZero() || time.Now().Before(n.KeyExpiry))
}

func peerFor(who *apitype.WhoIsResponse, src netip.Addr) (peerIdentity, error) {
	if who == nil || !eligiblePeer(who.Node) || who.UserProfile == nil || !validIP(src) {
		return peerIdentity{}, errPeer
	}
	n := who.Node
	if n.Key.IsZero() || who.UserProfile.ID != n.User ||
		!slices.Contains(n.Addresses, netip.PrefixFrom(src, src.BitLen())) {
		return peerIdentity{}, errPeer
	}
	return peerIdentity{Node: n.StableID, User: n.User}, nil
}

type serviceRequest struct {
	FQDN string       `json:"fqdn"`
	IPs  []netip.Addr `json:"ips"`
	// Explicit operator verification of the unique host assignment is
	// separate from our own approval in the control plane.
	SoleHost tailcfg.StableNodeID `json:"sole_host"`
}

func (s serviceRequest) name() tailcfg.ServiceName {
	label, _, _ := strings.Cut(s.FQDN, ".")
	return tailcfg.ServiceName("svc:" + label)
}

func (s serviceRequest) permitted(id machineIdentity) bool {
	label, suffix, ok := strings.Cut(s.FQDN, ".")
	_, want, _ := strings.Cut(id.FQDN, ".")
	if !ok || !serviceLabel.MatchString(label) || suffix != want || s.SoleHost == "" || s.SoleHost != id.Node {
		return false
	}
	ips, ok := addresses(s.IPs)
	if !ok || !slices.Equal(ips, s.IPs) {
		return false
	}
	for _, ip := range ips {
		if slices.Contains(id.IPs, ip) {
			return false
		}
	}
	return true
}

// Cross-check a visible Service definition when the host has access. Some
// policies let the host advertise without granting it client access. In that
// case the operator verifies the definition together with sole assignment.
func (s serviceRequest) checkDefinition(st *ipnstate.Status) error {
	for cap := range st.Self.CapMap {
		if !strings.HasPrefix(string(cap), string(nodecap.ServicesPrefix)) {
			continue
		}
		entries, err := tailcfg.UnmarshalNodeCapJSON[tailcfg.ServiceDetails](st.Self.CapMap, cap)
		if err != nil {
			return errBinding
		}
		for _, def := range entries {
			if def.Name != s.name() {
				continue
			}
			ips, ok := addresses(def.Addrs)
			if !ok || !slices.Equal(ips, s.IPs) || len(def.Ports) != 1 || def.Ports[0].Proto != 6 ||
				def.Ports[0].Ports.First != 443 || def.Ports[0].Ports.Last != 443 {
				return errBinding
			}
		}
	}
	return nil
}

// The SDK consumes a single service-host capability. A Service name alone,
// a matching DNS record, or a successful advertisement proves no approval.
func (s serviceRequest) approved(st *ipnstate.Status) error {
	if st == nil || st.Self == nil || st.CurrentTailnet == nil || !st.CurrentTailnet.MagicDNSEnabled ||
		st.Self.Tags == nil || st.Self.Tags.Len() == 0 || st.Self.ID != s.SoleHost {
		return errApproval
	}
	mappings, err := tailcfg.UnmarshalNodeCapJSON[tailcfg.ServiceIPMappings](st.Self.CapMap, nodecap.ServiceHost)
	if err != nil || len(mappings) != 1 {
		return errApproval
	}
	ips, ok := addresses(mappings[0][s.name()])
	if !ok {
		return errApproval
	}
	if !slices.Equal(ips, s.IPs) {
		return errBinding
	}
	for name, other := range mappings[0] {
		if name != s.name() {
			for _, ip := range other {
				if slices.Contains(ips, ip) {
					return errBinding
				}
			}
		}
	}
	if !eligible(st, s.FQDN) {
		return errCertificate
	}
	return s.checkDefinition(st)
}
