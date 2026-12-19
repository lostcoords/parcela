#!/bin/bash
# Source before parsing the guest's own flags. Only the command line can
# select a package. Resolve it before arch-vm.sh changes directories.
vm_archive=
if [[ ${1:-} == --archive ]]; then
    vm_archive=${2:-}
    [[ $vm_archive != -* && -f $vm_archive ]] || {
        echo "$0: --archive requires a candidate archive file" >&2
        exit 2
    }
    vm_archive=$(realpath -e -- "$vm_archive")
    shift 2
fi
# Some guests accept extra signed packages. Never pass a misplaced flag
# (or the obsolete build switch) on as a package name.
for arg in "$@"; do
    if [[ $arg == --archive* || $arg == --tailnet-archive* ]]; then
        echo "$0: use --archive PATH once, before all other arguments" >&2
        exit 2
    fi
done
