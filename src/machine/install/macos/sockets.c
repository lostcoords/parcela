// Exact launchd hand-off. The usual process adapter inspects the TCP table.
#include <errno.h>
#include <fcntl.h>
#include <launch.h>
#include <stdlib.h>
#include <unistd.h>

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
