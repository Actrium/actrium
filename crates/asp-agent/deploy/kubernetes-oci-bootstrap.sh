#!/bin/sh
# Run as the OCI Pod's trusted entrypoint before loading package content.
set -eu

deployment=${1:?missing deployment path}
state=${2:?missing workload state path}
work=/tmp/asp-oci
cgroups=/sys/fs/cgroup
delegate=$cgroups/asp-delegate
uid=10001

test "$(cat /proc/self/cgroup)" = '0::/'
install -d -m 0700 "$work" "$work/cgroup" "$work/proc" "$work/images"
mount -t cgroup2 -o nosuid,nodev,noexec cgroup2 "$work/cgroup"
mount --bind "$work/cgroup" "$cgroups"
umount "$work/cgroup"
rmdir "$work/cgroup"
mount -t proc -o rw,nosuid,nodev,noexec proc "$work/proc"
mount --bind "$work/proc" /proc
umount "$work/proc"
rmdir "$work/proc"
for masked in /proc/kcore /proc/keys /proc/timer_list /proc/sched_debug; do
    if [ -e "$masked" ]; then
        mount --bind /dev/null "$masked" 2>/dev/null || true
    fi
done
for readonly_proc in /proc/bus /proc/fs /proc/irq /proc/sysrq-trigger /proc/sys; do
    if [ -e "$readonly_proc" ]; then
        mount --bind "$readonly_proc" "$readonly_proc" 2>/dev/null || true
        mount -o remount,ro,bind "$readonly_proc" 2>/dev/null || true
    fi
done

mkdir "$cgroups/asp-bootstrap" "$delegate"
echo 0 > "$cgroups/asp-bootstrap/cgroup.procs"
echo '+cpu +memory +pids' > "$cgroups/cgroup.subtree_control"
echo '+cpu +memory +pids' > "$delegate/cgroup.subtree_control"
mkdir "$delegate/supervisor"
echo 0 > "$delegate/supervisor/cgroup.procs"
chown "$uid:$uid" "$delegate" "$delegate/cgroup.procs" \
    "$delegate/cgroup.subtree_control" "$delegate/cgroup.threads"

# The Pod memory limit also bounds this staging filesystem.
staging_size=${ASP_OCI_STAGING_SIZE:-2g}
mount -t tmpfs -o "size=${staging_size},nr_inodes=8192,mode=0700,uid=$uid,gid=$uid,nodev,nosuid" tmpfs "$work/images"
mkdir -m 0700 "$work/runtime"
chown "$uid:$uid" "$work" "$work/runtime" "$state"
rm -f "${ASP_WORKLOAD_READY_FILE:-$state/ready-actor}"

exec /usr/bin/setpriv --reuid "$uid" --regid "$uid" --clear-groups \
    --no-new-privs --bounding-set=-all /usr/local/bin/asp-agent workload \
    --deployment "$deployment" --state "$state"
