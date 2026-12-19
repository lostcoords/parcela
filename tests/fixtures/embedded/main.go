// This archive replaces the SDK only when building a disposable parcelavm image.
// There is no test mode in the distributed transport or Rust device API.
package main

import "C"

import (
	"bytes"
	"encoding/json"
	"io"
	"sync"
	"unsafe"
)

func main() {}

type config struct {
	Directory, Name, Names string
	Dashboard              bool
}

type identity struct {
	Tailnet string   `json:"tailnet"`
	Node    string   `json:"node"`
	FQDN    string   `json:"fqdn"`
	IPs     []string `json:"ips"`
}

type service struct {
	FQDN     string   `json:"fqdn"`
	IPs      []string `json:"ips"`
	SoleHost string   `json:"sole_host"`
}

type request struct {
	Op, Key                     string
	Config                      config
	Expected                    *identity
	Device, Publication, Ticket uint64
	Service                     service
	Authority                   authority
	Binding                     binding
	Peer                        reviewIdentity
}

type result map[string]any

func fail(code string) result { return result{"error": code} }

// Release the mutex during connection waits and injected SDK delays.
// The caller keeps ownership of the request buffer and its Unix socket.
var (
	mu      sync.Mutex
	current *device
)

func call(input []byte, fd int) result {
	var req request
	dec := json.NewDecoder(bytes.NewReader(input))
	dec.DisallowUnknownFields()
	if dec.Decode(&req) != nil || dec.Decode(&struct{}{}) != io.EOF {
		return fail("invalid_request")
	}
	mu.Lock()
	defer mu.Unlock()
	d := current
	switch req.Op {
	case "enroll", "record", "open":
		if d != nil {
			return fail("device_busy")
		}
		return start(req)
	}
	if d == nil || d.id != req.Device {
		return fail("device_closed")
	}
	if !d.refresh() {
		return fail("authority_gap")
	}
	switch req.Op {
	case "close", "logout":
		return d.close(req.Op == "logout")
	case "accept":
		return d.accept(fd)
	case "review_peer":
		return d.reviewPeer(req.Peer)
	case "loss", "acknowledge", "recheck", "restore_control", "forget_control":
		return d.control(req)
	case "publish":
		return d.publish(req.Service)
	case "withdraw":
		return d.withdraw(req.Publication)
	case "status", "certificate":
		name, label := d.identity.FQDN, "device"
		status := result{"identity": d.identity}
		if req.Publication != 0 {
			e := d.endpoints[req.Publication]
			if e == nil {
				if d.retired(req.Publication) {
					return fail("service_approval_required")
				}
				return fail("binding_changed")
			}
			name, label = e.service.FQDN, e.label
			status["service"] = e.service
		}
		if req.Op == "status" {
			return status
		}
		return certificate(label, name)
	}
	return fail("invalid_request")
}

//export ParcelaTsnetRequest
func ParcelaTsnetRequest(ptr unsafe.Pointer, size, capacity, fd C.int) C.int {
	if ptr == nil || size <= 0 || size > 16384 || capacity != 65536 {
		return -1
	}
	buf := unsafe.Slice((*byte)(ptr), int(capacity))
	out, err := json.Marshal(call(buf[:size], int(fd)))
	if err != nil || len(out) > len(buf) {
		return -1
	}
	return C.int(copy(buf, out))
}
