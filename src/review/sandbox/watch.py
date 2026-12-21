"""Private inline supervisor inside Bubblewrap. Never reads guest bytes."""
import os
import select
import subprocess
import sys
import time


def supervise(command, deadline):
    # A stopped proxy cannot stall this deadline. The clock includes time
    # suspended. Recheck at least four times a second after resume.
    with subprocess.Popen(command) as child:
        try:
            fd = os.pidfd_open(child.pid)
            try:
                while (left := deadline - time.clock_gettime(time.CLOCK_BOOTTIME)) > 0:
                    if select.select([fd], [], [], min(.25, left))[0]:
                        return child.wait()
                return 124
            finally:
                os.close(fd)
        finally:
            if child.poll() is None:
                child.kill()


if __name__ == '__main__':
    sys.exit(supervise(sys.argv[2:], float(sys.argv[1])))
