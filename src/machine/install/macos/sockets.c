// Exact launchd hand-off and the kernel table that includes idle socket jobs.
#include <errno.h>
#include <fcntl.h>
#include <launch.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/socket.h>
#include <sys/socketvar.h>
#include <sys/sysctl.h>
#include <netinet/in.h>
#include <netinet/in_pcb.h>
#include <netinet/tcp.h>
#include <netinet/tcp_fsm.h>
#include <netinet/tcp_var.h>

int parcela_activate_https(int pair[2]) {
    int *fds = NULL;
    size_t count = 0;
    int error = launch_activate_socket("HTTPS", &fds, &count);
    if (error) return error;
    if (!fds || count != 2 || fds[0] < 3 || fds[1] < 3 || fds[0] == fds[1]) {
        error = EINVAL;
    } else if (fcntl(fds[0], F_SETFD, FD_CLOEXEC) < 0 || fcntl(fds[1], F_SETFD, FD_CLOEXEC) < 0) {
        error = errno;
    }
    if (!error) {
        pair[0] = fds[0];
        pair[1] = fds[1];
    } else if (fds) {
        for (size_t i = 0; i < count; ++i)
            if (fds[i] >= 3) close(fds[i]);
    }
    free(fds);
    return error;
}

struct parcela_listener {
    unsigned char address[16];
    uint32_t family;
    uint32_t uid;
    uint32_t reuse;
};

static int listeners(const unsigned char *data, size_t size, uint16_t port,
                     struct parcela_listener *out, size_t capacity, size_t *count) {
    if (size < 2 * sizeof(struct xinpgen)) return EINVAL;
    const struct xinpgen *head = (const void *)data;
    if (head->xig_len != sizeof(*head)) return EINVAL;
    size_t offset = sizeof(*head);
    while (size - offset >= sizeof(struct xtcpcb64)) {
        const struct xtcpcb64 *row = (const void *)(data + offset);
        if (row->xt_len != sizeof(*row)) return EINVAL;
        offset += row->xt_len;
        const struct xinpcb64 *pcb = &row->xt_inpcb;
        if (ntohs(pcb->inp_lport) != port || row->t_state != TCPS_LISTEN) continue;
        const struct xsocket64 *socket = &pcb->xi_socket;
        if (socket->so_type != SOCK_STREAM || socket->xso_protocol != IPPROTO_TCP ||
            !(socket->so_options & SO_ACCEPTCONN)) return EINVAL;
        if (*count == capacity) return EOVERFLOW;
        struct parcela_listener *item = &out[(*count)++];
        item->uid = socket->so_uid;
        item->reuse = (socket->so_options & SO_REUSEPORT) != 0;
        if (socket->xso_family == AF_INET) {
            item->family = 4;
            memcpy(item->address, &pcb->inp_laddr, 4);
        } else if (socket->xso_family == AF_INET6) {
            item->family = 6;
            memcpy(item->address, &pcb->in6p_laddr, 16);
        } else {
            return EAFNOSUPPORT;
        }
    }
    if (size - offset != sizeof(*head)) return EINVAL;
    const struct xinpgen *tail = (const void *)(data + offset);
    if (tail->xig_len != sizeof(*tail)) return EINVAL;
    return tail->xig_gen == head->xig_gen ? 0 : EAGAIN;
}

int parcela_tcp_listeners(uint16_t port, struct parcela_listener *out, size_t capacity, size_t *count) {
    const char *key = "net.inet.tcp.pcblist64";
    for (int attempt = 0; attempt < 5; ++attempt) {
        size_t size = 0;
        if (sysctlbyname(key, NULL, &size, NULL, 0)) return errno;
        if (size > 64 * 1024 * 1024) return EOVERFLOW;
        size += 65536;
        void *data = malloc(size);
        if (!data) return ENOMEM;
        *count = 0;
        int error = sysctlbyname(key, data, &size, NULL, 0)
                        ? errno
                        : listeners(data, size, port, out, capacity, count);
        free(data);
        if (error != EAGAIN && error != ENOMEM) return error;
    }
    return EAGAIN;
}
