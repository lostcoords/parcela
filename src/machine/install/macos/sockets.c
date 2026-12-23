// Exact launchd hand-off. The usual process adapter inspects the TCP table.
#include <errno.h>
#include <fcntl.h>
#include <launch.h>
#include <stdlib.h>
#include <unistd.h>

int parcela_activate_https(int *listeners, size_t expected) {
    int *fds = NULL;
    size_t count = 0;
    int error = launch_activate_socket("HTTPS", &fds, &count);
    if (error) return error;
    if (!fds || count != expected) error = EINVAL;
    for (size_t i = 0; !error && i < count; ++i) {
        if (fds[i] < 3) error = EINVAL;
        for (size_t j = 0; j < i; ++j)
            if (fds[i] == fds[j]) error = EINVAL;
        if (!error && fcntl(fds[i], F_SETFD, FD_CLOEXEC) < 0) error = errno;
        if (!error) listeners[i] = fds[i];
    }
    if (error && fds) {
        for (size_t i = 0; i < count; ++i) {
            for (size_t j = 0; j < i; ++j)
                if (fds[i] == fds[j]) fds[i] = -1;
            if (fds[i] >= 3) close(fds[i]);
        }
    }
    free(fds);
    return error;
}
