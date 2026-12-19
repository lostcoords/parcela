//go:build synthetic

package main

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/store"
	"tailscale.com/types/logger"
)

// Fail a selected number of the actual SDK's private ServeConfig writes.
// All transport, control-plane and listener activity remains in ./check's
// disposable network namespace. The fixture never touches the host daemon.
type failingStore struct {
	ipn.StateStore
	failures atomic.Int32
	once     sync.Once
	rejected chan struct{}
}

func (s *failingStore) WriteState(k ipn.StateKey, v []byte) error {
	if strings.HasPrefix(string(k), string(ipn.ServeConfigKey(""))) && s.failures.Load() > 0 && s.failures.Add(-1) >= 0 {
		s.once.Do(func() { close(s.rejected) })
		return os.ErrPermission
	}
	return s.StateStore.WriteState(k, v)
}

// This store claims success without persisting changes. Neither an uncleared
// profile nor a remaining private TCP handler may survive recovery.
type skippedWrite struct {
	ipn.StateStore
	skip ipn.StateKey
}

func (s skippedWrite) WriteState(k ipn.StateKey, v []byte) error {
	if k == s.skip {
		return nil
	}
	return s.StateStore.WriteState(k, v)
}

func TestFailedAutomaticWithdrawal(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	file := filepath.Join(t.TempDir(), "tailscaled.state")
	disk, err := store.NewFileStore(logger.Discard, file)
	check(t, err)
	broken := &failingStore{StateStore: disk, rejected: make(chan struct{})}
	f, first, second := serviceNetworkWithStore(t, ctx, broken)
	n := f.n
	earlier, err := n.publish(first)
	check(t, err)
	check(t, n.withdraw(earlier))
	a, err := n.publish(first)
	check(t, err)
	b, err := n.publish(second)
	check(t, err)
	assertAds(t, n, first, second)
	if n.checkAdvertisements(ctx, nil) == nil {
		t.Fatal("uncleared SDK advertisements presented as an empty startup")
	}
	one := through(t, ctx, n, f.client, f.peer, first.IPs[0], a, first.FQDN)
	one.echo(t, "before approval loss")
	two := through(t, ctx, n, f.client, f.peer, second.IPs[0], b, second.FQDN)
	two.echo(t, "before failed withdrawal")

	broken.failures.Store(2) // Automatic withdrawal and shutdown.
	f.control.SetNodeCapMap(f.hostKey, serviceCaps(t, second))
	select {
	case <-broken.rejected:
	case <-time.After(5 * time.Second):
		t.Fatal("approval loss did not attempt withdrawal")
	}
	// Race the Rust owner's explicit End with asynchronous monitor cleanup.
	retries := make(chan error, 8)
	for range cap(retries) {
		go func() {
			_, err := dispatch(request{Op: "withdraw", Device: n.generation, Publication: a}, -1)
			retries <- err
		}()
	}
	for range cap(retries) {
		if err := <-retries; err != errPublisher {
			t.Fatalf("lost automatic withdrawal outcome: %v", err)
		}
	}
	select {
	case <-n.stopped:
	case <-time.After(5 * time.Second):
		t.Fatal("device survived failed Service withdrawal")
	}
	one.closed(t)
	two.closed(t)
	check(t, n.withdraw(earlier))
	for _, id := range []uint64{a, b} {
		if err := n.withdraw(id); err != errPublisher {
			t.Fatalf("shutdown acknowledged a failed withdrawal: %v", err)
		}
	}
	savedAds(t, disk, first, second)
	if _, err := dispatch(request{Op: "close", Device: n.generation}, -1); err != errPublisher {
		t.Fatalf("close hid failed withdrawal: %v", err)
	}

	// Reopen the same private file. An exclusive lock and the enrollment
	// record are enforced by the real entry point and tested in state_test.
	disk, err = store.NewFileStore(logger.Discard, file)
	check(t, err)
	savedAds(t, disk, first, second)
	profile, err := disk.ReadState(ipn.CurrentProfileStateKey)
	check(t, err)
	id := ipn.ProfileID(strings.TrimPrefix(string(profile), "profile-"))
	for _, key := range []ipn.StateKey{ipn.StateKey(profile), ipn.ServeConfigKey(id)} {
		if err := recoverStore(skippedWrite{disk, key}, n.identity, f.control.HTTPTestServer.URL); err != errState {
			t.Fatalf("unverified cleanup returned %v", err)
		}
	}
	check(t, recoverStore(disk, n.identity, f.control.HTTPTestServer.URL))
	savedAds(t, disk)
}

func TestFailedPublishRollback(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	disk, err := store.NewFileStore(logger.Discard, filepath.Join(t.TempDir(), "tailscaled.state"))
	check(t, err)
	broken := &failingStore{StateStore: disk, rejected: make(chan struct{})}
	f, first, _ := serviceNetworkWithStore(t, ctx, broken)
	// Fail the initial registration and rollback, then allow the final
	// sweep to succeed. The uncertainty must still reach the owner.
	broken.failures.Store(2)
	id, err := f.n.publish(first)
	if id != 0 || err != errPublisher {
		t.Fatalf("unconfirmed activation released ID %d: %v", id, err)
	}
	select {
	case <-f.n.stopped:
	case <-time.After(5 * time.Second):
		t.Fatal("device survived a failed rollback")
	}
	assertAds(t, f.n)
	if err := f.n.withdraw(id); err != errBinding {
		t.Fatalf("confirmed an unknown activation: %v", err)
	}
	if _, err := dispatch(request{Op: "close", Device: f.n.generation}, -1); err != errPublisher {
		t.Fatalf("shutdown sweep lost the initial rollback error: %v", err)
	}
}
