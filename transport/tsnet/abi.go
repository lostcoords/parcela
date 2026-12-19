// Package main builds as a c-archive. The only entry point is called by the
// linked Rust edge, never from a project or a publicly reachable socket.
package main

import "C"

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net"
	"os"
	"sync"
	"time"
	"unsafe"

	"golang.org/x/sys/unix"
)

func main() {}

type request struct {
	Op          string           `json:"op"`
	Config      config           `json:"config"`
	Key         string           `json:"key"`
	Expected    *machineIdentity `json:"expected"`
	Device      uint64           `json:"device"`
	Service     serviceRequest   `json:"service"`
	Publication uint64           `json:"publication"`
	Peer        peerIdentity     `json:"peer"`
	Authority   authority        `json:"authority"`
	Binding     controlBinding   `json:"binding"`
	Ticket      uint64           `json:"ticket"`
}

type result struct {
	Identity    *machineIdentity `json:"identity,omitempty"`
	Device      uint64           `json:"device,omitempty"`
	Publication uint64           `json:"publication,omitempty"`
	Service     *serviceRequest  `json:"service,omitempty"`
	Stream      *metadata        `json:"stream,omitempty"`
	Loss        *controlLoss     `json:"loss,omitempty"`
	Certificate *certificate     `json:"certificate,omitempty"`
	Error       string           `json:"error,omitempty"`
}

var runtimeNode struct {
	sync.Mutex
	current *node
}

func dispatch(req request, fd int) (result, error) {
	runtimeNode.Lock()
	n := runtimeNode.current
	switch req.Op {
	case "record":
		defer runtimeNode.Unlock()
		if n != nil {
			return result{}, errBusy
		}
		dir, err := lockDirectory(req.Config.Dir)
		if err != nil {
			return result{}, err
		}
		defer dir.Close()
		id, err := storedEnrollment(req.Config.Dir)
		return result{Identity: &id}, err
	case "enroll", "open":
		defer runtimeNode.Unlock()
		if n != nil {
			return result{}, errBusy
		}
		if (req.Op == "enroll") != (req.Expected == nil) {
			return result{}, errInvalid
		}
		n, err := start(req.Config, req.Key, req.Expected)
		if err != nil {
			return result{}, err
		}
		if req.Op == "enroll" {
			if err = n.close(false); err != nil {
				return result{}, err
			}
			return result{Identity: &n.identity}, nil
		}
		runtimeNode.current = n
		return result{Device: n.generation}, nil
	}
	if n == nil || n.generation != req.Device {
		runtimeNode.Unlock()
		return result{}, errClosed
	}
	if req.Op == "close" || req.Op == "logout" {
		defer runtimeNode.Unlock()
		runtimeNode.current = nil
		return result{}, n.close(req.Op == "logout")
	}
	runtimeNode.Unlock()
	switch req.Op {
	case "review_peer":
		return result{}, n.reviewPeer(req.Peer)
	case "recheck", "restore_control":
		return result{}, n.recheck(req)
	case "loss", "acknowledge", "forget_control":
		return n.controlEvent(req)
	case "accept":
		rust, err := socketPairEnd(fd)
		if err != nil {
			return result{}, errInvalid
		}
		ctx, cancel := context.WithTimeout(n.ctx, time.Second)
		defer cancel()
		stream, err := n.take(ctx, rust)
		if err != nil {
			rust.Close()
			return result{}, err
		}
		return result{Stream: &stream}, nil
	case "publish":
		id, err := n.publish(req.Service)
		return result{Publication: id}, err
	case "withdraw":
		return result{}, n.withdraw(req.Publication)
	case "certificate":
		cert, err := n.certificate(req.Publication)
		return result{Certificate: &cert}, err
	case "status":
		ctx, cancel := context.WithTimeout(n.ctx, time.Second)
		defer cancel()
		st, err := n.status(ctx)
		if err != nil {
			return result{}, err
		}
		if req.Publication != 0 {
			n.change.Lock()
			defer n.change.Unlock()
			e := n.services[req.Publication]
			if e == nil || e.ctx.Err() != nil || e.service.approved(st) != nil {
				return result{}, errBinding
			}
			return result{Identity: &n.identity, Service: e.service}, nil
		}
		return result{Identity: &n.identity}, nil
	default:
		return result{}, errInvalid
	}
}

func socketPairEnd(fd int) (net.Conn, error) {
	if fd < 0 {
		return nil, errInvalid
	}
	dup, err := unix.FcntlInt(uintptr(fd), unix.F_DUPFD_CLOEXEC, 3)
	if err != nil {
		return nil, errInvalid
	}
	f := os.NewFile(uintptr(dup), "parcela-private-stream")
	defer f.Close()
	c, err := net.FileConn(f)
	if err != nil {
		return nil, errInvalid
	}
	if _, ok := c.(*net.UnixConn); !ok {
		c.Close()
		return nil, errInvalid
	}
	return c, nil
}

func call(input []byte, fd int) result {
	var req request
	dec := json.NewDecoder(bytes.NewReader(input))
	dec.DisallowUnknownFields()
	if dec.Decode(&req) != nil || dec.Decode(&struct{}{}) != io.EOF {
		return result{Error: errInvalid.Error()}
	}
	res, err := dispatch(req, fd)
	if err != nil {
		return result{Error: err.Error()}
	}
	return res
}

// The fixed buffer belongs to Rust and is valid only during this call.
// We retain no Rust pointer. Rust keeps ownership of fd. A successful
// accept duplicates it with close-on-exec before any asynchronous copy.
//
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
