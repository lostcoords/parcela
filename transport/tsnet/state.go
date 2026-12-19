package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"syscall"

	"golang.org/x/sys/unix"
	"tailscale.com/ipn"
	"tailscale.com/ipn/store"
	"tailscale.com/types/key"
	"tailscale.com/types/logger"
)

// Only the administrator-provisioned, dedicated transport account may own
// this directory. The machine installer creates it and protects its parents.
// Never default to the user's tsnet, tailscaled or XDG directory.
func lockDirectory(dir string) (*os.File, error) {
	if !filepath.IsAbs(dir) || filepath.Clean(dir) != dir || dir == "/" {
		return nil, errState
	}
	uid := uint32(os.Geteuid())
	for parent := filepath.Dir(dir); ; parent = filepath.Dir(parent) {
		fi, err := os.Lstat(parent)
		if err != nil || !fi.IsDir() {
			return nil, errState
		}
		owner := fi.Sys().(*syscall.Stat_t).Uid
		if (owner != 0 && owner != uid) || fi.Mode().Perm()&0022 != 0 {
			return nil, errState
		}
		if parent == "/" {
			break
		}
	}
	return lockPrivateDirectory(dir)
}

func lockPrivateDirectory(dir string) (*os.File, error) {
	uid := uint32(os.Geteuid())
	fd, err := unix.Open(dir, unix.O_DIRECTORY|unix.O_NOFOLLOW|unix.O_CLOEXEC|unix.O_RDONLY, 0)
	if err != nil {
		return nil, errState
	}
	f := os.NewFile(uintptr(fd), dir)
	fi, err := f.Stat()
	if err != nil || fi.Mode().Perm() != 0700 || fi.Sys().(*syscall.Stat_t).Uid != uid {
		f.Close()
		return nil, errState
	}
	if err = unix.Flock(fd, unix.LOCK_EX|unix.LOCK_NB); err != nil {
		f.Close()
		return nil, errBusy
	}
	return f, nil
}

// An unmarked store might belong to another tsnet application. Never reset
// its preferences or attach to it. A marker records the last enrollment,
// not proof of current ownership or permission to reopen the device.
const marker = "parcela-device.json"

func markEnrollment(dir *os.File, id machineIdentity) error {
	f, err := os.OpenFile(filepath.Join(dir.Name(), marker), os.O_CREATE|os.O_WRONLY|os.O_EXCL, 0600)
	if err != nil {
		return errState
	}
	writeErr := json.NewEncoder(f).Encode(id)
	syncErr := f.Sync()
	if f.Close() != nil || writeErr != nil || syncErr != nil || dir.Sync() != nil {
		return errState
	}
	return nil
}

func privateFile(path string, limit int64) bool {
	fi, err := os.Lstat(path)
	if err != nil || !fi.Mode().IsRegular() || fi.Mode().Perm() != 0600 || fi.Size() == 0 || fi.Size() > limit {
		return false
	}
	st := fi.Sys().(*syscall.Stat_t)
	return st.Uid == uint32(os.Geteuid()) && st.Nlink == 1
}

func storedEnrollment(dir string) (machineIdentity, error) {
	path := filepath.Join(dir, marker)
	var id machineIdentity
	if !privateFile(path, 4096) {
		return id, errState
	}
	raw, err := os.ReadFile(path)
	if err != nil || json.Unmarshal(raw, &id) != nil || id.Node == "" || id.Tailnet == "" || id.FQDN == "" || len(id.IPs) == 0 {
		return machineIdentity{}, errState
	}
	return id, nil
}

func openStore(dir string, expected *machineIdentity) (ipn.StateStore, error) {
	path := filepath.Join(dir, "tailscaled.state")
	if expected == nil {
		_, err := os.Lstat(path)
		// A lost reply is not permission to create a second device.
		entries, readErr := os.ReadDir(dir)
		if !errors.Is(err, os.ErrNotExist) || readErr != nil || len(entries) != 0 {
			return nil, errState
		}
	} else {
		id, err := storedEnrollment(dir)
		if err != nil || !id.matches(*expected) || !privateFile(path, 8<<20) {
			return nil, errState
		}
	}
	disk, err := store.NewFileStore(logger.Discard, path)
	if err != nil {
		return nil, errState
	}
	if expected != nil && recoverStore(disk, *expected, ipn.DefaultControlURL) != nil {
		return nil, errState
	}
	return disk, nil
}

// A crashed host may leave advertisements on disk. Remove them *before*
// bringing the embedded node online. Reject incomplete or foreign identity.
func recoverStore(disk ipn.StateStore, expected machineIdentity, controlURL string) error {
	raw, err := disk.ReadState(ipn.MachineKeyStateKey)
	var machineKey key.MachinePrivate
	if err != nil || machineKey.UnmarshalText(raw) != nil || machineKey.IsZero() {
		return errState
	}
	raw, err = disk.ReadState(ipn.KnownProfilesStateKey)
	var profiles map[ipn.ProfileID]ipn.LoginProfile
	if err != nil || json.Unmarshal(raw, &profiles) != nil || len(profiles) != 1 {
		return errState
	}
	current, err := disk.ReadState(ipn.CurrentProfileStateKey)
	if err != nil {
		return errState
	}
	for id, profile := range profiles {
		if id == "" || profile.ID != id || profile.Key != "profile-"+ipn.StateKey(id) || string(profile.Key) != string(current) ||
			profile.NodeID != expected.Node || expected.Node == "" || (profile.ControlURL != "" && profile.ControlURL != controlURL) {
			return errState
		}
		raw, err = disk.ReadState(profile.Key)
		var p ipn.Prefs
		if err != nil || ipn.PrefsFromBytes(raw, &p) != nil || p.LoggedOut || p.Persist == nil || p.Persist.PrivateNodeKey.IsZero() ||
			p.Persist.NodeID != expected.Node || (p.ControlURL != "" && p.ControlURL != controlURL) ||
			len(p.AdvertiseRoutes) != 0 || p.ExitNodeID != "" || p.ExitNodeIP.IsValid() || p.RunSSH || p.RunWebClient {
			return errState
		}
		if len(p.AdvertiseServices) > 0 {
			p.AdvertiseServices = nil
			clean := p.ToBytes()
			if disk.WriteState(profile.Key, clean) != nil {
				return errState
			}
			if saved, err := disk.ReadState(profile.Key); err != nil || !bytes.Equal(saved, clean) {
				return errState
			}
		}
		services := ipn.ServeConfigKey(id)
		if disk.WriteState(services, nil) != nil {
			return errState
		}
		if _, err := disk.ReadState(services); !errors.Is(err, ipn.ErrStateNotExist) {
			return errState
		}
	}
	return nil
}

// tsnet has environment fallbacks for auth keys, alternate control URLs and
// forced login. The installer must launch the edge with a clean environment.
func cleanEnvironment() bool {
	for _, kv := range os.Environ() {
		k, _, _ := strings.Cut(kv, "=")
		switch strings.ToUpper(k) {
		case "SSL_CERT_FILE", "SSL_CERT_DIR", "GODEBUG", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY":
			return false
		}
		if (strings.HasPrefix(k, "TS_") || strings.HasPrefix(k, "TSNET_")) && kv != "TS_NO_LOGS_NO_SUPPORT=true" {
			return false
		}
	}
	return true
}
