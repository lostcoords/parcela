// Keep the packed XNU ABI in the SDK headers. Return only fixed-size,
// pointer-free records for the requested port to the Rust policy code.
#include <errno.h>
#include <libproc.h>
#include <mach/mach.h>
#include <netinet/tcp_fsm.h>
#include <netinet/tcp_var.h>
#include <string.h>

struct parcela_socket {
    uint64_t generation;
    int32_t family;
    uint8_t local[16], remote[16];
    uint16_t port, peer;
    uint8_t versions, listening;
};

// libproc leaves socket_info.soi_stat unset. Get socket UID from the
// TCP table and verify the holder's own credentials via PROC_PIDTBSDINFO.
struct parcela_tcp_entry {
    struct parcela_socket socket;
    uint32_t uid, reuse;
};

_Static_assert(sizeof(((struct xinpcb64 *)0)->inp_dependladdr) == 16, "unexpected PCB address");
_Static_assert(sizeof(((struct in_sockinfo *)0)->insi_laddr) == 16, "unexpected descriptor address");

static void record(struct parcela_socket *out, uint64_t generation,
                   int family, const void *local, const void *remote,
                   uint16_t port, uint16_t peer, uint8_t versions, int state) {
    out->generation = generation;
    out->family = family;
    memcpy(out->local, local, sizeof(out->local));
    memcpy(out->remote, remote, sizeof(out->remote));
    out->port = ntohs(port);
    out->peer = ntohs(peer);
    out->versions = versions;
    out->listening = state == TCPS_LISTEN;
}

// One xinpgen, an array of xtcpcb64 and a closing xinpgen. XNU omits
// the trailer for an empty table and can skip entries being destroyed.
// Never consume a partial dump or a table that changed during the copy.
int parcela_tcp_records(const uint8_t *bytes, size_t size, uint16_t port, uint16_t peer,
                        struct parcela_tcp_entry *out, size_t capacity) {
    struct xinpgen first, last;
    if (size < sizeof(first)) return -EPROTO;
    memcpy(&first, bytes, sizeof(first));
    if (first.xig_len != sizeof(first)) return -EPROTO;
    if (!first.xig_count && size == sizeof(first)) return 0;
    if (size < 2 * sizeof(first)) return -EPROTO;
    memcpy(&last, bytes + size - sizeof(last), sizeof(last));
    if (last.xig_len != sizeof(last)) return -EPROTO;
    if (last.xig_gen != first.xig_gen || last.xig_count != first.xig_count) return -EAGAIN;
    size -= 2 * sizeof(first);
    if (size % sizeof(struct xtcpcb64) || size / sizeof(struct xtcpcb64) > first.xig_count)
        return -EPROTO;

    size_t found = 0;
    bytes += sizeof(first);
    for (size_t i = 0; i < size; i += sizeof(struct xtcpcb64)) {
        struct xtcpcb64 tcp;
        memcpy(&tcp, bytes + i, sizeof(tcp));
        if (tcp.xt_len != sizeof(tcp)) return -EPROTO;
        const struct xinpcb64 *ip = &tcp.xt_inpcb;
        const struct xsocket64 *so = &ip->xi_socket;
        uint16_t local = ntohs(ip->inp_lport), remote = ntohs(ip->inp_fport);
        if (tcp.t_state == TCPS_LISTEN) {
            if (local != port) continue;
            // During accept XNU briefly marks the new connection LISTEN
            // before assigning its peer, even in a stable generation.
            // Retry the full table until listener state and flags agree.
            if (!(so->so_options & SO_ACCEPTCONN)) return -EAGAIN;
        } else if (!peer || (tcp.t_state != TCPS_ESTABLISHED && tcp.t_state != TCPS_SYN_RECEIVED) ||
                   !((local == port && remote == peer) || (local == peer && remote == port))) {
            continue;
        }
        if (found == capacity) return -EOVERFLOW;
        if (ip->inp_gencnt > first.xig_gen || so->xso_len != sizeof(*so) ||
            so->so_type != SOCK_STREAM || so->xso_protocol != IPPROTO_TCP) return -EPROTO;
        out[found].uid = so->so_uid;
        out[found].reuse = (so->so_options & SO_REUSEPORT) != 0;
        record(&out[found++].socket, ip->inp_gencnt, so->xso_family,
               &ip->inp_dependladdr, &ip->inp_dependfaddr, ip->inp_lport, ip->inp_fport,
               ip->inp_vflag, tcp.t_state);
    }
    return (int)found;
}

// Descriptors routinely move or close while a worker is accepting.
// Absence grants no authority. Propagate access and ABI failures.
int parcela_fd_socket(int pid, int fd, struct parcela_socket *out) {
    struct socket_fdinfo info;
    errno = 0;
    int n = proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, &info, sizeof(info));
    if (!n && (errno == EBADF || errno == ENOTSOCK || errno == ESRCH)) return 0;
    if (!n && errno) return -errno;
    if (n != sizeof(info)) return -EPROTO;
    const struct socket_info *so = &info.psi;
    if (so->soi_kind != SOCKINFO_TCP || so->soi_type != SOCK_STREAM ||
        so->soi_protocol != IPPROTO_TCP) return 0;
    const struct tcp_sockinfo *tcp = &so->soi_proto.pri_tcp;
    if (tcp->tcpsi_state != TSI_S_LISTEN && tcp->tcpsi_state != TSI_S_ESTABLISHED) return 0;
    const struct in_sockinfo *ip = &tcp->tcpsi_ini;
    record(out, ip->insi_gencnt, so->soi_family,
           &ip->insi_laddr, &ip->insi_faddr, ip->insi_lport, ip->insi_fport,
           ip->insi_vflag, tcp->tcpsi_state);
    return 1;
}

// A task name port is read-only. The kernel checks the resulting audit
// token, including pidversion, again when delivering the signal.
extern int proc_signal_with_audittoken(audit_token_t *, int) __attribute__((weak_import));
_Static_assert(sizeof(audit_token_t) == 8 * sizeof(uint32_t), "unexpected audit token size");

int parcela_task_token(pid_t pid, audit_token_t *token) {
    if (!proc_signal_with_audittoken) return ENOTSUP;
    mach_port_name_t name = MACH_PORT_NULL;
    if (task_name_for_pid(mach_task_self(), pid, &name) != KERN_SUCCESS) return EPERM;
    mach_msg_type_number_t count = TASK_AUDIT_TOKEN_COUNT;
    kern_return_t rc = task_info(name, TASK_AUDIT_TOKEN, (task_info_t)token, &count);
    mach_port_deallocate(mach_task_self(), name);
    if (rc != KERN_SUCCESS || count != TASK_AUDIT_TOKEN_COUNT) return EPERM;
    return 0;
}

int parcela_signal_token(audit_token_t *token, int signal) {
    if (!proc_signal_with_audittoken) return ENOTSUP;
    return proc_signal_with_audittoken(token, signal);
}
