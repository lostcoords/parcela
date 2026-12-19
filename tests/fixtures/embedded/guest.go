package main

import (
	"bytes"
	"crypto/sha256"
	"crypto/tls"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"syscall"
)

const (
	root      = "/run/parcela-vm-embedded/"
	state     = "/var/lib/parcela/edge/tsnet"
	record    = state + "/parcela-device.json"
	loggedOut = state + "/signed-out"
	suffix    = ".tail-test.ts.net"
)

var (
	deviceName = regexp.MustCompile(`^parcela-[a-z2-7]{16}$`)
	testKey    = regexp.MustCompile(`^tskey-auth-VMONLY[0-9a-f]{32}$`)
)

func owned(path string, uid int, dir bool) (os.FileInfo, bool) {
	f, err := os.Lstat(path)
	if err != nil || f.IsDir() != dir || (!dir && !f.Mode().IsRegular()) ||
		f.Mode().Perm()&0022 != 0 || int(f.Sys().(*syscall.Stat_t).Uid) != uid {
		return nil, false
	}
	return f, true
}

// Read procfs directly. The restricted edge unit cannot use AF_NETLINK.
func file(path string) string {
	b, err := os.ReadFile(path)
	if err != nil {
		return ""
	}
	return string(b)
}

func isolated(dev, ipv4, ipv6 string) bool {
	lines := strings.Split(strings.TrimSpace(dev), "\n")
	if len(lines) != 3 || !strings.HasPrefix(strings.TrimSpace(lines[2]), "lo:") ||
		!strings.HasPrefix(ipv4, "Iface") || strings.Contains(strings.TrimSpace(ipv4), "\n") {
		return false
	}
	for _, route := range strings.Split(strings.TrimSpace(ipv6), "\n") {
		f := strings.Fields(route)
		if len(f) != 10 || f[9] != "lo" {
			return false
		}
		// Only ::1/128 and the kernel's unreachable default entries.
		if f[0] == "00000000000000000000000000000001" && f[1] == "80" {
			continue
		}
		flags, err := strconv.ParseUint(f[8], 16, 32)
		if err != nil || f[0] != strings.Repeat("0", 32) || f[1] != "00" || flags&0x200 == 0 {
			return false
		}
	}
	return true
}

func guest() bool {
	uid := os.Geteuid()
	if uid == 0 || uid != os.Getuid() ||
		!slices.Contains(strings.Fields(file("/proc/cmdline")), "parcelavm") {
		return false
	}
	if _, ok := owned(strings.TrimSuffix(root, "/"), 0, true); !ok {
		return false
	}
	if !isolated(file("/proc/net/dev"), file("/proc/net/route"), file("/proc/net/ipv6_route")) {
		return false
	}
	for _, entry := range strings.Split(file("/etc/passwd"), "\n") {
		f := strings.Split(entry, ":")
		if len(f) == 7 && f[0] == "parcela-edge" && f[2] == strconv.Itoa(uid) {
			return true
		}
	}
	return false
}

func marker(name string) (bool, bool) {
	if _, err := os.Lstat(root + name); errors.Is(err, os.ErrNotExist) {
		return false, true
	}
	_, ok := owned(root+name, 0, false)
	return ok, ok
}

func asset(name string) []byte {
	if f, ok := owned(root+name, 0, false); !ok || f.Size() > 32768 {
		return nil
	}
	return []byte(file(root + name))
}

func authorized(key string, digest []byte) bool {
	sum := sha256.Sum256([]byte(key))
	return testKey.MatchString(key) && bytes.Equal(bytes.TrimSpace(digest), []byte(hex.EncodeToString(sum[:])))
}

func certificate(label, name string) result {
	renew, ok := marker("renew")
	if renew {
		label += "-next"
	}
	chain, key := asset(label+".crt"), asset(label+".key")
	pair, err := tls.X509KeyPair(chain, key)
	if !ok || err != nil || pair.Leaf == nil || !slices.Equal(pair.Leaf.DNSNames, []string{name}) {
		return fail("certificate_unavailable")
	}
	return result{"certificate": result{"chain": string(chain), "key": string(key)}}
}

func enrolled(name string) identity {
	return identity{"vm-tailnet", "vm-device", name + suffix, []string{"100.64.77.1"}}
}

func pause(name string) {
	if stop, ok := marker(name); ok && stop {
		_ = syscall.Kill(os.Getpid(), syscall.SIGSTOP)
	}
}

func start(req request) result {
	c := req.Config
	if !guest() || c.Directory != state || (req.Op != "record" &&
		(!deviceName.MatchString(c.Name) || (c.Names != "domains" && c.Names != "services"))) {
		return fail("policy_denied")
	}
	unavailable := fail("state_unavailable")
	if f, ok := owned(state, os.Geteuid(), true); !ok || f.Mode().Perm() != 0700 {
		return unavailable
	}
	dir, err := os.Open(state)
	if err != nil {
		return unavailable
	}
	defer func() {
		if dir != nil {
			dir.Close()
		}
	}()
	if syscall.Flock(int(dir.Fd()), syscall.LOCK_EX|syscall.LOCK_NB) != nil {
		return fail("device_busy")
	}
	if req.Op == "enroll" {
		if req.Expected != nil || !authorized(req.Key, asset("auth.sha256")) {
			return fail("policy_denied")
		}
		pause("pause-enroll")
		id := enrolled(c.Name)
		f, err := os.OpenFile(record, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
		if err != nil {
			return unavailable
		}
		defer f.Close()
		if json.NewEncoder(f).Encode(id) != nil || f.Sync() != nil || dir.Sync() != nil {
			return unavailable
		}
		return result{"identity": id}
	}
	var id identity
	if f, ok := owned(record, os.Geteuid(), false); !ok || f.Mode().Perm() != 0600 || f.Size() > 4096 ||
		json.Unmarshal([]byte(file(record)), &id) != nil {
		return unavailable
	}
	label := strings.TrimSuffix(id.FQDN, suffix)
	if !deviceName.MatchString(label) || !reflect.DeepEqual(id, enrolled(label)) {
		return fail("identity_lost")
	}
	if req.Op == "record" {
		return result{"identity": id}
	}
	if _, err := os.Lstat(loggedOut); !errors.Is(err, os.ErrNotExist) {
		return unavailable
	}
	if label != c.Name || req.Key != "" || !reflect.DeepEqual(req.Expected, &id) {
		return fail("identity_lost")
	}
	// openDevice takes over the lock, including cleanup if binding fails.
	locked := dir
	dir = nil
	return openDevice(c, id, locked)
}
