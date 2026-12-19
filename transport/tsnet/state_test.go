package main

import (
	"os"
	"path/filepath"
	"testing"
)

func TestStateCannotBeReplacedOrAdopted(t *testing.T) {
	dir := t.TempDir()
	id, err := identify(testStatus(), fixtureName)
	check(t, err)
	if _, err := openStore(dir, &id); err != errState {
		t.Fatal("implicit re-enrollment")
	}
	if _, err := openStore(dir, nil); err != nil {
		t.Fatal(err)
	}
	if _, err := openStore(dir, nil); err != errState {
		t.Fatal("duplicate enrollment")
	}
	f, err := os.Open(dir)
	check(t, err)
	defer f.Close()
	check(t, markEnrollment(f, id))
	saved, err := storedEnrollment(dir)
	check(t, err)
	if !saved.matches(id) || markEnrollment(f, id) == nil {
		t.Fatal("replaced enrollment")
	}
	if _, err := openStore(dir, &id); err != errState {
		t.Fatal("missing persisted identity")
	}
	path := filepath.Join(dir, "tailscaled.state")
	check(t, os.Chmod(path, 0644))
	if _, err := openStore(dir, &id); err != errState {
		t.Fatal("public state")
	}
	check(t, os.Chmod(path, 0600))
	linked := filepath.Join(dir, "unrelated")
	check(t, os.Link(path, linked))
	if _, err := openStore(dir, &id); err != errState {
		t.Fatal("hardlinked state")
	}
	check(t, os.Remove(path))
	check(t, os.Symlink(linked, path))
	if _, err := openStore(dir, &id); err != errState {
		t.Fatal("followed symlink in state")
	}
	if _, err := lockDirectory("relative"); err != errState {
		t.Fatal("relative path")
	}
}

func TestNoAmbientIdentity(t *testing.T) {
	for _, name := range []string{"TS_AUTHKEY", "TSNET_FORCE_LOGIN", "TS_CONTROL_URL", "TS_CLIENT_SECRET", "SSL_CERT_FILE", "HTTPS_PROXY"} {
		t.Run(name, func(t *testing.T) {
			t.Setenv(name, "synthetic")
			if cleanEnvironment() {
				t.Fatal("ambient tsnet setting permitted")
			}
		})
	}
}

func TestInternalProtocol(t *testing.T) {
	for _, invalid := range []string{`{"op":"open"}`, `{"op":"enroll","expected":{}}`, `{"op":"accept","peer":"forged"}`, `{}{}`, `{`} {
		if got := call([]byte(invalid), -1); got.Error != "invalid_request" {
			t.Fatalf("unexpected protocol reply: %s", got.Error)
		}
	}
	if err := call([]byte(`{"op":"withdraw","device":55,"publication":3}`), -1).Error; err != "device_closed" {
		t.Fatal("operation on retired device")
	}
}

func TestExclusivePrivateDirectory(t *testing.T) {
	dir := t.TempDir()
	check(t, os.Chmod(dir, 0700))
	first, err := lockPrivateDirectory(dir)
	check(t, err)
	if second, err := lockPrivateDirectory(dir); err != errBusy {
		if second != nil {
			second.Close()
		}
		t.Fatal("simultaneous opens permitted")
	}
	check(t, first.Close())
	recover, err := lockPrivateDirectory(dir)
	check(t, err)
	check(t, recover.Close())
	linked := filepath.Join(t.TempDir(), "other")
	check(t, os.Symlink(dir, linked))
	if _, err := lockPrivateDirectory(linked); err != errState {
		t.Fatal("followed symlink to state")
	}
	check(t, os.Chmod(dir, 0750))
	if _, err := lockPrivateDirectory(dir); err != errState {
		t.Fatal("group-readable state permitted")
	}
}
