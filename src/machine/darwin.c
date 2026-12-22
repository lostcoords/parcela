// Narrow Darwin SDK adapters. Use the platform structures directly, including
// their packing, instead of redeclaring evolving XNU layouts in Rust.
#include <errno.h>
#include <libproc.h>
#include <mach-o/dyld.h>
#include <membership.h>
#include <netinet/in.h>
#include <pthread/qos.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/acl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

// Browser requests wait for both I/O and blocking verification workers.
// This is a thread scheduling hint. Failure leaves normal scheduling intact.
void parcela_request_worker(void) {
    (void)pthread_set_qos_class_self_np(QOS_CLASS_USER_INITIATED, 0);
}

int parcela_current_executable(int fd) {
    struct stat st;
    struct proc_regionwithpathinfo region = {0};
    const struct mach_header *image = _dyld_get_image_header(0);
    if (!image || fstat(fd, &st) != 0 ||
        proc_pidinfo(getpid(), PROC_PIDREGIONPATHINFO, (uintptr_t)image,
                     &region, sizeof(region)) != sizeof(region))
        return -1;

    const struct vinfo_stat *vnode = &region.prp_vip.vip_vi.vi_stat;
    return vnode->vst_dev == (uint32_t)st.st_dev && vnode->vst_ino == st.st_ino &&
           (region.prp_prinfo.pri_protection & VM_PROT_EXECUTE) ? 0 : -1;
}

// Darwin exposes SO_ACCEPTCONN as a flag in socket_info. Querying that
// option with getsockopt fails with ENOPROTOOPT on a listening TCP socket.
int parcela_tcp_listener(int fd) {
    struct socket_fdinfo info = {0};
    if (proc_pidfdinfo(getpid(), fd, PROC_PIDFDSOCKETINFO, &info, sizeof(info)) != sizeof(info))
        return -1;
    const struct socket_info *socket = &info.psi;
    return socket->soi_kind == SOCKINFO_TCP && socket->soi_type == SOCK_STREAM &&
           socket->soi_protocol == IPPROTO_TCP &&
           socket->soi_proto.pri_tcp.tcpsi_state == TSI_S_LISTEN &&
           (socket->soi_options & (SO_ACCEPTCONN | SO_REUSEPORT)) == SO_ACCEPTCONN ? 0 : -1;
}

int parcela_user_uuid(uid_t uid, uuid_t uuid) {
    return mbr_uid_to_uuid(uid, uuid);
}

// A UUID grant is deliberately non-inheritable. A replacement account with
// the same uid, short name and primary group still cannot traverse the parent.
static acl_permset_mask_t access_mask(int directory) {
    return (directory ? ACL_SEARCH : ACL_READ_DATA) | ACL_READ_ATTRIBUTES | ACL_READ_SECURITY;
}

int parcela_grant(int fd, const uuid_t uuid, int directory) {
    acl_t acl = acl_init(1);
    if (!acl) return -1;
    acl_entry_t entry;
    int ok = acl_create_entry(&acl, &entry) == 0 &&
             acl_set_tag_type(entry, ACL_EXTENDED_ALLOW) == 0 &&
             acl_set_qualifier(entry, (void *)uuid) == 0 &&
             acl_set_permset_mask_np(entry, access_mask(directory)) == 0 &&
             acl_set_fd_np(fd, acl, ACL_TYPE_EXTENDED) == 0;
    acl_free(acl);
    return ok ? 0 : -1;
}

static int single_grant(acl_t acl, const uuid_t uuid, int directory) {
    acl_entry_t entry;
    acl_permset_mask_t mask;
    acl_tag_t tag;
    acl_flagset_t flags;
    if (acl_get_entry(acl, ACL_FIRST_ENTRY, &entry) ||
        acl_get_tag_type(entry, &tag) || tag != ACL_EXTENDED_ALLOW ||
        acl_get_permset_mask_np(entry, &mask) || mask != access_mask(directory) ||
        acl_get_flagset_np(entry, &flags))
        return 0;
    const acl_flag_t forbidden[] = {
        ACL_ENTRY_INHERITED, ACL_ENTRY_FILE_INHERIT, ACL_ENTRY_DIRECTORY_INHERIT,
        ACL_ENTRY_LIMIT_INHERIT, ACL_ENTRY_ONLY_INHERIT
    };
    for (size_t i = 0; i < sizeof(forbidden) / sizeof(*forbidden); ++i)
        if (acl_get_flag_np(flags, forbidden[i]) != 0) return 0;
    void *qualifier = acl_get_qualifier(entry);
    if (!qualifier) return 0;
    int ok = !uuid || memcmp(qualifier, uuid, sizeof(uuid_t)) == 0;
    acl_free(qualifier);
    return ok && acl_get_entry(acl, ACL_NEXT_ENTRY, &entry) == -1;
}

// A null UUID normally requires an empty ACL. During ancestor inspection
// allow one search-only entry on the protected enrollment container. Its
// exact recipient is checked separately before approving the enrollment.
int parcela_check_acl(const char *path, int fd, const uuid_t uuid, int directory) {
    acl_t acl = path ? acl_get_link_np(path, ACL_TYPE_EXTENDED)
                     : acl_get_fd_np(fd, ACL_TYPE_EXTENDED);
    if (!acl) return !uuid && errno == ENOENT ? 0 : -1;
    int ok = (uuid || directory) && single_grant(acl, uuid, directory);
    acl_free(acl);
    return ok ? 0 : -1;
}

// A process can recycle a PID while another channel is being established.
// Compare the kernel audit token captured with each Unix socket connection.
#include <bsm/libbsm.h>
#include <sys/un.h>

int parcela_peer_version(int fd, uid_t expected_uid, pid_t expected_pid, int *version) {
    audit_token_t token = {0};
    socklen_t size = sizeof(token);
    if (getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &size) ||
        size != sizeof(token) || audit_token_to_euid(token) != expected_uid ||
        audit_token_to_pid(token) != expected_pid)
        return -1;
    *version = audit_token_to_pidversion(token);
    return *version == 0 ? -1 : 0;
}

int parcela_group_uuid(gid_t gid, uuid_t uuid) {
    return mbr_gid_to_uuid(gid, uuid);
}
