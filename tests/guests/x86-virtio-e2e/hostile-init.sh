#!/bin/busybox sh

export PATH=/bin:/sbin:/usr/bin:/usr/sbin
/bin/busybox --install -s /bin

fail() {
    echo "VIRTIO_HOSTILE_FAIL:$1"
    while :; do sleep 3600; done
}

mkdir -p /proc /sys /dev /tmp
mount -t proc proc /proc || fail mount-proc
mount -t sysfs sysfs /sys || fail mount-sysfs
mount -t devtmpfs devtmpfs /dev || fail mount-devtmpfs
mdev -s
# The runner matches each `[VIRTIO_HOSTILE]` marker as a whole console line. A
# KERN_INFO message (e.g. the late "clocksource: Switched to clocksource tsc")
# printed while a marker is being written splits it, and the scenario times
# out. Only warnings and worse reach the console from here on.
echo 4 > /proc/sys/kernel/printk || fail console-loglevel

# Linux owns each transport as soon as the virtio-mmio platform driver matches
# it, even when the block/net function drivers are modules. Unbind all four
# transports (block, net, GPU, input) before mapping the shared register page.
: > /tmp/virtio-bindings
isolated=0
driver=/sys/bus/platform/drivers/virtio-mmio
[ -d "$driver" ] || fail virtio-mmio-driver-missing
for device in "$driver"/virtio-mmio.*; do
    [ -L "$device" ] || continue
    name=${device##*/}
    printf '%s|%s\n' "$name" "$driver" >> /tmp/virtio-bindings
    printf '%s' "$name" > "$driver/unbind" || fail "unbind:$name"
    isolated=$((isolated + 1))
done
[ "$isolated" -eq 4 ] || fail "expected-four-transports-isolated:$isolated"
echo "[VIRTIO_HOSTILE] TRANSPORTS_ISOLATED"

/bin/virtio-hostile-mmio || fail helper-exit
fail helper-returned
