import os, sys
# Drop clean pages of the given files/dirs from the page cache (no root needed; files untouched).
for root in sys.argv[1:]:
    for d, _, fs in os.walk(root) if os.path.isdir(root) else [(os.path.dirname(root), None, [os.path.basename(root)])]:
        for f in fs:
            p = os.path.join(d, f)
            try:
                fd = os.open(p, os.O_RDONLY); os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED); os.close(fd)
            except OSError: pass
